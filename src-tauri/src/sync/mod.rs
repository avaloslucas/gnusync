pub mod drive_poller;
pub mod engine;
pub mod safety;
pub mod watcher;

use crate::config::{save_config_atomic, AppConfig, AppPaths, GlobalSettings, SyncMode, SyncPair};
use crate::db::{ActivityEntry, HistoryDb};
use crate::error::{classify_rclone_error, ErrorCode, StructuredError};
use crate::rclone::auth::OAuthTokenCoordinator;
use crate::rclone::parser::{FileOpKind, RcloneLogEvent, SyncStats};
use crate::rclone::remote::{count_remote_google_docs, count_remote_regular_files};
use crate::rclone::RcloneError;
use crate::sync::drive_poller::{DriveChangesPoller, PollError};
use crate::sync::engine::{format_remote_target, is_local_mock_remote, run_pair_sync, EngineRunOptions};
use crate::sync::safety::{
    check_sanity_circuit_breaker, cleanup_empty_backup_dir, evaluate_dry_run_safety,
    index_backup_dir_items, inspect_local_folder, purge_expired_trash_and_logs,
    scan_local_conflict_files, verify_toctou_subset, FilterEngine, PendingSafetyApproval,
    PreSyncSummary, SanityBlockReason,
};
use crate::sync::watcher::{EchoSuppressionCache, FolderWatcherManager, WatcherSignal};
use crate::system::dbus::{SystemContextEvent, SystemContextState};
use crate::system::secrets::SecretManager;
use chrono::{DateTime, Duration as ChronoDuration, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, watch, Mutex, Notify, RwLock};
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
    pub stats: Option<SyncStats>,
    pub pending_approval: Option<PendingSafetyApproval>,
    pub watched_dirs: usize,
    pub watcher_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairSyncMeta {
    pub last_sync_at: Option<String>,
    pub skipped_gdocs_count: u64,
    pub skipped_excluded_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalSyncSnapshot {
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
    poller_reset: Arc<Notify>,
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
                    stats: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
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
            poller_reset: Arc::new(Notify::new()),
            inner: Arc::new(Mutex::new(CoordinatorInner {
                global_paused: false,
                paused_until: None,
                context_override_active: false,
                context: ctx,
                auth_expired: false,
                pair_states,
                running_cancels: HashMap::new(),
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
        self.watcher_mgr
            .sync_watchers(&self.paths, &cfg.pairs, &cfg.settings);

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
                    stats: None,
                    pending_approval: None,
                    watched_dirs: count,
                    watcher_warning: None,
                });
            entry.watched_dirs = count;
            entry.watcher_warning = None;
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

        // 3. Loop independiente para expiración de pausas temporales y purga periódica de papelera/logs
        let me_timer = self.clone();
        tokio::spawn(async move {
            let mut last_purge: Option<std::time::Instant> = None;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                me_timer.check_timed_pause_expiry().await;

                let should_purge = last_purge
                    .map(|t| t.elapsed() >= std::time::Duration::from_secs(3600))
                    .unwrap_or(true);
                if should_purge {
                    last_purge = Some(std::time::Instant::now());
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

                if has_account && !pairs.is_empty() && !me3.is_globally_blocked().await {
                    match poller
                        .poll_affected_pairs(&me3.paths, &me3.secrets, &me3.token_coord, &pairs)
                        .await
                    {
                        Ok(affected) => {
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

                    // Fallback periódico seguro si pasaron `fallback_sync_mins`
                    if last_fallback.elapsed() >= std::time::Duration::from_secs(fallback_mins * 60) {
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
    }

    async fn handle_system_context_event(self: &Arc<Self>, ev: SystemContextEvent) {
        let settings = self.config.read().await.settings.clone();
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
                if metered && settings.pause_on_metered {
                    self.cancel_all_running().await;
                } else if !metered {
                    self.trigger_all_enabled().await;
                }
            }
            SystemContextEvent::BatteryChanged {
                on_battery,
                percentage,
            } => {
                let (was_low_battery_paused, now_low_battery_paused) = {
                    let mut inner = self.inner.lock().await;
                    let was_low = settings.pause_on_low_battery
                        && inner.context.on_battery
                        && inner
                            .context
                            .battery_percentage
                            .map(|p| p <= settings.low_battery_threshold)
                            .unwrap_or(false);
                    inner.context.on_battery = on_battery;
                    inner.context.battery_percentage = percentage;
                    if !on_battery {
                        inner.context_override_active = false;
                    }
                    let now_low = settings.pause_on_low_battery
                        && on_battery
                        && percentage
                            .map(|p| p <= settings.low_battery_threshold)
                            .unwrap_or(false);
                    (was_low, now_low)
                };
                if !was_low_battery_paused && now_low_battery_paused {
                    info!("Batería baja detectada: pausando procesos rclone activos");
                    self.cancel_all_running().await;
                } else if was_low_battery_paused && !now_low_battery_paused {
                    info!("Batería recuperada/cargador conectado: reanudando sincronización");
                    self.trigger_all_enabled().await;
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
        self.cancel_all_running().await;
        self.emit_snapshot().await;
    }

    pub async fn resume_global(self: &Arc<Self>) {
        {
            let mut inner = self.inner.lock().await;
            inner.global_paused = false;
            inner.paused_until = None;
        }
        self.emit_snapshot().await;
        self.trigger_all_enabled().await;
    }

    /// Excepción en 1 clic: "Sincronizar igual ahora" sobre red medida o batería baja.
    /// Solo activa `context_override_active` si efectivamente existía una pausa contextual activa.
    pub async fn override_context_pause(self: &Arc<Self>) {
        let settings = self.config.read().await.settings.clone();
        {
            let mut inner = self.inner.lock().await;
            if Self::compute_context_pause_reason(&inner, &settings).is_some() {
                inner.context_override_active = true;
            }
            inner.global_paused = false;
            inner.paused_until = None;
        }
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
            if let Some(cancel) = inner.running_cancels.get(pair_id) {
                let _ = cancel.send(true);
            }
            if let Some(st) = inner.pair_states.get_mut(pair_id) {
                st.status = PairRuntimeStatus::Paused;
                st.status_message = Some("En pausa por el usuario".into());
                st.stats = None;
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
    }

    async fn wait_for_pairs_stopped(&self, pair_ids: &[String], timeout_ms: u64) {
        let steps = (timeout_ms / 50).max(1);
        for _ in 0..steps {
            let still_running = {
                let inner = self.inner.lock().await;
                pair_ids
                    .iter()
                    .any(|pid| inner.running_cancels.contains_key(pid))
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
            if let Some(tx) = inner.running_cancels.get(pair_id) {
                let _ = tx.send(true);
                true
            } else {
                false
            }
        };

        if was_running {
            self.wait_for_pairs_stopped(&[pair_id.to_string()], 5000)
                .await;
        }

        {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.remove(pair_id);
            inner.pending_reruns.remove(pair_id);
            inner.local_delete_bursts.remove(pair_id);
            inner.pair_states.remove(pair_id);
        }

        let _ = std::fs::remove_dir_all(self.paths.bisync_workdir(pair_id));
        let _ = std::fs::remove_file(self.paths.filter_file_path(pair_id));
        self.refresh_watchers().await;
    }

    /// Limpieza completa al desconectar la cuenta de Google Drive.
    pub async fn on_account_disconnected(&self) {
        self.watcher_mgr.stop_all();
        let running_ids: Vec<String> = {
            let mut inner = self.inner.lock().await;
            inner.pending_reruns.clear();
            inner
                .running_cancels
                .iter()
                .map(|(pid, tx)| {
                    let _ = tx.send(true);
                    pid.clone()
                })
                .collect()
        };
        if !running_ids.is_empty() {
            self.wait_for_pairs_stopped(&running_ids, 5000).await;
        }
        {
            let mut inner = self.inner.lock().await;
            inner.running_cancels.clear();
            inner.pending_reruns.clear();
            inner.local_delete_bursts.clear();
            inner.pair_states.clear();
            inner.auth_expired = false;
        }
        self.poller_reset.notify_one();
        self.emit_snapshot().await;
    }

    /// Re-inicializa watchers, poller y limpia `auth_expired` tras conectar o reconectar cuenta.
    pub async fn on_account_reconnected(self: &Arc<Self>) {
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

        // Esperar brevemente a que los procesos cancelados liberen running_cancels
        for _ in 0..60 {
            let still_running = {
                let inner = self.inner.lock().await;
                targets
                    .iter()
                    .any(|pid| inner.running_cancels.contains_key(pid))
            };
            if !still_running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        for pid in targets {
            self.trigger_pair_sync(pid, false).await;
        }
    }

    fn compute_context_pause_reason(
        inner: &CoordinatorInner,
        settings: &GlobalSettings,
    ) -> Option<String> {
        if inner.context.sleeping {
            return Some("Equipo en suspensión".into());
        }
        if inner.context_override_active {
            return None;
        }
        if settings.pause_on_metered && inner.context.on_metered_network {
            return Some("Pausado por red medida (hotspot/datos móviles)".into());
        }
        if settings.pause_on_low_battery && inner.context.on_battery {
            if let Some(pct) = inner.context.battery_percentage {
                if pct <= settings.low_battery_threshold {
                    return Some(format!("Pausado por batería baja ({pct}%)"));
                }
            }
        }
        None
    }

    async fn is_globally_blocked(&self) -> bool {
        let settings = self.config.read().await.settings.clone();
        let inner = self.inner.lock().await;
        inner.global_paused || Self::compute_context_pause_reason(&inner, &settings).is_some()
    }

    pub async fn snapshot(&self) -> GlobalSyncSnapshot {
        let (settings, pair_meta) = {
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
                        },
                    )
                })
                .collect();
            (cfg.settings.clone(), meta)
        };
        let inner = self.inner.lock().await;
        let context_reason = Self::compute_context_pause_reason(&inner, &settings);
        let unresolved_conflicts = self
            .db
            .list_unresolved_conflicts()
            .map(|v| v.len())
            .unwrap_or(0);
        let recent_activity = self.db.list_activity(15, None, None).unwrap_or_default();

        GlobalSyncSnapshot {
            global_paused: inner.global_paused,
            paused_until: inner.paused_until.map(|t| t.to_rfc3339()),
            context_paused_reason: context_reason,
            context_override_active: inner.context_override_active,
            context: inner.context.clone(),
            auth_expired: inner.auth_expired,
            pair_states: inner.pair_states.clone(),
            pair_meta,
            unresolved_conflicts,
            recent_activity,
        }
    }

    pub async fn emit_snapshot(&self) {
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
        let settings = self.config.read().await.settings.clone();
        let filters = FilterEngine::compile_for_pair(&self.paths, pair, &settings.global_excludes);
        let (_, excluded_local_count, _) =
            inspect_local_folder(Path::new(&pair.local_path), &filters)
                .map_err(|r| r.human_message())?;

        let gdocs_skipped = if is_local_mock_remote(pair) {
            0
        } else {
            count_remote_google_docs(&self.paths, &self.secrets, &pair.remote_path)
                .await
                .unwrap_or(0)
        };

        let (_tx, rx) = watch::channel(false);
        let opts = EngineRunOptions {
            dry_run: true,
            force_resync: pair.mode == SyncMode::Bidirectional && !pair.initialized,
            ..Default::default()
        };

        let outcome = run_pair_sync(
            &self.paths,
            &self.secrets,
            pair,
            &settings,
            &opts,
            rx,
            |_| {},
        )
        .await
        .map_err(|e| e.to_string())?;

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
        let (pair_opt, settings) = {
            let cfg = self.config.read().await;
            (
                cfg.pairs.iter().find(|p| p.id == pair_id).cloned(),
                cfg.settings.clone(),
            )
        };
        let Some(pair) = pair_opt else { return };
        if !pair.enabled || pair.paused {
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
                        stats: None,
                        pending_approval: None,
                        watched_dirs: 0,
                        watcher_warning: None,
                    });
                st.status = if has_until {
                    PairRuntimeStatus::PausedTimed
                } else {
                    PairRuntimeStatus::Paused
                };
                (None, true)
            } else if let Some(ctx_reason) = Self::compute_context_pause_reason(&inner, &settings) {
                let st = inner
                    .pair_states
                    .entry(pair_id.clone())
                    .or_insert_with(|| PairRuntimeState {
                        pair_id: pair_id.clone(),
                        status: PairRuntimeStatus::PausedContext,
                        status_message: None,
                        last_error: None,
                        stats: None,
                        pending_approval: None,
                        watched_dirs: 0,
                        watcher_warning: None,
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
                        stats: None,
                        pending_approval: None,
                        watched_dirs: 0,
                        watcher_warning: None,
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

    /// Ejecuta "Aprobar esta vez" desde `SafetyApprovalModal` con verificación estricta anti-TOCTOU.
    pub async fn approve_safety_deletes(self: &Arc<Self>, pair_id: &str) -> Result<(), String> {
        let (pending, pair, settings) = {
            let inner = self.inner.lock().await;
            if inner.running_cancels.contains_key(pair_id) {
                return Err("Esta carpeta ya tiene una sincronización en curso.".into());
            }
            let pending = inner
                .pair_states
                .get(pair_id)
                .and_then(|s| s.pending_approval.clone())
                .ok_or_else(|| "No hay una aprobación de seguridad pendiente para esta carpeta.".to_string())?;
            if pending.is_circuit_breaker {
                return Err("Este bloqueo es del disyuntor de seguridad (sin lista de borrados). Usá 'Re-verificar ahora' o 'Fusionar sin borrar nada'.".into());
            }
            let cfg = self.config.read().await;
            let pair = cfg
                .pairs
                .iter()
                .find(|p| p.id == pair_id)
                .cloned()
                .ok_or_else(|| "Carpeta no encontrada".to_string())?;
            (pending, pair, cfg.settings.clone())
        };

        // Cierre anti-TOCTOU: repetimos dry-run rápido y comprobamos que NO aparecieron borrados nuevos
        let (_tx, rx) = watch::channel(false);
        let dry_res = run_pair_sync(
            &self.paths,
            &self.secrets,
            &pair,
            &settings,
            &EngineRunOptions {
                dry_run: true,
                force_bypass_max_delete: true,
                ..Default::default()
            },
            rx,
            |_| {},
        )
        .await
        .map_err(|e| format!("Error validando borrados antes de ejecutar: {e}"))?;

        if let Err(unexpected) =
            verify_toctou_subset(&pending.approved_delete_set, &dry_res.dry_run_changes)
        {
            // Aparecieron borrados nuevos entre la vista y el clic: actualizar el modal y abortar
            if let Some(updated) = evaluate_dry_run_safety(
                &pair,
                &dry_res.dry_run_changes,
                pair.last_known_file_count,
                &settings,
            ) {
                let mut inner = self.inner.lock().await;
                if let Some(st) = inner.pair_states.get_mut(pair_id) {
                    st.pending_approval = Some(updated);
                    st.status = PairRuntimeStatus::AwaitingApproval;
                }
            }
            self.emit_snapshot().await;
            return Err(format!(
                "Protección anti-TOCTOU: aparecieron {} borrados nuevos que no estaban en tu aprobación anterior. Revisá la lista actualizada.",
                unexpected.len()
            ));
        }

        // Reservar slot atómicamente, limpiar bloqueo y ejecutar con --force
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
                st.status_message = Some("Ejecutando borrados aprobados…".into());
            }
            cancel_rx
        };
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
            let (local_count, _, current_dev) =
                inspect_local_folder(Path::new(&pair.local_path), &filters)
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
        let (pair, settings) = {
            let cfg = self.config.read().await;
            match cfg.pairs.iter().find(|p| p.id == pair_id).cloned() {
                Some(p) => (p, cfg.settings.clone()),
                None => {
                    let mut inner = self.inner.lock().await;
                    inner.running_cancels.remove(&pair_id);
                    inner.pending_reruns.remove(&pair_id);
                    return None;
                }
            }
        };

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
                    stats: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
                });
            st.status = PairRuntimeStatus::Syncing;
            st.status_message = Some("Preparando sincronización…".into());
            st.last_error = None;
            burst
        };
        self.emit_snapshot().await;

        let filters = FilterEngine::compile_for_pair(&self.paths, &pair, &settings.global_excludes);

        // Capa 2: Disyuntor pre-sync en spawn_blocking para no bloquear hilos async de Tokio
        let local_path_pre = std::path::PathBuf::from(&pair.local_path);
        let filters_pre =
            FilterEngine::compile_for_pair(&self.paths, &pair, &settings.global_excludes);
        let local_check =
            tokio::task::spawn_blocking(move || inspect_local_folder(&local_path_pre, &filters_pre))
                .await
                .unwrap_or_else(|_| Err(SanityBlockReason::LocalMissing(pair.local_path.clone())));
        let (local_count, excluded_count, dev_id) = match local_check {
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
                count_remote_regular_files(&self.paths, &self.secrets, &target)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };

            if let Err(reason) =
                check_sanity_circuit_breaker(&pair, local_count, dev_id, remote_count)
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
                        pair.last_known_file_count.max(local_count),
                        &settings,
                    ) {
                        let msg = pending.reason.clone();
                        self.finish_with_safety_block(&pair, msg, Some(pending))
                            .await;
                        return None;
                    }
                }
                Err(err) => {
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

        let reduced_transfers = {
            let inner = self.inner.lock().await;
            inner.context.on_battery
        };

        let opts = EngineRunOptions {
            dry_run: false,
            force_resync,
            force_bypass_max_delete,
            safe_merge_only,
            reduced_transfers,
        };

        let ui_sink = self.ui_sink.read().await.clone();
        let db_ref = self.db.clone();
        let pair_id_ev = pair.id.clone();
        let pair_name_ev = pair.name.clone();

        // Serializar refresh OAuth antes de spawnear rclone (previene races reescribiendo rclone.conf)
        let using_custom_oauth = {
            let cfg = self.config.read().await;
            cfg.account
                .as_ref()
                .map(|a| a.using_custom_oauth)
                .unwrap_or(false)
        };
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
                {
                    let mut inner = self.inner.lock().await;
                    inner.running_cancels.remove(&pair_id);
                    inner.auth_expired = true;
                    if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                        st.status = PairRuntimeStatus::Error;
                        st.status_message = Some(structured.message.clone());
                        st.last_error = Some(structured);
                        st.stats = None;
                    }
                }
                self.emit_snapshot().await;
                return None;
            }
        }

        let echo_cache_ev = self.echo_cache.clone();
        let local_root_ev = std::path::PathBuf::from(&pair.local_path);
        let track_live_echo = matches!(pair.mode, SyncMode::Bidirectional | SyncMode::DownloadMirror);
        let is_download_mirror = pair.mode == SyncMode::DownloadMirror;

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
                    // Registrar en tiempo real en `echo_cache` mientras rclone escribe en disco
                    if track_live_echo && !object.is_empty() {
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
                        FileOpKind::Conflict => "conflict",
                        FileOpKind::Skipped => "info",
                    };
                    let _ = db_ref.record_activity(
                        &pair_id_ev,
                        &pair_name_ev,
                        action_str,
                        &object,
                        size,
                        "ok",
                        Some(&message),
                    );
                }
                _ => {}
            },
        )
        .await;

        match result {
            Ok(outcome) => {
                // Registrar archivos tocados por rclone en el caché de eco por ruta
                if !outcome.touched_local_paths.is_empty() {
                    self.echo_cache
                        .record_rclone_touches(&outcome.touched_local_paths);
                }

                // Indexar cualquier archivo movido a la Papelera de Recuperación local (--backup-dir1)
                // y limpiar el directorio timestamped si quedó vacío.
                if let Some(bdir) = &outcome.backup_dir_used {
                    let backed = index_backup_dir_items(&self.db, &pair, bdir);
                    if backed > 0 {
                        info!(
                            "{backed} archivos desplazados resguardados en Papelera de Recuperación para {}",
                            pair.name
                        );
                    } else {
                        cleanup_empty_backup_dir(bdir);
                    }
                }

                // Escanear conflictos nuevos generados por bisync
                let conflicts = scan_local_conflict_files(&pair, &filters);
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

                // Actualizar conteo post-sync en spawn_blocking y cachear conteo de Google Docs (cada 30 min)
                let local_path_post = std::path::PathBuf::from(&pair.local_path);
                let filters_post =
                    FilterEngine::compile_for_pair(&self.paths, &pair, &settings.global_excludes);
                let (post_count, post_excluded, post_dev) = tokio::task::spawn_blocking(move || {
                    inspect_local_folder(&local_path_post, &filters_post)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or((local_count, excluded_count, dev_id));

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
                    let counted = count_remote_google_docs(&self.paths, &self.secrets, &pair.remote_path)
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
                        let used_copy_fallback = safe_merge_only
                            || (pair.mode == SyncMode::Bidirectional && pair.protect_deletes);
                        if !used_copy_fallback {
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
                        || Self::compute_context_pause_reason(&inner, &settings).is_some();

                    if wants_rerun && !blocked {
                        // Mantener el slot reservado atómicamente para la re-ejecución inmediata
                        let (new_tx, new_rx) = watch::channel(false);
                        inner.running_cancels.insert(pair_id.clone(), new_tx);
                        if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                            st.status = PairRuntimeStatus::Queued;
                            st.status_message = Some("Sincronizando cambios pendientes…".into());
                            st.stats = None;
                        }
                        Some(new_rx)
                    } else {
                        inner.running_cancels.remove(&pair_id);
                        if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                            st.status = PairRuntimeStatus::Idle;
                            st.status_message = None;
                            st.last_error = None;
                            st.stats = None;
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
                        ..Default::default()
                    },
                    cancel_rx,
                    |_| {},
                )
                .await;

                let pending = match dry_res {
                    Ok(dry) => evaluate_dry_run_safety(
                        &pair,
                        &dry.dry_run_changes,
                        pair.last_known_file_count.max(local_count),
                        &settings,
                    ),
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
                    inner.auth_expired = true;
                    if let Some(st) = inner.pair_states.get_mut(&pair_id) {
                        st.status = PairRuntimeStatus::Error;
                        st.status_message = Some(structured.message.clone());
                        st.last_error = Some(structured);
                        st.stats = None;
                    }
                }
                self.emit_snapshot().await;
                self.notify(
                    "Sesión de Google Drive expirada",
                    "Abrí GNUSync para reconectar tu cuenta en 1 clic.",
                )
                .await;
            }
            Err(err) => {
                let raw_msg = err.to_string();
                let is_cancelled = raw_msg.contains("pausada o cancelada");
                let structured = classify_rclone_error(&err, using_custom_oauth);

                let already_offline = {
                    let inner = self.inner.lock().await;
                    inner
                        .pair_states
                        .get(&pair_id)
                        .map(|s| s.status == PairRuntimeStatus::Offline)
                        .unwrap_or(false)
                };

                if !is_cancelled
                    && !(structured.code == ErrorCode::NetworkOffline && already_offline)
                {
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
                        if is_cancelled {
                            st.status = PairRuntimeStatus::Paused;
                            st.last_error = None;
                        } else if structured.code == ErrorCode::NetworkOffline {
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
                        st.stats = None;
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
                    stats: None,
                    pending_approval: None,
                    watched_dirs: 0,
                    watcher_warning: None,
                });
            st.status = PairRuntimeStatus::AwaitingApproval;
            st.status_message = Some(reason.clone());
            st.stats = None;
            st.pending_approval = Some(resolved_pending);
        }
        self.emit_snapshot().await;
        self.notify("Escudo Anti-Borrado activado", &format!("{}: {reason}", pair.name))
            .await;
    }

    pub async fn shutdown(&self) {
        self.watcher_mgr.stop_all();
        self.cancel_all_running().await;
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
}
