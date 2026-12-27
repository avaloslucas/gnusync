use crate::config::{atomic_write, AppPaths, GlobalSettings, SyncMode, SyncPair};
use crate::db::{ConflictRecord, HistoryDb, TrashItem};
use crate::rclone::parser::DryRunChange;
use chrono::Utc;
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterRule {
    pub pattern: String,
    pub source: String, // "global" | "folder"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSyncExplanation {
    pub file_path: String,
    pub will_sync: bool,
    pub reason: String,
    pub matched_rule: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcludedItemInfo {
    pub rel_path: String,
    pub is_dir: bool,
    pub rule: String,
    pub source: String, // "internal" | "global" | "folder"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreSyncSummary {
    pub pair_id: String,
    pub creates: usize,
    pub updates: usize,
    pub deletes: usize,
    pub renames: usize,
    pub gdocs_skipped: u64,
    pub excluded_local_count: u64,
    pub changes: Vec<DryRunChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingSafetyApproval {
    pub pair_id: String,
    pub pair_name: String,
    pub reason: String,
    pub delete_count: usize,
    pub total_known_files: u64,
    pub delete_percent: f64,
    pub deletes: Vec<DryRunChange>,
    /// Conjunto congelado de rutas de borrado mostradas al usuario para cerrar la brecha TOCTOU
    pub approved_delete_set: HashSet<String>,
    /// `true` cuando el bloqueo proviene del Disyuntor Capa 2 (carpeta ausente/vacía/montaje)
    /// o de un dry-run fallido, por lo que no hay lista de borrados aprobable con `--force`.
    #[serde(default)]
    pub is_circuit_breaker: bool,
    /// `true` cuando el disyuntor saltó específicamente por cambio de disco/montaje (`dev_id`).
    #[serde(default)]
    pub is_mount_change: bool,
    pub created_at: String,
}

impl PendingSafetyApproval {
    pub fn circuit_breaker(pair: &SyncPair, reason: String, is_mount_change: bool) -> Self {
        Self {
            pair_id: pair.id.clone(),
            pair_name: pair.name.clone(),
            reason,
            delete_count: 0,
            total_known_files: pair.last_known_file_count,
            delete_percent: 0.0,
            deletes: Vec::new(),
            approved_delete_set: HashSet::new(),
            is_circuit_breaker: true,
            is_mount_change,
            created_at: Utc::now().to_rfc3339(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolutionChoice {
    KeepLocal,
    KeepDrive,
    KeepBoth,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictPreview {
    pub conflict: ConflictRecord,
    pub local_exists: bool,
    pub local_size: u64,
    pub local_modified: Option<String>,
    pub local_text_preview: Option<String>,
    pub conflict_exists: bool,
    pub conflict_size: u64,
    pub conflict_modified: Option<String>,
    pub conflict_text_preview: Option<String>,
    pub is_image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SanityBlockReason {
    LocalMissing(String),
    MountChanged { previous_dev: u64, current_dev: u64 },
    SuddenLocalEmpty { previous_count: u64 },
    SuddenRemoteEmpty { previous_count: u64 },
}

impl SanityBlockReason {
    pub fn human_message(&self) -> String {
        match self {
            Self::LocalMissing(p) => format!(
                "La carpeta local no existe o no es accesible ({p}). Sincronización detenida por seguridad."
            ),
            Self::MountChanged {
                previous_dev,
                current_dev,
            } => format!(
                "Cambió el punto de montaje/disco de la carpeta (dev {previous_dev} → {current_dev}). Verificá si un disco externo fue desconectado antes de continuar."
            ),
            Self::SuddenLocalEmpty { previous_count } => format!(
                "Bloqueo de seguridad: la carpeta local tenía {previous_count} archivos y ahora aparece vacía (0 archivos). GNUSync detuvo el sync para evitar borrar tus archivos en Google Drive."
            ),
            Self::SuddenRemoteEmpty { previous_count } => format!(
                "Bloqueo de seguridad: la carpeta remota en Google Drive tenía {previous_count} archivos y ahora aparece vacía (0 archivos). GNUSync detuvo el sync para proteger tus archivos locales."
            ),
        }
    }
}

/// Motor de exclusiones compartido por:
/// 1. `rclone` (`--filters-file` / `--filter-from`)
/// 2. `watcher.rs` (evita registrar watches inotify en `.git/` o `node_modules/`)
/// 3. Micro-inspector "¿Por qué no sincroniza?" en la UI
pub struct FilterEngine {
    rules: Vec<FilterRule>,
    globset: GlobSet,
    per_rule_globs: Vec<(FilterRule, GlobSet)>,
}

impl FilterEngine {
    pub fn compile(global_excludes: &[String], folder_excludes: &[String]) -> Self {
        Self::compile_with_internal(global_excludes, folder_excludes, &[])
    }

    /// Compila reglas de exclusión incluyendo automáticamente los directorios internos de
    /// GNUSync (`config_dir`, `data_dir`, `cache_dir`) si caen dentro de `pair.local_path`
    /// (por ejemplo al sincronizar `$HOME` completo).
    pub fn compile_for_pair(
        paths: &AppPaths,
        pair: &SyncPair,
        global_excludes: &[String],
    ) -> Self {
        let local_root = normalize_path_for_compare(Path::new(&pair.local_path));
        let mut internal_excludes = Vec::new();
        for dir in [&paths.config_dir, &paths.data_dir, &paths.cache_dir] {
            let norm_dir = normalize_path_for_compare(dir);
            if let Ok(rel) = norm_dir.strip_prefix(&local_root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let clean = rel_str.trim_matches('/');
                if !clean.is_empty() {
                    internal_excludes.push(format!("/{clean}/**"));
                }
            }
        }
        Self::compile_with_internal(global_excludes, &pair.excludes, &internal_excludes)
    }

    fn compile_with_internal(
        global_excludes: &[String],
        folder_excludes: &[String],
        internal_excludes: &[String],
    ) -> Self {
        let mut rules = Vec::new();
        for p in internal_excludes {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                rules.push(FilterRule {
                    pattern: trimmed.to_string(),
                    source: "internal".to_string(),
                });
            }
        }
        for p in global_excludes {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                rules.push(FilterRule {
                    pattern: trimmed.to_string(),
                    source: "global".to_string(),
                });
            }
        }
        for p in folder_excludes {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                rules.push(FilterRule {
                    pattern: trimmed.to_string(),
                    source: "folder".to_string(),
                });
            }
        }
        // Asegurar siempre exclusión del directorio de papelera local anti-EXDEV
        if !rules.iter().any(|r| r.pattern.contains(".gnusync-trash")) {
            rules.push(FilterRule {
                pattern: ".gnusync-trash/**".to_string(),
                source: "global".to_string(),
            });
        }

        let mut all_builder = GlobSetBuilder::new();
        let mut per_rule_globs = Vec::new();

        for rule in &rules {
            let mut single = GlobSetBuilder::new();
            for expanded in expand_rclone_pattern_for_globset(&rule.pattern) {
                if let Ok(g) = Glob::new(&expanded) {
                    all_builder.add(g.clone());
                    single.add(g);
                }
            }
            if let Ok(gs) = single.build() {
                per_rule_globs.push((rule.clone(), gs));
            }
        }

        let globset = all_builder.build().unwrap_or_else(|_| GlobSet::empty());
        Self {
            rules,
            globset,
            per_rule_globs,
        }
    }

    pub fn is_excluded(&self, rel_path: &Path) -> bool {
        self.is_excluded_entry(rel_path, true)
    }

    /// Versión optimizada para recorridos `WalkDir`: evita alocar `format!("{clean}/")`
    /// en archivos regulares y evita `.replace('\\', "/")` en Unix.
    pub fn is_excluded_entry(&self, rel_path: &Path, is_dir: bool) -> bool {
        let s = rel_path.to_string_lossy();
        #[cfg(unix)]
        let clean = s.trim_start_matches('/');
        #[cfg(not(unix))]
        let replaced = s.replace('\\', "/");
        #[cfg(not(unix))]
        let clean = replaced.trim_start_matches('/');
        if clean.is_empty() {
            return false;
        }
        if self.globset.is_match(clean) {
            return true;
        }
        if is_dir {
            self.globset.is_match(format!("{clean}/"))
        } else {
            false
        }
    }

    pub fn matching_rule_entry(&self, rel_path: &Path, is_dir: bool) -> Option<FilterRule> {
        let s = rel_path.to_string_lossy();
        #[cfg(unix)]
        let clean = s.trim_start_matches('/');
        #[cfg(not(unix))]
        let replaced = s.replace('\\', "/");
        #[cfg(not(unix))]
        let clean = replaced.trim_start_matches('/');
        if clean.is_empty() {
            return None;
        }
        let dir_probe = if is_dir {
            Some(format!("{clean}/"))
        } else {
            None
        };
        for (rule, gs) in &self.per_rule_globs {
            if gs.is_match(clean) || dir_probe.as_deref().is_some_and(|p| gs.is_match(p)) {
                return Some(rule.clone());
            }
        }
        None
    }

    /// Genera el contenido compatible con `rclone --filters-file` / `--filter-from`
    /// y su hash SHA256 para detectar cambios que requieran auto-resync seguro en `bisync`.
    ///
    /// En rclone, `- .*` solo excluye archivos que empiezan con `.`, pero NO directorios como `.stfolder/`.
    /// Por eso, para cualquier regla sin sufijo `/` o `**` (estilo `.gitignore`: `.*`, `.stfolder`, `*.tmp`, etc.),
    /// emitimos tanto `- <patron>` (archivos) como `- <patron>/**` (directorios y todo su contenido).
    pub fn render_rclone_filters(&self) -> (String, String) {
        let mut out = String::from("# Generado automáticamente por GNUSync\n");
        let mut emitted = HashSet::new();
        for rule in &self.rules {
            let pat = rule.pattern.trim();
            if pat.is_empty() {
                continue;
            }
            if emitted.insert(pat.to_string()) {
                out.push_str(&format!("- {pat}\n"));
            }
            if !pat.ends_with('/') && !pat.ends_with("/**") && !pat.ends_with("**") {
                let dir_pat = format!("{pat}/**");
                if emitted.insert(dir_pat.clone()) {
                    out.push_str(&format!("- {dir_pat}\n"));
                }
            }
        }
        out.push_str("+ **\n");

        let mut hasher = Sha256::new();
        hasher.update(out.as_bytes());
        let hash = hex::encode(hasher.finalize());
        (out, hash)
    }

    pub fn write_filter_file(&self, paths: &AppPaths, pair_id: &str) -> Result<(PathBuf, String), std::io::Error> {
        let (content, hash) = self.render_rclone_filters();
        let file = paths.filter_file_path(pair_id);
        // Evitar fsync redundante si el archivo de filtros ya existe con contenido idéntico
        if let Ok(existing) = fs::read_to_string(&file) {
            if existing == content {
                return Ok((file, hash));
            }
        }
        atomic_write(&file, content.as_bytes(), Some(0o600))?;
        Ok((file, hash))
    }

    /// Micro-inspector "¿Por qué no sincroniza?" para arrastrar y soltar cualquier archivo.
    pub fn explain_file(&self, pair: &SyncPair, file_path: &Path) -> FileSyncExplanation {
        let base = Path::new(&pair.local_path);
        let file_str = file_path.to_string_lossy().to_string();

        if !file_path.starts_with(base) {
            return FileSyncExplanation {
                file_path: file_str,
                will_sync: false,
                reason: format!(
                    "Este archivo está fuera de la carpeta sincronizada '{}'.",
                    pair.name
                ),
                matched_rule: None,
            };
        }

        let rel = file_path.strip_prefix(base).unwrap_or(file_path);

        if let Some(ext) = file_path.extension().and_then(|e| e.to_str()) {
            if matches!(ext, "gdoc" | "gsheet" | "gslides" | "gdraw" | "gform") {
                return FileSyncExplanation {
                    file_path: file_str,
                    will_sync: false,
                    reason: "Archivo nativo de Google Docs/Sheets/Slides (editable solo en Google Drive web; omitido por seguridad en bisync).".into(),
                    matched_rule: Some("--drive-skip-gdocs".into()),
                };
            }
        }

        if let Some(rule) = self.matching_rule_entry(rel, file_path.is_dir()) {
            let origin = match rule.source.as_str() {
                "internal" => "protección interna de GNUSync",
                "global" => "regla global",
                _ => "regla de esta carpeta",
            };
            return FileSyncExplanation {
                file_path: file_str,
                will_sync: false,
                reason: format!("Ignorado por {origin} `{}`.", rule.pattern),
                matched_rule: Some(rule.pattern),
            };
        }

        if pair.paused || !pair.enabled {
            return FileSyncExplanation {
                file_path: file_str,
                will_sync: false,
                reason: "El archivo califica para sincronizar, pero esta carpeta está actualmente en pausa.".into(),
                matched_rule: None,
            };
        }

        FileSyncExplanation {
            file_path: file_str,
            will_sync: true,
            reason: "Este archivo se sincroniza normalmente.".into(),
            matched_rule: None,
        }
    }
}

fn expand_rclone_pattern_for_globset(pattern: &str) -> Vec<String> {
    let trimmed = pattern.trim();
    let anchored = trimmed.starts_with('/');
    let p = trimmed.trim_start_matches('/');
    let mut out = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };

    if let Some(dir) = p.strip_suffix("/**") {
        push(dir.to_string());
        push(format!("{dir}/**"));
        if !anchored {
            push(format!("**/{dir}"));
            push(format!("**/{dir}/**"));
        }
    } else if let Some(dir) = p.strip_suffix('/') {
        push(dir.to_string());
        push(format!("{dir}/**"));
        if !anchored {
            push(format!("**/{dir}"));
            push(format!("**/{dir}/**"));
        }
    } else {
        push(p.to_string());
        if !p.ends_with("**") {
            push(format!("{p}/**"));
        }
        if !anchored {
            push(format!("**/{p}"));
            if !p.ends_with("**") {
                push(format!("**/{p}/**"));
            }
        }
    }
    out
}

/// Chequeo pre-sync ultrarrápido (<1 ms): verifica existencia, `st_dev` y corta el `WalkDir`
/// apenas encuentra el primer archivo regular no excluido (cuando `require_non_empty` es `true`).
pub fn quick_check_local_folder(
    local_path: &Path,
    filters: &FilterEngine,
    require_non_empty: bool,
) -> Result<(u64, u64), SanityBlockReason> {
    let meta = fs::metadata(local_path)
        .map_err(|_| SanityBlockReason::LocalMissing(local_path.to_string_lossy().to_string()))?;
    if !meta.is_dir() {
        return Err(SanityBlockReason::LocalMissing(
            local_path.to_string_lossy().to_string(),
        ));
    }
    let dev_id = meta.dev();
    if !require_non_empty {
        return Ok((1, dev_id));
    }

    let mut it = WalkDir::new(local_path).same_file_system(true).into_iter();
    while let Some(entry_res) = it.next() {
        let Ok(entry) = entry_res else {
            continue;
        };
        if entry.path() == local_path {
            continue;
        }
        let is_dir = entry.file_type().is_dir();
        let rel = entry.path().strip_prefix(local_path).unwrap_or(entry.path());
        if filters.is_excluded_entry(rel, is_dir) {
            if is_dir {
                it.skip_current_dir();
            }
            continue;
        }
        if entry.file_type().is_file() {
            return Ok((1, dev_id));
        }
    }

    Ok((0, dev_id))
}

/// Recorrido único post-sync: cuenta archivos sincronizables/excluidos, obtiene `st_dev` y
/// opcionalmente detecta archivos `.conflict-` en la misma pasada `WalkDir` (`same_file_system`).
pub fn inspect_local_folder_and_conflicts(
    local_path: &Path,
    filters: &FilterEngine,
    scan_conflicts: bool,
) -> Result<(u64, u64, u64, Vec<(String, String, PathBuf, PathBuf)>), SanityBlockReason> {
    let meta = fs::metadata(local_path)
        .map_err(|_| SanityBlockReason::LocalMissing(local_path.to_string_lossy().to_string()))?;
    if !meta.is_dir() {
        return Err(SanityBlockReason::LocalMissing(
            local_path.to_string_lossy().to_string(),
        ));
    }
    let dev_id = meta.dev();
    let mut synced_files = 0u64;
    let mut excluded_files = 0u64;
    let mut conflicts = Vec::new();

    let mut it = WalkDir::new(local_path).same_file_system(true).into_iter();
    while let Some(entry_res) = it.next() {
        let Ok(entry) = entry_res else {
            continue;
        };
        if entry.path() == local_path {
            continue;
        }
        let is_dir = entry.file_type().is_dir();
        let rel = entry.path().strip_prefix(local_path).unwrap_or(entry.path());
        if filters.is_excluded_entry(rel, is_dir) {
            excluded_files += 1;
            if is_dir {
                it.skip_current_dir();
            }
            continue;
        }
        if entry.file_type().is_file() {
            synced_files += 1;
            if scan_conflicts {
                let name = entry.file_name().to_string_lossy();
                if let Some(orig_name) = strip_conflict_suffix(&name) {
                    let orig_path = entry.path().with_file_name(&orig_name);
                    let orig_rel = orig_path
                        .strip_prefix(local_path)
                        .unwrap_or(&orig_path)
                        .to_string_lossy()
                        .to_string();
                    let conf_rel = rel.to_string_lossy().to_string();
                    conflicts.push((orig_rel, conf_rel, orig_path, entry.path().to_path_buf()));
                }
            }
        }
    }

    Ok((synced_files, excluded_files, dev_id, conflicts))
}

/// Cuenta archivos locales (no excluidos) y omitidos, además de devolver `st_dev` del directorio.
pub fn inspect_local_folder(
    local_path: &Path,
    filters: &FilterEngine,
) -> Result<(u64, u64, u64), SanityBlockReason> {
    let (synced, excluded, dev_id, _) =
        inspect_local_folder_and_conflicts(local_path, filters, false)?;
    Ok((synced, excluded, dev_id))
}

/// Lista los archivos y carpetas omitidos por reglas de exclusión (con la regla exacta y su origen)
/// usando el mismo recorrido `WalkDir` que `skipped_excluded_count` para que los números coincidan.
pub fn list_excluded_items_in_folder(
    local_path: &Path,
    filters: &FilterEngine,
    limit: usize,
) -> Result<Vec<ExcludedItemInfo>, SanityBlockReason> {
    let meta = fs::metadata(local_path)
        .map_err(|_| SanityBlockReason::LocalMissing(local_path.to_string_lossy().to_string()))?;
    if !meta.is_dir() {
        return Err(SanityBlockReason::LocalMissing(
            local_path.to_string_lossy().to_string(),
        ));
    }

    let max_items = limit.clamp(1, 2000);
    let mut items = Vec::new();
    let mut it = WalkDir::new(local_path).same_file_system(true).into_iter();
    while let Some(entry_res) = it.next() {
        let Ok(entry) = entry_res else {
            continue;
        };
        if entry.path() == local_path {
            continue;
        }
        let is_dir = entry.file_type().is_dir();
        let rel = entry.path().strip_prefix(local_path).unwrap_or(entry.path());
        if filters.is_excluded_entry(rel, is_dir) {
            let (rule, source) = filters
                .matching_rule_entry(rel, is_dir)
                .map(|r| (r.pattern, r.source))
                .unwrap_or_else(|| ("exclusión".into(), "global".into()));
            items.push(ExcludedItemInfo {
                rel_path: rel.to_string_lossy().to_string(),
                is_dir,
                rule,
                source,
            });
            if items.len() >= max_items {
                break;
            }
            if is_dir {
                it.skip_current_dir();
            }
        }
    }

    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.rel_path.to_lowercase().cmp(&b.rel_path.to_lowercase()))
    });
    Ok(items)
}

/// Capa 2 — Disyuntor contra carpetas vaciadas súbitamente o discos externos desmontados.
pub fn check_sanity_circuit_breaker(
    pair: &SyncPair,
    local_file_count: u64,
    current_dev_id: u64,
    remote_file_count: Option<u64>,
) -> Result<(), SanityBlockReason> {
    if let Some(prev_dev) = pair.last_known_dev_id {
        if prev_dev != current_dev_id {
            return Err(SanityBlockReason::MountChanged {
                previous_dev: prev_dev,
                current_dev: current_dev_id,
            });
        }
    }

    if pair.last_known_file_count > 5 && local_file_count == 0 {
        return Err(SanityBlockReason::SuddenLocalEmpty {
            previous_count: pair.last_known_file_count,
        });
    }

    if pair.last_known_file_count > 5 && remote_file_count == Some(0) {
        return Err(SanityBlockReason::SuddenRemoteEmpty {
            previous_count: pair.last_known_file_count,
        });
    }

    Ok(())
}

/// Calcula el valor de `--max-delete` adaptado a la semántica real de cada subcomando:
/// - En `rclone bisync`: `--max-delete` es un **porcentaje** (1..=100).
///   Evita falsos positivos en carpetas pequeñas (p.ej. 5 archivos, borrar 1 = 20% < max_delete_count 10)
///   y protege carpetas grandes respetando `max_delete_percent`.
/// - En `rclone sync`: `--max-delete` es un **conteo absoluto** de archivos.
pub fn compute_rclone_max_delete(
    mode: &SyncMode,
    known_files: u64,
    settings: &GlobalSettings,
) -> Option<u64> {
    match mode {
        SyncMode::UploadBackup => None,
        SyncMode::Bidirectional => {
            if known_files == 0 || known_files <= 5 {
                // En carpetas diminutas (<=5 archivos) dejamos que el disyuntor de Capa 2
                // y el dry-run actúen en vez de bloquear al borrar 1 solo archivo (20%-100%).
                return Some(100);
            }
            let cfg_pct = (settings.max_delete_percent as u64).clamp(1, 100);
            if known_files <= settings.max_delete_count {
                // Carpetas de 6..=max_delete_count archivos: respetar max_delete_percent
                // para evitar que borrados masivos desde Drive (ej. 9 de 10) pasen sin freno.
                return Some(cfg_pct);
            }
            let pct_from_count =
                ((settings.max_delete_count as f64 / known_files as f64) * 100.0).ceil() as u64;
            // Elegimos el umbral más protector que aún permita al menos 1%
            let chosen = cfg_pct.min(pct_from_count.max(1)).clamp(1, 100);
            Some(chosen)
        }
        SyncMode::UploadMirror | SyncMode::DownloadMirror => {
            if known_files == 0 {
                return Some(settings.max_delete_count.max(1));
            }
            let count_from_pct =
                ((known_files as f64 * settings.max_delete_percent as f64) / 100.0).ceil() as u64;
            let limit = if known_files <= 5 {
                settings.max_delete_count
            } else {
                settings.max_delete_count.min(count_from_pct.max(1))
            };
            Some(limit.max(1))
        }
    }
}

/// Evalúa si el resultado de un `--dry-run` supera los umbrales de seguridad de GNUSync.
pub fn evaluate_dry_run_safety(
    pair: &SyncPair,
    changes: &[DryRunChange],
    known_files: u64,
    settings: &GlobalSettings,
) -> Option<PendingSafetyApproval> {
    evaluate_dry_run_safety_inner(pair, changes, known_files, settings, false)
}

/// Variante usada cuando `rclone` YA abortó por `--max-delete`: construye siempre
/// un `PendingSafetyApproval` aprobable si el dry-run arrojó al menos 1 borrado
/// (evitando deadlocks si `local_count` creció respecto a `last_known_file_count`).
pub fn evaluate_dry_run_safety_after_rclone_abort(
    pair: &SyncPair,
    changes: &[DryRunChange],
    known_files: u64,
    settings: &GlobalSettings,
) -> Option<PendingSafetyApproval> {
    evaluate_dry_run_safety_inner(pair, changes, known_files, settings, true)
}

fn evaluate_dry_run_safety_inner(
    pair: &SyncPair,
    changes: &[DryRunChange],
    known_files: u64,
    settings: &GlobalSettings,
    force_on_any_delete: bool,
) -> Option<PendingSafetyApproval> {
    let deletes: Vec<DryRunChange> = changes
        .iter()
        .filter(|c| c.action == "delete")
        .cloned()
        .collect();

    if deletes.is_empty() {
        return None;
    }

    let delete_count = deletes.len();
    let denom = known_files.max(delete_count as u64).max(1);
    let delete_percent = (delete_count as f64 / denom as f64) * 100.0;

    let exceeds_count = delete_count as u64 > settings.max_delete_count;
    let exceeds_pct = known_files > 5 && delete_percent > settings.max_delete_percent as f64;

    if !force_on_any_delete && !exceeds_count && !exceeds_pct {
        return None;
    }

    let approved_delete_set: HashSet<String> = deletes
        .iter()
        .map(|d| format!("{:?}:{}", d.side, d.path))
        .collect();

    let reason = format!(
        "Se propuso eliminar {delete_count} archivos ({delete_percent:.1}% de la carpeta), superando el límite de seguridad ({} archivos o {}%).",
        settings.max_delete_count, settings.max_delete_percent
    );

    Some(PendingSafetyApproval {
        pair_id: pair.id.clone(),
        pair_name: pair.name.clone(),
        reason,
        delete_count,
        total_known_files: known_files,
        delete_percent,
        deletes,
        approved_delete_set,
        is_circuit_breaker: false,
        is_mount_change: false,
        created_at: Utc::now().to_rfc3339(),
    })
}

/// Cierre anti-TOCTOU: verifica que el conjunto de borrados actual sea subconjunto exacto
/// del conjunto congelado y aprobado por el usuario en el Modal de Aprobación.
pub fn verify_toctou_subset(
    approved_set: &HashSet<String>,
    fresh_changes: &[DryRunChange],
) -> Result<(), Vec<DryRunChange>> {
    let unexpected: Vec<DryRunChange> = fresh_changes
        .iter()
        .filter(|c| c.action == "delete")
        .filter(|c| !approved_set.contains(&format!("{:?}:{}", c.side, c.path)))
        .cloned()
        .collect();

    if unexpected.is_empty() {
        Ok(())
    } else {
        Err(unexpected)
    }
}

/// Normaliza una ruta resolviendo el ancestro existente más largo con `canonicalize`
/// para detectar solapamientos reales incluso con symlinks o rutas que aún no existen.
pub fn normalize_path_for_compare(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut cur = path;
    let mut tail = Vec::new();
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        match cur.parent() {
            Some(parent) => {
                if let Ok(canon_parent) = fs::canonicalize(parent) {
                    let mut out = canon_parent;
                    for comp in tail.into_iter().rev() {
                        out.push(comp);
                    }
                    return out;
                }
                cur = parent;
            }
            None => break,
        }
    }
    path.to_path_buf()
}

