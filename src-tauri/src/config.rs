use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("No se pudo resolver el directorio base de configuración")]
    NoBaseDir,
    #[error("Error de E/S en configuración: {0}")]
    Io(#[from] std::io::Error),
    #[error("Error al parsear configuración JSON: {0}")]
    Serde(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// Bidireccional (rclone bisync) estilo iCloud Drive
    Bidirectional,
    /// Unidireccional Local -> Google Drive (Espejo, rclone sync)
    UploadMirror,
    /// Unidireccional Local -> Google Drive (Solo respaldo, rclone copy)
    UploadBackup,
    /// Unidireccional Google Drive -> Local (Espejo, rclone sync)
    DownloadMirror,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppLanguage {
    Es,
    En,
}

impl Default for AppLanguage {
    fn default() -> Self {
        Self::Es
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountConfig {
    pub remote_name: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub using_custom_oauth: bool,
    pub client_id_preview: Option<String>,
    pub keyring_backed: bool,
    pub connected_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackupScheduleKind {
    Weekly,
    Monthly,
}

impl Default for BackupScheduleKind {
    fn default() -> Self {
        Self::Weekly
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackupRetentionUnit {
    Days,
    Weeks,
    Months,
}

impl Default for BackupRetentionUnit {
    fn default() -> Self {
        Self::Months
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairBackupConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Ruta destino en Google Drive (ej. "Backups/Documentos"). Nunca la raíz cuando está activo.
    #[serde(default)]
    pub remote_path: String,
    #[serde(default)]
    pub schedule_kind: BackupScheduleKind,
    /// Frecuencia: semanas (1..=52) si `Weekly`, meses (1..=24) si `Monthly`.
    #[serde(default = "default_backup_interval")]
    pub interval_value: u32,
    /// Borrado automático por antigüedad (opcional): cantidad en `retention_unit`.
    #[serde(default)]
    pub retention_value: Option<u32>,
    #[serde(default)]
    pub retention_unit: BackupRetentionUnit,
    /// Borrado automático por cuota (opcional): porcentaje (1..=80) del espacio total de Google Drive.
    #[serde(default)]
    pub max_drive_quota_percent: Option<u8>,
    #[serde(default)]
    pub last_backup_at: Option<String>,
    #[serde(default)]
    pub last_backup_status: Option<String>,
}

fn default_backup_interval() -> u32 {
    1
}

impl PairBackupConfig {
    /// Normaliza ruta y acota intervalos/retención a rangos seguros.
    pub fn sanitized(mut self) -> Self {
        let trimmed = self.remote_path.trim();
        self.remote_path = if trimmed.starts_with("local://") {
            trimmed.trim_end_matches('/').to_string()
        } else {
            trimmed.trim_matches('/').to_string()
        };
        self.interval_value = match self.schedule_kind {
            BackupScheduleKind::Weekly => self.interval_value.clamp(1, 52),
            BackupScheduleKind::Monthly => self.interval_value.clamp(1, 24),
        };
        self.retention_value = self.retention_value.and_then(|v| {
            if v == 0 {
                None
            } else {
                let max = match self.retention_unit {
                    BackupRetentionUnit::Days => 3650,
                    BackupRetentionUnit::Weeks => 520,
                    BackupRetentionUnit::Months => 120,
                };
                Some(v.clamp(1, max))
            }
        });
        self.max_drive_quota_percent = self
            .max_drive_quota_percent
            .and_then(|p| if p == 0 { None } else { Some(p.clamp(1, 80)) });
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPair {
    pub id: String,
    pub name: String,
    pub local_path: String,
    pub remote_path: String,
    pub mode: SyncMode,
    pub enabled: bool,
    pub paused: bool,
    /// Interruptor "Proteger contra borrados" (en Bidireccional usa doble copy --update)
    #[serde(default)]
    pub protect_deletes: bool,
    #[serde(default)]
    pub excludes: Vec<String>,
    pub last_sync_at: Option<String>,
    #[serde(default)]
    pub last_known_file_count: u64,
    pub last_known_dev_id: Option<u64>,
    pub filters_hash: Option<String>,
    #[serde(default)]
    pub initialized: bool,
    #[serde(default)]
    pub skipped_gdocs_count: u64,
    #[serde(default)]
    pub skipped_excluded_count: u64,
    /// Copia de seguridad programada opcional en otra ubicación de Google Drive
    #[serde(default)]
    pub backup: Option<PairBackupConfig>,
}

impl SyncPair {
    pub fn new(
        name: String,
        local_path: String,
        remote_path: String,
        mode: SyncMode,
        protect_deletes: bool,
        excludes: Vec<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name,
            local_path,
            remote_path: remote_path.trim_matches('/').to_string(),
            mode,
            enabled: true,
            paused: false,
            protect_deletes,
            excludes,
            last_sync_at: None,
            last_known_file_count: 0,
            last_known_dev_id: None,
            filters_hash: None,
            initialized: false,
            skipped_gdocs_count: 0,
            skipped_excluded_count: 0,
            backup: None,
        }
    }
}

pub const UI_SCALE_MIN: u16 = 80;
pub const UI_SCALE_MAX: u16 = 130;
pub const UI_SCALE_DEFAULT: u16 = 100;

pub fn clamp_ui_scale(scale: u16) -> u16 {
    scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalSettings {
    #[serde(default = "default_true")]
    pub autostart: bool,
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: u16,
    pub bandwidth_limit: Option<String>,
    #[serde(default = "default_chunk_size")]
    pub drive_chunk_size: String,
    #[serde(default = "default_transfers")]
    pub transfers: u32,
    #[serde(default = "default_checkers")]
    pub checkers: u32,
    #[serde(default = "default_poll_secs")]
    pub remote_poll_secs: u64,
    #[serde(default = "default_fallback_mins")]
    pub fallback_sync_mins: u64,
    #[serde(default = "default_max_delete_count")]
    pub max_delete_count: u64,
    #[serde(default = "default_max_delete_percent")]
    pub max_delete_percent: u32,
    #[serde(default = "default_trash_retention")]
    pub trash_retention_days: u32,
    #[serde(default = "default_true")]
    pub pause_on_metered: bool,
    #[serde(default = "default_true")]
    pub pause_on_low_battery: bool,
    #[serde(default = "default_battery_threshold")]
    pub low_battery_threshold: u8,
    #[serde(default = "default_true")]
    pub notify_on_conflicts: bool,
    #[serde(default = "default_global_excludes")]
    pub global_excludes: Vec<String>,
}

fn default_true() -> bool {
    true
}
fn default_ui_scale() -> u16 {
    UI_SCALE_DEFAULT
}
fn default_chunk_size() -> String {
    "64M".to_string()
}
fn default_transfers() -> u32 {
    8
}
fn default_checkers() -> u32 {
    16
}
fn default_poll_secs() -> u64 {
    20
}
fn default_fallback_mins() -> u64 {
    5
}
fn default_max_delete_count() -> u64 {
    10
}
fn default_max_delete_percent() -> u32 {
    15
}
fn default_trash_retention() -> u32 {
    30
}
fn default_battery_threshold() -> u8 {
    15
}
pub fn default_global_excludes() -> Vec<String> {
    vec![
        ".git/**".to_string(),
        "node_modules/**".to_string(),
        "target/**".to_string(),
        ".DS_Store".to_string(),
        "Thumbs.db".to_string(),
        "*.tmp".to_string(),
        "*.part".to_string(),
        "*.partial".to_string(),
        "*.crdownload".to_string(),
        ".goutputstream-*".to_string(),
        ".~lock.*".to_string(),
        "~$*".to_string(),
        ".gnusync-trash/**".to_string(),
    ]
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            autostart: true,
            theme: ThemeMode::System,
            language: AppLanguage::Es,
            ui_scale: UI_SCALE_DEFAULT,
            bandwidth_limit: None,
            drive_chunk_size: default_chunk_size(),
            transfers: default_transfers(),
            checkers: default_checkers(),
            remote_poll_secs: default_poll_secs(),
            fallback_sync_mins: default_fallback_mins(),
            max_delete_count: default_max_delete_count(),
            max_delete_percent: default_max_delete_percent(),
            trash_retention_days: default_trash_retention(),
            pause_on_metered: true,
            pause_on_low_battery: true,
            low_battery_threshold: default_battery_threshold(),
            notify_on_conflicts: true,
            global_excludes: default_global_excludes(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    pub account: Option<AccountConfig>,
    #[serde(default)]
    pub pairs: Vec<SyncPair>,
    #[serde(default)]
    pub settings: GlobalSettings,
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self, ConfigError> {
        if let Ok(custom_home) = std::env::var("GNUSYNC_HOME") {
            let base = PathBuf::from(custom_home);
            let paths = Self {
                config_dir: base.join("config"),
                data_dir: base.join("data"),
                cache_dir: base.join("cache"),
            };
            paths.ensure_dirs()?;
            return Ok(paths);
        }

        let config_base = dirs::config_dir().ok_or(ConfigError::NoBaseDir)?;
        let data_base = dirs::data_dir().ok_or(ConfigError::NoBaseDir)?;
        let cache_base = dirs::cache_dir().ok_or(ConfigError::NoBaseDir)?;

        let paths = Self {
            config_dir: config_base.join("gnusync"),
            data_dir: data_base.join("gnusync"),
            cache_dir: cache_base.join("gnusync"),
        };
        paths.ensure_dirs()?;
        Ok(paths)
    }

    pub fn ensure_dirs(&self) -> Result<(), ConfigError> {
        for d in [&self.config_dir, &self.data_dir, &self.cache_dir] {
            fs::create_dir_all(d)?;
        }
        let _ = fs::set_permissions(&self.config_dir, fs::Permissions::from_mode(0o700));
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn rclone_conf_path(&self) -> PathBuf {
        self.config_dir.join("rclone.conf")
    }

    pub fn rclone_lock_path(&self) -> PathBuf {
        self.config_dir.join("rclone.conf.lock")
    }

    pub fn history_db_path(&self) -> PathBuf {
        self.data_dir.join("history.db")
    }

    pub fn daemon_lock_path(&self) -> PathBuf {
        self.cache_dir.join("daemon.lock")
    }

    pub fn bisync_workdir(&self, pair_id: &str) -> PathBuf {
        let dir = self.cache_dir.join("bisync").join(pair_id);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    pub fn filter_file_path(&self, pair_id: &str) -> PathBuf {
        let dir = self.cache_dir.join("filters");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("{pair_id}.filters"))
    }

    pub fn home_trash_dir(&self, pair_id: &str) -> PathBuf {
        let dir = self.data_dir.join("trash").join(pair_id);
        let _ = fs::create_dir_all(&dir);
        dir
    }
}

pub fn load_config(paths: &AppPaths) -> Result<AppConfig, ConfigError> {
    let file = paths.config_file();
    if !file.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(&file)?;
    let cfg: AppConfig = serde_json::from_str(&raw)?;
    Ok(cfg)
}

/// Carga `config.json`. Si el archivo existe pero está corrupto/ilegible,
/// crea un respaldo `config.json.corrupt.<timestamp>` en vez de sobrescribirlo en silencio
/// y devuelve `(AppConfig::default(), Some(aviso))`.
pub fn load_config_with_recovery(paths: &AppPaths) -> (AppConfig, Option<String>) {
    match load_config(paths) {
        Ok(cfg) => (cfg, None),
        Err(err) => {
            let file = paths.config_file();
            if file.exists() {
                let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                let backup = paths.config_dir.join(format!("config.json.corrupt.{ts}"));
                let _ = fs::rename(&file, &backup);
                let msg = format!(
                    "Se detectó un config.json dañado ({err}). Se resguardó una copia en {} y se inició con valores por defecto.",
                    backup.display()
                );
                return (AppConfig::default(), Some(msg));
            }
            (AppConfig::default(), None)
        }
    }
}

pub fn save_config_atomic(paths: &AppPaths, cfg: &AppConfig) -> Result<(), ConfigError> {
    paths.ensure_dirs()?;
    let target = paths.config_file();
    let json = serde_json::to_string_pretty(cfg)?;
    atomic_write(&target, json.as_bytes(), Some(0o600))?;
    Ok(())
}

/// Escritura atómica segura (tmp + fsync + chmod + rename)
pub fn atomic_write(target: &Path, data: &[u8], mode: Option<u32>) -> Result<(), std::io::Error> {
    let parent = target
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "sin directorio padre"))?;
    fs::create_dir_all(parent)?;

    let tmp_name = format!(
        ".{}.{}.tmp",
        target.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);

    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        if let Some(m) = mode {
            let _ = f.set_permissions(fs::Permissions::from_mode(m));
        }
        f.write_all(data)?;
        f.sync_all()?;
    }

    fs::rename(&tmp_path, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn roundtrip_atomic_config() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        let mut cfg = AppConfig::default();
        cfg.pairs.push(SyncPair::new(
            "Documentos".into(),
            "/tmp/docs".into(),
            "/GNUSync/Documentos/".into(),
            SyncMode::Bidirectional,
            false,
            vec!["*.bak".into()],
        ));
        save_config_atomic(&paths, &cfg).unwrap();
        let loaded = load_config(&paths).unwrap();
        assert_eq!(loaded.pairs.len(), 1);
        assert_eq!(loaded.pairs[0].remote_path, "GNUSync/Documentos");
        assert_eq!(loaded.settings.max_delete_count, 10);
        assert_eq!(loaded.settings.max_delete_percent, 15);
    }

    #[test]
    fn corrupt_config_is_backed_up_instead_of_silently_overwritten() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        fs::write(paths.config_file(), "{ invalid json !!!").unwrap();

        let (cfg, warning) = load_config_with_recovery(&paths);
        assert!(cfg.account.is_none());
        assert!(warning.is_some());
        assert!(!paths.config_file().exists(), "el corrupto fue movido a backup");
        let backups: Vec<_> = fs::read_dir(&paths.config_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("config.json.corrupt.")
            })
            .collect();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn legacy_config_without_backup_field_loads_cleanly() {
        let legacy_json = r#"{
            "account": null,
            "pairs": [{
                "id": "legacy-1",
                "name": "lucas",
                "local_path": "/home/lucas",
                "remote_path": "thinkpad_home_lucas",
                "mode": "bidirectional",
                "enabled": true,
                "paused": false,
                "protect_deletes": false,
                "excludes": [],
                "last_sync_at": null,
                "last_known_file_count": 42,
                "last_known_dev_id": null,
                "filters_hash": null,
                "initialized": true
            }]
        }"#;
        let cfg: AppConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(cfg.pairs.len(), 1);
        assert_eq!(cfg.pairs[0].name, "lucas");
        assert!(cfg.pairs[0].backup.is_none());
    }
}
