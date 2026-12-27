use crate::config::{
    AppPaths, BackupRetentionUnit, BackupScheduleKind, GlobalSettings, PairBackupConfig, SyncPair,
};
use crate::rclone::auth::{OAuthTokenCoordinator, REMOTE_NAME};
use crate::rclone::remote::get_drive_profile;
use crate::rclone::{build_rclone_command, run_rclone_capture, RcloneError};
use crate::sync::safety::FilterEngine;
use crate::system::secrets::{sanitize_secrets, SecretManager};
use chrono::{DateTime, Duration as ChronoDuration, Months, NaiveDateTime, Utc};
use serde::Deserialize;
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;
use tracing::{info, warn};

#[derive(Debug, Clone)]
pub struct BackupRunOutcome {
    pub snapshot_name: String,
    pub pruned_by_age: usize,
    pub pruned_by_quota: usize,
}

#[derive(Debug, Deserialize)]
struct RcloneSizeJson {
    #[serde(default)]
    bytes: u64,
}

/// Formatea un destino de backup remoto (`gdrive:<path>` o `local://<dir>` para tests).
pub fn format_backup_target(remote_path: &str, child: Option<&str>) -> (String, bool) {
    if let Some(local_mock) = remote_path.strip_prefix("local://") {
        let base = local_mock.trim_end_matches('/');
        let target = match child {
            Some(c) if !c.is_empty() => format!("{base}/{c}"),
            _ => base.to_string(),
        };
        return (target, true);
    }

    let clean = remote_path.trim_matches('/');
    let target = match (clean.is_empty(), child.filter(|c| !c.is_empty())) {
        (true, Some(c)) => format!("{REMOTE_NAME}:{c}"),
        (true, None) => format!("{REMOTE_NAME}:"),
        (false, Some(c)) => format!("{REMOTE_NAME}:{clean}/{c}"),
        (false, None) => format!("{REMOTE_NAME}:{clean}"),
    };
    (target, false)
}

/// Genera un nombre de carpeta de snapshot estricto y ordenable (`YYYY-MM-DD_HH-MM-SS` UTC).
pub fn snapshot_folder_name(now: DateTime<Utc>) -> String {
    now.format("%Y-%m-%d_%H-%M-%S").to_string()
}