/// Devuelve `true` si `a` y `b` son el mismo directorio o uno está contenido dentro del otro.
/// `rclone bisync` y `rclone sync` prohíben estrictamente que `--backup-dir` se solape con el destino.
pub fn paths_overlap(a: &Path, b: &Path) -> bool {
    let na = normalize_path_for_compare(a);
    let nb = normalize_path_for_compare(b);
    na.starts_with(&nb) || nb.starts_with(&na)
}

fn try_prepare_backup_dir(
    root_for_perms: Option<&Path>,
    candidate: &Path,
    local_root: &Path,
) -> Option<PathBuf> {
    if paths_overlap(candidate, local_root) {
        return None;
    }
    if let Some(perm_root) = root_for_perms {
        // Si ya existe en /var/tmp o /tmp, validar que NO sea symlink y pertenezca a nuestro UID
        if let Ok(smeta) = fs::symlink_metadata(perm_root) {
            let my_uid = unsafe { libc::geteuid() };
            if smeta.file_type().is_symlink() || !smeta.is_dir() || smeta.uid() != my_uid {
                return None;
            }
        } else {
            fs::create_dir_all(perm_root).ok()?;
        }
        let _ = fs::set_permissions(perm_root, fs::Permissions::from_mode(0o700));
        // Re-verificar ownership y tipo tras crear
        let smeta = fs::symlink_metadata(perm_root).ok()?;
        let my_uid = unsafe { libc::geteuid() };
        if smeta.file_type().is_symlink() || !smeta.is_dir() || smeta.uid() != my_uid {
            return None;
        }
    }
    fs::create_dir_all(candidate).ok()?;
    // Re-chequear tras crear (resuelve symlinks finales)
    if paths_overlap(candidate, local_root) {
        let _ = fs::remove_dir(candidate);
        return None;
    }
    Some(candidate.to_path_buf())
}

