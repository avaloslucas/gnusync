use crate::config::{AppPaths, GlobalSettings, SyncMode, SyncPair};
use crate::rclone::auth::REMOTE_NAME;
use crate::rclone::parser::{parse_json_log_line, DryRunChange, FileOpKind, RcloneLogEvent, SyncStats};
use crate::rclone::{build_rclone_command, RcloneError};
use crate::sync::safety::{compute_rclone_max_delete, resolve_exdev_safe_backup_dir, FilterEngine};
use crate::system::secrets::{sanitize_secrets, SecretManager};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

#[derive(Clone)]
pub struct EngineRunOptions {
    pub dry_run: bool,
    pub force_resync: bool,
    /// Permite --force SOLO tras superar el cierre anti-TOCTOU del Modal de Aprobación
    pub force_bypass_max_delete: bool,
    /// Fuerza modo "Fusionar sin borrar nada" (doble copy --update)
    pub safe_merge_only: bool,
    /// Cuando la cuenta usa credenciales OAuth propias (API Propia), habilita pacer rápido.
    pub using_custom_oauth: bool,
    /// Motor de filtros ya compilado para evitar recompilar `GlobSet` por cada llamada.
    pub precompiled_filters: Option<Arc<FilterEngine>>,
    /// Slot opcional para informar `backup_dir` al llamador incluso si `rclone` termina en error.
    pub backup_dir_out: Option<Arc<StdMutex<Option<PathBuf>>>>,
}

impl Default for EngineRunOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            force_resync: false,
            force_bypass_max_delete: false,
            safe_merge_only: false,
            using_custom_oauth: false,
            precompiled_filters: None,
            backup_dir_out: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineRunOutcome {
    pub dry_run_changes: Vec<DryRunChange>,
    pub touched_local_paths: Vec<PathBuf>,
    pub backup_dir_used: Option<PathBuf>,
    pub filters_hash: String,
    pub used_resync: bool,
    pub conflicts_detected: usize,
    pub files_transferred: u64,
    pub last_stats: Option<SyncStats>,
}

/// Resuelve el destino remoto de rclone.
/// En producción: `gdrive:<remote_path>`.
/// En tests de integración: `local://<ruta>` apunta directamente al directorio en `/tmp`.
pub fn format_remote_target(pair: &SyncPair) -> String {
    if let Some(local_mock) = pair.remote_path.strip_prefix("local://") {
        return local_mock.to_string();
    }
    let clean = pair.remote_path.trim_matches('/');
    if clean.is_empty() {
        format!("{REMOTE_NAME}:")
    } else {
        format!("{REMOTE_NAME}:{clean}")
    }
}

pub fn is_local_mock_remote(pair: &SyncPair) -> bool {
    pair.remote_path.starts_with("local://")
}