/// Parsea estrictamente nombres de carpeta creados por GNUSync (`YYYY-MM-DD_HH-MM-SS` o `YYYY-MM-DD_HH-MM`).
/// Cualquier otra carpeta/archivo del usuario devuelve `None` y JAMÁS será tocado por el borrado automático.
pub fn parse_snapshot_timestamp(dir_name: &str) -> Option<DateTime<Utc>> {
    let trimmed = dir_name.trim().trim_end_matches('/');
    if trimmed.len() == 19 {
        let naive = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d_%H-%M-%S").ok()?;
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    if trimmed.len() == 16 {
        let naive = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d_%H-%M").ok()?;
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

/// Indica si toca ejecutar una nueva copia programada según la configuración y `last_backup_at`.
pub fn is_backup_due(cfg: &PairBackupConfig, now: DateTime<Utc>) -> bool {
    if !cfg.enabled || cfg.remote_path.trim().is_empty() {
        return false;
    }
    let Some(last_str) = cfg.last_backup_at.as_deref() else {
        return true;
    };
    let Ok(last) = DateTime::parse_from_rfc3339(last_str).map(|d| d.with_timezone(&Utc)) else {
        return true;
    };
    let interval = cfg.interval_value.max(1);
    let due = match cfg.schedule_kind {
        BackupScheduleKind::Weekly => last + ChronoDuration::weeks(interval as i64),
        BackupScheduleKind::Monthly => last
            .checked_add_months(Months::new(interval))
            .unwrap_or_else(|| last + ChronoDuration::days((interval as i64) * 30)),
    };
    now >= due
}

/// Calcula la fecha límite de retención (`now - retention_value` en días, semanas o meses).
pub fn retention_cutoff(
    now: DateTime<Utc>,
    retention_value: u32,
    retention_unit: BackupRetentionUnit,
) -> DateTime<Utc> {
    let val = retention_value.max(1);
    match retention_unit {
        BackupRetentionUnit::Days => now - ChronoDuration::days(val as i64),
        BackupRetentionUnit::Weeks => now - ChronoDuration::weeks(val as i64),
        BackupRetentionUnit::Months => now
            .checked_sub_months(Months::new(val))
            .unwrap_or_else(|| now - ChronoDuration::days((val as i64) * 30)),
    }
}

/// Ejecuta la copia de seguridad en Drive (carpeta timestamped `YYYY-MM-DD_HH-MM-SS`)
/// y aplica el borrado automático opcional (por antigüedad y/o por porcentaje de cuota total de Drive),
/// preservando SIEMPRE al menos la copia más reciente y sin tocar jamás carpetas ajenas a GNUSync.
#[allow(clippy::too_many_arguments)]
pub async fn run_pair_backup(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
    pair: &SyncPair,
    backup_cfg: &PairBackupConfig,
    settings: &GlobalSettings,
    using_custom_oauth: bool,
    now: DateTime<Utc>,
    drive_total_bytes_override: Option<u64>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<BackupRunOutcome, RcloneError> {
    if *cancel_rx.borrow() {
        return Err(RcloneError::Cancelled);
    }

    let local_p = Path::new(&pair.local_path);
    if !local_p.is_dir() {
        return Err(RcloneError::CommandFailed {
            code: None,
            message: format!(
                "La carpeta local '{}' no existe o no es accesible.",
                pair.local_path
            ),
        });
    }

    let snapshot_name = snapshot_folder_name(now);
    let (dst_target, is_mock) = format_backup_target(&backup_cfg.remote_path, Some(&snapshot_name));

    let filters = FilterEngine::compile_for_pair(paths, pair, &settings.global_excludes);
    let temp_filter_id = format!("{}-backup", pair.id);
    let (filter_file, _) = filters.write_filter_file(paths, &temp_filter_id)?;

    let mut copy_args = vec![
        "copy".to_string(),
        pair.local_path.clone(),
        dst_target,
        "--filter-from".to_string(),
        filter_file.to_string_lossy().to_string(),
        "--transfers".to_string(),
        settings.transfers.clamp(1, 16).to_string(),
        "--checkers".to_string(),
        settings.checkers.clamp(4, 32).to_string(),
        "--use-mmap".to_string(),
        "--buffer-size".to_string(),
        "4M".to_string(),
    ];

    if let Some(bw) = settings
        .bandwidth_limit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        copy_args.push("--bwlimit".to_string());
        copy_args.push(bw.to_string());
    }

    if !is_mock {
        copy_args.push("--fast-list".to_string());
        copy_args.push("--drive-skip-gdocs".to_string());
        copy_args.push("--drive-use-trash=true".to_string());
        copy_args.push("--drive-chunk-size".to_string());
        copy_args.push(settings.drive_chunk_size.clone());
        copy_args.push("--drive-upload-cutoff".to_string());
        copy_args.push(settings.drive_chunk_size.clone());
        if using_custom_oauth {
            copy_args.push("--drive-pacer-min-sleep".to_string());
            copy_args.push("10ms".to_string());
            copy_args.push("--drive-pacer-burst".to_string());
            copy_args.push("200".to_string());
        }
    }

    let copy_res = run_cancellable_rclone(paths, secrets, &copy_args, &mut cancel_rx).await;
    let _ = std::fs::remove_file(&filter_file);
    copy_res?;

    if *cancel_rx.borrow() {
        return Err(RcloneError::Cancelled);
    }

    // Fase de borrado automático (solo si se configuró retención por tiempo o % de cuota)
    let needs_prune =
        backup_cfg.retention_value.is_some() || backup_cfg.max_drive_quota_percent.is_some();
    if !needs_prune {
        return Ok(BackupRunOutcome {
            snapshot_name,
            pruned_by_age: 0,
            pruned_by_quota: 0,
        });
    }

    let mut snapshots = list_backup_snapshots(paths, secrets, &backup_cfg.remote_path).await?;
    // Orden ascendente: más antiguo primero, más reciente al final
    snapshots.sort_by_key(|(_, ts)| *ts);

    // Garantía absoluta: siempre conservar al menos la copia más reciente (la recién creada o la última)
    if snapshots.len() <= 1 {
        return Ok(BackupRunOutcome {
            snapshot_name,
            pruned_by_age: 0,
            pruned_by_quota: 0,
        });
    }

    let mut pruned_by_age = 0usize;
    let mut pruned_by_quota = 0usize;

    // 1. Borrado automático por antigüedad (sin spawnear `rclone size` innecesarios)
    if let Some(ret_val) = backup_cfg.retention_value {
        let cutoff = retention_cutoff(now, ret_val, backup_cfg.retention_unit);
        let mut remaining = Vec::with_capacity(snapshots.len());
        let last_idx = snapshots.len() - 1;
        for (idx, (dir_name, ts)) in snapshots.into_iter().enumerate() {
            if *cancel_rx.borrow() {
                return Err(RcloneError::Cancelled);
            }
            let is_protected_newest = idx == last_idx || dir_name == snapshot_name;
            if !is_protected_newest && ts < cutoff {
                match purge_snapshot_dir(paths, secrets, &backup_cfg.remote_path, &dir_name).await {
                    Ok(()) => {
                        pruned_by_age += 1;
                        info!(
                            "Backup antiguo purgado por retención ({}): {}/{}",
                            pair.name, backup_cfg.remote_path, dir_name
                        );
                    }
                    Err(e) => {
                        warn!("No se pudo purgar backup antiguo '{dir_name}': {e}");
                        remaining.push((dir_name, ts));
                    }
                }
            } else {
                remaining.push((dir_name, ts));
            }
        }
        snapshots = remaining;
    }

    // 2. Borrado automático por porcentaje del total disponible en Google Drive
    if let Some(max_pct) = backup_cfg.max_drive_quota_percent {
        if snapshots.len() > 1 {
            let total_drive_bytes = match drive_total_bytes_override {
                Some(v) => Some(v),
                None if !is_mock => get_drive_profile(paths, secrets, token_coord)
                    .await
                    .ok()
                    .and_then(|p| p.quota.total),
                None => None,
            };

            if let Some(total_bytes) = total_drive_bytes.filter(|&t| t > 0) {
                let budget_bytes = ((total_bytes as u128) * (max_pct as u128) / 100) as u64;
                let mut sized: Vec<(String, DateTime<Utc>, u64)> =
                    Vec::with_capacity(snapshots.len());
                let mut current_total: u64 = 0;

                for (dir_name, ts) in snapshots {
                    if *cancel_rx.borrow() {
                        return Err(RcloneError::Cancelled);
                    }
                    let sz =
                        measure_snapshot_size(paths, secrets, &backup_cfg.remote_path, &dir_name)
                            .await
                            .unwrap_or(0);
                    current_total = current_total.saturating_add(sz);
                    sized.push((dir_name, ts, sz));
                }

                // Purgar los snapshots más antiguos hasta quedar dentro del presupuesto,
                // dejando SIEMPRE al menos el último snapshot intacto.
                let last_idx = sized.len().saturating_sub(1);
                for (idx, (dir_name, _, sz)) in sized.into_iter().enumerate() {
                    if current_total <= budget_bytes || idx == last_idx {
                        break;
                    }
                    if dir_name == snapshot_name {
                        continue;
                    }
                    if *cancel_rx.borrow() {
                        return Err(RcloneError::Cancelled);
                    }
                    match purge_snapshot_dir(paths, secrets, &backup_cfg.remote_path, &dir_name)
                        .await
                    {
                        Ok(()) => {
                            pruned_by_quota += 1;
                            current_total = current_total.saturating_sub(sz);
                            info!(
                                "Backup antiguo purgado por límite de cuota ({max_pct}%): {}/{}",
                                backup_cfg.remote_path, dir_name
                            );
                        }
                        Err(e) => {
                            warn!("No se pudo purgar backup '{dir_name}' por cuota: {e}");
                        }
                    }
                }
            }
        }
    }

    Ok(BackupRunOutcome {
        snapshot_name,
        pruned_by_age,
        pruned_by_quota,
    })
}

async fn list_backup_snapshots(
    paths: &AppPaths,
    secrets: &SecretManager,
    backup_remote_path: &str,
) -> Result<Vec<(String, DateTime<Utc>)>, RcloneError> {
    let (root_target, _) = format_backup_target(backup_remote_path, None);
    let out = run_rclone_capture(
        paths,
        secrets,
        &[
            "lsf".to_string(),
            root_target,
            "--dirs-only".to_string(),
            "--max-depth".to_string(),
            "1".to_string(),
        ],
    )
    .await?;

    let mut result = Vec::new();
    for line in out.lines() {
        let dir_name = line.trim().trim_end_matches('/');
        if let Some(ts) = parse_snapshot_timestamp(dir_name) {
            result.push((dir_name.to_string(), ts));
        }
    }
    Ok(result)
}

async fn measure_snapshot_size(
    paths: &AppPaths,
    secrets: &SecretManager,
    backup_remote_path: &str,
    snapshot_name: &str,
) -> Result<u64, RcloneError> {
    let (target, _) = format_backup_target(backup_remote_path, Some(snapshot_name));
    let raw = run_rclone_capture(
        paths,
        secrets,
        &["size".to_string(), target, "--json".to_string()],
    )
    .await?;
    let parsed: RcloneSizeJson =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;
    Ok(parsed.bytes)
}

async fn purge_snapshot_dir(
    paths: &AppPaths,
    secrets: &SecretManager,
    backup_remote_path: &str,
    snapshot_name: &str,
) -> Result<(), RcloneError> {
    let (target, is_mock) = format_backup_target(backup_remote_path, Some(snapshot_name));
    let mut args = vec!["purge".to_string(), target];
    if !is_mock {
        args.push("--drive-use-trash=true".to_string());
    }
    let _ = run_rclone_capture(paths, secrets, &args).await?;
    Ok(())
}

async fn run_cancellable_rclone(
    paths: &AppPaths,
    secrets: &SecretManager,
    args: &[String],
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<(), RcloneError> {
    if *cancel_rx.borrow() {
        return Err(RcloneError::Cancelled);
    }

    let mut cmd = build_rclone_command(paths, secrets, args)?;
    cmd.stdout(Stdio::null());
    let mut child = cmd.spawn()?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| RcloneError::Parse("No se pudo capturar stderr de rclone".into()))?;
    let mut reader = BufReader::new(stderr).lines();
    let mut err_lines: Vec<String> = Vec::new();

    loop {
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    terminate_child(&mut child).await;
                    return Err(RcloneError::Cancelled);
                }
            }
            line_res = reader.next_line() => {
                match line_res? {
                    Some(line) => {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() && err_lines.len() < 12 {
                            err_lines.push(trimmed.to_string());
                        }
                    }
                    None => break,
                }
            }
        }
    }

    let status = child.wait().await?;
    if status.success() {
        return Ok(());
    }

    let pass_opt = secrets.config_passphrase();
    let redact_list: Vec<&str> = pass_opt.as_deref().into_iter().collect();
    let raw = if err_lines.is_empty() {
        format!("rclone terminó con código {:?}", status.code())
    } else {
        err_lines.join(" | ")
    };
    let clean = crate::rclone::parser::strip_ansi_codes(&sanitize_secrets(&raw, &redact_list));
    if crate::rclone::parser::is_auth_expired_text(&clean) {
        return Err(RcloneError::AuthExpired);
    }
    Err(RcloneError::CommandFailed {
        code: status.code(),
        message: clean,
    })
}

