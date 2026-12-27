pub mod backup;
pub mod drive_poller;
pub mod engine;
pub mod safety;
pub mod watcher;

use crate::config::{save_config_atomic, AppConfig, AppLanguage, AppPaths, GlobalSettings, SyncMode, SyncPair};
use crate::db::{ActivityEntry, HistoryDb};
use crate::error::{classify_rclone_error, ErrorCode, StructuredError};
use crate::rclone::auth::OAuthTokenCoordinator;
use crate::rclone::parser::{FileOpKind, RcloneLogEvent, SyncStats};
use crate::rclone::remote::{count_remote_google_docs, count_remote_regular_files};
use crate::rclone::RcloneError;
use crate::sync::backup::{is_backup_due, run_pair_backup};
use crate::sync::drive_poller::{DriveChangesPoller, PollError};
use crate::sync::engine::{format_remote_target, is_local_mock_remote, run_pair_sync, EngineRunOptions};
use crate::sync::safety::{
    check_sanity_circuit_breaker, cleanup_empty_backup_dir, evaluate_dry_run_safety,
    evaluate_dry_run_safety_after_rclone_abort, index_backup_dir_items, inspect_local_folder,
    inspect_local_folder_and_conflicts, purge_expired_trash_and_logs, quick_check_local_folder,
    verify_toctou_subset, FilterEngine, PendingSafetyApproval, PreSyncSummary, SanityBlockReason,
};
use crate::sync::watcher::{EchoSuppressionCache, FolderWatcherManager, WatcherSignal};
use crate::system::dbus::{SystemContextEvent, SystemContextState};
use crate::system::secrets::SecretManager;
use chrono::{DateTime, Duration as ChronoDuration, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{mpsc, watch, Mutex, Notify, RwLock, Semaphore};
use tracing::{error, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PairRuntimeStatus {
    Idle,
    Queued,
    Syncing,
    Paused,
    PausedTimed,
    PausedContext,
    AwaitingApproval,
    NeedsResync,
    Error,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairRuntimeState {
    pub pair_id: String,
    pub status: PairRuntimeStatus,
    pub status_message: Option<String>,
    #[serde(default)]
    pub last_error: Option<StructuredError>,
    pub pending_approval: Option<PendingSafetyApproval>,
    pub watched_dirs: usize,
    pub watcher_warning: Option<String>,
    #[serde(default)]
    pub backup_running: bool,
}

#[derive(Debug, Clone, Copy)]
struct ContextPolicy {
    pause_on_metered: bool,
    pause_on_low_battery: bool,
    low_battery_threshold: u8,
    language: AppLanguage,
}

impl From<&GlobalSettings> for ContextPolicy {
    fn from(s: &GlobalSettings) -> Self {
        Self {
            pause_on_metered: s.pause_on_metered,
            pause_on_low_battery: s.pause_on_low_battery,
            low_battery_threshold: s.low_battery_threshold,
            language: s.language,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairSyncMeta {
    pub last_sync_at: Option<String>,
    pub skipped_gdocs_count: u64,
    pub skipped_excluded_count: u64,
    #[serde(default)]
    pub last_backup_at: Option<String>,
    #[serde(default)]
    pub last_backup_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalSyncSnapshot {
    #[serde(default)]
    pub language: AppLanguage,
    pub global_paused: bool,
    pub paused_until: Option<String>,
    pub context_paused_reason: Option<String>,
    pub context_override_active: bool,
    pub context: SystemContextState,
    pub auth_expired: bool,
    pub pair_states: HashMap<String, PairRuntimeState>,
    #[serde(default)]
    pub pair_meta: HashMap<String, PairSyncMeta>,
    pub unresolved_conflicts: usize,
    pub recent_activity: Vec<ActivityEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseDurationOption {
    Minutes30,
    Hour1,
    UntilTomorrow,
    Indefinite,
}

pub trait UiEventSink: Send + Sync + 'static {
    fn emit_snapshot(&self, snapshot: &GlobalSyncSnapshot);
    fn emit_stats(&self, pair_id: &str, stats: &SyncStats);
    fn emit_notification(&self, title: &str, body: &str);
}

pub struct NoopUiSink;
impl UiEventSink for NoopUiSink {
    fn emit_snapshot(&self, _snapshot: &GlobalSyncSnapshot) {}
    fn emit_stats(&self, _pair_id: &str, _stats: &SyncStats) {}
    fn emit_notification(&self, _title: &str, _body: &str) {}
}

struct CoordinatorInner {
    global_paused: bool,
    paused_until: Option<DateTime<Utc>>,
    context_override_active: bool,
    context: SystemContextState,
    auth_expired: bool,
    pair_states: HashMap<String, PairRuntimeState>,
    running_cancels: HashMap<String, watch::Sender<bool>>,
    running_backup_cancels: HashMap<String, watch::Sender<bool>>,
    pending_reruns: HashSet<String>,
    local_delete_bursts: HashMap<String, usize>,
    last_gdocs_check: HashMap<String, std::time::Instant>,
}

pub struct SyncCoordinator {
    pub paths: AppPaths,
    pub config: Arc<RwLock<AppConfig>>,
    pub db: Arc<HistoryDb>,
    pub secrets: Arc<SecretManager>,
    pub token_coord: Arc<OAuthTokenCoordinator>,
    echo_cache: Arc<EchoSuppressionCache>,
    watcher_mgr: Arc<FolderWatcherManager>,
    sync_semaphore: Arc<Semaphore>,
    backup_semaphore: Arc<Semaphore>,
    poller_reset: Arc<Notify>,
    timer_notify: Arc<Notify>,
    emit_lock: Arc<Mutex<()>>,
    inner: Arc<Mutex<CoordinatorInner>>,
    ui_sink: Arc<RwLock<Arc<dyn UiEventSink>>>,
}

impl SyncCoordinator {
    pub fn new(
        paths: AppPaths,
        config: AppConfig,
        db: Arc<HistoryDb>,
        secrets: Arc<SecretManager>,
        token_coord: Arc<OAuthTokenCoordinator>,
        tray_supported: bool,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<WatcherSignal>) {
        let (watch_tx, watch_rx) = mpsc::unbounded_channel();
        let echo_cache = Arc::new(EchoSuppressionCache::new());
        let watcher_mgr = Arc::new(FolderWatcherManager::new(echo_cache.clone(), watch_tx));

        let mut pair_states = HashMap::new();
        for p in &config.pairs {
            pair_states.insert(
                p.id.clone(),
                PairRuntimeState {
                    pair_id: p.id.clone(),
                    status: if p.paused || !p.enabled {
                        PairRuntimeStatus::Paused
                    } else {
                        PairRuntimeStatus::Idle
                    },
                    status_message: None,
                    last_error: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
                    backup_running: false,
                },
            );
        }

        let ctx = SystemContextState {
            tray_supported,
            ..SystemContextState::default()
        };

        let coord = Arc::new(Self {
            paths,
            config: Arc::new(RwLock::new(config)),
            db,
            secrets,
            token_coord,
            echo_cache,
            watcher_mgr,
            sync_semaphore: Arc::new(Semaphore::new(2)),
            backup_semaphore: Arc::new(Semaphore::new(1)),
            poller_reset: Arc::new(Notify::new()),
            timer_notify: Arc::new(Notify::new()),
            emit_lock: Arc::new(Mutex::new(())),
            inner: Arc::new(Mutex::new(CoordinatorInner {
                global_paused: false,
                paused_until: None,
                context_override_active: false,
                context: ctx,
                auth_expired: false,
                pair_states,
                running_cancels: HashMap::new(),
                running_backup_cancels: HashMap::new(),
                pending_reruns: HashSet::new(),
                local_delete_bursts: HashMap::new(),
                last_gdocs_check: HashMap::new(),
            })),
            ui_sink: Arc::new(RwLock::new(Arc::new(NoopUiSink))),
        });

        (coord, watch_rx)
    }

    pub async fn set_ui_sink(&self, sink: Arc<dyn UiEventSink>) {
        let mut guard = self.ui_sink.write().await;
        *guard = sink;
    }

    pub async fn set_tray_supported(&self, supported: bool) {
        {
            let mut inner = self.inner.lock().await;
            inner.context.tray_supported = supported;
        }
        self.emit_snapshot().await;
    }

    pub async fn refresh_watchers(&self) {
        let cfg = self.config.read().await.clone();
        // Limpiar advertencias de watcher antes de lanzar/reiniciar hilos para no pisar alertas nuevas
        {
            let mut inner = self.inner.lock().await;
            for p in &cfg.pairs {
                if let Some(st) = inner.pair_states.get_mut(&p.id) {
                    st.watcher_warning = None;
                }
            }
        }

        let watcher_mgr = self.watcher_mgr.clone();
        let paths = self.paths.clone();
        let pairs_clone = cfg.pairs.clone();
        let settings_clone = cfg.settings.clone();
        let _ = tokio::task::spawn_blocking(move || {
            watcher_mgr.sync_watchers(&paths, &pairs_clone, &settings_clone);
        })
        .await;

        let mut inner = self.inner.lock().await;
        for p in &cfg.pairs {
            let count = self.watcher_mgr.watched_dir_count(&p.id);
            let entry = inner
                .pair_states
                .entry(p.id.clone())
                .or_insert_with(|| PairRuntimeState {
                    pair_id: p.id.clone(),
                    status: PairRuntimeStatus::Idle,
                    status_message: None,
                    last_error: None,
                    pending_approval: None,
                    watched_dirs: count,
                    watcher_warning: None,
                    backup_running: false,
                });
            entry.watched_dirs = count;
        }
        drop(inner);
        self.emit_snapshot().await;
    }

    pub fn spawn_background_loops(
        self: &Arc<Self>,
        mut watch_rx: mpsc::UnboundedReceiver<WatcherSignal>,
        mut dbus_rx: mpsc::UnboundedReceiver<SystemContextEvent>,
    ) {
        // 1. Loop de señales inotify (tiempo real local)
        let me1 = self.clone();
        tokio::spawn(async move {
            while let Some(sig) = watch_rx.recv().await {
                match sig {
                    WatcherSignal::PairChanged {
                        pair_id,
                        delete_events,
                    } => {
                        if delete_events > 0 {
                            let mut inner = me1.inner.lock().await;
                            *inner.local_delete_bursts.entry(pair_id.clone()).or_insert(0) +=
                                delete_events;
                        }
                        me1.trigger_pair_sync(pair_id, false).await;
                    }
                    WatcherSignal::WatchLimitReached { pair_id, message } => {
                        {
                            let mut inner = me1.inner.lock().await;
                            if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                                st.watcher_warning = Some(message.clone());
                            }
                        }
                        me1.emit_snapshot().await;
                        me1.notify("Límite de monitoreo inotify", &message).await;
                    }
                }
            }
        });

        // 2. Loop de eventos D-Bus (suspensión, red medida, batería baja)
        let me2 = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = dbus_rx.recv().await {
                me2.handle_system_context_event(ev).await;
            }
        });

        // 3. Loop reactivo (0 wakeups/15s en reposo): duerme hasta `paused_until` o hasta la
        // próxima purga horaria de papelera/logs, despertando al instante vía `timer_notify`.
        let me_timer = self.clone();
        tokio::spawn(async move {
            let mut next_purge = std::time::Instant::now();
            loop {
                me_timer.check_timed_pause_expiry().await;

                let now_inst = std::time::Instant::now();
                if now_inst >= next_purge {
                    next_purge = now_inst + std::time::Duration::from_secs(3600);
                    let retention_days = me_timer.config.read().await.settings.trash_retention_days;
                    let db_ref = me_timer.db.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let purged = purge_expired_trash_and_logs(&db_ref, retention_days);
                        if purged > 0 {
                            info!("Purgados {purged} elemento(s) expirados de Papelera de Recuperación");
                        }
                    })
                    .await;
                }

                let until_purge = next_purge.saturating_duration_since(std::time::Instant::now());
                let until_pause_expiry = {
                    let inner = me_timer.inner.lock().await;
                    if inner.global_paused {
                        inner.paused_until.map(|u| {
                            let secs = (u - Utc::now()).num_seconds().max(1) as u64;
                            std::time::Duration::from_secs(secs)
                        })
                    } else {
                        None
                    }
                };

                let sleep_dur = match until_pause_expiry {
                    Some(p) => p.min(until_purge),
                    None => until_purge,
                };

                tokio::select! {
                    _ = me_timer.timer_notify.notified() => {}
                    _ = tokio::time::sleep(sleep_dur) => {}
                }
            }
        });

        // 4. Loop de Drive Changes API (cambios remotos cada ~20s) + reset al cambiar de cuenta
        let me3 = self.clone();
        tokio::spawn(async move {
            let mut poller = DriveChangesPoller::new();
            let mut last_fallback = std::time::Instant::now();

            loop {
                let (poll_secs, fallback_mins, has_account, pairs) = {
                    let cfg = me3.config.read().await;
                    (
                        cfg.settings.remote_poll_secs.max(10),
                        cfg.settings.fallback_sync_mins.max(1),
                        cfg.account.is_some(),
                        cfg.pairs.clone(),
                    )
                };

                let (is_auth_expired, any_watcher_warning) = {
                    let inner = me3.inner.lock().await;
                    (
                        inner.auth_expired,
                        inner
                            .pair_states
                            .values()
                            .any(|s| s.watcher_warning.is_some()),
                    )
                };

                if has_account
                    && !pairs.is_empty()
                    && !is_auth_expired
                    && !me3.is_globally_blocked().await
                {
                    let mut poller_healthy = false;
                    match poller
                        .poll_affected_pairs(&me3.paths, &me3.secrets, &me3.token_coord, &pairs)
                        .await
                    {
                        Ok(affected) => {
                            poller_healthy = true;
                            for pid in affected {
                                info!("Cambio remoto detectado en Drive para par {pid}");
                                me3.trigger_pair_sync(pid, false).await;
                            }
                        }
                        Err(PollError::AuthExpired) => {
                            warn!("Drive Changes API reportó 401 persistente (AuthExpired)");
                            let newly_expired = {
                                let mut inner = me3.inner.lock().await;
                                let was = inner.auth_expired;
                                inner.auth_expired = true;
                                !was
                            };
                            if newly_expired {
                                me3.emit_snapshot().await;
                                me3.notify(
                                    "Sesión de Google Drive expirada",
                                    "Abrí GNUSync para reconectar tu cuenta.",
                                )
                                .await;
                            }
                        }
                        Err(PollError::Transient(e)) => {
                            warn!("Polling Drive Changes API falló ({e}); usando fallback periódico");
                        }
                    }

                    // Fallback inteligente: si Drive Changes API e inotify están sanos,
                    // espaciar el chequeo de respaldo (mín. 30 min) para no despertar rclone cada 5 min en reposo.
                    let effective_fallback_mins = if poller_healthy && !any_watcher_warning {
                        fallback_mins.max(30)
                    } else {
                        fallback_mins
                    };

                    if last_fallback.elapsed()
                        >= std::time::Duration::from_secs(effective_fallback_mins * 60)
                    {
                        last_fallback = std::time::Instant::now();
                        for p in pairs.iter().filter(|p| p.enabled && !p.paused) {
                            me3.trigger_pair_sync(p.id.clone(), false).await;
                        }
                    }
                }

                tokio::select! {
                    _ = me3.poller_reset.notified() => {
                        info!("Reseteando DriveChangesPoller por cambio/desconexión de cuenta");
                        poller.reset();
                        last_fallback = std::time::Instant::now();
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(poll_secs)) => {}
                }
            }
        });

        // 5. Planificador de copias de seguridad programadas en Google Drive (chequeo cada 15 min)
        let me_backup = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            loop {
                let (has_account, pairs) = {
                    let cfg = me_backup.config.read().await;
                    (cfg.account.is_some(), cfg.pairs.clone())
                };
                let auth_expired = me_backup.inner.lock().await.auth_expired;
                if has_account && !auth_expired && !me_backup.is_globally_blocked().await {
                    let now = Utc::now();
                    for p in pairs.into_iter().filter(|p| p.enabled && !p.paused) {
                        if let Some(ref bcfg) = p.backup {
                            if is_backup_due(bcfg, now) {
                                if let Err(e) = me_backup.trigger_pair_backup(p.id.clone(), false).await {
                                    warn!("No se pudo iniciar backup programado de '{}': {e}", p.name);
                                }
                            }
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(15 * 60)).await;
            }
        });
    }

    async fn handle_system_context_event(self: &Arc<Self>, ev: SystemContextEvent) {
        let policy = ContextPolicy::from(&self.config.read().await.settings);
        match ev {
            SystemContextEvent::PrepareForSleep(going_to_sleep) => {
                {
                    let mut inner = self.inner.lock().await;
                    inner.context.sleeping = going_to_sleep;
                }
                if going_to_sleep {
                    info!("Suspensión detectada (login1): pausando procesos rclone activos limpiamente");
                    self.cancel_all_running().await;
                } else {
                    info!("Reanudación tras suspensión: disparando verificación de carpetas");
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    self.trigger_all_enabled().await;
                }
            }
            SystemContextEvent::MeteredChanged(metered) => {
                {
                    let mut inner = self.inner.lock().await;
                    inner.context.on_metered_network = metered;
                    if !metered {
                        inner.context_override_active = false;
                    }
                }
                if metered && policy.pause_on_metered {
                    self.cancel_all_running().await;
                } else if !metered {
                    self.trigger_all_enabled().await;
                }
            }
            SystemContextEvent::BatteryChanged {
                on_battery,
                percentage,
            } => {
                let (was_on_battery, was_low_battery_paused, now_low_battery_paused) = {
                    let mut inner = self.inner.lock().await;
                    let prev_batt = inner.context.on_battery;
                    let was_low = policy.pause_on_low_battery
                        && inner.context.on_battery
                        && inner
                            .context
                            .battery_percentage
                            .map(|p| p <= policy.low_battery_threshold)
                            .unwrap_or(false);
                    inner.context.on_battery = on_battery;
                    inner.context.battery_percentage = percentage;
                    if !on_battery {
                        inner.context_override_active = false;
                    }
                    let now_low = policy.pause_on_low_battery
                        && on_battery
                        && percentage
                            .map(|p| p <= policy.low_battery_threshold)
                            .unwrap_or(false);
                    (prev_batt, was_low, now_low)
                };
                if !was_low_battery_paused && now_low_battery_paused {
                    info!("Batería baja detectada: pausando procesos rclone activos");
                    self.cancel_all_running().await;
                } else if was_low_battery_paused && !now_low_battery_paused {
                    info!("Batería recuperada/cargador conectado: reanudando sincronización");
                    self.trigger_all_enabled().await;
                }
                // Evitar snapshot + rebuild del menú tray en cada cambio de 1% de batería
                if was_on_battery == on_battery && was_low_battery_paused == now_low_battery_paused
                {
                    return;
                }
            }
        }
        self.emit_snapshot().await;
    }

    async fn check_timed_pause_expiry(self: &Arc<Self>) {
        let should_resume = {
            let mut inner = self.inner.lock().await;
            if inner.global_paused {
                if let Some(until) = inner.paused_until {
                    if Utc::now() >= until {
                        inner.global_paused = false;
                        inner.paused_until = None;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        };

        if should_resume {
            info!("Pausa temporal expirada: reanudando sincronización automáticamente");
            self.emit_snapshot().await;
            self.trigger_all_enabled().await;
        }
    }

    pub async fn pause_global(&self, option: PauseDurationOption) {
        let until = match option {
            PauseDurationOption::Minutes30 => Some(Utc::now() + ChronoDuration::minutes(30)),
            PauseDurationOption::Hour1 => Some(Utc::now() + ChronoDuration::hours(1)),
            PauseDurationOption::UntilTomorrow => {
                let local_now = Local::now();
                let tomorrow_date = local_now.date_naive().succ_opt().unwrap_or_else(|| local_now.date_naive());
                let naive = tomorrow_date.and_hms_opt(8, 0, 0).unwrap();
                Local
                    .from_local_datetime(&naive)
                    .single()
                    .map(|dt| dt.with_timezone(&Utc))
                    .or_else(|| Some(Utc::now() + ChronoDuration::hours(12)))
            }
            PauseDurationOption::Indefinite => None,
        };

        {
            let mut inner = self.inner.lock().await;
            inner.global_paused = true;
            inner.paused_until = until;
        }
        self.timer_notify.notify_one();
        self.cancel_all_running().await;
        self.emit_snapshot().await;
    }

    pub async fn resume_global(self: &Arc<Self>) {
        {
            let mut inner = self.inner.lock().await;
            inner.global_paused = false;
            inner.paused_until = None;
        }
        self.timer_notify.notify_one();
        self.emit_snapshot().await;
        self.trigger_all_enabled().await;
    }

    /// Excepción en 1 clic: "Sincronizar igual ahora" sobre red medida o batería baja.
    /// Solo activa `context_override_active` si efectivamente existía una pausa contextual activa.
    pub async fn override_context_pause(self: &Arc<Self>) {
        let policy = ContextPolicy::from(&self.config.read().await.settings);
        {
            let mut inner = self.inner.lock().await;
            if Self::compute_context_pause_reason(&inner, policy).is_some() {
                inner.context_override_active = true;
            }
            inner.global_paused = false;
            inner.paused_until = None;
        }
        self.timer_notify.notify_one();
        self.emit_snapshot().await;
        self.trigger_all_enabled().await;
    }

    pub async fn set_pair_paused(self: &Arc<Self>, pair_id: &str, paused: bool) -> Result<(), String> {
        {
            let mut cfg = self.config.write().await;
            let pair = cfg
                .pairs
                .iter_mut()
                .find(|p| p.id == pair_id)
                .ok_or_else(|| "Carpeta no encontrada".to_string())?;
            pair.paused = paused;
            save_config_atomic(&self.paths, &cfg).map_err(|e| e.to_string())?;
        }

        if paused {
            let mut inner = self.inner.lock().await;
            inner.pending_reruns.remove(pair_id);
            if let Some(cancel) = inner.running_cancels.get(pair_id) {
                let _ = cancel.send(true);
            }
            if let Some(st) = inner.pair_states.get_mut(pair_id) {
                st.status = PairRuntimeStatus::Paused;
                st.status_message = Some("En pausa por el usuario".into());
            }
            drop(inner);
            self.emit_snapshot().await;
        } else {
            self.trigger_pair_sync(pair_id.to_string(), false).await;
        }

        Ok(())
    }

    async fn cancel_all_running(&self) {
        let inner = self.inner.lock().await;
        for (_, cancel_tx) in inner.running_cancels.iter() {
            let _ = cancel_tx.send(true);
        }
        for (_, cancel_tx) in inner.running_backup_cancels.iter() {
            let _ = cancel_tx.send(true);
        }
    }

    async fn wait_for_pairs_stopped(&self, pair_ids: &[String], timeout_ms: u64) {
        let steps = (timeout_ms / 50).max(1);
        for _ in 0..steps {
            let still_running = {
                let inner = self.inner.lock().await;
                pair_ids.iter().any(|pid| {
                    inner.running_cancels.contains_key(pid)
                        || inner.running_backup_cancels.contains_key(pid)
                })
            };
            if !still_running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Limpieza completa al desvincular una carpeta: cancela y espera al proceso rclone,
    /// elimina estados fantasma de `pair_states`/colas y borra metadatos internos (`.filters` y `workdir`).
    pub async fn remove_pair_runtime(&self, pair_id: &str) {
        let was_running = {
            let mut inner = self.inner.lock().await;
            inner.pending_reruns.remove(pair_id);
            inner.local_delete_bursts.remove(pair_id);
            let mut running = false;
            if let Some(tx) = inner.running_cancels.get(pair_id) {
                let _ = tx.send(true);
                running = true;
            }
            if let Some(tx) = inner.running_backup_cancels.get(pair_id) {
                let _ = tx.send(true);
                running = true;
            }
            running
        };

        if was_running {
            self.wait_for_pairs_stopped(&[pair_id.to_string()], 5000)
                .await;
        }

        {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.remove(pair_id);
            inner.running_backup_cancels.remove(pair_id);
            inner.pending_reruns.remove(pair_id);
            inner.local_delete_bursts.remove(pair_id);
            inner.last_gdocs_check.remove(pair_id);
            inner.pair_states.remove(pair_id);
        }

        let _ = self.db.resolve_conflicts_for_pair(pair_id);
        let _ = std::fs::remove_dir_all(self.paths.bisync_workdir(pair_id));
        let _ = std::fs::remove_file(self.paths.filter_file_path(pair_id));
        let _ = std::fs::remove_file(self.paths.filter_file_path(&format!("{pair_id}-backup")));
        self.refresh_watchers().await;
    }

    /// Limpieza completa al desconectar la cuenta de Google Drive.
    pub async fn on_account_disconnected(&self) {
        self.watcher_mgr.stop_all();
        self.token_coord.invalidate_cache();
        let running_ids: Vec<String> = {
            let mut inner = self.inner.lock().await;
            inner.pending_reruns.clear();
            let mut ids: HashSet<String> = inner
                .running_cancels
                .iter()
                .map(|(pid, tx)| {
                    let _ = tx.send(true);
                    pid.clone()
                })
                .collect();
            for (pid, tx) in inner.running_backup_cancels.iter() {
                let _ = tx.send(true);
                ids.insert(pid.clone());
            }
            ids.into_iter().collect()
        };
        if !running_ids.is_empty() {
            self.wait_for_pairs_stopped(&running_ids, 5000).await;
        }
        {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.clear();
            inner.running_backup_cancels.clear();
            inner.pending_reruns.clear();
            inner.local_delete_bursts.clear();
            inner.last_gdocs_check.clear();
            inner.pair_states.clear();
            inner.auth_expired = false;
        }
        self.poller_reset.notify_one();
        self.emit_snapshot().await;
    }

    /// Cancela y espera procesos rclone activos al cambiar de cuenta Google Drive,
    /// pausando y limpiando estados/conflictos heredados antes de borrar `bisync_workdir`.
    pub async fn on_account_switched(self: &Arc<Self>) {
        self.token_coord.invalidate_cache();
        let active_ids: Vec<String> = {
            let mut inner = self.inner.lock().await;
            inner.pending_reruns.clear();
            inner.local_delete_bursts.clear();
            let mut ids: HashSet<String> = inner
                .running_cancels
                .iter()
                .map(|(pid, tx)| {
                    let _ = tx.send(true);
                    pid.clone()
                })
                .collect();
            for (pid, tx) in inner.running_backup_cancels.iter() {
                let _ = tx.send(true);
                ids.insert(pid.clone());
            }
            ids.into_iter().collect()
        };
        if !active_ids.is_empty() {
            self.wait_for_pairs_stopped(&active_ids, 5500).await;
        }
        let pair_ids: Vec<String> = {
            let cfg = self.config.read().await;
            cfg.pairs.iter().map(|p| p.id.clone()).collect()
        };
        {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.clear();
            inner.running_backup_cancels.clear();
            inner.pending_reruns.clear();
            inner.local_delete_bursts.clear();
            inner.auth_expired = false;
            for st in inner.pair_states.values_mut() {
                st.status = PairRuntimeStatus::Paused;
                st.status_message = None;
                st.last_error = None;
                st.pending_approval = None;
                st.backup_running = false;
            }
        }
        let db = self.db.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for pid in pair_ids {
                let _ = db.resolve_conflicts_for_pair(&pid);
            }
        })
        .await;
    }

    /// Re-inicializa watchers, poller y limpia `auth_expired` tras conectar o reconectar cuenta.
    pub async fn on_account_reconnected(self: &Arc<Self>) {
        self.token_coord.invalidate_cache();
        {
            let mut inner = self.inner.lock().await;
            inner.auth_expired = false;
            for st in inner.pair_states.values_mut() {
                if st.status == PairRuntimeStatus::Error {
                    st.status = PairRuntimeStatus::Idle;
                    st.status_message = None;
                    st.last_error = None;
                }
            }
        }
        self.poller_reset.notify_one();
        self.refresh_watchers().await;
        self.trigger_all_enabled().await;
    }

    /// Re-evalúa pausa contextual tras cambios en Ajustes (`pause_on_metered`, `pause_on_low_battery`,
    /// `low_battery_threshold`, `remote_poll_secs`).
    pub async fn on_settings_updated(self: &Arc<Self>, poll_secs_changed: bool) {
        if poll_secs_changed {
            self.poller_reset.notify_one();
        }
        let blocked = self.is_globally_blocked().await;
        if blocked {
            self.cancel_all_running().await;
        } else {
            self.trigger_all_enabled().await;
        }
        self.emit_snapshot().await;
    }

    /// Cancela sincronizaciones actualmente en ejecución que quedaron usando filtros viejos
    /// y las reinicia inmediatamente con las nuevas reglas de exclusión.
    pub async fn restart_running_for_filter_change(self: &Arc<Self>, only_pair_id: Option<&str>) {
        let targets: Vec<String> = {
            let inner = self.inner.lock().await;
            inner
                .running_cancels
                .iter()
                .filter(|(pid, _)| only_pair_id.map(|id| id == pid.as_str()).unwrap_or(true))
                .map(|(pid, tx)| {
                    let _ = tx.send(true);
                    pid.clone()
                })
                .collect()
        };

        if targets.is_empty() {
            return;
        }

        // Esperar hasta 5.5s (superando los 4s de SIGTERM en `graceful_terminate_child`)
        self.wait_for_pairs_stopped(&targets, 5500).await;

        for pid in targets {
            self.trigger_pair_sync(pid, false).await;
        }
    }

    fn compute_context_pause_reason(
        inner: &CoordinatorInner,
        policy: ContextPolicy,
    ) -> Option<String> {
        let is_en = policy.language == AppLanguage::En;
        if inner.context.sleeping {
            return Some(
                if is_en {
                    "System sleeping"
                } else {
                    "Equipo en suspensión"
                }
                .into(),
            );
        }
        if inner.context_override_active {
            return None;
        }
        if policy.pause_on_metered && inner.context.on_metered_network {
            return Some(
                if is_en {
                    "Paused on metered network (hotspot/mobile data)"
                } else {
                    "Pausado por red medida (hotspot/datos móviles)"
                }
                .into(),
            );
        }
        if policy.pause_on_low_battery && inner.context.on_battery {
            if let Some(pct) = inner.context.battery_percentage {
                if pct <= policy.low_battery_threshold {
                    return Some(if is_en {
                        format!("Paused due to low battery ({pct}%)")
                    } else {
                        format!("Pausado por batería baja ({pct}%)")
                    });
                }
            }
        }
        None
    }

    fn apply_cancelled_status(
        inner: &mut CoordinatorInner,
        pair_id: &str,
        policy: ContextPolicy,
    ) {
        let (status, msg) = if inner.global_paused {
            if inner.paused_until.is_some() {
                (PairRuntimeStatus::PausedTimed, None)
            } else {
                (PairRuntimeStatus::Paused, None)
            }
        } else if let Some(ctx_reason) = Self::compute_context_pause_reason(inner, policy) {
            (PairRuntimeStatus::PausedContext, Some(ctx_reason))
        } else {
            (PairRuntimeStatus::Paused, None)
        };
        if let Some(st) = inner.pair_states.get_mut(pair_id) {
            st.status = status;
            st.status_message = msg;
            st.last_error = None;
        }
    }

    async fn is_globally_blocked(&self) -> bool {
        let policy = ContextPolicy::from(&self.config.read().await.settings);
        let inner = self.inner.lock().await;
        inner.global_paused || Self::compute_context_pause_reason(&inner, policy).is_some()
    }

    pub async fn snapshot(&self) -> GlobalSyncSnapshot {
        let (policy, pair_meta) = {
            let cfg = self.config.read().await;
            let meta: HashMap<String, PairSyncMeta> = cfg
                .pairs
                .iter()
                .map(|p| {
                    (
                        p.id.clone(),
                        PairSyncMeta {
                            last_sync_at: p.last_sync_at.clone(),
                            skipped_gdocs_count: p.skipped_gdocs_count,
                            skipped_excluded_count: p.skipped_excluded_count,
                            last_backup_at: p.backup.as_ref().and_then(|b| b.last_backup_at.clone()),
                            last_backup_status: p
                                .backup
                                .as_ref()
                                .and_then(|b| b.last_backup_status.clone()),
                        },
                    )
                })
                .collect();
            (ContextPolicy::from(&cfg.settings), meta)
        };
        let (
            global_paused,
            paused_until,
            context_reason,
            context_override_active,
            context,
            auth_expired,
            pair_states,
        ) = {
            let inner = self.inner.lock().await;
            (
                inner.global_paused,
                inner.paused_until.map(|t| t.to_rfc3339()),
                Self::compute_context_pause_reason(&inner, policy),
                inner.context_override_active,
                inner.context.clone(),
                inner.auth_expired,
                inner.pair_states.clone(),
            )
        };
        // Consultas SQLite en `spawn_blocking` para no bloquear hilos async de Tokio
        let db_snap = self.db.clone();
        let (unresolved_conflicts, recent_activity) = tokio::task::spawn_blocking(move || {
            let c = db_snap.count_unresolved_conflicts().unwrap_or(0);
            let a = db_snap.list_activity(15, None, None).unwrap_or_default();
            (c, a)
        })
        .await
        .unwrap_or_else(|_| (0, Vec::new()));

        GlobalSyncSnapshot {
            language: policy.language,
            global_paused,
            paused_until,
            context_paused_reason: context_reason,
            context_override_active,
            context,
            auth_expired,
            pair_states,
            pair_meta,
            unresolved_conflicts,
            recent_activity,
        }
    }

    pub async fn emit_snapshot(&self) {
        let _guard = self.emit_lock.lock().await;
        let snap = self.snapshot().await;
        let sink = self.ui_sink.read().await.clone();
        sink.emit_snapshot(&snap);
    }

    async fn notify(&self, title: &str, body: &str) {
        let sink = self.ui_sink.read().await.clone();
        sink.emit_notification(title, body);
    }

    pub async fn trigger_all_enabled(self: &Arc<Self>) {
        let ids: Vec<String> = {
            let cfg = self.config.read().await;
            cfg.pairs
                .iter()
                .filter(|p| p.enabled && !p.paused)
                .map(|p| p.id.clone())
                .collect()
        };
        for id in ids {
            self.trigger_pair_sync(id, false).await;
        }
    }

    /// Previsualización humana pre-sync para `AddFolderModal` (sin modificar nada en disco ni en Drive).
    pub async fn preview_pair_sync(&self, pair: &SyncPair) -> Result<PreSyncSummary, String> {
        let (settings, using_custom_oauth) = {
            let cfg = self.config.read().await;
            (
                cfg.settings.clone(),
                cfg.account
                    .as_ref()
                    .map(|a| a.using_custom_oauth)
                    .unwrap_or(false),
            )
        };
        let filters = Arc::new(FilterEngine::compile_for_pair(
            &self.paths,
            pair,
            &settings.global_excludes,
        ));
        let local_path_owned = std::path::PathBuf::from(&pair.local_path);
        let filters_for_scan = filters.clone();
        let (_, excluded_local_count, _) = tokio::task::spawn_blocking(move || {
            inspect_local_folder(&local_path_owned, &filters_for_scan)
        })
        .await
        .map_err(|e| format!("Error escaneando carpeta local: {e}"))?
        .map_err(|r| r.human_message())?;

        let gdocs_skipped = if is_local_mock_remote(pair) {
            0
        } else {
            count_remote_google_docs(
                &self.paths,
                &self.secrets,
                &self.token_coord,
                &pair.remote_path,
            )
            .await
            .unwrap_or(0)
        };

        let (_tx, rx) = watch::channel(false);
        let opts = EngineRunOptions {
            dry_run: true,
            force_resync: pair.mode == SyncMode::Bidirectional && !pair.initialized,
            using_custom_oauth,
            precompiled_filters: Some(filters),
            ..Default::default()
        };

        let outcome_res = run_pair_sync(
            &self.paths,
            &self.secrets,
            pair,
            &settings,
            &opts,
            rx,
            |_| {},
        )
        .await;

        // Limpiar siempre archivos temporales de simulación (.filters y bisync/<uuid>)
        let _ = std::fs::remove_file(self.paths.filter_file_path(&pair.id));
        let _ = std::fs::remove_dir_all(self.paths.bisync_workdir(&pair.id));

        let outcome = outcome_res.map_err(|e| e.to_string())?;

        let mut creates = 0;
        let mut updates = 0;
        let mut deletes = 0;
        let mut renames = 0;
        for c in &outcome.dry_run_changes {
            match c.action.as_str() {
                "create" => creates += 1,
                "update" => updates += 1,
                "delete" => deletes += 1,
                "rename" => renames += 1,
                _ => {}
            }
        }

        Ok(PreSyncSummary {
            pair_id: pair.id.clone(),
            creates,
            updates,
            deletes,
            renames,
            gdocs_skipped,
            excluded_local_count,
            changes: outcome.dry_run_changes,
        })
    }

    /// Encola o ejecuta la sincronización de una carpeta de forma deduplicada y atómica
    /// (reserva el slot en `running_cancels` bajo el mutex ANTES de hacer `tokio::spawn`).
    pub async fn trigger_pair_sync(self: &Arc<Self>, pair_id: String, force_resync: bool) {
        let (pair_opt, policy, has_account) = {
            let cfg = self.config.read().await;
            (
                cfg.pairs.iter().find(|p| p.id == pair_id).cloned(),
                ContextPolicy::from(&cfg.settings),
                cfg.account.is_some(),
            )
        };
        let Some(pair) = pair_opt else { return };
        if !pair.enabled || pair.paused {
            return;
        }
        if !has_account && !is_local_mock_remote(&pair) {
            return;
        }

        let (cancel_rx_opt, should_emit) = {
            let mut inner = self.inner.lock().await;
            if inner.global_paused {
                let has_until = inner.paused_until.is_some();
                let st = inner
                    .pair_states
                    .entry(pair_id.clone())
                    .or_insert_with(|| PairRuntimeState {
                        pair_id: pair_id.clone(),
                        status: PairRuntimeStatus::Paused,
                        status_message: None,
                        last_error: None,
                        pending_approval: None,
                        watched_dirs: 0,
                        watcher_warning: None,
                        backup_running: false,
                    });
                st.status = if has_until {
                    PairRuntimeStatus::PausedTimed
                } else {
                    PairRuntimeStatus::Paused
                };
                (None, true)
            } else if let Some(ctx_reason) = Self::compute_context_pause_reason(&inner, policy) {
                let st = inner
                    .pair_states
                    .entry(pair_id.clone())
                    .or_insert_with(|| PairRuntimeState {
                        pair_id: pair_id.clone(),
                        status: PairRuntimeStatus::PausedContext,
                        status_message: None,
                        last_error: None,
                        pending_approval: None,
                        watched_dirs: 0,
                        watcher_warning: None,
                        backup_running: false,
                    });
                st.status = PairRuntimeStatus::PausedContext;
                st.status_message = Some(ctx_reason);
                (None, true)
            } else if inner
                .pair_states
                .get(&pair_id)
                .map(|st| st.status == PairRuntimeStatus::AwaitingApproval)
                .unwrap_or(false)
            {
                // No sobrescribir un bloqueo pendiente de aprobación humana
                (None, false)
            } else if inner.running_cancels.contains_key(&pair_id) {
                // Cola deduplicada: si ya está sincronizando, agendamos 1 sola re-ejecución al terminar
                inner.pending_reruns.insert(pair_id.clone());
                (None, false)
            } else {
                // Reserva atómica del slot ANTES de soltar el mutex y spawnear
                let (cancel_tx, cancel_rx) = watch::channel(false);
                inner.running_cancels.insert(pair_id.clone(), cancel_tx);
                let st = inner
                    .pair_states
                    .entry(pair_id.clone())
                    .or_insert_with(|| PairRuntimeState {
                        pair_id: pair_id.clone(),
                        status: PairRuntimeStatus::Queued,
                        status_message: None,
                        last_error: None,
                        pending_approval: None,
                        watched_dirs: 0,
                        watcher_warning: None,
                        backup_running: false,
                    });
                st.status = PairRuntimeStatus::Queued;
                st.status_message = Some("En cola de sincronización…".into());
                (Some(cancel_rx), true)
            }
        };

        if should_emit {
            self.emit_snapshot().await;
        }

        let Some(cancel_rx) = cancel_rx_opt else {
            return;
        };

        let me = self.clone();
        tokio::spawn(async move {
            me.execute_pair_job(pair_id, cancel_rx, force_resync, false, false)
                .await;
        });
    }

    /// Ejecuta "Aprobar esta vez" desde `SafetyApprovalModal` con verificación estricta anti-TOCTOU
    /// y reserva atómica de `running_cancels` antes del dry-run para evitar dobles clics concurrentes.
    pub async fn approve_safety_deletes(self: &Arc<Self>, pair_id: &str) -> Result<(), String> {
        // Respetar orden global de locks `config -> inner` para evitar deadlocks con `config.write()`.
        let (pair, settings, using_custom_oauth) = {
            let cfg = self.config.read().await;
            let pair = cfg
                .pairs
                .iter()
                .find(|p| p.id == pair_id)
                .cloned()
                .ok_or_else(|| "Carpeta no encontrada".to_string())?;
            let custom = cfg
                .account
                .as_ref()
                .map(|a| a.using_custom_oauth)
                .unwrap_or(false);
            (pair, cfg.settings.clone(), custom)
        };
        let (pending, cancel_rx) = {
            let mut inner = self.inner.lock().await;
            if inner.running_cancels.contains_key(pair_id) {
                return Err("Esta carpeta ya tiene una sincronización o verificación en curso.".into());
            }
            let pending = inner
                .pair_states
                .get(pair_id)
                .and_then(|s| s.pending_approval.clone())
                .ok_or_else(|| "No hay una aprobación de seguridad pendiente para esta carpeta.".to_string())?;
            if pending.is_circuit_breaker {
                return Err("Este bloqueo es del disyuntor de seguridad (sin lista de borrados). Usá 'Re-verificar ahora' o 'Fusionar sin borrar nada'.".into());
            }
            let (cancel_tx, cancel_rx) = watch::channel(false);
            inner.running_cancels.insert(pair_id.to_string(), cancel_tx);
            (pending, cancel_rx)
        };

        // Cierre anti-TOCTOU: repetimos dry-run rápido y comprobamos que NO aparecieron borrados nuevos
        let dry_res = match run_pair_sync(
            &self.paths,
            &self.secrets,
            &pair,
            &settings,
            &EngineRunOptions {
                dry_run: true,
                force_bypass_max_delete: true,
                using_custom_oauth,
                ..Default::default()
            },
            cancel_rx.clone(),
            |_| {},
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                let mut inner = self.inner.lock().await;
                inner.running_cancels.remove(pair_id);
                return Err(format!("Error validando borrados antes de ejecutar: {e}"));
            }
        };

        if let Err(unexpected) =
            verify_toctou_subset(&pending.approved_delete_set, &dry_res.dry_run_changes)
        {
            // Aparecieron borrados nuevos entre la vista y el clic: actualizar siempre el modal y liberar slot
            let updated = evaluate_dry_run_safety_after_rclone_abort(
                &pair,
                &dry_res.dry_run_changes,
                pair.last_known_file_count,
                &settings,
            );
            {
                let mut inner = self.inner.lock().await;
                inner.running_cancels.remove(pair_id);
                if let Some(st) = inner.pair_states.get_mut(pair_id) {
                    if let Some(upd) = updated {
                        st.pending_approval = Some(upd);
                    }
                    st.status = PairRuntimeStatus::AwaitingApproval;
                }
            }
            self.emit_snapshot().await;
            return Err(format!(
                "Protección anti-TOCTOU: aparecieron {} borrados nuevos que no estaban en tu aprobación anterior. Revisá la lista actualizada.",
                unexpected.len()
            ));
        }

        // Mantener el slot reservado, limpiar bloqueo y ejecutar con --force
        {
            let mut inner = self.inner.lock().await;
            if let Some(st) = inner.pair_states.get_mut(pair_id) {
                st.pending_approval = None;
                st.status = PairRuntimeStatus::Queued;
                st.status_message = Some("Ejecutando borrados aprobados…".into());
            }
        }
        self.emit_snapshot().await;

        let me = self.clone();
        let pid = pair_id.to_string();
        tokio::spawn(async move {
            me.execute_pair_job(pid, cancel_rx, false, true, false).await;
        });
        Ok(())
    }

    /// Re-verifica una carpeta detenida por el Disyuntor (Capa 2) sin desactivar protecciones.
    /// Si `accept_mount_change` es `true`, actualiza `last_known_dev_id` si la carpeta existe y no está vacía.
    pub async fn recheck_safety_block(
        self: &Arc<Self>,
        pair_id: &str,
        accept_mount_change: bool,
    ) -> Result<(), String> {
        if accept_mount_change {
            let (pair, settings) = {
                let cfg = self.config.read().await;
                let p = cfg
                    .pairs
                    .iter()
                    .find(|p| p.id == pair_id)
                    .cloned()
                    .ok_or_else(|| "Carpeta no encontrada".to_string())?;
                (p, cfg.settings.clone())
            };
            let filters =
                FilterEngine::compile_for_pair(&self.paths, &pair, &settings.global_excludes);
            let local_path_owned = std::path::PathBuf::from(&pair.local_path);
            let (local_count, _, current_dev) = tokio::task::spawn_blocking(move || {
                inspect_local_folder(&local_path_owned, &filters)
            })
            .await
            .map_err(|e| format!("Error inspeccionando carpeta: {e}"))?
            .map_err(|r| r.human_message())?;
            if pair.last_known_file_count > 5 && local_count == 0 {
                return Err("La carpeta local sigue vacía (0 archivos). No se actualizará el disco por seguridad.".into());
            }
            let mut cfg = self.config.write().await;
            if let Some(p) = cfg.pairs.iter_mut().find(|p| p.id == pair_id) {
                p.last_known_dev_id = Some(current_dev);
            }
            save_config_atomic(&self.paths, &cfg).map_err(|e| e.to_string())?;
        }

        let cancel_rx = {
            let mut inner = self.inner.lock().await;
            if inner.running_cancels.contains_key(pair_id) {
                return Err("Esta carpeta ya tiene una sincronización en curso.".into());
            }
            let (cancel_tx, cancel_rx) = watch::channel(false);
            inner.running_cancels.insert(pair_id.to_string(), cancel_tx);
            if let Some(st) = inner.pair_states.get_mut(pair_id) {
                st.pending_approval = None;
                st.status = PairRuntimeStatus::Queued;
                st.status_message = Some("Re-verificando carpeta…".into());
            }
            cancel_rx
        };
        self.emit_snapshot().await;

        let me = self.clone();
        let pid = pair_id.to_string();
        tokio::spawn(async move {
            me.execute_pair_job(pid, cancel_rx, false, false, false).await;
        });
        Ok(())
    }

    /// Opción segura del Modal Anti-Borrado: "Fusionar sin borrar nada" (copia faltantes en ambos sentidos).
    pub async fn run_safe_merge_for_pair(self: &Arc<Self>, pair_id: &str) -> Result<(), String> {
        let cancel_rx = {
            let mut inner = self.inner.lock().await;
            if inner.running_cancels.contains_key(pair_id) {
                return Err("Esta carpeta ya tiene una sincronización en curso.".into());
            }
            let (cancel_tx, cancel_rx) = watch::channel(false);
            inner.running_cancels.insert(pair_id.to_string(), cancel_tx);
            if let Some(st) = inner.pair_states.get_mut(pair_id) {
                st.pending_approval = None;
                st.status = PairRuntimeStatus::Queued;
                st.status_message = Some("Iniciando fusión segura sin borrados…".into());
            }
            cancel_rx
        };
        self.emit_snapshot().await;

        let me = self.clone();
        let pid = pair_id.to_string();
        tokio::spawn(async move {
            me.execute_pair_job(pid, cancel_rx, false, false, true).await;
        });
        Ok(())
    }

    /// Opción más segura del Modal Anti-Borrado: "Cancelar y mantener pausada".
    pub async fn cancel_safety_approval_and_pause(self: &Arc<Self>, pair_id: &str) -> Result<(), String> {
        {
            let mut inner = self.inner.lock().await;
            if let Some(st) = inner.pair_states.get_mut(pair_id) {
                st.pending_approval = None;
            }
        }
        self.set_pair_paused(pair_id, true).await
    }

    async fn execute_pair_job(
        self: &Arc<Self>,
        pair_id: String,
        mut cancel_rx: watch::Receiver<bool>,
        mut force_resync: bool,
        mut force_bypass_max_delete: bool,
        mut safe_merge_only: bool,
    ) {
        loop {
            let next_cancel_rx = self
                .execute_pair_job_once(
                    &pair_id,
                    cancel_rx,
                    force_resync,
                    force_bypass_max_delete,
                    safe_merge_only,
                )
                .await;
            let Some(rx) = next_cancel_rx else {
                break;
            };
            cancel_rx = rx;
            force_resync = false;
            force_bypass_max_delete = false;
            safe_merge_only = false;
        }
    }

    async fn execute_pair_job_once(
        self: &Arc<Self>,
        pair_id: &str,
        cancel_rx: watch::Receiver<bool>,
        force_resync: bool,
        force_bypass_max_delete: bool,
        safe_merge_only: bool,
    ) -> Option<watch::Receiver<bool>> {
        let pair_id = pair_id.to_string();
        let pair_and_settings = {
            let cfg = self.config.read().await;
            cfg.pairs
                .iter()
                .find(|p| p.id == pair_id)
                .cloned()
                .map(|p| (p, cfg.settings.clone()))
        };
        let Some((pair, settings)) = pair_and_settings else {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.remove(&pair_id);
            inner.pending_reruns.remove(&pair_id);
            return None;
        };

        let policy = ContextPolicy::from(&settings);

        if *cancel_rx.borrow() {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.remove(&pair_id);
            Self::apply_cancelled_status(&mut inner, &pair_id, policy);
            drop(inner);
            self.emit_snapshot().await;
            return None;
        }

        // Limitar concurrencia global de procesos rclone (máx. 2 en paralelo) respetando cancelación
        let mut wait_cancel = cancel_rx.clone();
        let _sync_permit = tokio::select! {
            biased;
            _ = wait_cancel.changed() => {
                if *wait_cancel.borrow() {
                    let mut inner = self.inner.lock().await;
                    inner.running_cancels.remove(&pair_id);
                    Self::apply_cancelled_status(&mut inner, &pair_id, policy);
                    drop(inner);
                    self.emit_snapshot().await;
                    return None;
                }
                match self.sync_semaphore.acquire().await {
                    Ok(p) => p,
                    Err(_) => {
                        let mut inner = self.inner.lock().await;
                        inner.running_cancels.remove(&pair_id);
                        return None;
                    }
                }
            }
            permit = self.sync_semaphore.acquire() => {
                match permit {
                    Ok(p) => p,
                    Err(_) => {
                        let mut inner = self.inner.lock().await;
                        inner.running_cancels.remove(&pair_id);
                        return None;
                    }
                }
            }
        };

        if *cancel_rx.borrow() {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.remove(&pair_id);
            Self::apply_cancelled_status(&mut inner, &pair_id, policy);
            drop(inner);
            self.emit_snapshot().await;
            return None;
        }

        let delete_burst = {
            let mut inner = self.inner.lock().await;
            let burst = inner.local_delete_bursts.remove(&pair_id).unwrap_or(0);
            let st = inner
                .pair_states
                .entry(pair_id.clone())
                .or_insert_with(|| PairRuntimeState {
                    pair_id: pair_id.clone(),
                    status: PairRuntimeStatus::Syncing,
                    status_message: None,
                    last_error: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
                    backup_running: false,
                });
            st.status = PairRuntimeStatus::Syncing;
            st.status_message = Some("Preparando sincronización…".into());
            st.last_error = None;
            burst
        };
        self.emit_snapshot().await;

        let using_custom_oauth = {
            let cfg = self.config.read().await;
            cfg.account
                .as_ref()
                .map(|a| a.using_custom_oauth)
                .unwrap_or(false)
        };

        let filters = Arc::new(FilterEngine::compile_for_pair(
            &self.paths,
            &pair,
            &settings.global_excludes,
        ));

        // Capa 2: Disyuntor pre-sync ultrarrápido (<1 ms, corta al primer archivo local) en spawn_blocking
        let local_path_pre = std::path::PathBuf::from(&pair.local_path);
        let filters_pre = filters.clone();
        let require_non_empty = pair.last_known_file_count > 5;
        let local_check = tokio::task::spawn_blocking(move || {
            quick_check_local_folder(&local_path_pre, &filters_pre, require_non_empty)
        })
        .await
        .unwrap_or_else(|_| Err(SanityBlockReason::LocalMissing(pair.local_path.clone())));
        let (local_has_files_count, dev_id) = match local_check {
            Ok(v) => v,
            Err(reason) => {
                let is_mount = matches!(reason, SanityBlockReason::MountChanged { .. });
                let msg = reason.human_message();
                let pending = PendingSafetyApproval::circuit_breaker(&pair, msg.clone(), is_mount);
                self.finish_with_safety_block(&pair, msg, Some(pending))
                    .await;
                return None;
            }
        };

        if !force_bypass_max_delete && !safe_merge_only {
            // Solo necesitamos chequear vaciado remoto en modos que pueden borrar archivos locales
            let can_delete_local =
                matches!(pair.mode, SyncMode::Bidirectional | SyncMode::DownloadMirror)
                    && !pair.protect_deletes;
            let remote_count = if can_delete_local && pair.last_known_file_count > 5 {
                let target = format_remote_target(&pair);
                count_remote_regular_files(&self.paths, &self.secrets, &self.token_coord, &target)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };

            if let Err(reason) =
                check_sanity_circuit_breaker(&pair, local_has_files_count, dev_id, remote_count)
            {
                let is_mount = matches!(reason, SanityBlockReason::MountChanged { .. });
                let msg = reason.human_message();
                let pending = PendingSafetyApproval::circuit_breaker(&pair, msg.clone(), is_mount);
                self.finish_with_safety_block(&pair, msg, Some(pending))
                    .await;
                return None;
            }
        }

        // Si el watcher detectó una ráfaga de borrados locales (>= 3), hacemos dry-run previo
        // y nunca tragamos errores del dry-run para evitar eludir el Escudo Anti-Borrado.
        if !force_bypass_max_delete
            && !safe_merge_only
            && !pair.protect_deletes
            && delete_burst >= 3
        {
            match run_pair_sync(
                &self.paths,
                &self.secrets,
                &pair,
                &settings,
                &EngineRunOptions {
                    dry_run: true,
                    force_resync,
                    using_custom_oauth,
                    precompiled_filters: Some(filters.clone()),
                    ..Default::default()
                },
                cancel_rx.clone(),
                |_| {},
            )
            .await
            {
                Ok(dry) => {
                    if let Some(pending) = evaluate_dry_run_safety(
                        &pair,
                        &dry.dry_run_changes,
                        pair.last_known_file_count,
                        &settings,
                    ) {
                        let msg = pending.reason.clone();
                        self.finish_with_safety_block(&pair, msg, Some(pending))
                            .await;
                        return None;
                    }
                }
                Err(RcloneError::AuthExpired) => {
                    let structured =
                        classify_rclone_error(&RcloneError::AuthExpired, using_custom_oauth);
                    let newly_expired = {
                        let mut inner = self.inner.lock().await;
                        inner.running_cancels.remove(&pair_id);
                        inner.pending_reruns.remove(&pair_id);
                        let was = inner.auth_expired;
                        inner.auth_expired = true;
                        if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                            st.status = PairRuntimeStatus::Error;
                            st.status_message = Some(structured.message.clone());
                            st.last_error = Some(structured);
                        }
                        !was
                    };
                    self.emit_snapshot().await;
                    if newly_expired {
                        self.notify(
                            "Sesión de Google Drive expirada",
                            "Abrí GNUSync para reconectar tu cuenta en 1 clic.",
                        )
                        .await;
                    }
                    return None;
                }
                Err(RcloneError::Cancelled) => {
                    {
                        let mut inner = self.inner.lock().await;
                        inner.running_cancels.remove(&pair_id);
                        Self::apply_cancelled_status(&mut inner, &pair_id, policy);
                    }
                    self.emit_snapshot().await;
                    return None;
                }
                Err(err) => {
                    let structured = classify_rclone_error(&err, using_custom_oauth);
                    if structured.code == ErrorCode::NetworkOffline {
                        {
                            let mut inner = self.inner.lock().await;
                            inner.running_cancels.remove(&pair_id);
                            if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                                st.status = PairRuntimeStatus::Offline;
                                st.status_message = Some(structured.title.clone());
                                st.last_error = Some(structured);
                            }
                        }
                        self.emit_snapshot().await;
                        return None;
                    }
                    let msg = format!(
                        "Se detectó una ráfaga de {delete_burst} borrados locales y la simulación previa falló ({err}). Sincronización detenida por seguridad."
                    );
                    let pending = PendingSafetyApproval::circuit_breaker(&pair, msg.clone(), false);
                    self.finish_with_safety_block(&pair, msg, Some(pending))
                        .await;
                    return None;
                }
            }
        }

        let backup_dir_slot = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
        let opts = EngineRunOptions {
            dry_run: false,
            force_resync,
            force_bypass_max_delete,
            safe_merge_only,
            using_custom_oauth,
            precompiled_filters: Some(filters.clone()),
            backup_dir_out: Some(backup_dir_slot.clone()),
        };

        let ui_sink = self.ui_sink.read().await.clone();
        let db_ref = self.db.clone();
        let pair_id_ev = pair.id.clone();
        let pair_name_ev = pair.name.clone();

        // Serializar refresh OAuth antes de spawnear rclone (previene races reescribiendo rclone.conf)
        if !is_local_mock_remote(&pair) {
            if let Err(RcloneError::AuthExpired) = self
                .token_coord
                .get_valid_access_token(&self.paths, &self.secrets, false)
                .await
            {
                let structured = classify_rclone_error(&RcloneError::AuthExpired, using_custom_oauth);
                let _ = self.db.record_activity(
                    &pair.id,
                    &pair.name,
                    "error",
                    &pair.name,
                    0,
                    "error",
                    Some(&structured.message),
                );
                let newly_expired = {
                    let mut inner = self.inner.lock().await;
                    inner.running_cancels.remove(&pair_id);
                    inner.pending_reruns.remove(&pair_id);
                    let was = inner.auth_expired;
                    inner.auth_expired = true;
                    if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                        st.status = PairRuntimeStatus::Error;
                        st.status_message = Some(structured.message.clone());
                        st.last_error = Some(structured);
                    }
                    !was
                };
                self.emit_snapshot().await;
                if newly_expired {
                    self.notify(
                        "Sesión de Google Drive expirada",
                        "Abrí GNUSync para reconectar tu cuenta en 1 clic.",
                    )
                    .await;
                }
                return None;
            }
        }

        let echo_cache_ev = self.echo_cache.clone();
        let local_root_ev = std::path::PathBuf::from(&pair.local_path);
        let track_live_echo = matches!(pair.mode, SyncMode::Bidirectional | SyncMode::DownloadMirror);
        let is_download_mirror = pair.mode == SyncMode::DownloadMirror;
        let activity_buf = Arc::new(std::sync::Mutex::new(Vec::<ActivityEntry>::new()));
        let activity_buf_ev = activity_buf.clone();

        let result = run_pair_sync(
            &self.paths,
            &self.secrets,
            &pair,
            &settings,
            &opts,
            cancel_rx.clone(),
            move |ev| match ev {
                RcloneLogEvent::Stats(stats) => {
                    ui_sink.emit_stats(&pair_id_ev, &stats);
                }
                RcloneLogEvent::FileOp {
                    kind,
                    object,
                    size,
                    message,
                } => {
                    // Registrar en tiempo real en `echo_cache` SOLO para operaciones que tocan disco local
                    // (nunca `Uploaded`, donde rclone solo leyó el archivo).
                    if track_live_echo
                        && !object.is_empty()
                        && !matches!(kind, FileOpKind::Uploaded)
                    {
                        echo_cache_ev.record_rclone_touches(&[local_root_ev.join(&object)]);
                    }
                    let action_str = match kind {
                        FileOpKind::Uploaded => "uploaded",
                        FileOpKind::Downloaded => "downloaded",
                        FileOpKind::Copied => {
                            if is_download_mirror {
                                "downloaded"
                            } else {
                                "uploaded"
                            }
                        }
                        FileOpKind::Deleted => "deleted",
                        FileOpKind::Renamed => "renamed",
                    };
                    let entry = ActivityEntry {
                        id: uuid::Uuid::new_v4().to_string(),
                        pair_id: pair_id_ev.clone(),
                        pair_name: pair_name_ev.clone(),
                        action: action_str.to_string(),
                        file_path: object,
                        size_bytes: size,
                        status: "ok".to_string(),
                        message: Some(message),
                        created_at: Utc::now().to_rfc3339(),
                    };
                    if let Ok(mut buf) = activity_buf_ev.lock() {
                        buf.push(entry);
                        if buf.len() >= 50 {
                            let to_flush = std::mem::take(&mut *buf);
                            drop(buf);
                            let db_bg = db_ref.clone();
                            tokio::task::spawn_blocking(move || {
                                let _ = db_bg.record_activities_batch(&to_flush);
                            });
                        }
                    }
                }
                _ => {}
            },
        )
        .await;

        // Volcar eventos de actividad restantes en una única transacción SQLite
        let remaining_activity = activity_buf
            .lock()
            .map(|mut b| std::mem::take(&mut *b))
            .unwrap_or_default();
        if !remaining_activity.is_empty() {
            let db_flush = self.db.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = db_flush.record_activities_batch(&remaining_activity);
            })
            .await;
        }

        // Indexar o limpiar `backup_dir` INCLUSO si `rclone` terminó en error o cancelación
        let created_backup_dir = backup_dir_slot.lock().ok().and_then(|mut g| g.take());
        if let Some(bdir) = created_backup_dir {
            let db_bdir = self.db.clone();
            let pair_bdir = pair.clone();
            let backed = tokio::task::spawn_blocking(move || {
                let n = index_backup_dir_items(&db_bdir, &pair_bdir, &bdir);
                if n == 0 {
                    cleanup_empty_backup_dir(&bdir);
                }
                n
            })
            .await
            .unwrap_or(0);
            if backed > 0 {
                info!(
                    "{backed} archivos desplazados resguardados en Papelera de Recuperación para {}",
                    pair.name
                );
            }
        }

        match result {
            Ok(outcome) => {
                // Recorrido post-sync unificado (conteo + conflictos en 1 sola pasada en spawn_blocking)
                let need_full_scan = outcome.files_transferred > 0
                    || outcome.files_deleted > 0
                    || delete_burst > 0
                    || outcome.used_resync
                    || outcome.conflicts_detected > 0
                    || pair.last_known_file_count == 0;
                let scan_conflicts = pair.mode == SyncMode::Bidirectional;

                let (post_count, post_excluded, post_dev, conflicts) = if need_full_scan {
                    let local_path_post = std::path::PathBuf::from(&pair.local_path);
                    let filters_post = filters.clone();
                    tokio::task::spawn_blocking(move || {
                        inspect_local_folder_and_conflicts(
                            &local_path_post,
                            &filters_post,
                            scan_conflicts,
                        )
                    })
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or((
                        pair.last_known_file_count.max(local_has_files_count),
                        pair.skipped_excluded_count,
                        dev_id,
                        Vec::new(),
                    ))
                } else {
                    (
                        pair.last_known_file_count,
                        pair.skipped_excluded_count,
                        dev_id,
                        Vec::new(),
                    )
                };

                let mut new_conflicts = 0usize;
                for (orig_rel, conf_rel, orig_abs, conf_abs) in conflicts {
                    if let Ok((_, inserted)) = self.db.record_conflict(
                        &pair.id,
                        &pair.name,
                        &orig_rel,
                        &conf_rel,
                        &orig_abs.to_string_lossy(),
                        &conf_abs.to_string_lossy(),
                    ) {
                        if inserted {
                            new_conflicts += 1;
                        }
                    }
                }
                if new_conflicts > 0 && settings.notify_on_conflicts {
                    self.notify(
                        "Conflicto de archivos detectado",
                        &format!(
                            "{} tiene {new_conflicts} archivo(s) en conflicto esperando tu decisión.",
                            pair.name
                        ),
                    )
                    .await;
                }

                let should_refresh_gdocs = if is_local_mock_remote(&pair) {
                    false
                } else if outcome.used_resync {
                    true
                } else {
                    let inner = self.inner.lock().await;
                    inner
                        .last_gdocs_check
                        .get(&pair_id)
                        .map(|t| t.elapsed() >= std::time::Duration::from_secs(1800))
                        .unwrap_or(true)
                };

                let gdocs = if should_refresh_gdocs {
                    let counted = count_remote_google_docs(
                        &self.paths,
                        &self.secrets,
                        &self.token_coord,
                        &pair.remote_path,
                    )
                    .await
                    .unwrap_or(pair.skipped_gdocs_count);
                    let mut inner = self.inner.lock().await;
                    inner
                        .last_gdocs_check
                        .insert(pair_id.clone(), std::time::Instant::now());
                    counted
                } else {
                    pair.skipped_gdocs_count
                };

                {
                    let mut cfg = self.config.write().await;
                    if let Some(p) = cfg.pairs.iter_mut().find(|p| p.id == pair_id) {
                        p.last_sync_at = Some(Utc::now().to_rfc3339());
                        p.last_known_file_count = post_count;
                        p.last_known_dev_id = Some(post_dev);
                        p.filters_hash = Some(outcome.filters_hash);
                        p.skipped_gdocs_count = gdocs;
                        p.skipped_excluded_count = post_excluded;
                        if safe_merge_only && pair.mode == SyncMode::Bidirectional {
                            // `copy --update` no actualiza listados `.lst` de bisync; forzar --resync en la próxima pasada
                            p.initialized = false;
                        } else if !(pair.mode == SyncMode::Bidirectional && pair.protect_deletes) {
                            p.initialized = true;
                        }
                    }
                    let _ = save_config_atomic(&self.paths, &cfg);
                }

                let next_cancel_rx = {
                    let mut inner = self.inner.lock().await;
                    inner.auth_expired = false;
                    let wants_rerun = inner.pending_reruns.remove(&pair_id);
                    let blocked = inner.global_paused
                        || Self::compute_context_pause_reason(&inner, policy).is_some();

                    if wants_rerun && !blocked {
                        // Mantener el slot reservado atómicamente para la re-ejecución inmediata
                        let (new_tx, new_rx) = watch::channel(false);
                        inner.running_cancels.insert(pair_id.clone(), new_tx);
                        if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                            st.status = PairRuntimeStatus::Queued;
                            st.status_message = Some("Sincronizando cambios pendientes…".into());
                        }
                        Some(new_rx)
                    } else {
                        inner.running_cancels.remove(&pair_id);
                        if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                            st.status = PairRuntimeStatus::Idle;
                            st.status_message = None;
                            st.last_error = None;
                        }
                        None
                    }
                };

                self.emit_snapshot().await;
                return next_cancel_rx;
            }
            Err(RcloneError::MaxDeleteExceeded) => {
                // Freno nativo disparado: corremos dry-run para poblar el Modal de Aprobación con exactitud
                warn!("--max-delete activado en {}; generando vista previa de seguridad", pair.name);
                let dry_res = run_pair_sync(
                    &self.paths,
                    &self.secrets,
                    &pair,
                    &settings,
                    &EngineRunOptions {
                        dry_run: true,
                        force_bypass_max_delete: true,
                        using_custom_oauth,
                        precompiled_filters: Some(filters.clone()),
                        ..Default::default()
                    },
                    cancel_rx,
                    |_| {},
                )
                .await;

                let pending = match dry_res {
                    Ok(dry) => evaluate_dry_run_safety_after_rclone_abort(
                        &pair,
                        &dry.dry_run_changes,
                        pair.last_known_file_count,
                        &settings,
                    ),
                    Err(RcloneError::Cancelled) => {
                        {
                            let mut inner = self.inner.lock().await;
                            inner.running_cancels.remove(&pair_id);
                            Self::apply_cancelled_status(&mut inner, &pair_id, policy);
                        }
                        self.emit_snapshot().await;
                        return None;
                    }
                    Err(RcloneError::AuthExpired) => {
                        let structured =
                            classify_rclone_error(&RcloneError::AuthExpired, using_custom_oauth);
                        {
                            let mut inner = self.inner.lock().await;
                            inner.running_cancels.remove(&pair_id);
                            inner.pending_reruns.remove(&pair_id);
                            inner.auth_expired = true;
                            if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                                st.status = PairRuntimeStatus::Error;
                                st.status_message = Some(structured.message.clone());
                                st.last_error = Some(structured);
                            }
                        }
                        self.emit_snapshot().await;
                        return None;
                    }
                    Err(_) => None,
                };
                let msg = pending
                    .as_ref()
                    .map(|p| p.reason.clone())
                    .unwrap_or_else(|| "Se superó el umbral de seguridad de borrados.".into());
                self.finish_with_safety_block(&pair, msg, pending).await;
            }
            Err(RcloneError::AuthExpired) => {
                error!("Token de Google Drive expirado/revocado (invalid_grant)");
                let structured = classify_rclone_error(&RcloneError::AuthExpired, using_custom_oauth);
                let _ = self.db.record_activity(
                    &pair.id,
                    &pair.name,
                    "error",
                    &pair.name,
                    0,
                    "error",
                    Some(&structured.message),
                );
                {
                    let mut inner = self.inner.lock().await;
                    inner.running_cancels.remove(&pair_id);
                    inner.pending_reruns.remove(&pair_id);
                    inner.auth_expired = true;
                    if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                        st.status = PairRuntimeStatus::Error;
                        st.status_message = Some(structured.message.clone());
                        st.last_error = Some(structured);
                    }
                }
                self.emit_snapshot().await;
                self.notify(
                    "Sesión de Google Drive expirada",
                    "Abrí GNUSync para reconectar tu cuenta en 1 clic.",
                )
                .await;
            }
            Err(RcloneError::Cancelled) => {
                let pair_still_active = {
                    let cfg = self.config.read().await;
                    cfg.pairs
                        .iter()
                        .find(|p| p.id == pair_id)
                        .map(|p| p.enabled && !p.paused)
                        .unwrap_or(false)
                };
                let next_cancel_rx = {
                    let mut inner = self.inner.lock().await;
                    let wants_rerun = inner.pending_reruns.remove(&pair_id);
                    let blocked = inner.global_paused
                        || Self::compute_context_pause_reason(&inner, policy).is_some();
                    if wants_rerun && pair_still_active && !blocked {
                        let (new_tx, new_rx) = watch::channel(false);
                        inner.running_cancels.insert(pair_id.clone(), new_tx);
                        if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                            st.status = PairRuntimeStatus::Queued;
                            st.status_message = None;
                        }
                        Some(new_rx)
                    } else {
                        inner.running_cancels.remove(&pair_id);
                        Self::apply_cancelled_status(&mut inner, &pair_id, policy);
                        None
                    }
                };
                self.emit_snapshot().await;
                return next_cancel_rx;
            }
            Err(err) => {
                let structured = classify_rclone_error(&err, using_custom_oauth);

                let already_offline = {
                    let inner = self.inner.lock().await;
                    inner
                        .pair_states
                        .get(&pair_id)
                        .map(|s| s.status == PairRuntimeStatus::Offline)
                        .unwrap_or(false)
                };

                if !(structured.code == ErrorCode::NetworkOffline && already_offline) {
                    let _ = self.db.record_activity(
                        &pair.id,
                        &pair.name,
                        "error",
                        &pair.name,
                        0,
                        "error",
                        Some(&format!("{} — {}", structured.title, structured.message)),
                    );
                }

                {
                    let mut inner = self.inner.lock().await;
                    inner.running_cancels.remove(&pair_id);
                    if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                        if structured.code == ErrorCode::NetworkOffline {
                            st.status = PairRuntimeStatus::Offline;
                            st.status_message = Some(structured.title.clone());
                            st.last_error = Some(structured);
                        } else if structured.code == ErrorCode::BisyncNeedsResync {
                            st.status = PairRuntimeStatus::NeedsResync;
                            st.status_message = Some(structured.message.clone());
                            st.last_error = Some(structured);
                        } else {
                            st.status = PairRuntimeStatus::Error;
                            st.status_message = Some(structured.message.clone());
                            st.last_error = Some(structured);
                        }
                    }
                }
                self.emit_snapshot().await;
            }
        }
        None
    }

    async fn finish_with_safety_block(
        &self,
        pair: &SyncPair,
        reason: String,
        pending: Option<PendingSafetyApproval>,
    ) {
        let resolved_pending = pending
            .unwrap_or_else(|| PendingSafetyApproval::circuit_breaker(pair, reason.clone(), false));
        let _ = self.db.record_activity(
            &pair.id,
            &pair.name,
            "error",
            &pair.name,
            0,
            "blocked",
            Some(&reason),
        );
        {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.remove(&pair.id);
            inner.pending_reruns.remove(&pair.id);
            let st = inner
                .pair_states
                .entry(pair.id.clone())
                .or_insert_with(|| PairRuntimeState {
                    pair_id: pair.id.clone(),
                    status: PairRuntimeStatus::AwaitingApproval,
                    status_message: None,
                    last_error: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
                    backup_running: false,
                });
            st.status = PairRuntimeStatus::AwaitingApproval;
            st.status_message = Some(reason.clone());
            st.pending_approval = Some(resolved_pending);
        }
        self.emit_snapshot().await;
        self.notify("Escudo Anti-Borrado activado", &format!("{}: {reason}", pair.name))
            .await;
    }

    /// Ejecuta la copia de seguridad en Drive para una carpeta (manual o programada).
    pub async fn trigger_pair_backup(
        self: &Arc<Self>,
        pair_id: String,
        manual: bool,
    ) -> Result<(), String> {
        let (pair, backup_cfg, settings, has_account, using_custom_oauth) = {
            let cfg = self.config.read().await;
            let pair = cfg
                .pairs
                .iter()
                .find(|p| p.id == pair_id)
                .cloned()
                .ok_or_else(|| "Carpeta no encontrada".to_string())?;
            let bcfg = pair
                .backup
                .clone()
                .filter(|b| b.enabled && !b.remote_path.trim().is_empty())
                .ok_or_else(|| {
                    "Esta carpeta no tiene una copia de seguridad en Drive configurada y activa."
                        .to_string()
                })?;
            (
                pair,
                bcfg,
                cfg.settings.clone(),
                cfg.account.is_some(),
                cfg.account
                    .as_ref()
                    .map(|a| a.using_custom_oauth)
                    .unwrap_or(false),
            )
        };

        if !has_account && !backup_cfg.remote_path.starts_with("local://") {
            return Err("No hay una cuenta de Google Drive conectada.".into());
        }

        if !manual && (pair.paused || !pair.enabled || self.is_globally_blocked().await) {
            return Ok(());
        }

        let cancel_rx = {
            let mut inner = self.inner.lock().await;
            if inner.auth_expired {
                return Err("La sesión de Google Drive expiró. Reconectá tu cuenta primero.".into());
            }
            if manual && inner.global_paused {
                return Err("La sincronización global está en pausa.".into());
            }
            if inner.running_backup_cancels.contains_key(&pair_id) {
                return if manual {
                    Err("Ya hay una copia de seguridad en curso para esta carpeta.".into())
                } else {
                    Ok(())
                };
            }
            let (tx, rx) = watch::channel(false);
            inner.running_backup_cancels.insert(pair_id.clone(), tx);
            let st = inner
                .pair_states
                .entry(pair_id.clone())
                .or_insert_with(|| PairRuntimeState {
                    pair_id: pair_id.clone(),
                    status: PairRuntimeStatus::Idle,
                    status_message: None,
                    last_error: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
                    backup_running: true,
                });
            st.backup_running = true;
            rx
        };

        self.emit_snapshot().await;

        let me = self.clone();
        tokio::spawn(async move {
            let _permit = me.backup_semaphore.acquire().await.ok();
            let now = Utc::now();
            let res = run_pair_backup(
                &me.paths,
                &me.secrets,
                &me.token_coord,
                &pair,
                &backup_cfg,
                &settings,
                using_custom_oauth,
                now,
                None,
                cancel_rx,
            )
            .await;

            match res {
                Ok(outcome) => {
                    let pruned_total = outcome.pruned_by_age + outcome.pruned_by_quota;
                    let status_text = if pruned_total > 0 {
                        format!(
                            "OK ({}, {} antiguas eliminadas)",
                            outcome.snapshot_name, pruned_total
                        )
                    } else {
                        format!("OK ({})", outcome.snapshot_name)
                    };
                    let activity_msg = if pruned_total > 0 {
                        format!(
                            "Copia creada · {} copia(s) antigua(s) purgada(s) (edad: {}, cuota: {})",
                            pruned_total, outcome.pruned_by_age, outcome.pruned_by_quota
                        )
                    } else {
                        "Copia de seguridad completada en Google Drive".to_string()
                    };
                    let db_ref = me.db.clone();
                    let pid_log = pair.id.clone();
                    let pname_log = pair.name.clone();
                    let snap_log = format!("{}/{}", backup_cfg.remote_path, outcome.snapshot_name);
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = db_ref.record_activity(
                            &pid_log,
                            &pname_log,
                            "backup",
                            &snap_log,
                            0,
                            "ok",
                            Some(&activity_msg),
                        );
                    })
                    .await;
                    {
                        let mut cfg = me.config.write().await;
                        if let Some(p) = cfg.pairs.iter_mut().find(|p| p.id == pair_id) {
                            if let Some(ref mut b) = p.backup {
                                b.last_backup_at = Some(now.to_rfc3339());
                                b.last_backup_status = Some(status_text);
                            }
                        }
                        let _ = save_config_atomic(&me.paths, &cfg);
                    }
                    info!(
                        "Copia de seguridad completada para '{}': {}/{}",
                        pair.name, backup_cfg.remote_path, outcome.snapshot_name
                    );
                }
                Err(RcloneError::Cancelled) => {
                    info!("Copia de seguridad cancelada para '{}'", pair.name);
                }
                Err(RcloneError::AuthExpired) => {
                    let msg = "Token de Google Drive expirado durante copia de seguridad.";
                    let db_ref = me.db.clone();
                    let pid_log = pair.id.clone();
                    let pname_log = pair.name.clone();
                    let dst_log = backup_cfg.remote_path.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = db_ref.record_activity(
                            &pid_log,
                            &pname_log,
                            "error",
                            &dst_log,
                            0,
                            "error",
                            Some(msg),
                        );
                    })
                    .await;
                    {
                        let mut cfg = me.config.write().await;
                        if let Some(p) = cfg.pairs.iter_mut().find(|p| p.id == pair_id) {
                            if let Some(ref mut b) = p.backup {
                                b.last_backup_status = Some(format!("Error: {msg}"));
                            }
                        }
                        let _ = save_config_atomic(&me.paths, &cfg);
                    }
                    let mut inner = me.inner.lock().await;
                    inner.auth_expired = true;
                }
                Err(err) => {
                    let structured = classify_rclone_error(&err, using_custom_oauth);
                    let err_summary = format!("Error: {}", structured.message);
                    let db_ref = me.db.clone();
                    let pid_log = pair.id.clone();
                    let pname_log = pair.name.clone();
                    let dst_log = backup_cfg.remote_path.clone();
                    let msg_log = format!("Copia de seguridad — {}", structured.message);
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = db_ref.record_activity(
                            &pid_log,
                            &pname_log,
                            "error",
                            &dst_log,
                            0,
                            "error",
                            Some(&msg_log),
                        );
                    })
                    .await;
                    {
                        let mut cfg = me.config.write().await;
                        if let Some(p) = cfg.pairs.iter_mut().find(|p| p.id == pair_id) {
                            if let Some(ref mut b) = p.backup {
                                b.last_backup_status = Some(err_summary);
                            }
                        }
                        let _ = save_config_atomic(&me.paths, &cfg);
                    }
                    warn!("Fallo en copia de seguridad de '{}': {}", pair.name, err);
                }
            }

            {
                let mut inner = me.inner.lock().await;
                inner.running_backup_cancels.remove(&pair_id);
                if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                    st.backup_running = false;
                }
            }
            me.emit_snapshot().await;
        });

        Ok(())
    }

    pub async fn shutdown(&self) {
        self.watcher_mgr.stop_all();
        let running_ids: Vec<String> = {
            let inner = self.inner.lock().await;
            let mut ids: HashSet<String> = inner
                .running_cancels
                .iter()
                .map(|(pid, tx)| {
                    let _ = tx.send(true);
                    pid.clone()
                })
                .collect();
            for (pid, tx) in inner.running_backup_cancels.iter() {
                let _ = tx.send(true);
                ids.insert(pid.clone());
            }
            ids.into_iter().collect()
        };
        if !running_ids.is_empty() {
            // Esperar hasta 5s para que `rclone bisync` reciba SIGTERM y limpie sus `.lck`
            self.wait_for_pairs_stopped(&running_ids, 5000).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn test_coordinator(pair: SyncPair) -> (TempDir, Arc<SyncCoordinator>) {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let db = Arc::new(HistoryDb::open(&paths.history_db_path()).unwrap());
        let secrets = Arc::new(SecretManager::with_in_memory_passphrase(None));
        let token_coord = Arc::new(OAuthTokenCoordinator::new());
        let cfg = AppConfig {
            account: None,
            pairs: vec![pair],
            settings: GlobalSettings::default(),
        };
        let (coord, _rx) = SyncCoordinator::new(paths, cfg, db, secrets, token_coord, false);
        (tmp, coord)
    }

    #[tokio::test]
    async fn concurrent_trigger_deduplicates_without_double_spawn() {
        let tmp_dirs = TempDir::new().unwrap();
        let local_dir = tmp_dirs.path().join("local");
        let remote_dir = tmp_dirs.path().join("remote");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&remote_dir).unwrap();

        let pair = SyncPair::new(
            "Atomic".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let pair_id = pair.id.clone();
        let (_tmp, coord) = test_coordinator(pair);

        // Simular un slot ya reservado para comprobar que un trigger concurrente
        // encola en `pending_reruns` en vez de lanzar un segundo job.
        {
            let mut inner = coord.inner.lock().await;
            let (tx, _rx) = watch::channel(false);
            inner.running_cancels.insert(pair_id.clone(), tx);
        }

        coord.trigger_pair_sync(pair_id.clone(), false).await;

        let inner = coord.inner.lock().await;
        assert_eq!(inner.running_cancels.len(), 1);
        assert!(inner.pending_reruns.contains(&pair_id));
    }

    #[tokio::test]
    async fn circuit_breaker_block_always_populates_pending_approval_and_unblocks_on_recheck() {
        let tmp_dirs = TempDir::new().unwrap();
        let local_dir = tmp_dirs.path().join("local");
        let remote_dir = tmp_dirs.path().join("remote");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&remote_dir).unwrap();
        fs::write(local_dir.join("doc.txt"), "hola").unwrap();

        let pair = SyncPair::new(
            "Disyuntor".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let pair_id = pair.id.clone();
        let (_tmp, coord) = test_coordinator(pair.clone());

        coord
            .finish_with_safety_block(&pair, "Carpeta temporalmente ausente".into(), None)
            .await;

        let snap = coord.snapshot().await;
        let st = snap.pair_states.get(&pair_id).unwrap();
        assert_eq!(st.status, PairRuntimeStatus::AwaitingApproval);
        let pending = st
            .pending_approval
            .as_ref()
            .expect("El disyuntor siempre debe poblar pending_approval");
        assert!(pending.is_circuit_breaker);

        // `approve_safety_deletes` debe rechazar bloqueos de disyuntor (no usar --force sin lista)
        assert!(coord.approve_safety_deletes(&pair_id).await.is_err());

        // `recheck_safety_block` debe desbloquear y reservar el slot para re-verificar
        coord.recheck_safety_block(&pair_id, false).await.unwrap();
        let snap2 = coord.snapshot().await;
        let st2 = snap2.pair_states.get(&pair_id).unwrap();
        assert!(st2.pending_approval.is_none());
        assert_ne!(st2.status, PairRuntimeStatus::AwaitingApproval);
    }

    #[tokio::test]
    async fn remove_pair_runtime_resolves_orphaned_conflicts_and_skips_sync_without_account() {
        let tmp_dirs = TempDir::new().unwrap();
        let local_dir = tmp_dirs.path().join("local");
        fs::create_dir_all(&local_dir).unwrap();

        let pair = SyncPair::new(
            "DriveReal".into(),
            local_dir.to_string_lossy().to_string(),
            "Documentos".into(), // remoto real (no local://), sin cuenta configurada
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let pair_id = pair.id.clone();
        let (_tmp, coord) = test_coordinator(pair.clone());

        // Sin cuenta conectada, trigger_pair_sync no debe reservar slot ni spawnear rclone
        coord.trigger_pair_sync(pair_id.clone(), false).await;
        {
            let inner = coord.inner.lock().await;
            assert!(inner.running_cancels.is_empty());
        }

        // Registrar conflicto huérfano y desvincular carpeta -> debe limpiar conflictos en SQLite
        coord
            .db
            .record_conflict(
                &pair_id,
                &pair.name,
                "nota.md",
                "nota.conflict-2026-12-25.md",
                "/tmp/nota.md",
                "/tmp/nota.conflict-2026-12-25.md",
            )
            .unwrap();
        assert_eq!(coord.db.count_unresolved_conflicts().unwrap(), 1);

        coord.remove_pair_runtime(&pair_id).await;
        assert_eq!(coord.db.count_unresolved_conflicts().unwrap(), 0);
    }
}
