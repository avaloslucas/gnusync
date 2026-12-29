use crate::config::{atomic_write, AppPaths};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Error)]
pub enum InstanceError {
    #[error("Ya existe otra instancia de GNUSync en ejecución")]
    AlreadyRunning,
    #[error("Error de E/S en gestión de instancia/autostart: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    SetupFailed(String),
}

/// Bloqueo exclusivo de sistema operativo (flock) sobre ~/.cache/gnusync/daemon.lock
/// Garantiza que nunca corran dos instancias del motor bisync/SQLite simultáneamente.
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire(paths: &AppPaths) -> Result<Self, InstanceError> {
        let lock_path = paths.daemon_lock_path();
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;

        match file.try_lock_exclusive() {
            Ok(()) => Ok(Self { _file: file }),
            Err(_) => Err(InstanceError::AlreadyRunning),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppImageIntegrationStatus {
    pub running_as_appimage: bool,
    pub current_binary_path: String,
    pub appimage_setup_available: bool,
    pub installed: bool,
    pub installed_appimage_path: Option<String>,
    pub desktop_entry_path: Option<String>,
    pub autostart_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallDataPathInfo {
    pub path: String,
    pub size_bytes: u64,
}

/// Resuelve la ruta persistente del ejecutable:
/// Dentro de un .AppImage SIEMPRE usa la variable de entorno $APPIMAGE
/// (nunca current_exe(), que apunta al montaje efímero /tmp/.mount_...).
pub fn resolve_persistent_executable() -> PathBuf {
    if let Ok(appimage) = std::env::var("APPIMAGE") {
        let trimmed = appimage.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("gnusync"))
}

pub fn is_running_as_appimage() -> bool {
    std::env::var("APPIMAGE")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

const APPIMAGE_INJECTED_ENV_VARS: &[&str] = &[
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "LD_LIBRARY_PATH",
    "GTK_DATA_PREFIX",
    "GTK_EXE_PREFIX",
    "GTK_PATH",
    "GTK_IM_MODULE_FILE",
    "GDK_PIXBUF_MODULE_FILE",
    "GI_TYPELIB_PATH",
    "GIO_MODULE_DIR",
    "GSETTINGS_SCHEMA_DIR",
];

fn cleaned_xdg_data_dirs() -> Option<String> {
    let appdir = std::env::var("APPDIR").ok()?;
    let xdg_dirs = std::env::var("XDG_DATA_DIRS").ok()?;
    let cleaned: Vec<&str> = xdg_dirs
        .split(':')
        .filter(|seg| !seg.is_empty() && !seg.starts_with(&appdir))
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.join(":"))
    }
}

/// Elimina las variables inyectadas por `linuxdeploy`/AppImage antes de invocar procesos externos
/// (`xdg-open`, `appimage-setup`, relanzamiento tras auto-actualización) para evitar colisiones
/// con librerías o montajes `/tmp/.mount_...` efímeros.
pub fn clean_appimage_env_std(cmd: &mut std::process::Command) {
    for var in APPIMAGE_INJECTED_ENV_VARS {
        cmd.env_remove(var);
    }
    if let Some(cleaned) = cleaned_xdg_data_dirs() {
        cmd.env("XDG_DATA_DIRS", cleaned);
    }
}

pub fn clean_appimage_env_tokio(cmd: &mut Command) {
    for var in APPIMAGE_INJECTED_ENV_VARS {
        cmd.env_remove(var);
    }
    if let Some(cleaned) = cleaned_xdg_data_dirs() {
        cmd.env("XDG_DATA_DIRS", cleaned);
    }
}

const APP_ICON_128_PNG: &[u8] = include_bytes!("../../icons/128x128.png");
const APP_ICON_256_PNG: &[u8] = include_bytes!("../../icons/128x128@2x.png");
pub const GTK_APP_ID: &str = "org.gnusync.app";

fn autostart_desktop_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("autostart").join("gnusync.desktop"))
}

fn appimage_setup_desktop_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("applications").join("appimage-setup-gnusync.desktop"))
}

fn runtime_desktop_shim_paths() -> Vec<PathBuf> {
    let Some(apps) = dirs::data_dir().map(|d| d.join("applications")) else {
        return Vec::new();
    };
    vec![
        apps.join("gnusync.desktop"),
        apps.join("org.gnusync.app.desktop"),
    ]
}