/// Resuelve el `--backup-dir` / `--backup-dir1` local garantizando SIEMPRE que:
/// 1. NUNCA se solape con `pair.local_path` (requisito estricto de `rclone`).
/// 2. Priorice el mismo filesystem para evitar copias lentas cross-filesystem (`EXDEV`).
///
/// Orden de candidatos:
/// 1. `~/.local/share/gnusync/trash/<pair_id>/<ts>` (si está en el mismo FS y no se solapa).
/// 2. `<parent(local_path)>/.gnusync-trash/<pair_id>/<ts>` (si está en el mismo FS, es escribible y no se solapa; ideal para discos externos).
/// 3. `~/.local/share/gnusync/trash/<pair_id>/<ts>` (incluso si es otro FS, mientras no se solape).
/// 4. `/var/tmp/gnusync-trash-<uid>/<pair_id>/<ts>` (persistente entre reinicios, fuera de `$HOME`; ideal cuando se sincroniza `/home/<usuario>`).
/// 5. `$TMPDIR/gnusync-trash-<uid>/<pair_id>/<ts>` como respaldo final.
/// 6. `Ok(None)` si ningún directorio posible evita el solapamiento (p. ej. si se sincroniza `/`).
pub fn resolve_exdev_safe_backup_dir(
    paths: &AppPaths,
    pair: &SyncPair,
) -> Result<Option<PathBuf>, std::io::Error> {
    let local_root = Path::new(&pair.local_path);
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let ts = format!("{}-{}", Utc::now().format("%Y%m%d-%H%M%S"), &unique[..6]);
    let local_dev = fs::metadata(local_root).map(|m| m.dev()).ok();

    let home_trash_base = paths.data_dir.join("trash").join(&pair.id);
    let home_trash_ts = home_trash_base.join(&ts);
    let home_dev = fs::metadata(&paths.data_dir).map(|m| m.dev()).ok();

    // 1. Preferencia: papelera en data_dir si está en el mismo filesystem y no se solapa
    if local_dev.is_some() && local_dev == home_dev {
        if let Some(dir) = try_prepare_backup_dir(None, &home_trash_ts, local_root) {
            return Ok(Some(dir));
        }
    }

    // 2. Directorio hermano en el mismo filesystem (p. ej. disco externo /mnt/usb/Docs -> /mnt/usb/.gnusync-trash/...)
    if let Some(parent) = local_root.parent() {
        let parent_dev = fs::metadata(parent).map(|m| m.dev()).ok();
        if local_dev.is_some() && local_dev == parent_dev {
            let sibling_root = parent.join(".gnusync-trash");
            let sibling_ts = sibling_root.join(&pair.id).join(&ts);
            if let Some(dir) = try_prepare_backup_dir(Some(&sibling_root), &sibling_ts, local_root)
            {
                return Ok(Some(dir));
            }
        }
    }

    // 3. Papelera en data_dir (aunque sea distinto FS) siempre que no se solape
    if let Some(dir) = try_prepare_backup_dir(None, &home_trash_ts, local_root) {
        return Ok(Some(dir));
    }

    // 4. /var/tmp/gnusync-trash-<uid> (persistente en Linux y fuera de /home/<usuario>)
    let uid = unsafe { libc::geteuid() };
    let var_tmp_root = PathBuf::from(format!("/var/tmp/gnusync-trash-{uid}"));
    let var_tmp_ts = var_tmp_root.join(&pair.id).join(&ts);
    if let Some(dir) = try_prepare_backup_dir(Some(&var_tmp_root), &var_tmp_ts, local_root) {
        return Ok(Some(dir));
    }

    // 5. Fallback en temp_dir del sistema
    let sys_tmp_root = std::env::temp_dir().join(format!("gnusync-trash-{uid}"));
    let sys_tmp_ts = sys_tmp_root.join(&pair.id).join(&ts);
    if let Some(dir) = try_prepare_backup_dir(Some(&sys_tmp_root), &sys_tmp_ts, local_root) {
        return Ok(Some(dir));
    }

    Ok(None)
}

