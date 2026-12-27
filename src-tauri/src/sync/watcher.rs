use crate::config::{AppPaths, GlobalSettings, SyncPair};
use crate::sync::safety::FilterEngine;
use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use walkdir::WalkDir;

struct EchoCacheInner {
    entries: HashMap<PathBuf, (u64, i64, Instant)>,
    last_prune: Instant,
}

/// Caché de supresión de eco por ruta `(path -> (size, mtime_secs, expires_at))`.
/// Evita que descargas escritas por `rclone` disparen un bucle infinito, SIN perder
/// ediciones paralelas que el usuario realice sobre *otros* archivos durante un sync activo.
pub struct EchoSuppressionCache {
    inner: Mutex<EchoCacheInner>,
}

impl Default for EchoSuppressionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl EchoSuppressionCache {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(EchoCacheInner {
                entries: HashMap::new(),
                last_prune: Instant::now(),
            }),
        }
    }

    /// Registra los archivos escritos/tocados por `rclone` con un TTL corto (6 s).
    /// Poda entradas expiradas amortizadamente (evita O(N²) en lotes grandes).
    pub fn record_rclone_touches(&self, paths: &[PathBuf]) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let now = Instant::now();
        if guard.entries.len() > 256 || guard.last_prune.elapsed() >= Duration::from_secs(2) {
            guard.entries.retain(|_, (_, _, exp)| *exp > now);
            guard.last_prune = now;
        }
        let ttl = now + Duration::from_secs(6);

        for p in paths {
            let (size, mtime) = file_fingerprint(p).unwrap_or((0, 0));
            guard.entries.insert(p.clone(), (size, mtime, ttl));
        }
    }

    /// Devuelve `true` si el evento corresponde exactamente a la huella escrita por `rclone`.
    pub fn is_echo(&self, path: &Path) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let now = Instant::now();
        let Some((cached_size, cached_mtime, exp)) = guard.entries.get(path).copied() else {
            return false;
        };
        if exp <= now {
            guard.entries.remove(path);
            return false;
        }
        match file_fingerprint(path) {
            Some((cur_size, cur_mtime)) => {
                cur_size == cached_size && (cur_mtime - cached_mtime).abs() <= 2
            }
            None => cached_size == 0,
        }
    }
}

fn file_fingerprint(path: &Path) -> Option<(u64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some((size, mtime))
}

#[derive(Debug, Clone)]
pub enum WatcherSignal {
    PairChanged {
        pair_id: String,
        delete_events: usize,
    },
    WatchLimitReached {
        pair_id: String,
        message: String,
    },
}

enum WatcherLoopMsg {
    Fs(notify::Result<Event>),
    Stop,
}

struct ActivePairWatcher {
    msg_tx: std::sync::mpsc::Sender<WatcherLoopMsg>,
    watched_dirs_count: usize,
    fingerprint: String,
}

/// Gestiona los observadores `inotify` de todas las carpetas activas:
/// - Usa `walkdir` filtrando exclusiones (`.git/`, `node_modules/`, etc.) **antes** de registrar watches `NonRecursive`.
/// - Reinicia de forma incremental solo los pares cuya ruta o filtros cambiaron.
/// - Bloquea en `recv()` con **0 wakeups en reposo** y activa polling de debounce solo mientras hay cambios pendientes.
pub struct FolderWatcherManager {
    active: Mutex<HashMap<String, ActivePairWatcher>>,
    echo_cache: Arc<EchoSuppressionCache>,
    signal_tx: mpsc::UnboundedSender<WatcherSignal>,
}

