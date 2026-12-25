use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::Connection;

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

/// Consulta del estado de red medida (NetworkManager::Metered) reutilizando la conexión D-Bus.
/// Valores estándar de NetworkManager:
/// 0 = Unknown, 1 = Yes, 2 = No, 3 = GuessYes, 4 = GuessNo
async fn query_metered_with_conn(conn: &Connection) -> bool {
    let Ok(proxy) = zbus::Proxy::new(
        conn,
        "org.freedesktop.NetworkManager",
        "/org/freedesktop/NetworkManager",
        "org.freedesktop.NetworkManager",
    )
    .await
    else {
        return false;
    };
    let metered: u32 = proxy.get_property("Metered").await.unwrap_or(0);
    metered == 1 || metered == 3
}

/// Consulta estado de batería en UPower (OnBattery + DisplayDevice Percentage) reutilizando la conexión D-Bus.
async fn query_battery_with_conn(conn: &Connection) -> (bool, Option<u8>) {
    let Ok(upower) = zbus::Proxy::new(
        conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )
    .await
    else {
        return (false, None);
    };
    let on_battery: bool = upower.get_property("OnBattery").await.unwrap_or(false);
    if !on_battery {
        return (false, None);
    }

    let pct = match zbus::Proxy::new(
        conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    )
    .await
    {
        Ok(dev) => dev
            .get_property::<f64>("Percentage")
            .await
            .ok()
            .map(|p| p.round().clamp(0.0, 100.0) as u8),
        Err(_) => None,
    };

    (on_battery, pct)
}

/// Lanza monitores async en D-Bus del sistema:
/// 1) `org.freedesktop.login1.Manager::PrepareForSleep` (pausa ordenada al suspender + wake sync)
/// 2) Sondeo ligero y reactivo de `NetworkManager::Metered` y `UPower` reutilizando una única conexión D-Bus.
pub fn spawn_system_monitor(tx: mpsc::UnboundedSender<SystemContextEvent>) {
    // 1. Listener de login1 PrepareForSleep
    let tx_sleep = tx.clone();
    tokio::spawn(async move {
        let Ok(conn) = Connection::system().await else {
            debug!("No se pudo conectar a System D-Bus para login1");
            return;
        };
        let Ok(proxy) = zbus::Proxy::new(
            &conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await
        else {
            return;
        };
        let Ok(mut stream) = proxy.receive_signal("PrepareForSleep").await else {
            warn!("No se pudo suscribir a login1::PrepareForSleep");
            return;
        };
        info!("Monitor D-Bus activo: login1::PrepareForSleep");
        use zbus::export::ordered_stream::OrderedStreamExt;
        while let Some(signal) = stream.next().await {
            if let Ok(going_to_sleep) = signal.body().deserialize::<bool>() {
                let _ = tx_sleep.send(SystemContextEvent::PrepareForSleep(going_to_sleep));
            }
        }
    });

    // 2. Monitor de NetworkManager (Metered) + UPower (OnBattery / Percentage) sobre 1 sola conexión
    tokio::spawn(async move {
        let mut last_metered: Option<bool> = None;
        let mut last_battery: Option<(bool, Option<u8>)> = None;
        let mut conn_opt = Connection::system().await.ok();

        loop {
            if conn_opt.is_none() {
                conn_opt = Connection::system().await.ok();
            }

            if let Some(ref conn) = conn_opt {
                let metered = query_metered_with_conn(conn).await;
                if last_metered != Some(metered) {
                    last_metered = Some(metered);
                    let _ = tx.send(SystemContextEvent::MeteredChanged(metered));
                }

                let battery = query_battery_with_conn(conn).await;
                if last_battery != Some(battery) {
                    last_battery = Some(battery);
                    let _ = tx.send(SystemContextEvent::BatteryChanged {
                        on_battery: battery.0,
                        percentage: battery.1,
                    });
                }
            }

            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}