/// Escanea el directorio de backup recién usado por `rclone` y registra todos los archivos
/// desplazados en una única transacción SQLite.
pub fn index_backup_dir_items(
    db: &HistoryDb,
    pair: &SyncPair,
    backup_dir: &Path,
) -> usize {
    if !backup_dir.is_dir() {
        return 0;
    }
    let moved_at = Utc::now().to_rfc3339();
    let mut batch = Vec::new();
    for entry in WalkDir::new(backup_dir).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(backup_dir).unwrap_or(entry.path());
        let orig_local = Path::new(&pair.local_path).join(rel);
        let size = entry.metadata().map(|m| m.len() as i64).unwrap_or(0);
        batch.push(TrashItem {
            id: uuid::Uuid::new_v4().to_string(),
            pair_id: pair.id.clone(),
            pair_name: pair.name.clone(),
            original_local_path: orig_local.to_string_lossy().to_string(),
            backup_path: entry.path().to_string_lossy().to_string(),
            size_bytes: size,
            moved_at: moved_at.clone(),
            restored: false,
        });
    }
    db.record_trash_items_batch(&batch).unwrap_or(0)
}

/// Elimina el directorio de backup timestamped si quedó vacío tras el sync
/// (evita acumular miles de carpetas vacías en disco).
pub fn cleanup_empty_backup_dir(backup_dir: &Path) {
    if let Ok(mut entries) = fs::read_dir(backup_dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(backup_dir);
        }
    }
}