/// Ejecuta una sincronización real o simulada (`--dry-run`) para un `SyncPair`,
/// streameando eventos en vivo vía `on_event` y soportando cancelación limpia (`cancel_rx`).
pub async fn run_pair_sync<F>(
    paths: &AppPaths,
    secrets: &SecretManager,
    pair: &SyncPair,
    settings: &GlobalSettings,
    opts: &EngineRunOptions,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_event: F,
) -> Result<EngineRunOutcome, RcloneError>
where
    F: FnMut(RcloneLogEvent),
{
    let owned_filters;
    let filters: &FilterEngine = match opts.precompiled_filters.as_deref() {
        Some(f) => f,
        None => {
            owned_filters = FilterEngine::compile_for_pair(paths, pair, &settings.global_excludes);
            &owned_filters
        }
    };
    let (filter_file, filters_hash) = filters.write_filter_file(paths, &pair.id)?;
    let filters_changed = pair
        .filters_hash
        .as_deref()
        .map(|h| h != filters_hash)
        .unwrap_or(false);

    let remote_target = format_remote_target(pair);
    let local_target = pair.local_path.clone();
    let is_mock = is_local_mock_remote(pair);

    let backup_dir = if !opts.dry_run
        && matches!(pair.mode, SyncMode::Bidirectional | SyncMode::DownloadMirror)
        && !pair.protect_deletes
        && !opts.safe_merge_only
    {
        resolve_exdev_safe_backup_dir(paths, pair)?
    } else {
        None
    };

    if let Some(ref slot) = opts.backup_dir_out {
        if let Ok(mut guard) = slot.lock() {
            *guard = backup_dir.clone();
        }
    }

    // Caso especial 1: "Proteger contra borrados" en Bidireccional o "Fusionar sin borrar"
    // Implementado con `rclone copy --update` respetando la dirección del modo configurado
    if (pair.mode == SyncMode::Bidirectional && pair.protect_deletes) || opts.safe_merge_only {
        let mut combined = EngineRunOutcome {
            dry_run_changes: Vec::new(),
            touched_local_paths: Vec::new(),
            backup_dir_used: None,
            filters_hash: filters_hash.clone(),
            used_resync: false,
            conflicts_detected: 0,
            files_transferred: 0,
            last_stats: None,
        };

        let do_upload = matches!(
            pair.mode,
            SyncMode::Bidirectional | SyncMode::UploadMirror | SyncMode::UploadBackup
        );
        let do_download = matches!(
            pair.mode,
            SyncMode::Bidirectional | SyncMode::DownloadMirror
        );

        // Pasada 1: Local -> Remote
        if do_upload {
            let args_up = build_copy_args(
                &local_target,
                &remote_target,
                &filter_file,
                settings,
                opts,
                is_mock,
                true,
            );
            let res1 = execute_streaming_rclone(
                paths,
                secrets,
                &args_up,
                &pair.local_path,
                false,
                &mut cancel_rx,
                &mut on_event,
            )
            .await?;
            combined.dry_run_changes.extend(res1.dry_run_changes);
            combined.files_transferred += res1.files_transferred;
            combined.last_stats = res1.last_stats;
        }

        // Pasada 2: Remote -> Local
        if do_download {
            let args_down = build_copy_args(
                &remote_target,
                &local_target,
                &filter_file,
                settings,
                opts,
                is_mock,
                true,
            );
            let res2 = execute_streaming_rclone(
                paths,
                secrets,
                &args_down,
                &pair.local_path,
                true,
                &mut cancel_rx,
                &mut on_event,
            )
            .await?;
            combined.dry_run_changes.extend(res2.dry_run_changes);
            combined.touched_local_paths.extend(res2.touched_local_paths);
            combined.files_transferred += res2.files_transferred;
            if res2.last_stats.is_some() {
                combined.last_stats = res2.last_stats;
            }
        }

        return Ok(combined);
    }

    let mut used_resync = false;
    let args = match pair.mode {
        SyncMode::Bidirectional => {
            let need_resync = !pair.initialized || filters_changed || opts.force_resync;
            used_resync = need_resync;
            build_bisync_args(
                paths,
                pair,
                &local_target,
                &remote_target,
                &filter_file,
                backup_dir.as_deref(),
                settings,
                opts,
                need_resync,
                is_mock,
            )
        }
        SyncMode::UploadMirror => {
            if pair.protect_deletes {
                build_copy_args(
                    &local_target,
                    &remote_target,
                    &filter_file,
                    settings,
                    opts,
                    is_mock,
                    false,
                )
            } else {
                build_unidirectional_sync_args(
                    &local_target,
                    &remote_target,
                    &filter_file,
                    None,
                    &pair.mode,
                    pair.last_known_file_count,
                    settings,
                    opts,
                    is_mock,
                )
            }
        }
        SyncMode::UploadBackup => build_copy_args(
            &local_target,
            &remote_target,
            &filter_file,
            settings,
            opts,
            is_mock,
            false,
        ),
        SyncMode::DownloadMirror => {
            if pair.protect_deletes {
                build_copy_args(
                    &remote_target,
                    &local_target,
                    &filter_file,
                    settings,
                    opts,
                    is_mock,
                    true,
                )
            } else {
                build_unidirectional_sync_args(
                    &remote_target,
                    &local_target,
                    &filter_file,
                    backup_dir.as_deref(),
                    &pair.mode,
                    pair.last_known_file_count,
                    settings,
                    opts,
                    is_mock,
                )
            }
        }
    };

    let mut res = execute_streaming_rclone(
        paths,
        secrets,
        &args,
        &pair.local_path,
        matches!(pair.mode, SyncMode::Bidirectional | SyncMode::DownloadMirror),
        &mut cancel_rx,
        &mut on_event,
    )
    .await?;

    res.backup_dir_used = backup_dir;
    res.filters_hash = filters_hash;
    res.used_resync = used_resync;
    Ok(res)
}