impl FolderWatcherManager {
    pub fn new(
        echo_cache: Arc<EchoSuppressionCache>,
        signal_tx: mpsc::UnboundedSender<WatcherSignal>,
    ) -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
            echo_cache,
            signal_tx,
        }
    }

    pub fn sync_watchers(&self, paths: &AppPaths, pairs: &[SyncPair], settings: &GlobalSettings) {
        let mut guard = match self.active.lock() {
            Ok(g) => g,
            Err(_) => return,
        };

        let mut desired: HashMap<String, (&SyncPair, FilterEngine, String)> = HashMap::new();
        for pair in pairs {
            if !pair.enabled {
                continue;
            }
            let filters = FilterEngine::compile_for_pair(paths, pair, &settings.global_excludes);
            let (_, filters_hash) = filters.render_rclone_filters();
            let fp = format!("{}|{}", pair.local_path, filters_hash);
            desired.insert(pair.id.clone(), (pair, filters, fp));
        }

        // Detener solo los watchers eliminados, deshabilitados o cuyo fingerprint cambió
        let to_remove: Vec<String> = guard
            .iter()
            .filter(|(pid, w)| {
                desired
                    .get(*pid)
                    .map(|(_, _, fp)| fp != &w.fingerprint)
                    .unwrap_or(true)
            })
            .map(|(pid, _)| pid.clone())
            .collect();

        for pid in to_remove {
            if let Some(w) = guard.remove(&pid) {
                let _ = w.msg_tx.send(WatcherLoopMsg::Stop);
            }
        }

        // Iniciar únicamente los pares nuevos o modificados
        for (pid, (pair, filters, fp)) in desired {
            if guard.contains_key(&pid) {
                continue;
            }
            if let Some(w) = spawn_pair_watcher(
                pair.clone(),
                Arc::new(filters),
                fp,
                self.echo_cache.clone(),
                self.signal_tx.clone(),
            ) {
                guard.insert(pid, w);
            }
        }
    }

    pub fn watched_dir_count(&self, pair_id: &str) -> usize {
        self.active
            .lock()
            .ok()
            .and_then(|g| g.get(pair_id).map(|w| w.watched_dirs_count))
            .unwrap_or(0)
    }

    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.active.lock() {
            for (_, w) in guard.drain() {
                let _ = w.msg_tx.send(WatcherLoopMsg::Stop);
            }
        }
    }
}

