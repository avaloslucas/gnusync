use crate::sync::{GlobalSyncSnapshot, PairRuntimeStatus, PauseDurationOption, SyncCoordinator};
use std::sync::{Arc, Mutex};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

pub const TRAY_ID: &str = "gnusync-tray";

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayRenderSignature {
    visual: TrayVisualState,
    tooltip: String,
    is_paused: bool,
    recent_ids: Vec<String>,
}

static LAST_TRAY_STATE: Mutex<Option<TrayRenderSignature>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayVisualState {
    Idle,
    Syncing,
    Paused,
    Alert,
}

fn load_tray_icon(state: TrayVisualState) -> Result<Image<'static>, tauri::Error> {
    let bytes: &[u8] = match state {
        TrayVisualState::Idle => include_bytes!("../icons/tray-idle.png"),
        TrayVisualState::Syncing => include_bytes!("../icons/tray-syncing.png"),
        TrayVisualState::Paused => include_bytes!("../icons/tray-paused.png"),
        TrayVisualState::Alert => include_bytes!("../icons/tray-alert.png"),
    };
    Image::from_bytes(bytes)
}

pub fn infer_visual_state(snap: &GlobalSyncSnapshot) -> (TrayVisualState, String) {
    if snap.auth_expired {
        return (
            TrayVisualState::Alert,
            "GNUSync · Sesión expirada (reconectar)".into(),
        );
    }
    let has_approval = snap
        .pair_states
        .values()
        .any(|s| s.status == PairRuntimeStatus::AwaitingApproval);
    if has_approval {
        return (
            TrayVisualState::Alert,
            "GNUSync · Revisión de seguridad requerida".into(),
        );
    }
    if snap.unresolved_conflicts > 0 {
        return (
            TrayVisualState::Alert,
            format!("GNUSync · {} conflicto(s) pendientes", snap.unresolved_conflicts),
        );
    }
    let has_error = snap.pair_states.values().any(|s| {
        matches!(
            s.status,
            PairRuntimeStatus::Error | PairRuntimeStatus::Offline | PairRuntimeStatus::NeedsResync
        )
    });
    if has_error {
        return (TrayVisualState::Alert, "GNUSync · Atención requerida".into());
    }
    let syncing_count = snap
        .pair_states
        .values()
        .filter(|s| matches!(s.status, PairRuntimeStatus::Syncing | PairRuntimeStatus::Queued))
        .count();
    if syncing_count > 0 {
        return (
            TrayVisualState::Syncing,
            format!("GNUSync · Sincronizando {syncing_count} carpeta(s)…"),
        );
    }
    if snap.global_paused {
        return (TrayVisualState::Paused, "GNUSync · En pausa".into());
    }
    if let Some(reason) = &snap.context_paused_reason {
        return (TrayVisualState::Paused, format!("GNUSync · {reason}"));
    }
    (TrayVisualState::Idle, "GNUSync · Al día".into())
}