#[allow(clippy::too_many_arguments)]
fn build_bisync_args(
    paths: &AppPaths,
    pair: &SyncPair,
    local_target: &str,
    remote_target: &str,
    filter_file: &Path,
    backup_dir: Option<&Path>,
    settings: &GlobalSettings,
    opts: &EngineRunOptions,
    need_resync: bool,
    is_mock: bool,
) -> Vec<String> {
    let workdir = paths.bisync_workdir(&pair.id);
    let mut args = vec![
        "bisync".to_string(),
        local_target.to_string(),
        remote_target.to_string(),
        "--workdir".to_string(),
        workdir.to_string_lossy().to_string(),
        "--filters-file".to_string(),
        filter_file.to_string_lossy().to_string(),
        "--conflict-resolve".to_string(),
        "newer".to_string(),
        "--conflict-loser".to_string(),
        "pathname".to_string(),
        "--conflict-suffix".to_string(),
        "conflict-{DateOnly}".to_string(),
        "--recover".to_string(),
        "--resilient".to_string(),
        "--max-lock".to_string(),
        "2m".to_string(),
        "--create-empty-src-dirs".to_string(),
        "--use-json-log".to_string(),
        "--stats".to_string(),
        "1s".to_string(),
        "-v".to_string(),
    ];

    if need_resync {
        args.push("--resync".to_string());
        args.push("--resync-mode".to_string());
        args.push("newer".to_string());
    } else {
        // `--track-renames` solo en ejecuciones normales (incompatible con --resync)
        args.push("--track-renames".to_string());
        args.push("--track-renames-strategy".to_string());
        args.push("hash,modtime,leaf".to_string());
    }

    if let Some(bdir) = backup_dir {
        args.push("--backup-dir1".to_string());
        args.push(bdir.to_string_lossy().to_string());
    }

    if opts.force_bypass_max_delete || opts.dry_run {
        // En `--dry-run` no se modifica ningún archivo; pasar `--force` evita que
        // bisync aborte antes de enumerar todos los borrados propuestos.
        args.push("--force".to_string());
    } else if !need_resync {
        if let Some(pct) = compute_rclone_max_delete(
            &SyncMode::Bidirectional,
            pair.last_known_file_count,
            settings,
        ) {
            args.push("--max-delete".to_string());
            args.push(pct.to_string());
        }
    }

    if opts.dry_run {
        args.push("--dry-run".to_string());
    }

    append_common_drive_and_perf_flags(&mut args, settings, opts, is_mock);
    args
}

#[allow(clippy::too_many_arguments)]
fn build_unidirectional_sync_args(
    src: &str,
    dst: &str,
    filter_file: &Path,
    backup_dir: Option<&Path>,
    mode: &SyncMode,
    known_files: u64,
    settings: &GlobalSettings,
    opts: &EngineRunOptions,
    is_mock: bool,
) -> Vec<String> {
    let mut args = vec![
        "sync".to_string(),
        src.to_string(),
        dst.to_string(),
        "--filter-from".to_string(),
        filter_file.to_string_lossy().to_string(),
        "--track-renames".to_string(),
        "--track-renames-strategy".to_string(),
        "hash,modtime,leaf".to_string(),
        "--use-json-log".to_string(),
        "--stats".to_string(),
        "1s".to_string(),
        "-v".to_string(),
    ];

    if let Some(bdir) = backup_dir {
        args.push("--backup-dir".to_string());
        args.push(bdir.to_string_lossy().to_string());
    }

    if !opts.force_bypass_max_delete && !opts.dry_run {
        if let Some(limit) = compute_rclone_max_delete(mode, known_files, settings) {
            args.push("--max-delete".to_string());
            args.push(limit.to_string());
        }
    }

    if opts.dry_run {
        args.push("--dry-run".to_string());
    }

    append_common_drive_and_perf_flags(&mut args, settings, opts, is_mock);
    args
}

fn build_copy_args(
    src: &str,
    dst: &str,
    filter_file: &Path,
    settings: &GlobalSettings,
    opts: &EngineRunOptions,
    is_mock: bool,
    update_only: bool,
) -> Vec<String> {
    let mut args = vec![
        "copy".to_string(),
        src.to_string(),
        dst.to_string(),
        "--filter-from".to_string(),
        filter_file.to_string_lossy().to_string(),
        "--use-json-log".to_string(),
        "--stats".to_string(),
        "1s".to_string(),
        "-v".to_string(),
    ];

    if update_only {
        args.push("--update".to_string());
    }
    if opts.dry_run {
        args.push("--dry-run".to_string());
    }

    append_common_drive_and_perf_flags(&mut args, settings, opts, is_mock);
    args
}