fn spawn_pair_watcher(
    pair: SyncPair,
    filters: Arc<FilterEngine>,
    fingerprint: String,
    echo_cache: Arc<EchoSuppressionCache>,
    signal_tx: mpsc::UnboundedSender<WatcherSignal>,
) -> Option<ActivePairWatcher> {
    let root = PathBuf::from(&pair.local_path);
    if !root.is_dir() {
        return None;
    }

    // Recolectar directorios no excluidos ANTES de crear watches inotify (evita ENOSPC en .git / node_modules)
    let dirs_to_watch = collect_non_excluded_dirs(&root, &root, &filters);
    let watched_dirs_count = dirs_to_watch.len();

    let (msg_tx, msg_rx) = std::sync::mpsc::channel::<WatcherLoopMsg>();
    let notify_tx = msg_tx.clone();
    let pair_id = pair.id.clone();

    std::thread::spawn(move || {
        let Ok(mut watcher) = RecommendedWatcher::new(
            move |res| {
                let _ = notify_tx.send(WatcherLoopMsg::Fs(res));
            },
            NotifyConfig::default(),
        ) else {
            warn!("No se pudo inicializar inotify watcher para {}", root.display());
            return;
        };

        let mut limit_notified = false;
        for dir in &dirs_to_watch {
            if let Err(err) = watcher.watch(dir, RecursiveMode::NonRecursive) {
                if is_inotify_limit_error(&err) {
                    limit_notified = true;
                    break;
                }
                debug!("No se pudo vigilar {}: {err}", dir.display());
            }
        }

        if limit_notified {
            let _ = signal_tx.send(WatcherSignal::WatchLimitReached {
                pair_id: pair_id.clone(),
                message: "Se alcanzó el límite del kernel fs.inotify.max_user_watches. Activando sondeo local periódico. Para restaurar tiempo real: sudo sysctl -w fs.inotify.max_user_watches=524288".into(),
            });
        } else {
            info!(
                "Watcher inotify activo para {} ({} directorios vigilados, exclusiones filtradas)",
                pair.name,
                dirs_to_watch.len()
            );
        }

        // Ventana de debounce (1.2s) + quiescence check con tope máx. de 10s (evita starvation)
        let mut pending_paths: HashMap<PathBuf, Option<(u64, i64)>> = HashMap::new();
        let mut pending_deletes: HashSet<PathBuf> = HashSet::new();
        let mut first_event_at: Option<Instant> = None;
        let mut last_event_at: Option<Instant> = None;

        loop {
            // En reposo (sin pendientes): `recv()` bloqueante = 0 wakeups/s.
            // Con pendientes: `recv_timeout(250ms)` para evaluar quiescence.
            let next_msg = if pending_paths.is_empty() {
                match msg_rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => break,
                }
            } else {
                match msg_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(m) => Some(m),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            };

            match next_msg {
                Some(WatcherLoopMsg::Stop) => break,
                Some(WatcherLoopMsg::Fs(Ok(event))) => {
                    if !is_relevant_event_kind(&event.kind) {
                        continue;
                    }

                    let is_remove = matches!(event.kind, EventKind::Remove(_));
                    let is_moved_from =
                        matches!(event.kind, EventKind::Modify(ModifyKind::Name(RenameMode::From)));
                    // Incluir también carpetas movidas dentro del árbol (IN_MOVED_TO -> Modify(Name))
                    let is_dir_create_or_move = matches!(
                        event.kind,
                        EventKind::Create(CreateKind::Folder)
                            | EventKind::Create(CreateKind::Any)
                            | EventKind::Modify(ModifyKind::Name(_))
                    );

                    for path in event.paths {
                        let rel = path.strip_prefix(&root).unwrap_or(&path);
                        let path_is_dir = path.is_dir();
                        if filters.is_excluded_entry(rel, path_is_dir) || is_temp_editor_file(&path)
                        {
                            continue;
                        }

                        // Alta dinámica de subcarpetas creadas o movidas (evaluando reglas relativas a `root`)
                        if is_dir_create_or_move && path_is_dir {
                            for sub in collect_non_excluded_dirs(&path, &root, &filters) {
                                if let Err(err) = watcher.watch(&sub, RecursiveMode::NonRecursive) {
                                    if is_inotify_limit_error(&err) && !limit_notified {
                                        limit_notified = true;
                                        let _ = signal_tx.send(WatcherSignal::WatchLimitReached {
                                            pair_id: pair_id.clone(),
                                            message: "Límite de inotify alcanzado al registrar nueva subcarpeta.".into(),
                                        });
                                    }
                                }
                            }
                        }

                        // Supresión de eco por ruta + huella (no bloquea ediciones paralelas del usuario)
                        if echo_cache.is_echo(&path) {
                            debug!("Evento eco ignorado para {}", path.display());
                            continue;
                        }

                        // Contar tanto Remove como Move-Out (ej. mover a Papelera desde Nautilus/Dolphin)
                        if is_remove || (is_moved_from && !path.exists()) {
                            pending_deletes.insert(path.clone());
                        }
                        pending_paths.insert(path.clone(), file_fingerprint(&path));
                        let now = Instant::now();
                        if first_event_at.is_none() {
                            first_event_at = Some(now);
                        }
                        last_event_at = Some(now);
                    }
                }
                Some(WatcherLoopMsg::Fs(Err(err))) => {
                    if is_inotify_limit_error(&err) && !limit_notified {
                        limit_notified = true;
                        let _ = signal_tx.send(WatcherSignal::WatchLimitReached {
                            pair_id: pair_id.clone(),
                            message: "Desbordamiento de cola inotify (Q_OVERFLOW / ENOSPC).".into(),
                        });
                    }
                }
                None => {}
            }

            // Quiescence check: si pasaron >= 1.2s desde el último evento (o >= 10s desde el primero),
            // verificar estabilidad y re-chequear `echo_cache` antes de disparar sync.
            if let Some(last) = last_event_at {
                let max_wait_reached = first_event_at
                    .map(|first| first.elapsed() >= Duration::from_secs(10))
                    .unwrap_or(false);

                if !pending_paths.is_empty()
                    && (last.elapsed() >= Duration::from_millis(1200) || max_wait_reached)
                {
                    let mut still_writing = false;
                    if !max_wait_reached {
                        for (p, recorded_fp) in pending_paths.iter_mut() {
                            if !p.is_file() {
                                continue;
                            }
                            let current_fp = file_fingerprint(p);
                            if current_fp != *recorded_fp {
                                *recorded_fp = current_fp;
                                still_writing = true;
                            }
                        }
                    }

                    if still_writing {
                        // Aún se está escribiendo; extendemos ventana (hasta tope de 10s)
                        last_event_at = Some(Instant::now());
                        continue;
                    }

                    // Re-filtrar cualquier ruta que rclone haya tocado durante la ventana de debounce
                    pending_paths.retain(|p, _| !echo_cache.is_echo(p));
                    pending_deletes.retain(|p| !echo_cache.is_echo(p));

                    let has_real_changes = !pending_paths.is_empty();
                    let delete_events = pending_deletes.len();
                    pending_paths.clear();
                    pending_deletes.clear();
                    first_event_at = None;
                    last_event_at = None;

                    if has_real_changes {
                        let _ = signal_tx.send(WatcherSignal::PairChanged {
                            pair_id: pair_id.clone(),
                            delete_events,
                        });
                    }
                }
            }
        }
    });

    Some(ActivePairWatcher {
        msg_tx,
        watched_dirs_count,
        fingerprint,
    })
}

/// Recorre `scan_root` aplicando exclusiones relativas a `pair_root` ANTES de registrar
/// directorios en inotify (con `same_file_system(true)` para no cruzar montajes FUSE).
pub fn collect_non_excluded_dirs(
    scan_root: &Path,
    pair_root: &Path,
    filters: &FilterEngine,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let scan_rel = scan_root.strip_prefix(pair_root).unwrap_or(scan_root);
    if scan_root == pair_root || !filters.is_excluded(scan_rel) {
        dirs.push(scan_root.to_path_buf());
    } else {
        return dirs;
    }

    let mut it = WalkDir::new(scan_root).same_file_system(true).into_iter();
    while let Some(entry_res) = it.next() {
        let Ok(entry) = entry_res else { continue };
        if entry.path() == scan_root {
            continue;
        }
        if !entry.file_type().is_dir() {
            continue;
        }
        let rel = entry.path().strip_prefix(pair_root).unwrap_or(entry.path());
        if filters.is_excluded(rel) {
            it.skip_current_dir();
            continue;
        }
        dirs.push(entry.path().to_path_buf());
    }
    dirs
}

