pub mod config;
pub mod db;
pub mod error;
pub mod rclone;
pub mod sync;
pub mod system;
pub mod tray;

use crate::config::{
    clamp_ui_scale, load_config_with_recovery, save_config_atomic, AccountConfig, AppConfig,
    AppPaths, GlobalSettings, PairBackupConfig, SyncMode, SyncPair,
};
use crate::db::{ActivityEntry, ConflictRecord, HistoryDb, TrashItem};
use crate::rclone::auth::{
    detect_existing_rclone_drive_remotes, detect_gcloud_status, extract_existing_rclone_remote,
    mask_client_id, parse_google_client_secret_json, read_stored_oauth_client,
    run_browser_oauth_flow, secure_delete_file, setup_gcloud_project_and_drive_api,
    validate_oauth_pair, write_gdrive_remote, DownloadsOAuthWatcher, ExistingRcloneRemote,
    GcloudStatus, OAuthClientCredentials, OAuthTokenCoordinator, REMOTE_NAME,
};
use crate::rclone::parser::SyncStats;
use crate::rclone::remote::{
    create_remote_dir, get_drive_profile, list_remote_dirs, DriveProfile, RemoteDirEntry,
};
use crate::sync::safety::{
    build_conflict_preview, list_excluded_items_in_folder, normalize_path_for_compare,
    paths_overlap, resolve_conflict_on_disk, restore_trash_item, ConflictPreview,
    ConflictResolutionChoice, ExcludedItemInfo, FileSyncExplanation, FilterEngine, PreSyncSummary,
};
use crate::sync::{GlobalSyncSnapshot, PauseDurationOption, SyncCoordinator, UiEventSink};
use crate::system::dbus::{has_status_notifier_watcher, spawn_system_monitor};
use crate::system::instance::{
    ensure_runtime_desktop_icon, get_integration_status, install_via_appimage_setup,
    list_gnusync_data_paths, repair_autostart_if_needed, sync_autostart_entry,
    uninstall_via_appimage_setup, AppImageIntegrationStatus, InstanceLock, UninstallDataPathInfo,
};
use crate::system::secrets::{SecretBackendInfo, SecretManager};
use crate::system::updater::{
    check_for_updates as run_check_for_updates, download_and_install_update,
    spawn_restarted_appimage, UpdateInfo,
};
use chrono::Utc;
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

pub struct AppState {
    pub coordinator: Arc<SyncCoordinator>,
    pub instance_lock: Mutex<Option<InstanceLock>>,
    pub downloads_watcher: Mutex<Option<DownloadsOAuthWatcher>>,
    pub oauth_cancel: Mutex<Option<watch::Sender<bool>>>,
    pub tray_supported: Arc<AtomicBool>,
    pub snapshot_dirty: Arc<AtomicBool>,
    pub last_update_info: Mutex<Option<(std::time::Instant, UpdateInfo)>>,
}

fn focus_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn begin_oauth_cancel_channel(state: &AppState) -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    if let Ok(mut guard) = state.oauth_cancel.lock() {
        if let Some(prev) = guard.replace(tx) {
            let _ = prev.send(true);
        }
    }
    rx
}

fn clear_oauth_cancel_channel(state: &AppState) {
    if let Ok(mut guard) = state.oauth_cancel.lock() {
        *guard = None;
    }
}

struct TauriUiSink {
    app: AppHandle,
    snapshot_dirty: Arc<AtomicBool>,
}

#[derive(Clone, Serialize)]
struct LiveStatsPayload {
    pair_id: String,
    stats: SyncStats,
}

impl UiEventSink for TauriUiSink {
    fn emit_snapshot(&self, snapshot: &GlobalSyncSnapshot) {
        tray::update_tray_from_snapshot(&self.app, snapshot);
        // No despertar WebKitGTK/React si la ventana está oculta en el tray;
        // marcar sucio para sincronizar 1 vez al volver a mostrarla/enfocarla.
        if let Some(win) = self.app.get_webview_window("main") {
            if !win.is_visible().unwrap_or(false) {
                self.snapshot_dirty.store(true, Ordering::Relaxed);
                return;
            }
        }
        self.snapshot_dirty.store(false, Ordering::Relaxed);
        let _ = self.app.emit("gnusync:state", snapshot);
    }

    fn emit_stats(&self, pair_id: &str, stats: &SyncStats) {
        // Evitar despertar WebKitGTK a 1 Hz cuando la ventana está oculta en el System Tray
        if let Some(win) = self.app.get_webview_window("main") {
            if !win.is_visible().unwrap_or(false) {
                return;
            }
        }
        let _ = self.app.emit(
            "gnusync:stats",
            LiveStatsPayload {
                pair_id: pair_id.to_string(),
                stats: stats.clone(),
            },
        );
    }

    fn emit_notification(&self, title: &str, body: &str) {
        let _ = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show();
    }
}

#[derive(Serialize)]
struct BootstrapPayload {
    config: AppConfig,
    snapshot: GlobalSyncSnapshot,
    secrets_info: SecretBackendInfo,
    integration: AppImageIntegrationStatus,
    existing_rclone_remotes: Vec<ExistingRcloneRemote>,
}

#[tauri::command]
async fn get_bootstrap(state: State<'_, AppState>) -> Result<BootstrapPayload, String> {
    let config = state.coordinator.config.read().await.clone();
    let snapshot = state.coordinator.snapshot().await;
    let secrets_info = state.coordinator.secrets.info();
    let integration = get_integration_status(config.settings.autostart);
    // Solo detectar remotes previos en Onboarding; gcloud se consulta de forma diferida
    // únicamente si el usuario despliega "Opciones avanzadas" (ahorra spawnear Python al arrancar).
    let existing_rclone_remotes = if config.account.is_none() {
        detect_existing_rclone_drive_remotes()
    } else {
        Vec::new()
    };

    Ok(BootstrapPayload {
        config,
        snapshot,
        secrets_info,
        integration,
        existing_rclone_remotes,
    })
}

#[tauri::command]
async fn get_drive_account_profile(state: State<'_, AppState>) -> Result<DriveProfile, String> {
    let profile = get_drive_profile(
        &state.coordinator.paths,
        &state.coordinator.secrets,
        &state.coordinator.token_coord,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Persistir email / nombre en config.json SOLO si realmente cambiaron (evita fsync innecesario)
    let mut cfg = state.coordinator.config.write().await;
    if let Some(acc) = cfg.account.as_mut() {
        let mut changed = false;
        if profile.email.is_some() && acc.email != profile.email {
            acc.email = profile.email.clone();
            changed = true;
        }
        if profile.display_name.is_some() && acc.display_name != profile.display_name {
            acc.display_name = profile.display_name.clone();
            changed = true;
        }
        if changed {
            let _ = save_config_atomic(&state.coordinator.paths, &cfg);
        }
    }

    Ok(profile)
}

#[tauri::command]
async fn parse_oauth_json_file(path: String) -> Result<OAuthClientCredentials, String> {
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("No se pudo leer el archivo JSON: {e}"))?;
    parse_google_client_secret_json(&content, Some(path))
}