fn append_common_drive_and_perf_flags(
    args: &mut Vec<String>,
    settings: &GlobalSettings,
    opts: &EngineRunOptions,
    is_mock: bool,
) {
    let transfers = settings.transfers.clamp(1, 16);
    let checkers = settings.checkers.max(transfers * 2).clamp(8, 32);
    args.push("--transfers".to_string());
    args.push(transfers.to_string());
    args.push("--checkers".to_string());
    args.push(checkers.to_string());

    if let Some(bw) = settings
        .bandwidth_limit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--bwlimit".to_string());
        args.push(bw.to_string());
    }

    if !is_mock {
        args.push("--fast-list".to_string());
        args.push("--drive-skip-gdocs".to_string());
        args.push("--drive-use-trash=true".to_string());
        args.push("--drive-chunk-size".to_string());
        args.push(settings.drive_chunk_size.clone());
        args.push("--drive-upload-cutoff".to_string());
        args.push(settings.drive_chunk_size.clone());
        if opts.using_custom_oauth {
            args.push("--drive-pacer-min-sleep".to_string());
            args.push("10ms".to_string());
            args.push("--drive-pacer-burst".to_string());
            args.push("200".to_string());
        }
    }
}

async fn execute_streaming_rclone<F>(
    paths: &AppPaths,
    secrets: &SecretManager,
    args: &[String],
    local_root: &str,
    track_local_touches: bool,
    cancel_rx: &mut watch::Receiver<bool>,
    on_event: &mut F,
) -> Result<EngineRunOutcome, RcloneError>
where
    F: FnMut(RcloneLogEvent),
{
    let mut cmd = build_rclone_command(paths, secrets, args)?;
    // Los logs NDJSON de rclone van por stderr; redirigir stdout a /dev/null evita
    // cualquier deadlock si rclone escribiera >64KB en stdout sin consumidor.
    cmd.stdout(Stdio::null());
    let mut child = cmd.spawn()?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| RcloneError::Parse("No se pudo capturar stderr de rclone".into()))?;

    let mut reader = BufReader::new(stderr).lines();

    let mut dry_run_changes = Vec::new();
    let mut touched_local_paths = Vec::new();
    let mut conflicts_detected = 0usize;
    let mut files_transferred = 0u64;
    let mut last_stats = None;
    let mut auth_expired = false;
    let mut max_delete_exceeded = false;
    let mut error_lines = Vec::new();

    loop {
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    graceful_terminate_child(&mut child).await;
                    return Err(RcloneError::CommandFailed {
                        code: None,
                        message: "Sincronización pausada o cancelada por el usuario".into(),
                    });
                }
            }
            line_res = reader.next_line() => {
                match line_res? {
                    Some(line) => {
                        if let Some(ev) = parse_json_log_line(&line) {
                            match &ev {
                                RcloneLogEvent::Stats(s) => {
                                    last_stats = Some(s.clone());
                                }
                                RcloneLogEvent::DryRun(c) => {
                                    dry_run_changes.push(c.clone());
                                }
                                RcloneLogEvent::ConflictDetected { .. } => {
                                    conflicts_detected += 1;
                                }
                                RcloneLogEvent::FileOp { kind, object, .. } => {
                                    if matches!(kind, FileOpKind::Copied | FileOpKind::Uploaded | FileOpKind::Downloaded) {
                                        files_transferred += 1;
                                    }
                                    // Nunca registrar `Uploaded` como toque local (rclone solo leyó el archivo)
                                    if track_local_touches
                                        && !object.is_empty()
                                        && !matches!(kind, FileOpKind::Uploaded | FileOpKind::Skipped)
                                    {
                                        touched_local_paths.push(Path::new(local_root).join(object));
                                    }
                                }
                                RcloneLogEvent::AuthExpired(_) => {
                                    auth_expired = true;
                                }
                                RcloneLogEvent::MaxDeleteExceeded(_) => {
                                    max_delete_exceeded = true;
                                }
                                RcloneLogEvent::Error(m) => {
                                    if error_lines.len() < 8 && !error_lines.contains(m) {
                                        error_lines.push(m.clone());
                                    }
                                }
                                RcloneLogEvent::Info(_) => {}
                            }
                            on_event(ev);
                        }
                    }
                    None => break,
                }
            }
        }
    }

    let status = child.wait().await?;

    if auth_expired {
        return Err(RcloneError::AuthExpired);
    }
    if max_delete_exceeded {
        return Err(RcloneError::MaxDeleteExceeded);
    }

    if !status.success() {
        let pass_opt = secrets.config_passphrase();
        let redact_list: Vec<&str> = pass_opt.as_deref().into_iter().collect();
        let raw_msg = if error_lines.is_empty() {
            format!("rclone terminó con código {:?}", status.code())
        } else {
            error_lines.join(" | ")
        };
        return Err(RcloneError::CommandFailed {
            code: status.code(),
            message: sanitize_secrets(&raw_msg, &redact_list),
        });
    }

    Ok(EngineRunOutcome {
        dry_run_changes,
        touched_local_paths,
        backup_dir_used: None,
        filters_hash: String::new(),
        used_resync: false,
        conflicts_detected,
        files_transferred,
        last_stats,
    })
}