/// Purga elementos de la Papelera de Recuperación más antiguos que `retention_days`
/// tanto en disco como en SQLite, poda `activity_log` y compacta el WAL SQLite.
pub fn purge_expired_trash_and_logs(db: &HistoryDb, retention_days: u32) -> usize {
    let days = retention_days.max(1) as i64;
    let cutoff = (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
    let mut purged = 0usize;

    if let Ok(expired) = db.list_expired_trash_items(&cutoff) {
        for item in expired {
            let p = Path::new(&item.backup_path);
            if p.is_file() {
                let _ = fs::remove_file(p);
                // Limpiar subcarpetas vacías ascendentes hasta el contenedor raíz de papelera
                let mut parent = p.parent();
                let mut depth = 0usize;
                while let Some(dir) = parent {
                    if depth >= 16 {
                        break;
                    }
                    depth += 1;
                    let is_trash_root = dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n == "trash" || n == ".gnusync-trash" || n.starts_with("gnusync-trash-"))
                        .unwrap_or(false);
                    if is_trash_root {
                        break;
                    }
                    let is_empty = fs::read_dir(dir)
                        .map(|mut it| it.next().is_none())
                        .unwrap_or(false);
                    if is_empty && fs::remove_dir(dir).is_ok() {
                        parent = dir.parent();
                    } else {
                        break;
                    }
                }
            }
            if db.delete_trash_record(&item.id).is_ok() {
                purged += 1;
            }
        }
    }

    let _ = db.prune_activity_log(5000);
    db.maintenance_checkpoint();
    purged
}