fn is_relevant_event_kind(kind: &EventKind) -> bool {
    match kind {
        // Priorizar IN_CLOSE_WRITE en Linux (escritura finalizada y cerrada limpiamente)
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Create(_) => true,
        EventKind::Remove(RemoveKind::File | RemoveKind::Folder | RemoveKind::Any) => true,
        EventKind::Modify(ModifyKind::Name(_)) => true,
        // Ignorar Access(Open/Read) y Modify(Metadata) ruidosos; Modify(Data) se confirma en CloseWrite/quiescence
        EventKind::Modify(ModifyKind::Data(_)) => true,
        _ => false,
    }
}

pub fn is_temp_editor_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with(".tmp")
        || name.ends_with(".part")
        || name.ends_with(".partial")
        || name.ends_with(".crdownload")
        || name.starts_with(".goutputstream-")
        || name.starts_with(".~lock.")
        || name.starts_with("~$")
        || name.ends_with('~')
}

fn is_inotify_limit_error(err: &notify::Error) -> bool {
    match &err.kind {
        notify::ErrorKind::MaxFilesWatch => true,
        notify::ErrorKind::Io(io_err) => io_err.raw_os_error() == Some(libc::ENOSPC),
        notify::ErrorKind::Generic(m) => {
            let l = m.to_lowercase();
            l.contains("no space left")
                || l.contains("enospc")
                || l.contains("overflow")
                || l.contains("max_user_watches")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn collect_dirs_skips_git_and_node_modules_before_inotify() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join(".git/objects/aa")).unwrap();
        fs::create_dir_all(tmp.path().join("node_modules/pkg/sub")).unwrap();
        fs::create_dir_all(tmp.path().join("src/components")).unwrap();

        let filters = FilterEngine::compile(&GlobalSettings::default().global_excludes, &[]);
        let dirs = collect_non_excluded_dirs(tmp.path(), tmp.path(), &filters);

        assert!(dirs.iter().any(|d| d.ends_with("src/components")));
        assert!(!dirs.iter().any(|d| d.to_string_lossy().contains(".git")));
        assert!(!dirs
            .iter()
            .any(|d| d.to_string_lossy().contains("node_modules")));
    }

    #[test]
    fn collect_dirs_respects_anchored_excludes_for_nested_subdirs() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join(".config/gnusync/nested");
        let app_dir = tmp.path().join(".config/other_app");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(&app_dir).unwrap();

        let filters = FilterEngine::compile(&["/.config/gnusync/**".to_string()], &[]);
        // Simula alta dinámica de `.config` usando `pair_root = tmp.path()`
        let dirs = collect_non_excluded_dirs(&tmp.path().join(".config"), tmp.path(), &filters);
        assert!(dirs.iter().any(|d| d.ends_with("other_app")));
        assert!(!dirs.iter().any(|d| d.to_string_lossy().contains("gnusync")));
    }

    #[test]
    fn echo_cache_suppresses_rclone_touch_but_allows_parallel_user_edit() {
        let tmp = TempDir::new().unwrap();
        let file_rclone = tmp.path().join("bajado.txt");
        let file_user = tmp.path().join("editado_por_usuario.txt");
        fs::write(&file_rclone, "desde drive").unwrap();
        fs::write(&file_user, "escrito por usuario").unwrap();

        let cache = EchoSuppressionCache::new();
        cache.record_rclone_touches(std::slice::from_ref(&file_rclone));

        assert!(cache.is_echo(&file_rclone), "descarga de rclone debe suprimirse");
        assert!(
            !cache.is_echo(&file_user),
            "edición paralela del usuario NO debe perderse"
        );

        // Si el usuario edita el mismo archivo cambiando su tamaño, ya no es eco
        fs::write(&file_rclone, "desde drive + edicion del usuario").unwrap();
        assert!(!cache.is_echo(&file_rclone));
    }

    #[test]
    fn partial_rclone_files_are_ignored_as_temporary() {
        assert!(is_temp_editor_file(Path::new("/tmp/foto.jpg.abcd1234.partial")));
        assert!(is_temp_editor_file(Path::new("/tmp/doc.part")));
        assert!(!is_temp_editor_file(Path::new("/tmp/partial_report.pdf")));
    }
}