fn installed_hicolor_icon_paths() -> Vec<(PathBuf, &'static [u8])> {
    let Some(icons_base) = dirs::data_dir().map(|d| d.join("icons").join("hicolor")) else {
        return Vec::new();
    };
    vec![
        (icons_base.join("128x128/apps/gnusync.png"), APP_ICON_128_PNG),
        (
            icons_base.join("128x128/apps/org.gnusync.app.png"),
            APP_ICON_128_PNG,
        ),
        (icons_base.join("256x256/apps/gnusync.png"), APP_ICON_256_PNG),
        (
            icons_base.join("256x256/apps/org.gnusync.app.png"),
            APP_ICON_256_PNG,
        ),
    ]
}

fn primary_runtime_icon_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("icons/hicolor/256x256/apps/org.gnusync.app.png"))
}

fn refresh_local_desktop_caches(apps_dir: &Path) {
    let mut udb = std::process::Command::new("update-desktop-database");
    udb.arg(apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    clean_appimage_env_std(&mut udb);
    let _ = udb.status();
    if let Some(hicolor_dir) = dirs::data_dir().map(|d| d.join("icons").join("hicolor")) {
        if hicolor_dir.is_dir() {
            let mut ic = std::process::Command::new("gtk-update-icon-cache");
            ic.args(["-q", "-t"])
                .arg(&hicolor_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            clean_appimage_env_std(&mut ic);
            let _ = ic.status();
        }
    }
}

/// Extrae la ruta del ejecutable de una línea `Exec=...` de un archivo `.desktop`.
fn extract_desktop_exec_path(exec_val: &str) -> Option<String> {
    let trimmed = exec_val.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let p = rest[..end].replace("\\\"", "\"");
        return if p.is_empty() { None } else { Some(p) };
    }
    let tok = trimmed.split_whitespace().next()?;
    if tok.is_empty() {
        None
    } else {
        Some(tok.to_string())
    }
}

/// Determina si un archivo `.desktop` corresponde a GNUSync (por nombre de archivo,
/// `StartupWMClass`, `Name` o `Exec` apuntando a un `GNUSync*.AppImage`).
fn is_gnusync_desktop_file(desktop_path: &Path) -> bool {
    let fname = desktop_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if fname == "appimage-setup-gnusync.desktop"
        || fname == "org.gnusync.app.desktop"
        || fname == "gnusync.desktop"
        || (fname.starts_with("appimage-setup-gnusync") && fname.ends_with(".desktop"))
    {
        return true;
    }
    let Ok(raw) = fs::read_to_string(desktop_path) else {
        return false;
    };
    let mut in_entry = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_entry = t == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(v) = t.strip_prefix("StartupWMClass=") {
            let vl = v.trim().to_ascii_lowercase();
            if vl == GTK_APP_ID || vl == "gnusync" {
                return true;
            }
        } else if let Some(v) = t.strip_prefix("Exec=") {
            if let Some(ep) = extract_desktop_exec_path(v) {
                let base = Path::new(&ep)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if base.starts_with("gnusync") && base.ends_with(".appimage") {
                    return true;
                }
            }
        } else if let Some(v) = t.strip_prefix("X-AppImage-Setup-File=") {
            let base = Path::new(v.trim())
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if base.starts_with("gnusync") && base.ends_with(".appimage") {
                return true;
            }
        }
    }
    false
}