fn build_tray_menu<R: Runtime>(
    app: &AppHandle<R>,
    snap: Option<&GlobalSyncSnapshot>,
) -> Result<Menu<R>, tauri::Error> {
    let status_label = snap
        .map(|s| infer_visual_state(s).1)
        .unwrap_or_else(|| "GNUSync · Listo".into());

    let status_item = MenuItem::with_id(app, "status_header", &status_label, false, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;

    let sync_now = MenuItem::with_id(app, "sync_now", "Sincronizar todo ahora", true, None::<&str>)?;

    let is_paused = snap
        .map(|s| s.global_paused || s.context_paused_reason.is_some())
        .unwrap_or(false);

    let pause_30 = MenuItem::with_id(app, "pause_30m", "Pausar 30 minutos", true, None::<&str>)?;
    let pause_1h = MenuItem::with_id(app, "pause_1h", "Pausar 1 hora", true, None::<&str>)?;
    let pause_tomorrow =
        MenuItem::with_id(app, "pause_tomorrow", "Pausar hasta mañana", true, None::<&str>)?;
    let pause_indef =
        MenuItem::with_id(app, "pause_indef", "Pausar indefinidamente", true, None::<&str>)?;
    let pause_submenu = Submenu::with_items(
        app,
        "Pausar sincronización",
        true,
        &[&pause_30, &pause_1h, &pause_tomorrow, &pause_indef],
    )?;

    let resume_item = MenuItem::with_id(
        app,
        "resume_sync",
        "Reanudar sincronización",
        is_paused,
        None::<&str>,
    )?;

    let sep2 = PredefinedMenuItem::separator(app)?;
    let open_item = MenuItem::with_id(app, "open_app", "Abrir GNUSync", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit_app", "Salir de GNUSync", true, None::<&str>)?;

    let mut items: Vec<&dyn tauri::menu::IsMenuItem<R>> = vec![&status_item, &sep1];

    // Últimos 3 archivos sincronizados para acceso rápido estilo iCloud
    let mut recent_items: Vec<MenuItem<R>> = Vec::new();
    if let Some(s) = snap {
        for (idx, act) in s.recent_activity.iter().take(3).enumerate() {
            let short_name = std::path::Path::new(&act.file_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&act.file_path);
            let icon = match act.action.as_str() {
                "uploaded" => "↑",
                "downloaded" => "↓",
                "deleted" => "×",
                "conflict" => "!",
                _ => "•",
            };
            if let Ok(mi) = MenuItem::with_id(
                app,
                format!("recent_{idx}"),
                format!("{icon} {short_name} ({})", act.pair_name),
                false,
                None::<&str>,
            ) {
                recent_items.push(mi);
            }
        }
    }
    let sep_recent = PredefinedMenuItem::separator(app)?;
    for r in &recent_items {
        items.push(r);
    }
    if !recent_items.is_empty() {
        items.push(&sep_recent);
    }

    items.push(&sync_now);
    if is_paused {
        items.push(&resume_item);
    } else {
        items.push(&pause_submenu);
    }
    items.push(&sep2);
    items.push(&open_item);
    items.push(&quit_item);

    Menu::with_items(app, &items)
}

pub fn setup_tray<R: Runtime>(
    app: &AppHandle<R>,
    coordinator: Arc<SyncCoordinator>,
) -> Result<(), tauri::Error> {
    let icon = load_tray_icon(TrayVisualState::Idle)?;
    let menu = build_tray_menu(app, None)?;

    let coord_menu = coordinator.clone();
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("GNUSync · Al día")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            }
        })
        .on_menu_event(move |app, event| {
            let coord = coord_menu.clone();
            match event.id().as_ref() {
                "open_app" => {
                    if let Some(win) = app.get_webview_window("main") {
                        let _ = win.show();
                        let _ = win.unminimize();
                        let _ = win.set_focus();
                    }
                }
                "sync_now" => {
                    tauri::async_runtime::spawn(async move {
                        coord.trigger_all_enabled().await;
                    });
                }
                "pause_30m" => {
                    tauri::async_runtime::spawn(async move {
                        coord.pause_global(PauseDurationOption::Minutes30).await;
                    });
                }
                "pause_1h" => {
                    tauri::async_runtime::spawn(async move {
                        coord.pause_global(PauseDurationOption::Hour1).await;
                    });
                }
                "pause_tomorrow" => {
                    tauri::async_runtime::spawn(async move {
                        coord.pause_global(PauseDurationOption::UntilTomorrow).await;
                    });
                }
                "pause_indef" => {
                    tauri::async_runtime::spawn(async move {
                        coord.pause_global(PauseDurationOption::Indefinite).await;
                    });
                }
                "resume_sync" => {
                    tauri::async_runtime::spawn(async move {
                        coord.override_context_pause().await;
                    });
                }
                "quit_app" => {
                    let app_clone = app.clone();
                    tauri::async_runtime::spawn(async move {
                        coord.shutdown().await;
                        app_clone.exit(0);
                    });
                }
                _ => {}
            }
        })
        .build(app)?;

    if let Ok(mut guard) = LAST_TRAY_STATE.lock() {
        *guard = Some(TrayRenderSignature {
            visual: TrayVisualState::Idle,
            tooltip: "GNUSync · Al día".into(),
            is_paused: false,
            recent_ids: Vec::new(),
        });
    }

    Ok(())
}

pub fn update_tray_from_snapshot<R: Runtime>(app: &AppHandle<R>, snap: &GlobalSyncSnapshot) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let (visual, tooltip) = infer_visual_state(snap);
    let is_paused = snap.global_paused || snap.context_paused_reason.is_some();
    let recent_ids: Vec<String> = snap
        .recent_activity
        .iter()
        .take(3)
        .map(|a| a.id.clone())
        .collect();

    let next_sig = TrayRenderSignature {
        visual,
        tooltip: tooltip.clone(),
        is_paused,
        recent_ids,
    };

    // Deduplicar tanto el ícono PNG temporal como la reconstrucción del menú GTK/dbusmenu
    let (icon_changed, menu_or_tooltip_changed) = LAST_TRAY_STATE
        .lock()
        .map(|mut guard| {
            let icon_diff = guard.as_ref().map(|g| g.visual != visual).unwrap_or(true);
            let full_diff = guard.as_ref() != Some(&next_sig);
            if full_diff {
                *guard = Some(next_sig);
            }
            (icon_diff, full_diff)
        })
        .unwrap_or((true, true));

    if icon_changed {
        if let Ok(icon) = load_tray_icon(visual) {
            let _ = tray.set_icon(Some(icon));
        }
    }
    if menu_or_tooltip_changed {
        let _ = tray.set_tooltip(Some(&tooltip));
        if let Ok(menu) = build_tray_menu(app, Some(snap)) {
            let _ = tray.set_menu(Some(menu));
        }
    }
}
