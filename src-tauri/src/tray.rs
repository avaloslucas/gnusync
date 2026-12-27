use crate::config::AppLanguage;
use crate::db::ActivityEntry;
use crate::sync::{GlobalSyncSnapshot, PairRuntimeStatus, PauseDurationOption, SyncCoordinator};
use std::sync::{Arc, Mutex};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

pub const TRAY_ID: &str = "gnusync-tray";
const MAX_RECENT_ITEMS: usize = 3;
const MAX_RECENT_NAME_CHARS: usize = 36;
const MAX_RECENT_PAIR_CHARS: usize = 18;

struct TrayStrings {
    initial_status: &'static str,
    sync_now: &'static str,
    pause_menu: &'static str,
    pause_30m: &'static str,
    pause_1h: &'static str,
    pause_tomorrow: &'static str,
    pause_indef: &'static str,
    resume_sync: &'static str,
    open_app: &'static str,
    quit_app: &'static str,
}

fn tray_strings(lang: AppLanguage) -> TrayStrings {
    match lang {
        AppLanguage::Es => TrayStrings {
            initial_status: "GNUSync · Listo",
            sync_now: "Sincronizar todo ahora",
            pause_menu: "Pausar sincronización",
            pause_30m: "Pausar 30 minutos",
            pause_1h: "Pausar 1 hora",
            pause_tomorrow: "Pausar hasta mañana",
            pause_indef: "Pausar indefinidamente",
            resume_sync: "Reanudar sincronización",
            open_app: "Abrir GNUSync",
            quit_app: "Salir de GNUSync",
        },
        AppLanguage::En => TrayStrings {
            initial_status: "GNUSync · Ready",
            sync_now: "Sync all now",
            pause_menu: "Pause syncing",
            pause_30m: "Pause for 30 minutes",
            pause_1h: "Pause for 1 hour",
            pause_tomorrow: "Pause until tomorrow",
            pause_indef: "Pause indefinitely",
            resume_sync: "Resume syncing",
            open_app: "Open GNUSync",
            quit_app: "Quit GNUSync",
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayRenderSignature {
    language: AppLanguage,
    visual: TrayVisualState,
    status_label: String,
    is_paused: bool,
    recent_labels: Vec<String>,
}

struct TrayMenuInner<R: Runtime> {
    menu: Menu<R>,
    status_item: MenuItem<R>,
    sep_recent: PredefinedMenuItem<R>,
    recent_items: Vec<MenuItem<R>>,
    sync_now: MenuItem<R>,
    pause_submenu: Submenu<R>,
    pause_30: MenuItem<R>,
    pause_1h: MenuItem<R>,
    pause_tomorrow: MenuItem<R>,
    pause_indef: MenuItem<R>,
    resume_item: MenuItem<R>,
    open_item: MenuItem<R>,
    quit_item: MenuItem<R>,
    last_sig: TrayRenderSignature,
}

struct TrayMenuState<R: Runtime> {
    inner: Mutex<TrayMenuInner<R>>,
}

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

/// Escapa `&` como `&&` para que `muda` no lo convierta en un mnemónico GTK (`_`),
/// y recorta textos muy largos sin cortar caracteres UTF-8 multibyte.
fn sanitize_menu_text(raw: &str, max_chars: usize) -> String {
    let clean: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = clean.trim();
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for ch in trimmed.chars() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        if ch == '&' {
            out.push_str("&&");
        } else {
            out.push(ch);
        }
        count += 1;
    }
    if truncated {
        out.push('…');
    }
    out
}

fn format_recent_label(act: &ActivityEntry) -> String {
    let raw_name = std::path::Path::new(&act.file_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&act.file_path);
    let short_name = sanitize_menu_text(raw_name, MAX_RECENT_NAME_CHARS);
    let pair_name = sanitize_menu_text(&act.pair_name, MAX_RECENT_PAIR_CHARS);
    let icon = match act.action.as_str() {
        "uploaded" => "↑",
        "downloaded" => "↓",
        "deleted" => "×",
        "conflict" => "!",
        _ => "•",
    };
    format!("{icon} {short_name} ({pair_name})")
}

pub fn infer_visual_state(snap: &GlobalSyncSnapshot) -> (TrayVisualState, String) {
    let is_en = snap.language == AppLanguage::En;
    if snap.auth_expired {
        return (
            TrayVisualState::Alert,
            if is_en {
                "GNUSync · Session expired (reconnect)".into()
            } else {
                "GNUSync · Sesión expirada (reconectar)".into()
            },
        );
    }
    let has_approval = snap
        .pair_states
        .values()
        .any(|s| s.status == PairRuntimeStatus::AwaitingApproval);
    if has_approval {
        return (
            TrayVisualState::Alert,
            if is_en {
                "GNUSync · Safety review required".into()
            } else {
                "GNUSync · Revisión de seguridad requerida".into()
            },
        );
    }
    if snap.unresolved_conflicts > 0 {
        return (
            TrayVisualState::Alert,
            if is_en {
                format!("GNUSync · {} pending conflict(s)", snap.unresolved_conflicts)
            } else {
                format!("GNUSync · {} conflicto(s) pendientes", snap.unresolved_conflicts)
            },
        );
    }
    let has_error = snap.pair_states.values().any(|s| {
        matches!(
            s.status,
            PairRuntimeStatus::Error | PairRuntimeStatus::Offline | PairRuntimeStatus::NeedsResync
        )
    });
    if has_error {
        return (
            TrayVisualState::Alert,
            if is_en {
                "GNUSync · Attention required".into()
            } else {
                "GNUSync · Atención requerida".into()
            },
        );
    }
    let syncing_count = snap
        .pair_states
        .values()
        .filter(|s| matches!(s.status, PairRuntimeStatus::Syncing | PairRuntimeStatus::Queued))
        .count();
    if syncing_count > 0 {
        return (
            TrayVisualState::Syncing,
            if is_en {
                format!("GNUSync · Syncing {syncing_count} folder(s)…")
            } else {
                format!("GNUSync · Sincronizando {syncing_count} carpeta(s)…")
            },
        );
    }
    if snap.global_paused {
        return (
            TrayVisualState::Paused,
            if is_en {
                "GNUSync · Paused".into()
            } else {
                "GNUSync · En pausa".into()
            },
        );
    }
    if let Some(reason) = &snap.context_paused_reason {
        let safe_reason = sanitize_menu_text(reason, 48);
        return (TrayVisualState::Paused, format!("GNUSync · {safe_reason}"));
    }
    (
        TrayVisualState::Idle,
        if is_en {
            "GNUSync · Up to date".into()
        } else {
            "GNUSync · Al día".into()
        },
    )
}

fn build_persistent_tray_menu<R: Runtime>(
    app: &AppHandle<R>,
    initial_lang: AppLanguage,
    initial_recent_labels: Vec<String>,
) -> Result<TrayMenuInner<R>, tauri::Error> {
    let s = tray_strings(initial_lang);
    let status_item =
        MenuItem::with_id(app, "status_header", s.initial_status, false, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep_recent = PredefinedMenuItem::separator(app)?;
    let sync_now = MenuItem::with_id(app, "sync_now", s.sync_now, true, None::<&str>)?;

    let pause_30 = MenuItem::with_id(app, "pause_30m", s.pause_30m, true, None::<&str>)?;
    let pause_1h = MenuItem::with_id(app, "pause_1h", s.pause_1h, true, None::<&str>)?;
    let pause_tomorrow =
        MenuItem::with_id(app, "pause_tomorrow", s.pause_tomorrow, true, None::<&str>)?;
    let pause_indef =
        MenuItem::with_id(app, "pause_indef", s.pause_indef, true, None::<&str>)?;
    let pause_submenu = Submenu::with_items(
        app,
        s.pause_menu,
        true,
        &[&pause_30, &pause_1h, &pause_tomorrow, &pause_indef],
    )?;

    let resume_item =
        MenuItem::with_id(app, "resume_sync", s.resume_sync, false, None::<&str>)?;

    let sep2 = PredefinedMenuItem::separator(app)?;
    let open_item = MenuItem::with_id(app, "open_app", s.open_app, true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit_app", s.quit_app, true, None::<&str>)?;

    let mut recent_items: Vec<MenuItem<R>> = Vec::with_capacity(initial_recent_labels.len());
    let mut mounted_recent_labels: Vec<String> = Vec::with_capacity(initial_recent_labels.len());
    for (idx, label) in initial_recent_labels
        .into_iter()
        .take(MAX_RECENT_ITEMS)
        .enumerate()
    {
        if let Ok(mi) =
            MenuItem::with_id(app, format!("recent_{idx}"), &label, false, None::<&str>)
        {
            recent_items.push(mi);
            mounted_recent_labels.push(label);
        }
    }

    let mut items: Vec<&dyn tauri::menu::IsMenuItem<R>> = Vec::with_capacity(12);
    items.push(&status_item);
    items.push(&sep1);
    for mi in &recent_items {
        items.push(mi);
    }
    if !recent_items.is_empty() {
        items.push(&sep_recent);
    }
    items.push(&sync_now);
    items.push(&pause_submenu);
    items.push(&resume_item);
    items.push(&sep2);
    items.push(&open_item);
    items.push(&quit_item);

    let menu = Menu::with_items(app, &items)?;

    Ok(TrayMenuInner {
        menu,
        status_item,
        sep_recent,
        recent_items,
        sync_now,
        pause_submenu,
        pause_30,
        pause_1h,
        pause_tomorrow,
        pause_indef,
        resume_item,
        open_item,
        quit_item,
        last_sig: TrayRenderSignature {
            language: initial_lang,
            visual: TrayVisualState::Idle,
            status_label: s.initial_status.into(),
            is_paused: false,
            recent_labels: mounted_recent_labels,
        },
    })
}

pub fn setup_tray<R: Runtime>(
    app: &AppHandle<R>,
    coordinator: Arc<SyncCoordinator>,
) -> Result<(), tauri::Error> {
    if app.tray_by_id(TRAY_ID).is_some() {
        return Ok(());
    }

    let initial_lang = coordinator
        .config
        .try_read()
        .map(|c| c.settings.language)
        .unwrap_or_default();
    let initial_strings = tray_strings(initial_lang);
    let icon = load_tray_icon(TrayVisualState::Idle)?;
    let initial_recent_labels: Vec<String> = coordinator
        .db
        .list_activity(MAX_RECENT_ITEMS, None, None)
        .unwrap_or_default()
        .iter()
        .take(MAX_RECENT_ITEMS)
        .map(format_recent_label)
        .collect();
    let menu_inner = build_persistent_tray_menu(app, initial_lang, initial_recent_labels)?;
    let menu_ref = menu_inner.menu.clone();

    let coord_menu = coordinator.clone();
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(initial_strings.initial_status)
        .menu(&menu_ref)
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

    app.manage(TrayMenuState {
        inner: Mutex::new(menu_inner),
    });

    Ok(())
}

/// Actualiza el menú del System Tray **in-place** sobre el único `Menu` persistente.
///
/// En Linux (`libayatana-appindicator3` + `dbusMenu.js` de GNOME Shell), reemplazar el `Menu`
/// completo mediante `tray.set_menu(Some(nuevo_menu))` viola el contrato de Tauri, destruye todos
/// los IDs de `com.canonical.dbusmenu` y dispara carreras de `LayoutUpdated` que dejan ítems sin
/// texto. Mutar texto/estado in-place solo emite `ItemsPropertiesUpdated` y mantiene los IDs fijos.
pub fn update_tray_from_snapshot<R: Runtime>(app: &AppHandle<R>, snap: &GlobalSyncSnapshot) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let Some(state) = app.try_state::<TrayMenuState<R>>() else {
        return;
    };

    let (visual, status_label) = infer_visual_state(snap);
    let is_paused = snap.global_paused || snap.context_paused_reason.is_some();
    let recent_labels: Vec<String> = snap
        .recent_activity
        .iter()
        .take(MAX_RECENT_ITEMS)
        .map(format_recent_label)
        .collect();

    let next_sig = TrayRenderSignature {
        language: snap.language,
        visual,
        status_label: status_label.clone(),
        is_paused,
        recent_labels: recent_labels.clone(),
    };

    let Ok(mut inner) = state.inner.lock() else {
        return;
    };

    if inner.last_sig == next_sig {
        return;
    }

    let lang_changed = inner.last_sig.language != snap.language;
    let icon_changed = inner.last_sig.visual != visual;
    let status_changed = inner.last_sig.status_label != status_label;
    let paused_changed = inner.last_sig.is_paused != is_paused;

    // 1. Actualizar encabezado de estado in-place (solo ItemsPropertiesUpdated, sin LayoutUpdated)
    if status_changed {
        let _ = inner.status_item.set_text(&status_label);
        #[cfg(not(target_os = "linux"))]
        let _ = tray.set_tooltip(Some(&status_label));
    }

    // 2. Actualizar bloque de actividad reciente in-place cuando la cantidad no cambia;
    //    solo insertar/quitar la diferencia cuando crece o se vacía.
    let old_len = inner.recent_items.len();
    let new_len = recent_labels.len();

    for i in 0..old_len.min(new_len) {
        if inner.last_sig.recent_labels.get(i) != Some(&recent_labels[i]) {
            let _ = inner.recent_items[i].set_text(&recent_labels[i]);
        }
    }

    if new_len > old_len {
        if old_len == 0 {
            let _ = inner.menu.insert(&inner.sep_recent, 2);
        }
        for (offset, label) in recent_labels[old_len..].iter().enumerate() {
            let slot_idx = old_len + offset;
            if let Ok(mi) =
                MenuItem::with_id(app, format!("recent_{slot_idx}"), label, false, None::<&str>)
            {
                if inner.menu.insert(&mi, 2 + slot_idx).is_ok() {
                    inner.recent_items.push(mi);
                }
            }
        }
    } else if new_len < old_len {
        while inner.recent_items.len() > new_len {
            if let Some(mi) = inner.recent_items.pop() {
                let _ = inner.menu.remove(&mi);
            }
        }
        if new_len == 0 {
            let _ = inner.menu.remove(&inner.sep_recent);
        }
    }

    // 3. Si cambió el idioma, actualizar todos los textos estáticos in-place.
    //    En GTK3/muda, `Submenu::set_text` no actualiza el `GtkAccelLabel` dentro de su `GtkBox`,
    //    así que en Linux reinsertamos el submenú en su misma posición tras actualizar su texto.
    if lang_changed {
        let s = tray_strings(snap.language);
        let _ = inner.sync_now.set_text(s.sync_now);
        let _ = inner.pause_30.set_text(s.pause_30m);
        let _ = inner.pause_1h.set_text(s.pause_1h);
        let _ = inner.pause_tomorrow.set_text(s.pause_tomorrow);
        let _ = inner.pause_indef.set_text(s.pause_indef);
        let _ = inner.pause_submenu.set_text(s.pause_menu);
        #[cfg(target_os = "linux")]
        {
            let pause_pos =
                2 + inner.recent_items.len() + usize::from(!inner.recent_items.is_empty()) + 1;
            let _ = inner.menu.remove(&inner.pause_submenu);
            let _ = inner.menu.insert(&inner.pause_submenu, pause_pos);
            let _ = inner.pause_submenu.set_enabled(!is_paused);
        }
        let _ = inner.resume_item.set_text(s.resume_sync);
        let _ = inner.open_item.set_text(s.open_app);
        let _ = inner.quit_item.set_text(s.quit_app);
    }

    // 4. Alternar estado habilitado de Pausar / Reanudar in-place (sin LayoutUpdated ni cambio de IDs)
    if paused_changed {
        let _ = inner.pause_submenu.set_enabled(!is_paused);
        let _ = inner.resume_item.set_enabled(is_paused);
    }

    // 5. Actualizar ícono antes de soltar el lock para evitar carreras con updates concurrentes
    if icon_changed {
        if let Ok(icon) = load_tray_icon(visual) {
            let _ = tray.set_icon(Some(icon));
        }
    }

    inner.last_sig = next_sig;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::PairRuntimeState;
    use crate::system::dbus::SystemContextState;
    use std::collections::HashMap;

    fn sample_snapshot(language: AppLanguage) -> GlobalSyncSnapshot {
        GlobalSyncSnapshot {
            language,
            global_paused: false,
            paused_until: None,
            context_paused_reason: None,
            context_override_active: false,
            context: SystemContextState::default(),
            auth_expired: false,
            pair_states: HashMap::new(),
            pair_meta: HashMap::new(),
            recent_activity: Vec::new(),
            unresolved_conflicts: 0,
        }
    }

    #[test]
    fn sanitize_menu_text_escapes_ampersand_and_truncates_utf8() {
        assert_eq!(sanitize_menu_text("A&B_report.pdf", 36), "A&&B_report.pdf");
        assert_eq!(
            sanitize_menu_text("línea1\nlínea2\tfin", 36),
            "línea1 línea2 fin"
        );
        let long = "árbol_muy_largo_con_acentos_y_ñ_para_probar_truncado_seguro.pdf";
        let truncated = sanitize_menu_text(long, 12);
        assert_eq!(truncated.chars().count(), 13); // 12 chars + '…'
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn format_recent_label_uses_basename_icon_and_sanitizes() {
        let act = ActivityEntry {
            id: "1".into(),
            created_at: "2026-12-26T12:00:00Z".into(),
            pair_id: "p1".into(),
            pair_name: "Trabajo & Docs".into(),
            action: "uploaded".into(),
            file_path: "subcarpeta/presupuesto & costos.xlsx".into(),
            size_bytes: 1024,
            status: "ok".into(),
            message: None,
        };
        assert_eq!(
            format_recent_label(&act),
            "↑ presupuesto && costos.xlsx (Trabajo && Docs)"
        );
    }

    #[test]
    fn infer_visual_state_supports_spanish_and_english() {
        let mut snap = sample_snapshot(AppLanguage::Es);
        assert_eq!(
            infer_visual_state(&snap),
            (TrayVisualState::Idle, "GNUSync · Al día".into())
        );

        snap.language = AppLanguage::En;
        assert_eq!(
            infer_visual_state(&snap),
            (TrayVisualState::Idle, "GNUSync · Up to date".into())
        );

        snap.global_paused = true;
        assert_eq!(
            infer_visual_state(&snap),
            (TrayVisualState::Paused, "GNUSync · Paused".into())
        );

        snap.pair_states.insert(
            "p1".into(),
            PairRuntimeState {
                pair_id: "p1".into(),
                status: PairRuntimeStatus::Syncing,
                status_message: None,
                last_error: None,
                pending_approval: None,
                watched_dirs: 0,
                watcher_warning: None,
                backup_running: false,
            },
        );
        assert_eq!(
            infer_visual_state(&snap),
            (
                TrayVisualState::Syncing,
                "GNUSync · Syncing 1 folder(s)…".into()
            )
        );

        snap.auth_expired = true;
        assert_eq!(
            infer_visual_state(&snap),
            (
                TrayVisualState::Alert,
                "GNUSync · Session expired (reconnect)".into()
            )
        );
    }
}