/// Parchea un `.desktop` existente para garantizar `StartupWMClass=org.gnusync.app`,
/// `Icon=` válido y —cuando se proporciona `target_exec`— `Exec=` (incluidas acciones)
/// y `X-AppImage-Setup-File=` apuntando exactamente al `.AppImage` activo.
fn patch_desktop_entry(
    desktop_path: &Path,
    fallback_icon: &str,
    target_exec: Option<&Path>,
) -> bool {
    let Ok(raw) = fs::read_to_string(desktop_path) else {
        return false;
    };
    let escaped_target = target_exec.map(|p| p.to_string_lossy().replace('"', "\\\""));
    let raw_target = target_exec.map(|p| p.to_string_lossy().to_string());

    let mut lines: Vec<String> = Vec::new();
    let mut saw_wm_class = false;
    let mut saw_exec = false;
    let mut saw_setup_file = false;
    let mut section = String::new();

    let is_setup_entry = desktop_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.starts_with("appimage-setup-"))
        .unwrap_or(false)
        || raw.contains("X-AppImage-Setup=");

    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if section == "[Desktop Entry]" {
                if !saw_wm_class {
                    lines.push(format!("StartupWMClass={GTK_APP_ID}"));
                    saw_wm_class = true;
                }
                if let Some(ref esc) = escaped_target {
                    if !saw_exec {
                        lines.push(format!("Exec=\"{esc}\""));
                        saw_exec = true;
                    }
                }
                if is_setup_entry {
                    if let Some(ref rt) = raw_target {
                        if !saw_setup_file {
                            lines.push(format!("X-AppImage-Setup-File={rt}"));
                            saw_setup_file = true;
                        }
                    }
                }
            }
            section = trimmed.to_string();
            lines.push(trimmed.to_string());
            continue;
        }
        if section == "[Desktop Entry]" {
            if trimmed.starts_with("StartupWMClass=") {
                saw_wm_class = true;
                lines.push(format!("StartupWMClass={GTK_APP_ID}"));
                continue;
            }
            if let Some(icon_path) = trimmed.strip_prefix("Icon=") {
                let p = Path::new(icon_path.trim());
                if p.is_absolute() && !p.is_file() {
                    lines.push(format!("Icon={fallback_icon}"));
                    continue;
                }
            }
            if let Some(ref esc) = escaped_target {
                if let Some(orig_exec) = trimmed.strip_prefix("Exec=") {
                    saw_exec = true;
                    let field_code = orig_exec
                        .split_whitespace()
                        .find(|tok| matches!(*tok, "%u" | "%U" | "%f" | "%F"))
                        .map(|tok| format!(" {tok}"))
                        .unwrap_or_default();
                    lines.push(format!("Exec=\"{esc}\"{field_code}"));
                    continue;
                }
                if trimmed.starts_with("TryExec=") {
                    continue;
                }
                if trimmed.starts_with("X-AppImage-Setup-File=") {
                    saw_setup_file = true;
                    if let Some(ref rt) = raw_target {
                        lines.push(format!("X-AppImage-Setup-File={rt}"));
                    }
                    continue;
                }
                if trimmed.starts_with("X-AppImage-Setup-Path=") {
                    continue;
                }
            }
        } else if section.starts_with("[Desktop Action ") {
            if let Some(ref esc) = escaped_target {
                if let Some(orig_exec) = trimmed.strip_prefix("Exec=") {
                    let rest = if let Some(after_q) = orig_exec.trim_start().strip_prefix('"') {
                        after_q
                            .find('"')
                            .map(|idx| after_q[idx + 1..].trim())
                            .unwrap_or("")
                    } else {
                        orig_exec
                            .trim_start()
                            .split_once(char::is_whitespace)
                            .map(|(_, r)| r.trim())
                            .unwrap_or("")
                    };
                    if rest.is_empty() {
                        lines.push(format!("Exec=\"{esc}\""));
                    } else {
                        lines.push(format!("Exec=\"{esc}\" {rest}"));
                    }
                    continue;
                }
            }
        }
        lines.push(trimmed.to_string());
    }
    if section == "[Desktop Entry]" {
        if !saw_wm_class {
            lines.push(format!("StartupWMClass={GTK_APP_ID}"));
        }
        if let Some(ref esc) = escaped_target {
            if !saw_exec {
                lines.push(format!("Exec=\"{esc}\""));
            }
        }
        if is_setup_entry {
            if let Some(ref rt) = raw_target {
                if !saw_setup_file {
                    lines.push(format!("X-AppImage-Setup-File={rt}"));
                }
            }
        }
    }

    let mut updated = lines.join("\n");
    if !updated.ends_with('\n') {
        updated.push('\n');
    }
    if updated != raw {
        let _ = atomic_write(desktop_path, updated.as_bytes(), Some(0o644));
        return true;
    }
    false
}

fn ensure_hicolor_icons_installed() -> (bool, String) {
    let mut changed = false;
    for (path, bytes) in installed_hicolor_icon_paths() {
        let needs_write = fs::metadata(&path)
            .map(|m| m.len() != bytes.len() as u64)
            .unwrap_or(true);
        if needs_write && atomic_write(&path, bytes, Some(0o644)).is_ok() {
            changed = true;
        }
    }
    let icon_val = primary_runtime_icon_path()
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| GTK_APP_ID.to_string());
    (changed, icon_val)
}

fn write_runtime_org_desktop(apps_dir: &Path, exec_path: &Path, icon_val: &str) -> bool {
    let escaped_exec = exec_path.to_string_lossy().replace('"', "\\\"");
    let desktop_path = apps_dir.join(format!("{GTK_APP_ID}.desktop"));
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=GNUSync\n\
         Comment=Sincronización de Google Drive en tiempo real estilo iCloud\n\
         Exec=\"{escaped_exec}\"\n\
         Icon={icon_val}\n\
         Terminal=false\n\
         Categories=Utility;Network;FileTools;\n\
         StartupWMClass={GTK_APP_ID}\n"
    );
    let needs_write = fs::read_to_string(&desktop_path)
        .map(|existing| existing != content)
        .unwrap_or(true);
    if needs_write && atomic_write(&desktop_path, content.as_bytes(), Some(0o644)).is_ok() {
        return true;
    }
    false
}