/// Restaura en 1 clic un archivo desde la Papelera de Recuperación local hacia su ubicación original.
pub fn restore_trash_item(db: &HistoryDb, item: &TrashItem) -> Result<PathBuf, String> {
    let src = Path::new(&item.backup_path);
    if !src.is_file() {
        return Err(format!(
            "El archivo de respaldo ya no existe en disco: {}",
            item.backup_path
        ));
    }

    let mut dest = PathBuf::from(&item.original_local_path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    // Si ya existe otro archivo en el destino, restauramos junto a él con sufijo .restored para no pisar datos
    if dest.exists() {
        let stem = dest
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("archivo");
        let ext = dest.extension().and_then(|s| s.to_str());
        let ts = Utc::now().format("%Y%m%d-%H%M%S");
        let new_name = match ext {
            Some(e) => format!("{stem}.restored-{ts}.{e}"),
            None => format!("{stem}.restored-{ts}"),
        };
        dest.set_file_name(new_name);
    }

    if fs::rename(src, &dest).is_err() {
        fs::copy(src, &dest).map_err(|e| format!("Error al restaurar archivo: {e}"))?;
        let _ = fs::remove_file(src);
    }

    let _ = db.mark_trash_restored(&item.id);
    let _ = db.record_activity(
        &item.pair_id,
        &item.pair_name,
        "restored",
        &dest.to_string_lossy(),
        item.size_bytes,
        "ok",
        Some("Restaurado desde Papelera de Recuperación"),
    );

    Ok(dest)
}

/// Construye la vista comparativa lado a lado para `ConflictResolverModal`.
pub fn build_conflict_preview(conflict: ConflictRecord) -> ConflictPreview {
    let local_p = Path::new(&conflict.local_path);
    let conf_p = Path::new(&conflict.conflict_path);

    let ext = local_p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg");

    let (local_exists, local_size, local_modified, local_text_preview) = read_file_preview(local_p, !is_image);
    let (conflict_exists, conflict_size, conflict_modified, conflict_text_preview) =
        read_file_preview(conf_p, !is_image);

    ConflictPreview {
        conflict,
        local_exists,
        local_size,
        local_modified,
        local_text_preview,
        conflict_exists,
        conflict_size,
        conflict_modified,
        conflict_text_preview,
        is_image,
    }
}

fn read_file_preview(path: &Path, allow_text: bool) -> (bool, u64, Option<String>, Option<String>) {
    let Ok(meta) = fs::metadata(path) else {
        return (false, 0, None, None);
    };
    let size = meta.len();
    let modified = meta.modified().ok().map(|st| {
        let dt: chrono::DateTime<Utc> = st.into();
        dt.to_rfc3339()
    });
    let text_preview = if allow_text && size <= 128 * 1024 {
        fs::read(path).ok().and_then(|bytes| {
            String::from_utf8(bytes)
                .ok()
                .map(|s| s.chars().take(4000).collect::<String>())
        })
    } else {
        None
    };
    (true, size, modified, text_preview)
}

/// Resuelve en 1 clic un conflicto moviendo la versión descartada a la Papelera de Recuperación
/// y limpiando el sufijo `.conflict` automáticamente.
pub fn resolve_conflict_on_disk(
    paths: &AppPaths,
    db: &HistoryDb,
    pair: &SyncPair,
    conflict: &ConflictRecord,
    choice: ConflictResolutionChoice,
) -> Result<(), String> {
    let local_p = Path::new(&conflict.local_path);
    let conf_p = Path::new(&conflict.conflict_path);

    match choice {
        ConflictResolutionChoice::KeepBoth => {
            // Renombrar quitando el sufijo `.conflict-...` para que el siguiente sync
            // no vuelva a detectarlo como conflicto en bucle infinito.
            if conf_p.is_file() {
                let renamed = build_keep_both_target_path(conf_p);
                if fs::rename(conf_p, &renamed).is_err() {
                    fs::copy(conf_p, &renamed).map_err(|e| e.to_string())?;
                    let _ = fs::remove_file(conf_p);
                }
            }
            db.mark_conflict_resolved(&conflict.id)
                .map_err(|e| e.to_string())?;
        }
        ConflictResolutionChoice::KeepLocal => {
            if conf_p.is_file() {
                move_to_recovery_trash(paths, db, pair, conf_p)?;
            }
            db.mark_conflict_resolved(&conflict.id)
                .map_err(|e| e.to_string())?;
        }
        ConflictResolutionChoice::KeepDrive => {
            if !conf_p.is_file() {
                return Err(format!(
                    "No se encontró el archivo alternativo en conflicto ({}). No se modificó tu archivo principal por seguridad.",
                    conf_p.display()
                ));
            }
            if local_p.is_file() {
                move_to_recovery_trash(paths, db, pair, local_p)?;
            }
            if fs::rename(conf_p, local_p).is_err() {
                fs::copy(conf_p, local_p).map_err(|e| e.to_string())?;
                let _ = fs::remove_file(conf_p);
            }
            db.mark_conflict_resolved(&conflict.id)
                .map_err(|e| e.to_string())?;
        }
    }

    let _ = db.record_activity(
        &pair.id,
        &pair.name,
        "info",
        &conflict.original_rel_path,
        0,
        "ok",
        Some(&format!("Conflicto resuelto: {choice:?}")),
    );
    Ok(())
}

fn move_to_recovery_trash(
    paths: &AppPaths,
    db: &HistoryDb,
    pair: &SyncPair,
    file_path: &Path,
) -> Result<(), String> {
    let backup_root = match resolve_exdev_safe_backup_dir(paths, pair).map_err(|e| e.to_string())? {
        Some(dir) => dir,
        None => {
            let unique = uuid::Uuid::new_v4().simple().to_string();
            let fallback = paths
                .home_trash_dir(&pair.id)
                .join(format!("{}-{}", Utc::now().format("%Y%m%d-%H%M%S"), &unique[..6]));
            fs::create_dir_all(&fallback).map_err(|e| e.to_string())?;
            fallback
        }
    };
    let fname = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archivo");
    let mut dest = backup_root.join(fname);
    if dest.exists() {
        let unique = uuid::Uuid::new_v4().to_string();
        dest = backup_root.join(format!("{}-{fname}", &unique[..8]));
    }
    let size = fs::metadata(file_path).map(|m| m.len() as i64).unwrap_or(0);

    if fs::rename(file_path, &dest).is_err() {
        fs::copy(file_path, &dest).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(file_path);
    }

    let _ = db.record_trash_item(
        &pair.id,
        &pair.name,
        &file_path.to_string_lossy(),
        &dest.to_string_lossy(),
        size,
    );
    Ok(())
}

/// Detecta archivos con sufijo `.conflict-` creados por `rclone bisync` en la carpeta local.
#[cfg(test)]
pub fn scan_local_conflict_files(pair: &SyncPair, filters: &FilterEngine) -> Vec<(String, String, PathBuf, PathBuf)> {
    let base = Path::new(&pair.local_path);
    inspect_local_folder_and_conflicts(base, filters, true)
        .map(|(_, _, _, conflicts)| conflicts)
        .unwrap_or_default()
}

fn build_keep_both_target_path(conflict_path: &Path) -> PathBuf {
    let fname = conflict_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archivo");
    let clean_base = strip_conflict_suffix(fname).unwrap_or_else(|| fname.to_string());
    let clean_path = conflict_path.with_file_name(&clean_base);
    let stem = clean_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("archivo");
    let ext = clean_path.extension().and_then(|e| e.to_str());

    for n in 0..100u32 {
        let suffix = if n == 0 {
            " (copia en conflicto)".to_string()
        } else {
            format!(" (copia en conflicto {n})")
        };
        let candidate_name = match ext {
            Some(e) => format!("{stem}{suffix}.{e}"),
            None => format!("{stem}{suffix}"),
        };
        let candidate = conflict_path.with_file_name(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }

    let ts = Utc::now().format("%Y%m%d-%H%M%S");
    let fallback_name = match ext {
        Some(e) => format!("{stem} (copia {ts}).{e}"),
        None => format!("{stem} (copia {ts})"),
    };
    conflict_path.with_file_name(fallback_name)
}

pub fn strip_conflict_suffix(filename: &str) -> Option<String> {
    // Solo reconoce sufijos genuinos de `rclone bisync`:
    // - `.conflict-YYYY-MM-DD` (configurado con `--conflict-suffix conflict-{DateOnly}`)
    // - `.conflict<dígitos>` (fallback clásico de rclone, ej. `.conflict1.md`)
    // Evita falsos positivos en archivos legítimos del usuario como `git.conflict.md`.
    let idx = filename.find(".conflict")?;
    if idx == 0 {
        return None;
    }
    let prefix = &filename[..idx];
    let after = &filename[idx + ".conflict".len()..];

    let rest = if let Some(dated) = after.strip_prefix('-') {
        // Exigir fecha YYYY-MM-DD (10 chars)
        let bytes = dated.as_bytes();
        if bytes.len() >= 10
            && bytes[0..4].iter().all(|b| b.is_ascii_digit())
            && bytes[4] == b'-'
            && bytes[5..7].iter().all(|b| b.is_ascii_digit())
            && bytes[7] == b'-'
            && bytes[8..10].iter().all(|b| b.is_ascii_digit())
        {
            // Permitir opcionalmente sufijo numérico extra (ej. `-2026-12-24-1`)
            let tail = &dated[10..];
            let extra_digits = tail
                .bytes()
                .take_while(|b| b.is_ascii_digit() || *b == b'-')
                .count();
            &tail[extra_digits..]
        } else {
            return None;
        }
    } else {
        // Exigir al menos 1 dígito inmediato (ej. `.conflict1.md`)
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        &after[digits..]
    };

    if rest.is_empty() {
        Some(prefix.to_string())
    } else if rest.starts_with('.') {
        Some(format!("{prefix}{rest}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rclone::parser::DryRunSide;
    use tempfile::TempDir;

    #[test]
    fn filter_engine_explains_excludes_and_gdocs() {
        let pair = SyncPair::new(
            "Trabajo".into(),
            "/tmp/trabajo".into(),
            "Trabajo".into(),
            SyncMode::Bidirectional,
            false,
            vec!["*.secret".into()],
        );
        let engine = FilterEngine::compile(&GlobalSettings::default().global_excludes, &pair.excludes);

        let exp_git = engine.explain_file(&pair, Path::new("/tmp/trabajo/.git/HEAD"));
        assert!(!exp_git.will_sync);
        assert!(exp_git.reason.contains(".git/**"));

        let exp_gdoc = engine.explain_file(&pair, Path::new("/tmp/trabajo/plan.gdoc"));
        assert!(!exp_gdoc.will_sync);
        assert!(exp_gdoc.reason.contains("Google Docs"));

        let exp_ok = engine.explain_file(&pair, Path::new("/tmp/trabajo/informe.pdf"));
        assert!(exp_ok.will_sync);
    }

    #[test]
    fn dynamic_max_delete_respects_bisync_vs_sync_semantics() {
        let settings = GlobalSettings::default(); // 10 files, 15%
        // En bisync con carpeta diminuta (5 archivos): no bloquea al borrar 1 archivo (20%)
        assert_eq!(
            compute_rclone_max_delete(&SyncMode::Bidirectional, 5, &settings),
            Some(100)
        );
        // En bisync con 10 archivos: respeta max_delete_percent (15%), bloqueando borrado masivo remoto
        assert_eq!(
            compute_rclone_max_delete(&SyncMode::Bidirectional, 10, &settings),
            Some(15)
        );
        // En bisync con 100 archivos: 10 archivos = 10% (<15%) -> usa 10%
        assert_eq!(
            compute_rclone_max_delete(&SyncMode::Bidirectional, 100, &settings),
            Some(10)
        );
        // En sync (conteo absoluto) con 1000 archivos: respeta tope absoluto de 10
        assert_eq!(
            compute_rclone_max_delete(&SyncMode::UploadMirror, 1000, &settings),
            Some(10)
        );
    }

    #[test]
    fn circuit_breaker_blocks_sudden_empty_and_mount_change() {
        let mut pair = SyncPair::new(
            "Fotos".into(),
            "/tmp/fotos".into(),
            "Fotos".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        pair.last_known_file_count = 42;
        pair.last_known_dev_id = Some(100);

        assert_eq!(
            check_sanity_circuit_breaker(&pair, 0, 100, Some(42)),
            Err(SanityBlockReason::SuddenLocalEmpty { previous_count: 42 })
        );
        assert_eq!(
            check_sanity_circuit_breaker(&pair, 42, 200, Some(42)),
            Err(SanityBlockReason::MountChanged {
                previous_dev: 100,
                current_dev: 200
            })
        );
        assert_eq!(
            check_sanity_circuit_breaker(&pair, 42, 100, Some(0)),
            Err(SanityBlockReason::SuddenRemoteEmpty { previous_count: 42 })
        );
    }

    #[test]
    fn toctou_rejects_unapproved_new_delete() {
        let pair = SyncPair::new(
            "Docs".into(),
            "/tmp/docs".into(),
            "Docs".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let settings = GlobalSettings::default();
        let initial_deletes: Vec<DryRunChange> = (0..12)
            .map(|i| DryRunChange {
                action: "delete".into(),
                side: DryRunSide::Remote,
                path: format!("f{i}.txt"),
            })
            .collect();

        let pending = evaluate_dry_run_safety(&pair, &initial_deletes, 20, &settings)
            .expect("debe disparar aprobación");
        assert!(verify_toctou_subset(&pending.approved_delete_set, &initial_deletes).is_ok());

        let mut mutated = initial_deletes.clone();
        mutated.push(DryRunChange {
            action: "delete".into(),
            side: DryRunSide::Remote,
            path: "archivo_nuevo_no_aprobado.txt".into(),
        });
        let err = verify_toctou_subset(&pending.approved_delete_set, &mutated).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].path, "archivo_nuevo_no_aprobado.txt");
    }

    #[test]
    fn trash_restore_and_conflict_resolution_work_cleanly() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let db = HistoryDb::open(&paths.history_db_path()).unwrap();

        let local_dir = tmp.path().join("sync_folder");
        fs::create_dir_all(&local_dir).unwrap();
        let orig = local_dir.join("notas.txt");
        let conf = local_dir.join("notas.conflict-2026-12-24.txt");
        fs::write(&orig, "version local").unwrap();
        fs::write(&conf, "version drive").unwrap();

        let pair = SyncPair::new(
            "Notas".into(),
            local_dir.to_string_lossy().to_string(),
            "Notas".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );

        let (rec, is_new) = db
            .record_conflict(
                &pair.id,
                &pair.name,
                "notas.txt",
                "notas.conflict-2026-12-24.txt",
                &orig.to_string_lossy(),
                &conf.to_string_lossy(),
            )
            .unwrap();
        assert!(is_new);

        // Elegimos Conservar versión de Drive -> la local va a Papelera de Recuperación
        resolve_conflict_on_disk(&paths, &db, &pair, &rec, ConflictResolutionChoice::KeepDrive)
            .unwrap();
        assert_eq!(fs::read_to_string(&orig).unwrap(), "version drive");
        assert!(!conf.exists());

        // Restaurar la versión local desde la Papelera de Recuperación
        let trash = db.list_trash_items(10).unwrap();
        assert_eq!(trash.len(), 1);
        let restored_path = restore_trash_item(&db, &trash[0]).unwrap();
        assert!(restored_path.exists());
        assert_eq!(fs::read_to_string(&restored_path).unwrap(), "version local");
    }

    #[test]
    fn keep_both_renames_conflict_file_to_prevent_re_detection_loop() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let db = HistoryDb::open(&paths.history_db_path()).unwrap();

        let local_dir = tmp.path().join("sync_folder");
        fs::create_dir_all(&local_dir).unwrap();
        let orig = local_dir.join("doc.md");
        let conf = local_dir.join("doc.conflict-2026-12-25.md");
        fs::write(&orig, "v2").unwrap();
        fs::write(&conf, "v1").unwrap();

        let pair = SyncPair::new(
            "Docs".into(),
            local_dir.to_string_lossy().to_string(),
            "Docs".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let (rec, _) = db
            .record_conflict(
                &pair.id,
                &pair.name,
                "doc.md",
                "doc.conflict-2026-12-25.md",
                &orig.to_string_lossy(),
                &conf.to_string_lossy(),
            )
            .unwrap();

        resolve_conflict_on_disk(&paths, &db, &pair, &rec, ConflictResolutionChoice::KeepBoth)
            .unwrap();

        assert!(orig.exists());
        assert!(!conf.exists(), "el archivo con sufijo .conflict- debe haberse renombrado");
        assert!(local_dir.join("doc (copia en conflicto).md").exists());

        let filters = FilterEngine::compile(&[], &[]);
        assert!(
            scan_local_conflict_files(&pair, &filters).is_empty(),
            "no debe re-detectar conflicto en el siguiente sync"
        );
    }

    #[test]
    fn backup_dir_never_overlaps_synced_home_and_internal_dirs_are_excluded() {
        let tmp = TempDir::new().unwrap();
        let fake_home = tmp.path().join("home_lucas");
        let paths = AppPaths {
            config_dir: fake_home.join(".config/gnusync"),
            data_dir: fake_home.join(".local/share/gnusync"),
            cache_dir: fake_home.join(".cache/gnusync"),
        };
        paths.ensure_dirs().unwrap();

        let pair = SyncPair::new(
            "lucas".into(),
            fake_home.to_string_lossy().to_string(),
            "thinkpad_home_lucas".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );

        let bdir = resolve_exdev_safe_backup_dir(&paths, &pair)
            .unwrap()
            .expect("debe resolver un backup-dir fuera de fake_home");
        assert!(
            !paths_overlap(&bdir, &fake_home),
            "backup-dir {} no puede solaparse con {}",
            bdir.display(),
            fake_home.display()
        );

        let engine = FilterEngine::compile_for_pair(
            &paths,
            &pair,
            &GlobalSettings::default().global_excludes,
        );
        assert!(engine.is_excluded(Path::new(".config/gnusync/rclone.conf")));
        assert!(engine.is_excluded(Path::new(".local/share/gnusync/history.db")));
        assert!(engine.is_excluded(Path::new(".cache/gnusync/bisync/abc/test.lst")));
        assert!(!engine.is_excluded(Path::new("Documentos/nota.txt")));
    }

    #[test]
    fn dot_star_exclude_blocks_both_hidden_files_and_hidden_directories() {
        let engine = FilterEngine::compile(&[".*".to_string()], &[]);
        assert!(engine.is_excluded(Path::new(".bashrc")));
        assert!(engine.is_excluded(Path::new(".stfolder")));
        assert!(engine.is_excluded(Path::new(".stfolder/syncthing-folder-991605.txt")));
        assert!(engine.is_excluded(Path::new("sub/.hidden/file.txt")));
        assert!(!engine.is_excluded(Path::new("Documentos/normal.txt")));

        let (rendered, _) = engine.render_rclone_filters();
        assert!(rendered.contains("- .*\n"), "debe emitir regla de archivo: {rendered}");
        assert!(
            rendered.contains("- .*/**\n"),
            "debe emitir regla de directorio para rclone: {rendered}"
        );
    }

    #[test]
    fn strip_conflict_suffix_ignores_normal_user_files_and_matches_rclone_formats() {
        assert_eq!(strip_conflict_suffix("git.conflict.md"), None);
        assert_eq!(strip_conflict_suffix("my.conflict.notes.txt"), None);
        assert_eq!(
            strip_conflict_suffix("nota.conflict-2026-12-25.md"),
            Some("nota.md".into())
        );
        assert_eq!(
            strip_conflict_suffix("nota.md.conflict-2026-12-25"),
            Some("nota.md".into())
        );
        assert_eq!(
            strip_conflict_suffix("doc.conflict1.pdf"),
            Some("doc.pdf".into())
        );
    }

    #[test]
    fn keep_drive_preserves_local_file_if_conflict_file_is_missing() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let db = HistoryDb::open(&paths.history_db_path()).unwrap();
        let local_dir = tmp.path().join("docs");
        fs::create_dir_all(&local_dir).unwrap();
        let orig = local_dir.join("importante.txt");
        let missing_conf = local_dir.join("importante.conflict-2026-12-25.txt");
        fs::write(&orig, "contenido valioso").unwrap();

        let pair = SyncPair::new(
            "Docs".into(),
            local_dir.to_string_lossy().to_string(),
            "Docs".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let (rec, _) = db
            .record_conflict(
                &pair.id,
                &pair.name,
                "importante.txt",
                "importante.conflict-2026-12-25.txt",
                &orig.to_string_lossy(),
                &missing_conf.to_string_lossy(),
            )
            .unwrap();

        let err = resolve_conflict_on_disk(
            &paths,
            &db,
            &pair,
            &rec,
            ConflictResolutionChoice::KeepDrive,
        );
        assert!(err.is_err(), "debe fallar si el archivo alternativo no existe");
        assert!(orig.exists(), "no debe haber movido el archivo principal a papelera");
        assert_eq!(fs::read_to_string(&orig).unwrap(), "contenido valioso");
    }

    #[test]
    fn evaluate_dry_run_after_rclone_abort_always_builds_approvable_pending() {
        let pair = SyncPair::new(
            "Docs".into(),
            "/tmp/docs".into(),
            "Docs".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let settings = GlobalSettings::default();
        let changes = vec![
            DryRunChange {
                action: "delete".into(),
                side: DryRunSide::Remote,
                path: "a.txt".into(),
            },
            DryRunChange {
                action: "delete".into(),
                side: DryRunSide::Remote,
                path: "b.txt".into(),
            },
        ];
        // Con known_files=25 y 2 borrados (8% < 15%), evaluate normal devuelve None,
        // pero tras aborto real de rclone debe devolver aprobación válida (no circuit_breaker).
        assert!(evaluate_dry_run_safety(&pair, &changes, 25, &settings).is_none());
        let pending = evaluate_dry_run_safety_after_rclone_abort(&pair, &changes, 25, &settings)
            .expect("debe crear PendingSafetyApproval aprobable");
        assert!(!pending.is_circuit_breaker);
        assert_eq!(pending.delete_count, 2);
    }

    #[test]
    fn list_excluded_items_matches_excluded_count_and_reports_rule() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("home");
        fs::create_dir_all(root.join(".git/objects")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join(".bashrc"), "export X=1").unwrap();
        fs::write(root.join("docs/reporte.pdf"), "pdf").unwrap();
        fs::write(root.join("docs/debug.log"), "log").unwrap();

        let engine = FilterEngine::compile(&[".git/**".into()], &[".*".into(), "*.log".into()]);
        let (_, excluded_count, _) = inspect_local_folder(&root, &engine).unwrap();
        let items = list_excluded_items_in_folder(&root, &engine, 100).unwrap();

        assert_eq!(items.len() as u64, excluded_count);
        assert!(items.iter().any(|i| i.rel_path == ".git" && i.is_dir));
        assert!(items.iter().any(|i| i.rel_path == ".bashrc" && !i.is_dir && i.rule == ".*"));
        assert!(items
            .iter()
            .any(|i| i.rel_path == "docs/debug.log" && i.rule == "*.log" && i.source == "folder"));
    }
}