/// Detiene `rclone` enviando primero `SIGTERM` (permite limpiar `.lck` de `bisync`)
/// y escalando a `SIGKILL` solo si no sale dentro de 4 segundos.
async fn graceful_terminate_child(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        if tokio::time::timeout(std::time::Duration::from_secs(4), child.wait())
            .await
            .is_ok()
        {
            return;
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn test_env() -> (TempDir, AppPaths, SecretManager) {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let secrets = SecretManager::with_in_memory_passphrase(None);
        (tmp, paths, secrets)
    }

    #[tokio::test]
    async fn integration_bisync_bidirectional_rename_and_filter_resync() {
        let (tmp, paths, secrets) = test_env();
        let local_dir = tmp.path().join("local");
        let remote_dir = tmp.path().join("remote");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&remote_dir).unwrap();

        fs::write(local_dir.join("solo_local.txt"), "hola desde pc").unwrap();
        fs::write(remote_dir.join("solo_drive.txt"), "hola desde drive").unwrap();

        let mut pair = SyncPair::new(
            "TestBisync".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let settings = GlobalSettings::default();
        let (_tx, rx) = watch::channel(false);

        // 1. Primera sincronización (resync inicial fusiona ambos lados sin borrar)
        let res1 = run_pair_sync(
            &paths,
            &secrets,
            &pair,
            &settings,
            &EngineRunOptions::default(),
            rx.clone(),
            |_| {},
        )
        .await
        .expect("bisync inicial debe funcionar");
        assert!(res1.used_resync);
        assert!(local_dir.join("solo_drive.txt").exists());
        assert!(remote_dir.join("solo_local.txt").exists());

        pair.initialized = true;
        pair.filters_hash = Some(res1.filters_hash);
        pair.last_known_file_count = 2;

        // 2. Sync normal bidireccional con edición y archivo nuevo
        fs::write(local_dir.join("nuevo.txt"), "contenido nuevo").unwrap();
        let res2 = run_pair_sync(
            &paths,
            &secrets,
            &pair,
            &settings,
            &EngineRunOptions::default(),
            rx.clone(),
            |_| {},
        )
        .await
        .expect("bisync normal debe propagar cambios");
        assert!(!res2.used_resync);
        assert_eq!(
            fs::read_to_string(remote_dir.join("nuevo.txt")).unwrap(),
            "contenido nuevo"
        );

        // 3. Cambio de exclusiones dispara auto-resync controlado sin fallar por .md5
        pair.excludes.push("*.ignored".into());
        fs::write(local_dir.join("skip.ignored"), "no subir").unwrap();
        let res3 = run_pair_sync(
            &paths,
            &secrets,
            &pair,
            &settings,
            &EngineRunOptions::default(),
            rx,
            |_| {},
        )
        .await
        .expect("cambio de filtros debe ejecutar auto-resync seguro");
        assert!(res3.used_resync);
        assert!(!remote_dir.join("skip.ignored").exists());
    }

    #[tokio::test]
    async fn integration_protect_deletes_bidirectional_never_deletes_or_stalls() {
        let (tmp, paths, secrets) = test_env();
        let local_dir = tmp.path().join("local");
        let remote_dir = tmp.path().join("remote");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&remote_dir).unwrap();

        fs::write(local_dir.join("a.txt"), "uno").unwrap();
        fs::write(remote_dir.join("b.txt"), "dos").unwrap();

        let pair = SyncPair::new(
            "Protegida".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::Bidirectional,
            true, // protect_deletes ON
            vec![],
        );
        let settings = GlobalSettings::default();
        let (_tx, rx) = watch::channel(false);

        run_pair_sync(
            &paths,
            &secrets,
            &pair,
            &settings,
            &EngineRunOptions::default(),
            rx.clone(),
            |_| {},
        )
        .await
        .unwrap();

        assert!(local_dir.join("b.txt").exists());
        assert!(remote_dir.join("a.txt").exists());

        // Borramos a.txt en local y agregamos c.txt -> NO debe borrar a.txt en remoto y c.txt debe subir
        fs::remove_file(local_dir.join("a.txt")).unwrap();
        fs::write(local_dir.join("c.txt"), "tres").unwrap();

        run_pair_sync(
            &paths,
            &secrets,
            &pair,
            &settings,
            &EngineRunOptions::default(),
            rx,
            |_| {},
        )
        .await
        .unwrap();

        assert!(remote_dir.join("a.txt").exists(), "no debe propagar borrado");
        assert!(remote_dir.join("c.txt").exists(), "debe seguir subiendo nuevos");
    }

    #[tokio::test]
    async fn integration_unidirectional_mirror_and_backup() {
        let (tmp, paths, secrets) = test_env();
        let local_dir = tmp.path().join("local");
        let remote_dir = tmp.path().join("remote");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&remote_dir).unwrap();

        fs::write(local_dir.join("keep.txt"), "v1").unwrap();
        fs::write(remote_dir.join("extra_remote.txt"), "viejo").unwrap();

        let settings = GlobalSettings::default();
        let (_tx, rx) = watch::channel(false);

        // UploadBackup (copy): NO borra extra_remote.txt
        let backup_pair = SyncPair::new(
            "Respaldo".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::UploadBackup,
            false,
            vec![],
        );
        run_pair_sync(
            &paths,
            &secrets,
            &backup_pair,
            &settings,
            &EngineRunOptions::default(),
            rx.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert!(remote_dir.join("keep.txt").exists());
        assert!(remote_dir.join("extra_remote.txt").exists());

        // UploadMirror (sync): replica borrando extra_remote.txt
        let mirror_pair = SyncPair::new(
            "Espejo".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::UploadMirror,
            false,
            vec![],
        );
        run_pair_sync(
            &paths,
            &secrets,
            &mirror_pair,
            &settings,
            &EngineRunOptions::default(),
            rx,
            |_| {},
        )
        .await
        .unwrap();
        assert!(remote_dir.join("keep.txt").exists());
        assert!(!remote_dir.join("extra_remote.txt").exists());
    }

    #[tokio::test]
    async fn integration_bisync_home_directory_containing_gnusync_dirs_succeeds() {
        let tmp = TempDir::new().unwrap();
        let fake_home = tmp.path().join("home_user");
        let remote_dir = tmp.path().join("remote");
        fs::create_dir_all(&fake_home).unwrap();
        fs::create_dir_all(&remote_dir).unwrap();

        let paths = AppPaths {
            config_dir: fake_home.join(".config/gnusync"),
            data_dir: fake_home.join(".local/share/gnusync"),
            cache_dir: fake_home.join(".cache/gnusync"),
        };
        paths.ensure_dirs().unwrap();
        fs::write(paths.config_dir.join("config.json"), r#"{"secret":"no-sync"}"#).unwrap();
        fs::create_dir_all(fake_home.join(".stfolder")).unwrap();
        fs::write(
            fake_home.join(".stfolder/syncthing-folder-991605.txt"),
            "oculto",
        )
        .unwrap();
        fs::write(fake_home.join(".bashrc"), "oculto raiz").unwrap();
        fs::write(fake_home.join("archivo.txt"), "hola home").unwrap();

        let secrets = SecretManager::with_in_memory_passphrase(None);
        let pair = SyncPair::new(
            "home_user".into(),
            fake_home.to_string_lossy().to_string(),
            format!("local://{}", remote_dir.display()),
            SyncMode::Bidirectional,
            false,
            vec![".*".into()],
        );
        let settings = GlobalSettings::default();
        let (_tx, rx) = watch::channel(false);

        let res = run_pair_sync(
            &paths,
            &secrets,
            &pair,
            &settings,
            &EngineRunOptions::default(),
            rx,
            |_| {},
        )
        .await
        .expect("bisync de carpeta que contiene dirs internos de GNUSync debe funcionar sin overlap");

        assert!(res.used_resync);
        assert!(remote_dir.join("archivo.txt").exists());
        assert!(
            !remote_dir.join(".config/gnusync/config.json").exists(),
            "no debe subir directorios internos de GNUSync"
        );
        assert!(
            !remote_dir.join(".bashrc").exists(),
            ".* debe excluir archivos ocultos"
        );
        assert!(
            !remote_dir.join(".stfolder/syncthing-folder-991605.txt").exists(),
            ".* debe excluir directorios ocultos y su contenido"
        );
    }
}