/// Sincroniza TODOS los lanzadores `.desktop` de GNUSync en `apps_dir` y el autostart
/// para que apunten inequívocamente a `target_exec` (sin dejar entradas con versiones viejas).
fn sync_desktop_launchers_in_dir(
    apps_dir: &Path,
    target_exec: &Path,
    icon_val: &str,
) -> bool {
    let mut changed = false;
    let _ = fs::create_dir_all(apps_dir);

    let canonical_setup = apps_dir.join("appimage-setup-gnusync.desktop");
    let runtime_desktop = apps_dir.join(format!("{GTK_APP_ID}.desktop"));
    let legacy_desktop = apps_dir.join("gnusync.desktop");

    if legacy_desktop.exists() && fs::remove_file(&legacy_desktop).is_ok() {
        changed = true;
    }

    let has_canonical_setup = canonical_setup.is_file();
    if has_canonical_setup {
        if runtime_desktop.exists() && fs::remove_file(&runtime_desktop).is_ok() {
            changed = true;
        }
        if patch_desktop_entry(&canonical_setup, icon_val, Some(target_exec)) {
            changed = true;
        }
    } else if write_runtime_org_desktop(apps_dir, target_exec, icon_val) {
        changed = true;
    }

    // Revisar cualquier otro `.desktop` de GNUSync en `~/.local/share/applications/`
    // (ej. versiones antiguas `appimage-setup-gnusync-0.1.x.desktop` o lanzadores manuales)
    if let Ok(entries) = fs::read_dir(apps_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            if p == canonical_setup || (!has_canonical_setup && p == runtime_desktop) {
                continue;
            }
            if !is_gnusync_desktop_file(&p) {
                continue;
            }
            let fname = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            // Eliminar duplicados viejos de `appimage-setup-gnusync*.desktop`; actualizar cualquier otro
            if fname.starts_with("appimage-setup-gnusync") {
                if fs::remove_file(&p).is_ok() {
                    changed = true;
                }
            } else if patch_desktop_entry(&p, icon_val, Some(target_exec)) {
                changed = true;
            }
        }
    }

    changed
}

/// Garantiza tras una actualización (o instalación) que TODOS los lanzadores `.desktop` de GNOME
/// y la entrada de autostart apunten exactamente al nuevo `.AppImage` y refresca las cachés XDG.
pub fn sync_desktop_launchers_for_executable(target_exec: &Path, autostart_enabled: bool) {
    let (_, icon_val) = ensure_hicolor_icons_installed();
    if let Some(apps_dir) = dirs::data_dir().map(|d| d.join("applications")) {
        let _ = sync_desktop_launchers_in_dir(&apps_dir, target_exec, &icon_val);
        // Refrescar siempre las cachés XDG tras actualizar versión para que GNOME Shell recargue Exec=
        refresh_local_desktop_caches(&apps_dir);
    }
    if autostart_enabled {
        let _ = sync_autostart_entry_for_exec(true, Some(target_exec));
    }
}