#[tauri::command]
async fn start_downloads_oauth_watcher(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let mut guard = state
        .downloads_watcher
        .lock()
        .map_err(|_| "Error de bloqueo".to_string())?;
    let app_clone = app.clone();
    *guard = DownloadsOAuthWatcher::start(move |creds| {
        let _ = app_clone.emit("gnusync:oauth-json-detected", &creds);
    });
    Ok(guard.is_some())
}

#[tauri::command]
async fn stop_downloads_oauth_watcher(state: State<'_, AppState>) -> Result<(), String> {
    let mut guard = state
        .downloads_watcher
        .lock()
        .map_err(|_| "Error de bloqueo".to_string())?;
    if let Some(w) = guard.take() {
        w.stop();
    }
    Ok(())
}

#[tauri::command]
async fn get_gcloud_status() -> Result<GcloudStatus, String> {
    Ok(detect_gcloud_status().await)
}

#[tauri::command]
async fn setup_gcloud_project() -> Result<String, String> {
    setup_gcloud_project_and_drive_api().await
}

#[tauri::command]
async fn cancel_oauth_login(state: State<'_, AppState>) -> Result<(), String> {
    if let Ok(mut guard) = state.oauth_cancel.lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(true);
        }
    }
    Ok(())
}

#[tauri::command]
async fn connect_google_drive(
    app: AppHandle,
    state: State<'_, AppState>,
    client_id: Option<String>,
    client_secret: Option<String>,
    source_json_path: Option<String>,
    secure_delete_source_json: bool,
) -> Result<AccountConfig, String> {
    let cid_clean = client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let csec_clean = client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let using_custom = match (cid_clean, csec_clean) {
        (Some(cid), Some(csec)) => {
            validate_oauth_pair(cid, csec)?;
            true
        }
        (None, None) => false,
        _ => {
            return Err("Debés ingresar tanto Client ID como Client Secret (o dejar ambos vacíos para iniciar sesión en 1 clic).".into());
        }
    };

    // No degradar a texto plano en silencio si la cuenta previa estaba cifrada con GNOME Keyring
    let was_keyring_backed = state
        .coordinator
        .config
        .read()
        .await
        .account
        .as_ref()
        .map(|a| a.keyring_backed)
        .unwrap_or(false);
    if was_keyring_backed && !state.coordinator.secrets.try_reload_from_keyring() {
        return Err(
            "GNOME Keyring está bloqueado o no disponible. Desbloqueá el llavero de sesión antes de reconectar para mantener tu rclone.conf cifrado."
                .into(),
        );
    }

    let cancel_rx = begin_oauth_cancel_channel(&state);
    let app_for_url = app.clone();
    let oauth_res = run_browser_oauth_flow(
        &state.coordinator.paths,
        &state.coordinator.secrets,
        cid_clean,
        csec_clean,
        cancel_rx,
        move |url| {
            let _ = app_for_url.emit("gnusync:oauth-auth-url", url);
        },
    )
    .await;
    clear_oauth_cancel_channel(&state);
    oauth_res.map_err(|e| e.to_string())?;

    focus_main_window(&app);
    state.coordinator.token_coord.invalidate_cache();

    // Eliminación segura por defecto del client_secret_*.json descargado en ~/Descargas
    if secure_delete_source_json {
        if let Some(src_path) = source_json_path.as_deref() {
            let _ = secure_delete_file(Path::new(src_path));
        }
    }

    let profile = get_drive_profile(
        &state.coordinator.paths,
        &state.coordinator.secrets,
        &state.coordinator.token_coord,
    )
    .await
    .ok();

    let new_email = profile.as_ref().and_then(|p| p.email.clone());
    let account = AccountConfig {
        remote_name: REMOTE_NAME.to_string(),
        email: new_email.clone(),
        display_name: profile.as_ref().and_then(|p| p.display_name.clone()),
        using_custom_oauth: using_custom,
        client_id_preview: cid_clean.map(mask_client_id),
        keyring_backed: state.coordinator.secrets.info().encrypted_config_enabled,
        connected_at: Utc::now().to_rfc3339(),
    };

    let account_switched = {
        let cfg = state.coordinator.config.read().await;
        let prev_email = cfg.account.as_ref().and_then(|a| a.email.clone());
        match (prev_email.as_deref(), new_email.as_deref()) {
            (Some(old), Some(new)) => !old.eq_ignore_ascii_case(new),
            (None, Some(_)) => !cfg.pairs.is_empty(),
            _ => false,
        }
    };
    if account_switched {
        state.coordinator.on_account_switched().await;
    }

    {
        let mut cfg = state.coordinator.config.write().await;
        if account_switched {
            // Proteger datos locales: limpiar workdirs bisync viejos y pausar pares heredados
            for p in cfg.pairs.iter_mut() {
                let _ = std::fs::remove_dir_all(state.coordinator.paths.bisync_workdir(&p.id));
                p.initialized = false;
                p.paused = true;
            }
        }
        cfg.account = Some(account.clone());
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    }

    state.coordinator.on_account_reconnected().await;
    Ok(account)
}

