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

/// Actualiza `StartupWMClass=org.gnusync.app` (y valida `Icon=`) dentro de una entrada
/// existente creada por `appimage-setup`, para que GNOME Wayland la asocie al `app_id` GTK.
fn patch_appimage_setup_desktop_entry(desktop_path: &Path, fallback_icon: &str) -> bool {
    let Ok(raw) = fs::read_to_string(desktop_path) else {
        return false;
    };
    let mut lines: Vec<String> = Vec::new();
    let mut saw_wm_class = false;
    let mut in_entry = false;

    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_entry && !saw_wm_class {
                lines.push(format!("StartupWMClass={GTK_APP_ID}"));
                saw_wm_class = true;
            }
            in_entry = trimmed == "[Desktop Entry]";
            lines.push(trimmed.to_string());
            continue;
        }
        if in_entry {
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
        }
        lines.push(trimmed.to_string());
    }
    if in_entry && !saw_wm_class {
        lines.push(format!("StartupWMClass={GTK_APP_ID}"));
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

/// Instala los íconos PNG en `~/.local/share/icons/hicolor/` y garantiza una entrada `.desktop`
/// con `StartupWMClass=org.gnusync.app` (sin `NoDisplay=true`, que rompe `ShellAppSystem` en
/// GNOME Wayland) ANTES de que GTK inicialice y mapee la ventana principal.
pub fn ensure_runtime_desktop_icon() {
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

    let Some(apps_dir) = dirs::data_dir().map(|d| d.join("applications")) else {
        return;
    };

    // Limpiar el viejo shim `gnusync.desktop` para evitar duplicados o conflictos de WMClass
    let legacy_desktop = apps_dir.join("gnusync.desktop");
    if legacy_desktop.exists() && fs::remove_file(&legacy_desktop).is_ok() {
        changed = true;
    }

    if let Some(setup_desktop) = appimage_setup_desktop_path().filter(|p| p.is_file()) {
        // Instalado vía `appimage-setup`: usar esa única entrada visible y eliminar cualquier shim paralelo
        let runtime_desktop = apps_dir.join(format!("{GTK_APP_ID}.desktop"));
        if runtime_desktop.exists() && fs::remove_file(&runtime_desktop).is_ok() {
            changed = true;
        }
        if patch_appimage_setup_desktop_entry(&setup_desktop, &icon_val) {
            changed = true;
        }
    } else {
        // Ejecución directa del `.AppImage` (aún no instalado con `appimage-setup`):
        // escribir `org.gnusync.app.desktop` (nombre idéntico al GTK app_id, sin `NoDisplay=true`)
        // para que GNOME Wayland / KDE muestren el ícono en Dock y Alt+Tab desde el primer instante.
        let exec_path = resolve_persistent_executable();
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

fn appimage_dir_path() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("APPIMAGE_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    dirs::home_dir().map(|h| h.join("AppImages"))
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
    }

    if let Some(dir) = appimage_dir_path() {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let name_lower = entry.file_name().to_string_lossy().to_lowercase();
                if name_lower.starts_with("gnusync") && name_lower.ends_with(".appimage") {
                    return (Some(path), desktop_file);
                }
            }
        }
    }

    (None, desktop_file)
}

/// Localiza el binario/script `appimage-setup`:
/// 1. Embebido junto al binario actual (`/tmp/.mount_.../usr/bin/appimage-setup`)
/// 2. `~/.local/bin/appimage-setup` (aunque no esté en `$PATH` desde GNOME)
/// 3. Cualquier directorio en `$PATH`
/// 4. Ruta de desarrollo `scripts/appimage-setup`
pub fn resolve_appimage_setup_bin() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("appimage-setup");
            if bundled.is_file() {
                return Some(bundled);
            }
        }
    }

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

    let dev_script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("scripts")
        .join("appimage-setup");
    if dev_script.is_file() {
        return Some(dev_script);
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

/// Activa o desactiva `~/.config/autostart/gnusync.desktop` usando el `.AppImage` instalado (si existe) o `$APPIMAGE`.
pub fn sync_autostart_entry(enabled: bool) -> Result<(), InstanceError> {
    let Some(desktop_path) = autostart_desktop_path() else {
        return Ok(());
    };
    if !enabled {
        if desktop_path.exists() {
            let _ = fs::remove_file(&desktop_path);
        }
        return Ok(());
    }

    let (installed_appimage, _) = find_installed_gnusync_appimage();
    let exec_path = installed_appimage.unwrap_or_else(resolve_persistent_executable);
    let content = render_desktop_entry(&exec_path, true);
    atomic_write(&desktop_path, content.as_bytes(), Some(0o644))?;
    Ok(())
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

    // Actualizar shims de ícono y autostart para que apunten al AppImage recién instalado
    ensure_runtime_desktop_icon();
    if autostart_enabled {
        let _ = sync_autostart_entry(true);
    }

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
            "[Desktop Entry]\nType=Application\nName=GNUSync\nExec=\"/home/lucas/AppImages/GNUSync.AppImage\"\nIcon=/nonexistent/icon.png\nStartupWMClass=gnusync\n",
        )
        .unwrap();
        assert!(patch_appimage_setup_desktop_entry(
            &desktop,
            "/tmp/fallback.png"
        ));
        let patched = fs::read_to_string(&desktop).unwrap();
        assert!(patched.contains("StartupWMClass=org.gnusync.app"));
        assert!(patched.contains("Icon=/tmp/fallback.png"));
        // Idempotente en segunda pasada
        assert!(!patch_appimage_setup_desktop_entry(
            &desktop,
            "/tmp/fallback.png"
        ));
    }
}