/// Instala los íconos PNG en `~/.local/share/icons/hicolor/` y garantiza una entrada `.desktop`
/// con `StartupWMClass=org.gnusync.app` (sin `NoDisplay=true`, que rompe `ShellAppSystem` en
/// GNOME Wayland) ANTES de que GTK inicialice y mapee la ventana principal.
/// Además auto-repara `Exec=` / `X-AppImage-Setup-File=` si quedaron apuntando a una versión
/// anterior ya eliminada de `~/AppImages/`.
pub fn ensure_runtime_desktop_icon() {
    let (mut changed, icon_val) = ensure_hicolor_icons_installed();

    let Some(apps_dir) = dirs::data_dir().map(|d| d.join("applications")) else {
        return;
    };

    // Limpiar el viejo shim `gnusync.desktop` para evitar duplicados o conflictos de WMClass
    let legacy_desktop = apps_dir.join("gnusync.desktop");
    if legacy_desktop.exists() && fs::remove_file(&legacy_desktop).is_ok() {
        changed = true;
    }

    if let Some(setup_desktop) = appimage_setup_desktop_path().filter(|p| p.is_file()) {
        // Si el `.desktop` apunta a un AppImage borrado/viejo, o si la instancia actual corre
        // desde ~/AppImages/ con un archivo distinto, sincronizar automáticamente los lanzadores.
        let exec_recorded =
            read_desktop_key(&setup_desktop, "Exec").and_then(|v| extract_desktop_exec_path(&v));
        let setup_file_recorded = read_desktop_key(&setup_desktop, "X-AppImage-Setup-File");
        let stale_exec = exec_recorded
            .as_deref()
            .map(|p| !Path::new(p).is_file())
            .unwrap_or(true);
        let stale_setup_file = setup_file_recorded
            .as_deref()
            .map(|p| !Path::new(p).is_file())
            .unwrap_or(true);

        let running_exec = resolve_persistent_executable();
        let running_in_appimages = is_running_as_appimage()
            && appimage_dir_path()
                .map(|dir| running_exec.starts_with(&dir) && running_exec.is_file())
                .unwrap_or(false);
        let running_differs = running_in_appimages
            && (exec_recorded.as_deref().map(Path::new) != Some(running_exec.as_path())
                || setup_file_recorded.as_deref().map(Path::new) != Some(running_exec.as_path()));

        let repair_target: Option<PathBuf> = if running_differs {
            Some(running_exec)
        } else if stale_exec || stale_setup_file {
            find_newest_appimage_in_dir()
                .or_else(|| is_running_as_appimage().then_some(running_exec))
                .filter(|p| p.is_file())
        } else {
            None
        };

        if let Some(ref target) = repair_target {
            if sync_desktop_launchers_in_dir(&apps_dir, target, &icon_val) {
                changed = true;
            }
        } else {
            let runtime_desktop = apps_dir.join(format!("{GTK_APP_ID}.desktop"));
            if runtime_desktop.exists() && fs::remove_file(&runtime_desktop).is_ok() {
                changed = true;
            }
            if patch_desktop_entry(&setup_desktop, &icon_val, None) {
                changed = true;
            }
        }
    } else {
        // Ejecución directa del `.AppImage` (aún no instalado con `appimage-setup`):
        // escribir `org.gnusync.app.desktop` (nombre idéntico al GTK app_id, sin `NoDisplay=true`)
        // para que GNOME Wayland / KDE muestren el ícono en Dock y Alt+Tab desde el primer instante.
        let exec_path = resolve_persistent_executable();
        if write_runtime_org_desktop(&apps_dir, &exec_path, &icon_val) {
            changed = true;
        }
    }

    if changed {
        refresh_local_desktop_caches(&apps_dir);
        // Dar margen mínimo a `GFileMonitor` de GNOME Shell para indexar el .desktop antes de mapear la ventana
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

fn cleanup_runtime_desktop_icon() {
    for p in runtime_desktop_shim_paths() {
        let _ = fs::remove_file(p);
    }
    for (p, _) in installed_hicolor_icon_paths() {
        let _ = fs::remove_file(p);
    }
}

pub fn appimage_dir_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("APPIMAGE_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    dirs::home_dir().map(|h| h.join("AppImages"))
}

fn find_newest_appimage_in_dir() -> Option<PathBuf> {
    let dir = appimage_dir_path()?;
    let entries = fs::read_dir(&dir).ok()?;
    let mut matches: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name_lower = entry.file_name().to_string_lossy().to_lowercase();
        if name_lower.starts_with("gnusync") && name_lower.ends_with(".appimage") {
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::UNIX_EPOCH);
            matches.push((mtime, name_lower, path));
        }
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    matches.into_iter().next().map(|(_, _, p)| p)
}

fn read_desktop_key(file: &Path, key: &str) -> Option<String> {
    let raw = fs::read_to_string(file).ok()?;
    let prefix = format!("{key}=");
    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(val) = trimmed.strip_prefix(&prefix) {
            let clean = val.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn find_installed_gnusync_appimage() -> (Option<PathBuf>, Option<PathBuf>) {
    let desktop_file = appimage_setup_desktop_path().filter(|p| p.is_file());

    if let Some(ref df) = desktop_file {
        if let Some(recorded) = read_desktop_key(df, "X-AppImage-Setup-File") {
            let p = PathBuf::from(&recorded);
            if p.is_file() {
                return (Some(p), desktop_file);
            }
        }
        if let Some(exec_val) = read_desktop_key(df, "Exec") {
            if let Some(exec_path) = extract_desktop_exec_path(&exec_val) {
                let p = PathBuf::from(&exec_path);
                if p.is_file() {
                    return (Some(p), desktop_file);
                }
            }
        }
    }

    (find_newest_appimage_in_dir(), desktop_file)
}

/// Localiza el binario/script `appimage-setup`:
/// 1. `~/.local/bin/appimage-setup` (prioritario para usar siempre la versión más reciente del usuario)
/// 2. Cualquier directorio en `$PATH`
/// 3. `/usr/local/bin/appimage-setup` o `/usr/bin/appimage-setup`
/// 4. Embebido junto al binario actual (`/tmp/.mount_.../usr/bin/appimage-setup`)
/// 5. Ruta de desarrollo `scripts/appimage-setup`
pub fn resolve_appimage_setup_bin() -> Option<PathBuf> {
    if let Some(home) = dirs::home_dir() {
        let user_bin = home.join(".local").join("bin").join("appimage-setup");
        if user_bin.is_file() {
            return Some(user_bin);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("appimage-setup");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for sys in ["/usr/local/bin/appimage-setup", "/usr/bin/appimage-setup"] {
        let p = PathBuf::from(sys);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("appimage-setup");
            if bundled.is_file() {
                return Some(bundled);
            }
        }
    }

    #[cfg(any(debug_assertions, test))]
    {
        let dev_script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("scripts")
            .join("appimage-setup");
        if dev_script.is_file() {
            return Some(dev_script);
        }
    }

    None
}

fn render_desktop_entry(exec_path: &Path, minimized: bool) -> String {
    let escaped = exec_path.to_string_lossy().replace('"', "\\\"");
    let exec_line = if minimized {
        format!("\"{escaped}\" --minimized")
    } else {
        format!("\"{escaped}\"")
    };
    let autostart_extras = if minimized {
        "X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=3\n\
         StartupNotify=false\n"
    } else {
        ""
    };
    let icon_val = primary_runtime_icon_path()
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "gnusync".to_string());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=GNUSync\n\
         Comment=Sincronización de Google Drive en tiempo real estilo iCloud\n\
         Exec={exec_line}\n\
         Icon={icon_val}\n\
         Terminal=false\n\
         Categories=Utility;Network;FileTools;\n\
         StartupWMClass=org.gnusync.app\n\
         {autostart_extras}"
    )
}

fn sync_autostart_entry_for_exec(
    enabled: bool,
    explicit_exec: Option<&Path>,
) -> Result<(), InstanceError> {
    let Some(desktop_path) = autostart_desktop_path() else {
        return Ok(());
    };
    if !enabled {
        if desktop_path.exists() {
            let _ = fs::remove_file(&desktop_path);
        }
        return Ok(());
    }

    let exec_path = match explicit_exec {
        Some(p) => p.to_path_buf(),
        None => {
            let (installed_appimage, _) = find_installed_gnusync_appimage();
            installed_appimage.unwrap_or_else(resolve_persistent_executable)
        }
    };
    let content = render_desktop_entry(&exec_path, true);
    atomic_write(&desktop_path, content.as_bytes(), Some(0o644))?;
    Ok(())
}

/// Activa o desactiva `~/.config/autostart/gnusync.desktop` usando el `.AppImage` instalado (si existe) o `$APPIMAGE`.
pub fn sync_autostart_entry(enabled: bool) -> Result<(), InstanceError> {
    sync_autostart_entry_for_exec(enabled, None)
}

/// Auto-repara el archivo autostart si el usuario movió o actualizó el `.AppImage` de ruta,
/// o lo elimina si el usuario tiene desactivado el inicio automático.
pub fn repair_autostart_if_needed(autostart_enabled: bool) {
    if !autostart_enabled {
        let _ = sync_autostart_entry(false);
        return;
    }
    let Some(desktop_path) = autostart_desktop_path() else {
        return;
    };
    let (installed_appimage, _) = find_installed_gnusync_appimage();
    let expected_exec = installed_appimage
        .unwrap_or_else(resolve_persistent_executable)
        .to_string_lossy()
        .to_string();
    let needs_update = match fs::read_to_string(&desktop_path) {
        Ok(content) => {
            !content.contains(&expected_exec)
                || !content.contains("--minimized")
                || !content.contains("X-GNOME-Autostart-Delay=")
        }
        Err(_) => true,
    };
    if needs_update {
        let _ = sync_autostart_entry(true);
    }
}

/// Ejecuta `appimage-setup --install <$APPIMAGE> --name GNUSync` para instalar el programa
/// en `~/AppImages` y registrar icono + acceso directo limpio en el menú de aplicaciones.
pub async fn install_via_appimage_setup(
    autostart_enabled: bool,
) -> Result<AppImageIntegrationStatus, InstanceError> {
    let setup_bin = resolve_appimage_setup_bin().ok_or_else(|| {
        InstanceError::SetupFailed(
            "No se encontró la herramienta `appimage-setup` (verificá ~/.local/bin/appimage-setup)."
                .into(),
        )
    })?;

    if !is_running_as_appimage() {
        return Err(InstanceError::SetupFailed(
            "Para instalar GNUSync debés ejecutarlo desde su archivo .AppImage.".into(),
        ));
    }

    let current = resolve_persistent_executable();
    if !current.is_file() {
        return Err(InstanceError::SetupFailed(format!(
            "No se encontró el archivo .AppImage actual en {}",
            current.display()
        )));
    }

    let mut cmd = Command::new(&setup_bin);
    cmd.arg("--install")
        .arg(&current)
        .arg("--name")
        .arg("GNUSync")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    clean_appimage_env_tokio(&mut cmd);
    let output = cmd.output().await?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(InstanceError::SetupFailed(format!(
            "appimage-setup --install falló: {detail}"
        )));
    }

    // Garantizar que todos los lanzadores .desktop de GNOME y el autostart apunten al nuevo .AppImage
    let installed_target = current
        .file_name()
        .and_then(|n| appimage_dir_path().map(|d| d.join(n)))
        .filter(|p| p.is_file())
        .or_else(|| find_installed_gnusync_appimage().0)
        .unwrap_or(current);
    sync_desktop_launchers_for_executable(&installed_target, autostart_enabled);

    Ok(get_integration_status(autostart_enabled))
}

fn dir_or_file_size(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    WalkDir::new(path)
        .same_file_system(true)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok().map(|m| m.len()))
        .sum()
}