async fn terminate_child(child: &mut tokio::process::Child) {
    #[cfg(target_os = "linux")]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    match tokio::time::timeout(std::time::Duration::from_secs(4), child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SyncMode;
    use chrono::TimeZone;
    use std::fs;
    use tempfile::TempDir;

    fn test_paths(tmp: &TempDir) -> AppPaths {
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        paths
    }

    #[test]
    fn parse_snapshot_timestamp_only_accepts_gnusync_snapshots() {
        let ts = parse_snapshot_timestamp("2026-12-27_03-15-40").unwrap();
        assert_eq!(ts, Utc.with_ymd_and_hms(2026, 12, 27, 3, 15, 40).unwrap());

        let ts_short = parse_snapshot_timestamp("2026-12-27_03-15/").unwrap();
        assert_eq!(
            ts_short,
            Utc.with_ymd_and_hms(2026, 12, 27, 3, 15, 0).unwrap()
        );

        assert!(parse_snapshot_timestamp("MisDocumentos").is_none());
        assert!(parse_snapshot_timestamp("2026-12-27").is_none());
        assert!(parse_snapshot_timestamp("backup-2026-12-27_03-15-40").is_none());
        assert!(parse_snapshot_timestamp("2026-13-99_00-00-00").is_none());
    }

    #[test]
    fn is_backup_due_handles_weekly_and_monthly_schedules() {
        let base = Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap();
        let mut cfg = PairBackupConfig {
            enabled: true,
            remote_path: "Backups/Docs".into(),
            schedule_kind: BackupScheduleKind::Weekly,
            interval_value: 1,
            retention_value: None,
            retention_unit: BackupRetentionUnit::Months,
            max_drive_quota_percent: None,
            last_backup_at: None,
            last_backup_status: None,
        };

        assert!(is_backup_due(&cfg, base));

        cfg.last_backup_at = Some(base.to_rfc3339());
        assert!(!is_backup_due(&cfg, base + ChronoDuration::days(6)));
        assert!(is_backup_due(&cfg, base + ChronoDuration::days(7)));

        cfg.schedule_kind = BackupScheduleKind::Monthly;
        cfg.interval_value = 3;
        assert!(!is_backup_due(
            &cfg,
            Utc.with_ymd_and_hms(2026, 4, 14, 10, 0, 0).unwrap()
        ));
        assert!(is_backup_due(
            &cfg,
            Utc.with_ymd_and_hms(2026, 4, 15, 10, 0, 0).unwrap()
        ));

        cfg.enabled = false;
        assert!(!is_backup_due(
            &cfg,
            Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap()
        ));
    }

    #[tokio::test]
    async fn backup_creates_snapshot_and_prunes_by_age_without_touching_user_dirs() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let secrets = SecretManager::with_in_memory_passphrase(None);
        let token_coord = OAuthTokenCoordinator::new();

        let local_dir = tmp.path().join("local");
        let backup_root = tmp.path().join("drive_backup");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&backup_root).unwrap();

        fs::write(local_dir.join("importante.txt"), "datos importantes").unwrap();
        fs::write(local_dir.join("ignorar.tmp"), "temporal").unwrap();

        // Pre-poblar: un snapshot viejo, uno reciente y una carpeta ajena del usuario
        let old_snap = backup_root.join("2025-01-01_10-00-00");
        let recent_snap = backup_root.join("2026-12-20_10-00-00");
        let user_dir = backup_root.join("CarpetaPersonalNoTocar");
        fs::create_dir_all(&old_snap).unwrap();
        fs::create_dir_all(&recent_snap).unwrap();
        fs::create_dir_all(&user_dir).unwrap();
        fs::write(old_snap.join("old.txt"), "viejo").unwrap();
        fs::write(recent_snap.join("recent.txt"), "reciente").unwrap();
        fs::write(user_dir.join("privado.txt"), "no borrar").unwrap();

        let pair = SyncPair::new(
            "Docs".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", tmp.path().join("sync_dst").display()),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let backup_cfg = PairBackupConfig {
            enabled: true,
            remote_path: format!("local://{}", backup_root.display()),
            schedule_kind: BackupScheduleKind::Weekly,
            interval_value: 1,
            retention_value: Some(2),
            retention_unit: BackupRetentionUnit::Months,
            max_drive_quota_percent: None,
            last_backup_at: None,
            last_backup_status: None,
        };

        let now = Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap();
        let (_tx, rx) = watch::channel(false);
        let outcome = run_pair_backup(
            &paths,
            &secrets,
            &token_coord,
            &pair,
            &backup_cfg,
            &GlobalSettings::default(),
            false,
            now,
            None,
            rx,
        )
        .await
        .unwrap();

        assert_eq!(outcome.snapshot_name, "2026-12-27_12-00-00");
        assert_eq!(outcome.pruned_by_age, 1);
        assert_eq!(outcome.pruned_by_quota, 0);

        // El nuevo snapshot contiene el archivo real y respeta exclusiones (*.tmp)
        assert!(backup_root
            .join("2026-12-27_12-00-00")
            .join("importante.txt")
            .is_file());
        assert!(!backup_root
            .join("2026-12-27_12-00-00")
            .join("ignorar.tmp")
            .exists());
        // El snapshot viejo fue purgado; el reciente y la carpeta ajena siguen intactos
        assert!(!old_snap.exists());
        assert!(recent_snap.exists());
        assert!(user_dir.join("privado.txt").is_file());
    }

    #[tokio::test]
    async fn backup_prunes_oldest_by_drive_quota_percent_keeping_latest() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let secrets = SecretManager::with_in_memory_passphrase(None);
        let token_coord = OAuthTokenCoordinator::new();

        let local_dir = tmp.path().join("local");
        let backup_root = tmp.path().join("drive_backup");
        fs::create_dir_all(&local_dir).unwrap();
        fs::create_dir_all(&backup_root).unwrap();

        // Cada snapshot pesa ~1000 bytes
        let payload = vec![b'A'; 1000];
        fs::write(local_dir.join("data.bin"), &payload).unwrap();

        let snap1 = backup_root.join("2026-12-01_10-00-00");
        let snap2 = backup_root.join("2026-12-10_10-00-00");
        fs::create_dir_all(&snap1).unwrap();
        fs::create_dir_all(&snap2).unwrap();
        fs::write(snap1.join("data.bin"), &payload).unwrap();
        fs::write(snap2.join("data.bin"), &payload).unwrap();

        let pair = SyncPair::new(
            "QuotaTest".into(),
            local_dir.to_string_lossy().to_string(),
            format!("local://{}", tmp.path().join("sync_dst").display()),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        // Total Drive simulado = 15_000 bytes, límite = 10% -> presupuesto = 1_500 bytes.
        // Hay 3 snapshots de 1000 bytes cada uno (3000 > 1500) -> debe purgar snap1 y snap2,
        // dejando únicamente el recién creado (1000 <= 1500).
        let backup_cfg = PairBackupConfig {
            enabled: true,
            remote_path: format!("local://{}", backup_root.display()),
            schedule_kind: BackupScheduleKind::Weekly,
            interval_value: 1,
            retention_value: None,
            retention_unit: BackupRetentionUnit::Months,
            max_drive_quota_percent: Some(10),
            last_backup_at: None,
            last_backup_status: None,
        };

        let now = Utc.with_ymd_and_hms(2026, 12, 27, 15, 0, 0).unwrap();
        let (_tx, rx) = watch::channel(false);
        let outcome = run_pair_backup(
            &paths,
            &secrets,
            &token_coord,
            &pair,
            &backup_cfg,
            &GlobalSettings::default(),
            false,
            now,
            Some(15_000),
            rx,
        )
        .await
        .unwrap();

        assert_eq!(outcome.pruned_by_quota, 2);
        assert!(!snap1.exists());
        assert!(!snap2.exists());
        assert!(backup_root
            .join("2026-12-27_15-00-00")
            .join("data.bin")
            .is_file());
    }
}