/// Reconecta en 1 clic la sesión expirada reutilizando automáticamente `client_id` y
/// `client_secret` ya almacenados en `rclone.conf` (o clave compartida si no tenía propios).
#[tauri::command]
async fn reconnect_existing_oauth(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AccountConfig, String> {
    let was_keyring_backed = state
        .coordinator
        .config
        .read()
        .await
        .account
        .as_ref()
        .map(|a| a.keyring_backed)
        .unwrap_or(false);
    if was_keyring_backed && !state.coordinator.secrets.try_reload_from_keyring() {
        return Err(
            "GNOME Keyring está bloqueado. Desbloqueá tu llavero de sesión y volvé a intentar."
                .into(),
        );
    }

    let stored = read_stored_oauth_client(&state.coordinator.paths, &state.coordinator.secrets)
        .await
        .map_err(|e| e.to_string())?;

    let (cid, csec) = match stored {
        Some((id, sec)) => (Some(id), Some(sec)),
        None => (None, None),
    };
    connect_google_drive(app, state, cid, csec, None, false).await
}

#[tauri::command]
async fn import_existing_rclone_remote(
    app: AppHandle,
    state: State<'_, AppState>,
    remote_name: String,
) -> Result<AccountConfig, String> {
    let was_keyring_backed = state
        .coordinator
        .config
        .read()
        .await
        .account
        .as_ref()
        .map(|a| a.keyring_backed)
        .unwrap_or(false);
    if was_keyring_backed && !state.coordinator.secrets.try_reload_from_keyring() {
        return Err(
            "GNOME Keyring está bloqueado o no disponible. Desbloqueá tu llavero de sesión antes de importar para mantener rclone.conf cifrado."
                .into(),
        );
    }

    let (cid, csec, token) = extract_existing_rclone_remote(&remote_name)?;
    let using_custom = cid.is_some() && csec.is_some();

    if token.is_some() {
        write_gdrive_remote(
            &state.coordinator.paths,
            &state.coordinator.secrets,
            cid.as_deref(),
            csec.as_deref(),
            token.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())?;
    } else {
        let cancel_rx = begin_oauth_cancel_channel(&state);
        let app_for_url = app.clone();
        let oauth_res = run_browser_oauth_flow(
            &state.coordinator.paths,
            &state.coordinator.secrets,
            cid.as_deref(),
            csec.as_deref(),
            cancel_rx,
            move |url| {
                let _ = app_for_url.emit("gnusync:oauth-auth-url", url);
            },
        )
        .await;
        clear_oauth_cancel_channel(&state);
        oauth_res.map_err(|e| e.to_string())?;
        focus_main_window(&app);
    }

    state.coordinator.token_coord.invalidate_cache();

    let profile = get_drive_profile(
        &state.coordinator.paths,
        &state.coordinator.secrets,
        &state.coordinator.token_coord,
    )
    .await
    .map_err(|e| format!("Credenciales importadas pero falló la verificación en Drive: {e}"))?;

    let new_email = profile.email.clone();
    let account = AccountConfig {
        remote_name: REMOTE_NAME.to_string(),
        email: new_email.clone(),
        display_name: profile.display_name,
        using_custom_oauth: using_custom,
        client_id_preview: cid.as_deref().map(mask_client_id),
        keyring_backed: state.coordinator.secrets.info().encrypted_config_enabled,
        connected_at: Utc::now().to_rfc3339(),
    };

    let account_switched = {
        let cfg = state.coordinator.config.read().await;
        let prev_email = cfg.account.as_ref().and_then(|a| a.email.clone());
        match (prev_email.as_deref(), new_email.as_deref()) {
            (Some(old), Some(new)) => !old.eq_ignore_ascii_case(new),
            (None, Some(_)) => !cfg.pairs.is_empty(),
            _ => false,
        }
    };
    if account_switched {
        state.coordinator.on_account_switched().await;
    }

    {
        let mut cfg = state.coordinator.config.write().await;
        if account_switched {
            for p in cfg.pairs.iter_mut() {
                let _ = std::fs::remove_dir_all(state.coordinator.paths.bisync_workdir(&p.id));
                p.initialized = false;
                p.paused = true;
            }
        }
        cfg.account = Some(account.clone());
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    }

    state.coordinator.on_account_reconnected().await;
    Ok(account)
}

#[tauri::command]
async fn disconnect_account(state: State<'_, AppState>) -> Result<(), String> {
    state.coordinator.on_account_disconnected().await;
    let _ = secure_delete_file(&state.coordinator.paths.rclone_conf_path());
    let mut cfg = state.coordinator.config.write().await;
    // Limpiar listados bisync de la cuenta desconectada para evitar borrados si se conecta otra cuenta
    for p in cfg.pairs.iter_mut() {
        let _ = std::fs::remove_dir_all(state.coordinator.paths.bisync_workdir(&p.id));
        p.initialized = false;
    }
    cfg.account = None;
    save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn browse_remote_dirs(
    state: State<'_, AppState>,
    parent_path: String,
) -> Result<Vec<RemoteDirEntry>, String> {
    list_remote_dirs(
        &state.coordinator.paths,
        &state.coordinator.secrets,
        &state.coordinator.token_coord,
        &parent_path,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_drive_folder(
    state: State<'_, AppState>,
    remote_path: String,
) -> Result<(), String> {
    create_remote_dir(
        &state.coordinator.paths,
        &state.coordinator.secrets,
        &remote_path,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn preview_new_pair(
    state: State<'_, AppState>,
    name: String,
    local_path: String,
    remote_path: String,
    mode: SyncMode,
    protect_deletes: bool,
    excludes: Vec<String>,
) -> Result<PreSyncSummary, String> {
    let pair = SyncPair::new(name, local_path, remote_path, mode, protect_deletes, excludes);
    state.coordinator.preview_pair_sync(&pair).await
}

fn remote_paths_overlap(a: &str, b: &str) -> bool {
    let ca = a.trim_matches('/');
    let cb = b.trim_matches('/');
    if ca.is_empty() || cb.is_empty() {
        return true;
    }
    ca == cb
        || ca.starts_with(&format!("{cb}/"))
        || cb.starts_with(&format!("{ca}/"))
}

fn validate_backup_config(
    backup: Option<PairBackupConfig>,
    this_pair_id: Option<&str>,
    this_remote_path: &str,
    existing_pairs: &[SyncPair],
) -> Result<Option<PairBackupConfig>, String> {
    let Some(raw_cfg) = backup else {
        return Ok(None);
    };
    let cfg = raw_cfg.sanitized();
    if !cfg.enabled {
        return Ok(Some(cfg));
    }

    if cfg.remote_path.is_empty() {
        return Err(
            "Para activar la copia de seguridad en Drive debés elegir o crear una carpeta de destino específica (no la raíz de Mi unidad)."
                .into(),
        );
    }

    if remote_paths_overlap(&cfg.remote_path, this_remote_path) {
        return Err(
            "La carpeta de copia de seguridad no puede solaparse con la propia carpeta sincronizada en Drive. Elegí una ubicación independiente (p. ej. Backups/...)."
                .into(),
        );
    }

    for other in existing_pairs {
        if this_pair_id.map(|id| id == other.id).unwrap_or(false) {
            continue;
        }
        if remote_paths_overlap(&cfg.remote_path, &other.remote_path) {
            return Err(format!(
                "La carpeta de copia de seguridad se solapa con la carpeta sincronizada '{}' (Drive:/{}). Elegí otra ubicación en Drive.",
                other.name,
                if other.remote_path.is_empty() {
                    "(Raíz)"
                } else {
                    &other.remote_path
                }
            ));
        }
        if let Some(ref other_b) = other.backup {
            if other_b.enabled && remote_paths_overlap(&cfg.remote_path, &other_b.remote_path) {
                return Err(format!(
                    "La carpeta de copia de seguridad se solapa con el respaldo de '{}' (Drive:/{}). Elegí una subcarpeta propia para evitar mezclar copias.",
                    other.name, other_b.remote_path
                ));
            }
        }
    }

    Ok(Some(cfg))
}

#[tauri::command]
async fn add_sync_pair(
    state: State<'_, AppState>,
    name: String,
    local_path: String,
    remote_path: String,
    mode: SyncMode,
    protect_deletes: bool,
    excludes: Vec<String>,
    backup: Option<PairBackupConfig>,
) -> Result<SyncPair, String> {
    let local_p = Path::new(&local_path);
    if !local_p.is_dir() {
        return Err("La carpeta local seleccionada no existe.".into());
    }
    let norm_local = normalize_path_for_compare(local_p);
    let norm_str = norm_local.to_string_lossy();
    if matches!(
        norm_str.as_ref(),
        "/" | "/proc" | "/sys" | "/dev" | "/run" | "/boot" | "/etc" | "/usr"
    ) {
        return Err(format!(
            "Por seguridad no se permite sincronizar el directorio del sistema '{}'.",
            norm_str
        ));
    }

    let mut pair = SyncPair::new(
        name,
        norm_str.to_string(),
        remote_path,
        mode,
        protect_deletes,
        excludes,
    );
    {
        let mut cfg = state.coordinator.config.write().await;
        if let Some(existing) = cfg
            .pairs
            .iter()
            .find(|p| paths_overlap(Path::new(&p.local_path), Path::new(&pair.local_path)))
        {
            return Err(format!(
                "Esa carpeta local se solapa con '{}' ({}). Elegí una carpeta independiente.",
                existing.name, existing.local_path
            ));
        }
        if let Some(existing) = cfg
            .pairs
            .iter()
            .find(|p| remote_paths_overlap(&p.remote_path, &pair.remote_path))
        {
            return Err(format!(
                "El destino en Drive se solapa con '{}' (Drive:/{}). Elegí otra carpeta remota.",
                existing.name,
                if existing.remote_path.is_empty() {
                    "(Raíz)"
                } else {
                    &existing.remote_path
                }
            ));
        }
        if let Some(existing) = cfg.pairs.iter().find(|p| {
            p.backup
                .as_ref()
                .map(|b| b.enabled && remote_paths_overlap(&b.remote_path, &pair.remote_path))
                .unwrap_or(false)
        }) {
            let b_path = existing
                .backup
                .as_ref()
                .map(|b| b.remote_path.as_str())
                .unwrap_or("");
            return Err(format!(
                "El destino en Drive se solapa con la copia de seguridad de '{}' (Drive:/{}). Elegí otra carpeta remota.",
                existing.name, b_path
            ));
        }
        pair.backup = validate_backup_config(backup, None, &pair.remote_path, &cfg.pairs)?;
        cfg.pairs.push(pair.clone());
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    }

    state.coordinator.refresh_watchers().await;
    state.coordinator.trigger_pair_sync(pair.id.clone(), false).await;
    Ok(pair)
}

#[tauri::command]
async fn update_sync_pair(
    state: State<'_, AppState>,
    pair_id: String,
    name: Option<String>,
    mode: SyncMode,
    protect_deletes: bool,
    excludes: Vec<String>,
    backup: Option<PairBackupConfig>,
) -> Result<SyncPair, String> {
    let (updated, changed_filters) = {
        let mut cfg = state.coordinator.config.write().await;
        let idx = cfg
            .pairs
            .iter()
            .position(|p| p.id == pair_id)
            .ok_or_else(|| "Carpeta no encontrada".to_string())?;

        let pair_remote = cfg.pairs[idx].remote_path.clone();
        let prev_backup = cfg.pairs[idx].backup.clone();
        let mut validated_backup =
            validate_backup_config(backup, Some(&pair_id), &pair_remote, &cfg.pairs)?;

        // Preservar metadatos de la última copia si el destino no cambió
        if let (Some(ref mut next_b), Some(ref prev_b)) = (&mut validated_backup, &prev_backup) {
            if next_b.remote_path == prev_b.remote_path {
                if next_b.last_backup_at.is_none() {
                    next_b.last_backup_at = prev_b.last_backup_at.clone();
                }
                if next_b.last_backup_status.is_none() {
                    next_b.last_backup_status = prev_b.last_backup_status.clone();
                }
            }
        }

        let pair = &mut cfg.pairs[idx];
        if let Some(new_name) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            pair.name = new_name.to_string();
        }
        let changed =
            pair.excludes != excludes || pair.mode != mode || pair.protect_deletes != protect_deletes;
        // Si cambia el modo o se desactiva `protect_deletes` en Bidireccional,
        // forzamos resync limpio en la próxima pasada (copy --update no actualiza listados bisync).
        if pair.mode != mode
            || (mode == SyncMode::Bidirectional && pair.protect_deletes && !protect_deletes)
        {
            pair.initialized = false;
        }
        pair.mode = mode;
        pair.protect_deletes = protect_deletes;
        pair.excludes = excludes;
        pair.backup = validated_backup;
        let clone = pair.clone();
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
        (clone, changed)
    };

    if changed_filters {
        state.coordinator.refresh_watchers().await;
        state
            .coordinator
            .restart_running_for_filter_change(Some(&pair_id))
            .await;
    }
    Ok(updated)
}

#[tauri::command]
async fn run_pair_backup_now(state: State<'_, AppState>, pair_id: String) -> Result<(), String> {
    state.coordinator.trigger_pair_backup(pair_id, true).await
}

#[tauri::command]
async fn remove_sync_pair(state: State<'_, AppState>, pair_id: String) -> Result<(), String> {
    {
        let mut cfg = state.coordinator.config.write().await;
        cfg.pairs.retain(|p| p.id != pair_id);
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    }
    // Cancela y espera al proceso rclone, limpia pair_states/colas, borra .filters y workdir
    // (JAMÁS borra archivos locales ni de Google Drive)
    state.coordinator.remove_pair_runtime(&pair_id).await;
    Ok(())
}

#[tauri::command]
async fn sync_pair_now(
    state: State<'_, AppState>,
    pair_id: String,
    force_resync: bool,
) -> Result<(), String> {
    state.coordinator.trigger_pair_sync(pair_id, force_resync).await;
    Ok(())
}

#[tauri::command]
async fn sync_all_now(state: State<'_, AppState>) -> Result<(), String> {
    state.coordinator.trigger_all_enabled().await;
    Ok(())
}

#[tauri::command]
async fn toggle_pair_pause(
    state: State<'_, AppState>,
    pair_id: String,
    paused: bool,
) -> Result<(), String> {
    state.coordinator.set_pair_paused(&pair_id, paused).await
}

#[tauri::command]
async fn pause_all_sync(
    state: State<'_, AppState>,
    duration: PauseDurationOption,
) -> Result<(), String> {
    state.coordinator.pause_global(duration).await;
    Ok(())
}

#[tauri::command]
async fn resume_all_sync(state: State<'_, AppState>) -> Result<(), String> {
    state.coordinator.resume_global().await;
    Ok(())
}

#[tauri::command]
async fn override_context_pause_now(state: State<'_, AppState>) -> Result<(), String> {
    state.coordinator.override_context_pause().await;
    Ok(())
}

#[tauri::command]
async fn approve_safety_block(state: State<'_, AppState>, pair_id: String) -> Result<(), String> {
    state.coordinator.approve_safety_deletes(&pair_id).await
}

#[tauri::command]
async fn recheck_safety_block(
    state: State<'_, AppState>,
    pair_id: String,
    accept_mount_change: bool,
) -> Result<(), String> {
    state
        .coordinator
        .recheck_safety_block(&pair_id, accept_mount_change)
        .await
}

#[tauri::command]
async fn safe_merge_safety_block(state: State<'_, AppState>, pair_id: String) -> Result<(), String> {
    state.coordinator.run_safe_merge_for_pair(&pair_id).await
}

#[tauri::command]
async fn cancel_safety_block(state: State<'_, AppState>, pair_id: String) -> Result<(), String> {
    state
        .coordinator
        .cancel_safety_approval_and_pause(&pair_id)
        .await
}

#[tauri::command]
async fn inspect_why_not_synced(
    state: State<'_, AppState>,
    pair_id: String,
    file_path: String,
) -> Result<FileSyncExplanation, String> {
    let cfg = state.coordinator.config.read().await;
    let pair = cfg
        .pairs
        .iter()
        .find(|p| p.id == pair_id)
        .ok_or_else(|| "Carpeta no encontrada".to_string())?;
    let engine = FilterEngine::compile_for_pair(
        &state.coordinator.paths,
        pair,
        &cfg.settings.global_excludes,
    );
    Ok(engine.explain_file(pair, Path::new(&file_path)))
}

#[tauri::command]
async fn list_excluded_items(
    state: State<'_, AppState>,
    pair_id: String,
) -> Result<Vec<ExcludedItemInfo>, String> {
    let (local_path, engine) = {
        let cfg = state.coordinator.config.read().await;
        let pair = cfg
            .pairs
            .iter()
            .find(|p| p.id == pair_id)
            .ok_or_else(|| "Carpeta no encontrada".to_string())?;
        let engine = FilterEngine::compile_for_pair(
            &state.coordinator.paths,
            pair,
            &cfg.settings.global_excludes,
        );
        (std::path::PathBuf::from(&pair.local_path), engine)
    };

    tokio::task::spawn_blocking(move || list_excluded_items_in_folder(&local_path, &engine, 500))
        .await
        .map_err(|e| format!("Error listando elementos excluidos: {e}"))?
        .map_err(|r| r.human_message())
}

#[tauri::command]
async fn list_activity(
    state: State<'_, AppState>,
    limit: usize,
    action_filter: Option<String>,
    query: Option<String>,
) -> Result<Vec<ActivityEntry>, String> {
    state
        .coordinator
        .db
        .list_activity(limit, action_filter.as_deref(), query.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_conflicts(state: State<'_, AppState>) -> Result<Vec<ConflictRecord>, String> {
    state
        .coordinator
        .db
        .list_unresolved_conflicts()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn preview_conflict(
    state: State<'_, AppState>,
    conflict_id: String,
) -> Result<ConflictPreview, String> {
    let db = state.coordinator.db.clone();
    tokio::task::spawn_blocking(move || {
        let rec = db
            .get_conflict(&conflict_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Conflicto no encontrado".to_string())?;
        Ok(build_conflict_preview(rec))
    })
    .await
    .map_err(|e| format!("Error generando vista previa del conflicto: {e}"))?
}

#[tauri::command]
async fn resolve_conflict(
    state: State<'_, AppState>,
    conflict_id: String,
    choice: ConflictResolutionChoice,
) -> Result<(), String> {
    let db_get = state.coordinator.db.clone();
    let rec = tokio::task::spawn_blocking(move || {
        db_get
            .get_conflict(&conflict_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Conflicto no encontrado".to_string())
    })
    .await
    .map_err(|e| format!("Error cargando conflicto: {e}"))??;

    let pair = {
        let cfg = state.coordinator.config.read().await;
        cfg.pairs
            .iter()
            .find(|p| p.id == rec.pair_id)
            .cloned()
            .ok_or_else(|| "Carpeta vinculada no encontrada".to_string())?
    };

    let paths = state.coordinator.paths.clone();
    let db = state.coordinator.db.clone();
    let pair_for_io = pair.clone();
    tokio::task::spawn_blocking(move || {
        resolve_conflict_on_disk(&paths, &db, &pair_for_io, &rec, choice)
    })
    .await
    .map_err(|e| format!("Error resolviendo conflicto: {e}"))??;

    state.coordinator.emit_snapshot().await;
    state.coordinator.trigger_pair_sync(pair.id, false).await;
    Ok(())
}

#[tauri::command]
async fn list_trash(state: State<'_, AppState>) -> Result<Vec<TrashItem>, String> {
    let db = state.coordinator.db.clone();
    tokio::task::spawn_blocking(move || db.list_trash_items(200).map_err(|e| e.to_string()))
        .await
        .map_err(|e| format!("Error listando papelera: {e}"))?
}

#[tauri::command]
async fn restore_from_trash(
    state: State<'_, AppState>,
    trash_id: String,
) -> Result<String, String> {
    let db = state.coordinator.db.clone();
    tokio::task::spawn_blocking(move || {
        let item = db
            .get_trash_item(&trash_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Elemento no encontrado en Papelera de Recuperación".to_string())?;
        let restored = restore_trash_item(&db, &item)?;
        Ok(restored.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("Error restaurando archivo de la papelera: {e}"))?
}

#[tauri::command]
async fn set_ui_scale(state: State<'_, AppState>, scale: u16) -> Result<u16, String> {
    let clamped = clamp_ui_scale(scale);
    let mut cfg = state.coordinator.config.write().await;
    cfg.settings.ui_scale = clamped;
    save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    Ok(clamped)
}

#[tauri::command]
async fn set_theme(
    state: State<'_, AppState>,
    theme: crate::config::ThemeMode,
) -> Result<crate::config::ThemeMode, String> {
    let mut cfg = state.coordinator.config.write().await;
    cfg.settings.theme = theme.clone();
    save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    Ok(theme)
}

#[tauri::command]
async fn set_language(
    state: State<'_, AppState>,
    language: crate::config::AppLanguage,
) -> Result<crate::config::AppLanguage, String> {
    {
        let mut cfg = state.coordinator.config.write().await;
        cfg.settings.language = language;
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    }
    state.coordinator.emit_snapshot().await;
    Ok(language)
}

#[tauri::command]
async fn set_autostart(state: State<'_, AppState>, enabled: bool) -> Result<bool, String> {
    sync_autostart_entry(enabled).map_err(|e| e.to_string())?;
    let mut cfg = state.coordinator.config.write().await;
    cfg.settings.autostart = enabled;
    save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
    Ok(enabled)
}

fn validate_single_bw_token(token: &str) -> bool {
    let t = token.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("off") || t == "0" {
        return true;
    }
    // Acepta sufijos válidos de rclone: B, K, Ki, KB, M, Mi, MB, G, Gi, GB, T, Ti, TB
    let lower = t.to_lowercase();
    let suffix_len = if lower.ends_with("ki")
        || lower.ends_with("kb")
        || lower.ends_with("mi")
        || lower.ends_with("mb")
        || lower.ends_with("gi")
        || lower.ends_with("gb")
        || lower.ends_with("ti")
        || lower.ends_with("tb")
    {
        2
    } else if lower.ends_with('b')
        || lower.ends_with('k')
        || lower.ends_with('m')
        || lower.ends_with('g')
        || lower.ends_with('t')
    {
        1
    } else {
        0
    };
    let num_part = &lower[..lower.len().saturating_sub(suffix_len)];
    !num_part.is_empty()
        && num_part
            .parse::<f64>()
            .map(|v| v.is_finite() && v >= 0.0)
            .unwrap_or(false)
}

fn validate_bandwidth_limit(bw: &str) -> Result<(), String> {
    let trimmed = bw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") || trimmed == "0" {
        return Ok(());
    }
    // Permite formato simple (`10M`, `500Ki`) o asimétrico subida:bajada (`5M:10M`)
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() > 2 || !parts.iter().all(|p| validate_single_bw_token(p)) {
        return Err(format!(
            "Límite de ancho de banda inválido: '{trimmed}'. Usá un formato como 10M, 500K, 5M:10M o dejalo vacío."
        ));
    }
    Ok(())
}

#[tauri::command]
async fn save_settings(
    state: State<'_, AppState>,
    mut settings: GlobalSettings,
) -> Result<GlobalSettings, String> {
    settings.ui_scale = clamp_ui_scale(settings.ui_scale);
    settings.transfers = settings.transfers.clamp(1, 16);
    settings.checkers = settings.checkers.clamp(1, 32);
    settings.remote_poll_secs = settings.remote_poll_secs.clamp(10, 300);
    settings.fallback_sync_mins = settings.fallback_sync_mins.clamp(1, 120);
    settings.max_delete_count = settings.max_delete_count.clamp(1, 5000);
    settings.max_delete_percent = settings.max_delete_percent.clamp(1, 100);
    settings.trash_retention_days = settings.trash_retention_days.clamp(1, 365);
    settings.low_battery_threshold = settings.low_battery_threshold.clamp(5, 90);
    if let Some(ref bw) = settings.bandwidth_limit {
        validate_bandwidth_limit(bw)?;
    }

    sync_autostart_entry(settings.autostart).map_err(|e| e.to_string())?;
    let (excludes_changed, restart_needed, context_or_poll_changed, poll_changed, language_changed) = {
        let mut cfg = state.coordinator.config.write().await;
        let excl = cfg.settings.global_excludes != settings.global_excludes;
        let restart = excl
            || cfg.settings.transfers != settings.transfers
            || cfg.settings.drive_chunk_size != settings.drive_chunk_size
            || cfg.settings.bandwidth_limit != settings.bandwidth_limit;
        let poll = cfg.settings.remote_poll_secs != settings.remote_poll_secs;
        let lang_chg = cfg.settings.language != settings.language;
        let ctx_chg = poll
            || cfg.settings.pause_on_metered != settings.pause_on_metered
            || cfg.settings.pause_on_low_battery != settings.pause_on_low_battery
            || cfg.settings.low_battery_threshold != settings.low_battery_threshold;
        cfg.settings = settings.clone();
        save_config_atomic(&state.coordinator.paths, &cfg).map_err(|e| e.to_string())?;
        (excl, restart, ctx_chg, poll, lang_chg)
    };
    if excludes_changed {
        state.coordinator.refresh_watchers().await;
    }
    if restart_needed {
        state
            .coordinator
            .restart_running_for_filter_change(None)
            .await;
    }
    if context_or_poll_changed {
        state.coordinator.on_settings_updated(poll_changed).await;
    } else if language_changed {
        state.coordinator.emit_snapshot().await;
    }
    Ok(settings)
}

#[tauri::command]
async fn get_appimage_integration_status(
    state: State<'_, AppState>,
) -> Result<AppImageIntegrationStatus, String> {
    let autostart = state.coordinator.config.read().await.settings.autostart;
    Ok(get_integration_status(autostart))
}

#[tauri::command]
async fn install_appimage_with_setup(
    state: State<'_, AppState>,
) -> Result<AppImageIntegrationStatus, String> {
    let autostart = state.coordinator.config.read().await.settings.autostart;
    install_via_appimage_setup(autostart)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn preview_uninstall_app_data(
    state: State<'_, AppState>,
) -> Result<Vec<UninstallDataPathInfo>, String> {
    let paths = state.coordinator.paths.clone();
    tokio::task::spawn_blocking(move || list_gnusync_data_paths(&paths))
        .await
        .map_err(|e| format!("Error listando datos de GNUSync: {e}"))
}

#[tauri::command]
async fn uninstall_appimage_with_setup(
    state: State<'_, AppState>,
    remove_app_data: bool,
) -> Result<AppImageIntegrationStatus, String> {
    if remove_app_data {
        state.coordinator.on_account_disconnected().await;
    }
    let res = uninstall_via_appimage_setup(&state.coordinator.paths, remove_app_data).await;
    let status = match res {
        Ok(s) => s,
        Err(e) => {
            if remove_app_data {
                state.coordinator.refresh_watchers().await;
            }
            return Err(e.to_string());
        }
    };
    if remove_app_data {
        state.coordinator.secrets.delete_keyring_passphrase();
        state.coordinator.token_coord.invalidate_cache();
        // Limpiar estado en memoria sin volver a escribir config.json en disco
        let mut cfg = state.coordinator.config.write().await;
        *cfg = AppConfig::default();
    }
    Ok(status)
}

#[tauri::command]
async fn check_for_updates(state: State<'_, AppState>) -> Result<UpdateInfo, String> {
    let autostart = state.coordinator.config.read().await.settings.autostart;
    let info = run_check_for_updates(autostart)
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(mut guard) = state.last_update_info.lock() {
        *guard = Some((std::time::Instant::now(), info.clone()));
    }
    Ok(info)
}

#[tauri::command]
async fn download_and_apply_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let autostart = state.coordinator.config.read().await.settings.autostart;
    let cached_info = state
        .last_update_info
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref()
                .filter(|(ts, _)| ts.elapsed() < std::time::Duration::from_secs(900))
                .map(|(_, info)| info.clone())
        });
    let app_for_progress = app.clone();

    let launch_target = download_and_install_update(
        &state.coordinator.paths,
        autostart,
        cached_info,
        move |progress| {
            let _ = app_for_progress.emit("gnusync:update-progress", &progress);
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    if !launch_target.is_file() {
        return Err(format!(
            "No se encontró el ejecutable actualizado en {}",
            launch_target.display()
        ));
    }

    // Detener limpiamente rclone y watchers antes de relanzar la nueva versión
    state.coordinator.shutdown().await;

    // Liberar flock exclusivo para que la nueva instancia arranque sin colisión
    if let Ok(mut guard) = state.instance_lock.lock() {
        *guard = None;
    }

    spawn_restarted_appimage(&launch_target).map_err(|e| e.to_string())?;

    // Dar un instante a la UI para pintar el estado "Reiniciando…" y salir limpiamente
    let app_exit = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        app_exit.exit(0);
    });

    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "gnusync=info".into()),
        )
        .init();

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let paths = AppPaths::resolve()
                .expect("No se pudieron inicializar directorios XDG de GNUSync");

            // Adquirir flock exclusivo DESPUÉS de `tauri-plugin-single-instance` y ANTES de
            // abrir SQLite, GNOME Keyring o tocar `.desktop` (segunda apertura sale en <20ms).
            let instance_lock = match InstanceLock::acquire(&paths) {
                Ok(lock) => lock,
                Err(e) => {
                    warn!("Bloqueo flock activo, cerrando instancia duplicada: {e}");
                    std::process::exit(0);
                }
            };

            // Garantizar ícono y entrada .desktop ANTES de crear/mapear la ventana en Wayland
            ensure_runtime_desktop_icon();
            let (cfg, config_recovery_warning) = load_config_with_recovery(&paths);
            if let Some(ref w) = config_recovery_warning {
                warn!("{w}");
            }
            repair_autostart_if_needed(cfg.settings.autostart);

            let db = Arc::new(
                HistoryDb::open(&paths.history_db_path()).expect("Error abriendo SQLite"),
            );
            if let Some(ref w) = config_recovery_warning {
                let _ = db.record_activity(
                    "system",
                    "Sistema",
                    "error",
                    "config.json",
                    0,
                    "error",
                    Some(w),
                );
            }
            let secrets = Arc::new(SecretManager::initialize());
            let token_coord = Arc::new(OAuthTokenCoordinator::new());

            // Al iniciar sesión con autostart (--minimized), GNOME/Plasma puede tardar unos segundos
            // en registrar StatusNotifierWatcher en D-Bus.
            let initial_tray_supported = tauri::async_runtime::block_on(async {
                if has_status_notifier_watcher().await {
                    return true;
                }
                if start_minimized {
                    for _ in 0..12 {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        if has_status_notifier_watcher().await {
                            return true;
                        }
                    }
                }
                false
            });
            let tray_supported = Arc::new(AtomicBool::new(initial_tray_supported));
            let snapshot_dirty = Arc::new(AtomicBool::new(false));
            info!(
                "Soporte D-Bus StatusNotifierWatcher (System Tray): {initial_tray_supported} (start_minimized={start_minimized})"
            );

            let (coordinator, watch_rx) = SyncCoordinator::new(
                paths,
                cfg,
                db,
                secrets,
                token_coord,
                initial_tray_supported,
            );

            app.manage(AppState {
                coordinator: coordinator.clone(),
                instance_lock: Mutex::new(Some(instance_lock)),
                downloads_watcher: Mutex::new(None),
                oauth_cancel: Mutex::new(None),
                tray_supported: tray_supported.clone(),
                snapshot_dirty: snapshot_dirty.clone(),
                last_update_info: Mutex::new(None),
            });

            let (dbus_tx, dbus_rx) = mpsc::unbounded_channel();
            let handle = app.handle().clone();
            let sink: Arc<dyn UiEventSink> = Arc::new(TauriUiSink {
                app: handle.clone(),
                snapshot_dirty,
            });

            // En GTK3 sobre Wayland, `xdg_toplevel.set_app_id` usa `g_get_prgname()` (que `gtk::init()`
            // deja como "gnusync" en lugar de "org.gnusync.app"). Fijarlo aquí —ANTES de crear y mostrar
            // la ventana principal (`"create": false` en tauri.conf.json)— garantiza que Ubuntu Dash,
            // GNOME Shell y Alt+Tab asocien la ventana con `org.gnusync.app.desktop` / `StartupWMClass`.
            #[cfg(target_os = "linux")]
            unsafe {
                extern "C" {
                    fn g_set_prgname(prgname: *const std::ffi::c_char);
                    fn g_set_application_name(application_name: *const std::ffi::c_char);
                    fn gdk_set_program_class(program_class: *const std::ffi::c_char);
                    fn gtk_window_set_default_icon_name(name: *const std::ffi::c_char);
                }
                let app_id = std::ffi::CStr::from_bytes_with_nul_unchecked(b"org.gnusync.app\0");
                let app_name = std::ffi::CStr::from_bytes_with_nul_unchecked(b"GNUSync\0");
                g_set_prgname(app_id.as_ptr());
                g_set_application_name(app_name.as_ptr());
                gdk_set_program_class(app_id.as_ptr());
                gtk_window_set_default_icon_name(app_id.as_ptr());
            }

            // Crear la ventana principal AHORA (con prgname/WM_CLASS e ícono GTK ya configurados)
            if app.get_webview_window("main").is_none() {
                if let Some(win_cfg) = app.config().app.windows.first() {
                    let _ = tauri::WebviewWindowBuilder::from_config(app.handle(), win_cfg)
                        .and_then(|b| b.build());
                }
            }

            // Fijar ícono de ventana (_NET_WM_ICON en X11 y fallback GTK) antes de mostrarla
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(win_icon) =
                    tauri::image::Image::from_bytes(include_bytes!("../icons/128x128@2x.png"))
                {
                    let _ = win.set_icon(win_icon);
                }
            }

            let tray_registered = match tray::setup_tray(&handle, coordinator.clone()) {
                Ok(()) => true,
                Err(e) => {
                    warn!("No se pudo registrar el ícono del System Tray al arranque: {e}");
                    false
                }
            };

            let should_stay_hidden = start_minimized && initial_tray_supported && tray_registered;
            if let Some(win) = app.get_webview_window("main") {
                if should_stay_hidden {
                    let _ = win.hide();
                } else {
                    let _ = win.show();
                }
            }

            // Si el panel/tray tardó más en iniciar durante el login, reintentar registro hasta 30s
            if !initial_tray_supported || !tray_registered {
                let handle_retry = handle.clone();
                let coord_retry = coordinator.clone();
                let tray_flag_retry = tray_supported.clone();
                tauri::async_runtime::spawn(async move {
                    for _ in 0..10 {
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        if has_status_notifier_watcher().await {
                            let ok = if handle_retry.tray_by_id(tray::TRAY_ID).is_none() {
                                tray::setup_tray(&handle_retry, coord_retry.clone()).is_ok()
                            } else {
                                true
                            };
                            if ok {
                                tray_flag_retry.store(true, Ordering::Relaxed);
                                coord_retry.set_tray_supported(true).await;
                                if start_minimized {
                                    if let Some(win) = handle_retry.get_webview_window("main") {
                                        // No ocultar la ventana si el usuario ya está interactuando con ella
                                        if !win.is_focused().unwrap_or(false) {
                                            let _ = win.hide();
                                        }
                                    }
                                }
                                info!("System Tray detectado y registrado tras inicio de sesión.");
                                break;
                            }
                        }
                    }
                });
            }

            let coord_bg = coordinator.clone();
            tauri::async_runtime::spawn(async move {
                coord_bg.set_ui_sink(sink).await;
                spawn_system_monitor(dbus_tx);
                coord_bg.refresh_watchers().await;
                coord_bg.spawn_background_loops(watch_rx, dbus_rx);
            });

            Ok(())
        })
        .on_window_event(move |window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                let state = window.state::<AppState>();
                if state.tray_supported.load(Ordering::Relaxed) {
                    // Ocultar en bandeja del sistema sin detener sincronización
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    // GNOME sin extensión AppIndicator: minimizar en taskbar para evitar "daemon fantasma"
                    api.prevent_close();
                    let _ = window.minimize();
                    let _ = window.emit(
                        "gnusync:tray-unavailable",
                        "No se detectó bandeja del sistema (AppIndicator). La ventana se minimizó en la barra de tareas para mantener la sincronización activa.",
                    );
                }
            }
            WindowEvent::Focused(true) => {
                // Si se acumularon cambios de estado mientras la ventana estaba oculta en el tray,
                // enviar 1 único snapshot fresco al volver a enfocarla.
                let state = window.state::<AppState>();
                if state.snapshot_dirty.swap(false, Ordering::Relaxed) {
                    let coord = state.coordinator.clone();
                    tauri::async_runtime::spawn(async move {
                        coord.emit_snapshot().await;
                    });
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            get_drive_account_profile,
            parse_oauth_json_file,
            start_downloads_oauth_watcher,
            stop_downloads_oauth_watcher,
            get_gcloud_status,
            setup_gcloud_project,
            cancel_oauth_login,
            connect_google_drive,
            reconnect_existing_oauth,
            import_existing_rclone_remote,
            disconnect_account,
            browse_remote_dirs,
            create_drive_folder,
            preview_new_pair,
            add_sync_pair,
            update_sync_pair,
            run_pair_backup_now,
            remove_sync_pair,
            sync_pair_now,
            sync_all_now,
            toggle_pair_pause,
            pause_all_sync,
            resume_all_sync,
            override_context_pause_now,
            approve_safety_block,
            recheck_safety_block,
            safe_merge_safety_block,
            cancel_safety_block,
            inspect_why_not_synced,
            list_excluded_items,
            list_activity,
            list_conflicts,
            preview_conflict,
            resolve_conflict,
            list_trash,
            restore_from_trash,
            set_ui_scale,
            set_theme,
            set_language,
            set_autostart,
            save_settings,
            get_appimage_integration_status,
            install_appimage_with_setup,
            preview_uninstall_app_data,
            uninstall_appimage_with_setup,
            check_for_updates,
            download_and_apply_update,
        ])
        .run(tauri::generate_context!())
        .expect("Error ejecutando GNUSync");
}

#[cfg(test)]
mod backup_validation_tests {
    use super::*;
    use crate::config::{BackupRetentionUnit, BackupScheduleKind};

    fn mk_backup(enabled: bool, path: &str) -> PairBackupConfig {
        PairBackupConfig {
            enabled,
            remote_path: path.into(),
            schedule_kind: BackupScheduleKind::Weekly,
            interval_value: 1,
            retention_value: Some(3),
            retention_unit: BackupRetentionUnit::Months,
            max_drive_quota_percent: Some(15),
            last_backup_at: None,
            last_backup_status: None,
        }
    }

    #[test]
    fn validate_backup_rejects_empty_and_overlapping_destinations() {
        let mut p1 = SyncPair::new(
            "Docs".into(),
            "/tmp/docs".into(),
            "Docs".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        p1.backup = Some(mk_backup(true, "Backups/Docs"));
        let existing = vec![p1.clone()];

        // Raíz vacía rechazada si está activo
        assert!(validate_backup_config(Some(mk_backup(true, "")), None, "Fotos", &existing).is_err());
        // Solapamiento con su propia carpeta sincronizada rechazado
        assert!(
            validate_backup_config(Some(mk_backup(true, "Fotos/Copias")), None, "Fotos", &existing)
                .is_err()
        );
        // Solapamiento con carpeta sincronizada de otro par rechazado
        assert!(
            validate_backup_config(Some(mk_backup(true, "Docs/Sub")), None, "Fotos", &existing)
                .is_err()
        );
        // Solapamiento con carpeta backup de otro par rechazado
        assert!(validate_backup_config(
            Some(mk_backup(true, "Backups/Docs")),
            None,
            "Fotos",
            &existing
        )
        .is_err());
        // Destino independiente aceptado y sanitizado
        let ok = validate_backup_config(
            Some(mk_backup(true, "/Backups/Fotos/")),
            None,
            "Fotos",
            &existing,
        )
        .unwrap()
        .unwrap();
        assert_eq!(ok.remote_path, "Backups/Fotos");
        // Editar el propio par sin colisionar consigo mismo aceptado
        assert!(validate_backup_config(
            Some(mk_backup(true, "Backups/Docs")),
            Some(&p1.id),
            "Docs",
            &existing
        )
        .is_ok());
        // Desactivado siempre permitido
        assert!(validate_backup_config(Some(mk_backup(false, "")), None, "Fotos", &existing).is_ok());
    }
}