fn var_tmp_trash_root() -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/var/tmp/gnusync-trash-{uid}"))
}

/// Lista los directorios de datos/configuración/caché/temporales de GNUSync presentes en disco
/// para mostrarlos al usuario antes de ejecutar `appimage-setup --uninstall`.
pub fn list_gnusync_data_paths(paths: &AppPaths) -> Vec<UninstallDataPathInfo> {
    let mut candidates = vec![
        paths.config_dir.clone(),
        paths.data_dir.clone(),
        paths.cache_dir.clone(),
        var_tmp_trash_root(),
    ];
    if let Some(auto) = autostart_desktop_path() {
        candidates.push(auto);
    }

    let mut out = Vec::new();
    for p in candidates {
        if p.exists() {
            out.push(UninstallDataPathInfo {
                path: p.to_string_lossy().to_string(),
                size_bytes: dir_or_file_size(&p),
            });
        }
    }
    out
}

/// Ejecuta `appimage-setup --uninstall GNUSync` para desinstalar la entrada del menú, el icono,
/// el `.AppImage` de `~/AppImages` y (si `remove_app_data` es `true`) todos los datos/configuración.
pub async fn uninstall_via_appimage_setup(
    paths: &AppPaths,
    remove_app_data: bool,
) -> Result<AppImageIntegrationStatus, InstanceError> {
    let setup_bin = resolve_appimage_setup_bin().ok_or_else(|| {
        InstanceError::SetupFailed(
            "No se encontró la herramienta `appimage-setup` (verificá ~/.local/bin/appimage-setup)."
                .into(),
        )
    })?;

    let (installed_path, _) = find_installed_gnusync_appimage();
    let target = installed_path
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "GNUSync".to_string());

    let mut cmd = Command::new(&setup_bin);
    cmd.arg("--uninstall")
        .arg(&target)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    clean_appimage_env_tokio(&mut cmd);
    let mut child = cmd.spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        let answer = if remove_app_data { b"s\n" } else { b"n\n" };
        let _ = stdin.write_all(answer).await;
        let _ = stdin.shutdown().await;
    }

    let output = child.wait_with_output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(InstanceError::SetupFailed(format!(
            "appimage-setup --uninstall falló: {detail}"
        )));
    }

    // Limpiar autostart y shims de ícono para no dejar archivos huérfanos tras desinstalar
    let _ = sync_autostart_entry(false);
    cleanup_runtime_desktop_icon();

    // Si el usuario eligió borrar todos los datos, garantizar limpieza de /var/tmp/gnusync-trash-<uid>
    // y cualquier resto de config/data/cache que no haya alcanzado el script
    if remove_app_data {
        let vt = var_tmp_trash_root();
        if let Ok(meta) = fs::symlink_metadata(&vt) {
            let my_uid = unsafe { libc::geteuid() };
            if !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == my_uid {
                let _ = fs::remove_dir_all(&vt);
            }
        }
        for dir in [&paths.config_dir, &paths.data_dir, &paths.cache_dir] {
            if dir.is_dir() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    Ok(get_integration_status(false))
}

pub fn get_integration_status(autostart_enabled: bool) -> AppImageIntegrationStatus {
    let current = resolve_persistent_executable();
    let (installed_appimage, desktop_entry) = find_installed_gnusync_appimage();
    let installed = installed_appimage.is_some() || desktop_entry.is_some();

    AppImageIntegrationStatus {
        running_as_appimage: is_running_as_appimage(),
        current_binary_path: current.to_string_lossy().to_string(),
        appimage_setup_available: resolve_appimage_setup_bin().is_some(),
        installed,
        installed_appimage_path: installed_appimage.map(|p| p.to_string_lossy().to_string()),
        desktop_entry_path: desktop_entry.map(|p| p.to_string_lossy().to_string()),
        autostart_enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn flock_blocks_second_instance() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        let lock1 = InstanceLock::acquire(&paths).expect("primer lock debe funcionar");
        let lock2 = InstanceLock::acquire(&paths);
        assert!(matches!(lock2, Err(InstanceError::AlreadyRunning)));
        drop(lock1);
        let _lock3 = InstanceLock::acquire(&paths).expect("debe adquirir tras liberar");
    }

    #[test]
    fn desktop_entry_contains_minimized_and_wmclass() {
        let text = render_desktop_entry(Path::new("/home/lucas/AppImages/GNUSync.AppImage"), true);
        assert!(text.contains("Exec=\"/home/lucas/AppImages/GNUSync.AppImage\" --minimized"));
        assert!(text.contains("StartupWMClass=org.gnusync.app"));
        assert!(text.contains("X-GNOME-Autostart-Delay=3"));
    }

    #[test]
    fn resolves_bundled_or_dev_appimage_setup_script() {
        let found = resolve_appimage_setup_bin();
        assert!(found.is_some(), "debe encontrar scripts/appimage-setup o ~/.local/bin/appimage-setup");
    }

    #[test]
    fn patches_existing_appimage_setup_desktop_wmclass() {
        let tmp = TempDir::new().unwrap();
        let desktop = tmp.path().join("appimage-setup-gnusync.desktop");
        fs::write(
            &desktop,
            "[Desktop Entry]\nType=Application\nName=GNUSync\nExec=\"/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\" %U\nIcon=/nonexistent/icon.png\nStartupWMClass=gnusync\nX-AppImage-Setup=true\nX-AppImage-Setup-File=/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\n",
        )
        .unwrap();
        let new_exec = Path::new("/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage");
        assert!(patch_desktop_entry(
            &desktop,
            "/tmp/fallback.png",
            Some(new_exec)
        ));
        let patched = fs::read_to_string(&desktop).unwrap();
        assert!(patched.contains("StartupWMClass=org.gnusync.app"));
        assert!(patched.contains("Icon=/tmp/fallback.png"));
        assert!(patched.contains("Exec=\"/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage\" %U"));
        assert!(patched.contains("X-AppImage-Setup-File=/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage"));
        assert!(!patched.contains("0.2.1"));
        // Idempotente en segunda pasada
        assert!(!patch_desktop_entry(
            &desktop,
            "/tmp/fallback.png",
            Some(new_exec)
        ));
    }

    #[test]
    fn sync_desktop_launchers_updates_canonical_and_cleans_stale_duplicates() {
        let tmp = TempDir::new().unwrap();
        let apps_dir = tmp.path().join("applications");
        fs::create_dir_all(&apps_dir).unwrap();

        let canonical = apps_dir.join("appimage-setup-gnusync.desktop");
        let stale_dup = apps_dir.join("appimage-setup-gnusync-0.2.1.desktop");
        let shim = apps_dir.join("org.gnusync.app.desktop");
        let custom = apps_dir.join("mi-lanzador-custom.desktop");

        fs::write(
            &canonical,
            "[Desktop Entry]\nType=Application\nName=GNUSync\nExec=\"/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\"\nX-AppImage-Setup=true\nX-AppImage-Setup-File=/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\n",
        )
        .unwrap();
        fs::write(
            &stale_dup,
            "[Desktop Entry]\nType=Application\nName=GNUSync\nExec=\"/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\"\n",
        )
        .unwrap();
        fs::write(
            &shim,
            "[Desktop Entry]\nType=Application\nName=GNUSync\nExec=\"/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\"\nStartupWMClass=org.gnusync.app\n",
        )
        .unwrap();
        fs::write(
            &custom,
            "[Desktop Entry]\nType=Application\nName=Mi GNUSync\nExec=\"/home/lucas/AppImages/GNUSync_0.2.1_amd64.AppImage\"\n",
        )
        .unwrap();

        let new_bin = Path::new("/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage");
        assert!(sync_desktop_launchers_in_dir(&apps_dir, new_bin, "/tmp/icon.png"));

        assert!(!stale_dup.exists(), "duplicado viejo de appimage-setup debe eliminarse");
        assert!(!shim.exists(), "shim org.gnusync.app.desktop debe eliminarse si existe el canónico");

        let canonical_txt = fs::read_to_string(&canonical).unwrap();
        assert!(canonical_txt.contains("Exec=\"/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage\""));
        assert!(canonical_txt.contains("X-AppImage-Setup-File=/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage"));
        assert!(!canonical_txt.contains("0.2.1"));

        let custom_txt = fs::read_to_string(&custom).unwrap();
        assert!(custom_txt.contains("Exec=\"/home/lucas/AppImages/GNUSync_0.2.3_amd64.AppImage\""));
        assert!(!custom_txt.contains("0.2.1"));
    }
}
