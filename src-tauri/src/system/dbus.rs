use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::export::futures_core::Stream;
use zbus::export::ordered_stream::OrderedStreamExt;
use zbus::Connection;

async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemContextState {
    pub tray_supported: bool,
    pub on_metered_network: bool,
    pub on_battery: bool,
    pub battery_percentage: Option<u8>,
    pub sleeping: bool,
}

impl Default for SystemContextState {
    fn default() -> Self {
        Self {
            tray_supported: true,
            on_metered_network: false,
            on_battery: false,
            battery_percentage: None,
            sleeping: false,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SystemContextEvent {
    PrepareForSleep(bool),
    MeteredChanged(bool),
    BatteryChanged { on_battery: bool, percentage: Option<u8> },
}

/// Verifica en D-Bus de sesión si existe `org.kde.StatusNotifierWatcher`
/// (extensión AppIndicator en GNOME o bandeja en KDE/XFCE).
/// Si devuelve false, cerrar la ventana NO debe ocultarla al tray (evita "daemon fantasma").
pub async fn has_status_notifier_watcher() -> bool {
    let Ok(conn) = Connection::session().await else {
        return false;
    };
    let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    let Ok(name) = zbus::names::BusName::try_from("org.kde.StatusNotifierWatcher") else {
        return false;
    };
    proxy.name_has_owner(name).await.unwrap_or(false)
}

fn is_metered_code(code: u32) -> bool {
    // NetworkManager::Metered -> 0=Unknown, 1=Yes, 2=No, 3=GuessYes, 4=GuessNo
    code == 1 || code == 3
}

/// Lanza monitores 100% reactivos (0 wakeups en reposo) con reconexión automática en System D-Bus:
/// 1) `org.freedesktop.login1.Manager::PrepareForSleep` (suspensión y reanudación)
/// 2) `org.freedesktop.NetworkManager::Metered` (propiedad reactiva)
/// 3) `org.freedesktop.UPower::OnBattery` + `DisplayDevice::Percentage` (propiedades reactivas)
pub fn spawn_system_monitor(tx: mpsc::UnboundedSender<SystemContextEvent>) {
    // 1. Listener reactivo de login1::PrepareForSleep con reconexión
    let tx_sleep = tx.clone();
    tokio::spawn(async move {
        let mut backoff_secs = 5u64;
        loop {
            match run_login1_monitor(&tx_sleep).await {
                Ok(()) => backoff_secs = 5,
                Err(e) => debug!("Monitor D-Bus login1 desconectado ({e}); reintentando en {backoff_secs}s"),
            }
            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });

    // 2. Listener reactivo de NetworkManager::Metered con reconexión
    let tx_net = tx.clone();
    tokio::spawn(async move {
        let mut backoff_secs = 5u64;
        let mut last_metered: Option<bool> = None;
        loop {
            match run_network_metered_monitor(&tx_net, &mut last_metered).await {
                Ok(()) => backoff_secs = 5,
                Err(e) => debug!("Monitor D-Bus NetworkManager desconectado ({e}); reintentando en {backoff_secs}s"),
            }
            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });

    // 3. Listener reactivo de UPower (OnBattery + Percentage) con reconexión
    tokio::spawn(async move {
        let mut backoff_secs = 5u64;
        let mut last_battery: Option<(bool, Option<u8>)> = None;
        loop {
            match run_upower_monitor(&tx, &mut last_battery).await {
                Ok(()) => backoff_secs = 5,
                Err(e) => debug!("Monitor D-Bus UPower desconectado ({e}); reintentando en {backoff_secs}s"),
            }
            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });
}

async fn run_login1_monitor(tx: &mpsc::UnboundedSender<SystemContextEvent>) -> Result<(), String> {
    let conn = Connection::system().await.map_err(|e| e.to_string())?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut stream = proxy
        .receive_signal("PrepareForSleep")
        .await
        .map_err(|e| e.to_string())?;
    info!("Monitor D-Bus activo: login1::PrepareForSleep");

    while let Some(signal) = stream.next().await {
        if let Ok(going_to_sleep) = signal.body().deserialize::<bool>() {
            let _ = tx.send(SystemContextEvent::PrepareForSleep(going_to_sleep));
        }
    }
    warn!("Stream D-Bus login1::PrepareForSleep cerrado");
    Ok(())
}

async fn run_network_metered_monitor(
    tx: &mpsc::UnboundedSender<SystemContextEvent>,
    last_metered: &mut Option<bool>,
) -> Result<(), String> {
    let conn = Connection::system().await.map_err(|e| e.to_string())?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await
    .map_err(|e| e.to_string())?;

    let initial = is_metered_code(proxy.get_property::<u32>("Metered").await.unwrap_or(0));
    if *last_metered != Some(initial) {
        *last_metered = Some(initial);
        let _ = tx.send(SystemContextEvent::MeteredChanged(initial));
    }

    let mut stream = proxy.receive_property_changed::<u32>("Metered").await;
    while let Some(change) = next_stream_item(&mut stream).await {
        if let Ok(code) = change.get().await {
            let metered = is_metered_code(code);
            if *last_metered != Some(metered) {
                *last_metered = Some(metered);
                let _ = tx.send(SystemContextEvent::MeteredChanged(metered));
            }
        }
    }
    Ok(())
}

async fn run_upower_monitor(
    tx: &mpsc::UnboundedSender<SystemContextEvent>,
    last_battery: &mut Option<(bool, Option<u8>)>,
) -> Result<(), String> {
    let conn = Connection::system().await.map_err(|e| e.to_string())?;
    let upower = zbus::Proxy::new(
        &conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )
    .await
    .map_err(|e| e.to_string())?;
    let display = zbus::Proxy::new(
        &conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut on_battery = upower.get_property::<bool>("OnBattery").await.unwrap_or(false);
    let mut pct = display
        .get_property::<f64>("Percentage")
        .await
        .ok()
        .map(|p| p.round().clamp(0.0, 100.0) as u8);

    let emit_if_changed = |on_b: bool, p: Option<u8>, last: &mut Option<(bool, Option<u8>)>| {
        let effective = if on_b { (true, p) } else { (false, None) };
        if *last != Some(effective) {
            *last = Some(effective);
            let _ = tx.send(SystemContextEvent::BatteryChanged {
                on_battery: effective.0,
                percentage: effective.1,
            });
        }
    };
    emit_if_changed(on_battery, pct, last_battery);

    let mut on_batt_stream = upower.receive_property_changed::<bool>("OnBattery").await;
    let mut pct_stream = display.receive_property_changed::<f64>("Percentage").await;

    loop {
        tokio::select! {
            ev = next_stream_item(&mut on_batt_stream) => {
                let Some(change) = ev else { break; };
                if let Ok(val) = change.get().await {
                    on_battery = val;
                    if on_battery {
                        pct = display
                            .get_property::<f64>("Percentage")
                            .await
                            .ok()
                            .map(|p| p.round().clamp(0.0, 100.0) as u8);
                    }
                    emit_if_changed(on_battery, pct, last_battery);
                }
            }
            ev = next_stream_item(&mut pct_stream) => {
                let Some(change) = ev else { break; };
                if let Ok(val) = change.get().await {
                    pct = Some(val.round().clamp(0.0, 100.0) as u8);
                    if on_battery {
                        emit_if_changed(on_battery, pct, last_battery);
                    }
                }
            }
        }
    }
    Ok(())
}
