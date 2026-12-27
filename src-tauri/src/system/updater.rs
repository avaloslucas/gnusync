use crate::config::AppPaths;
use crate::system::instance::{
    appimage_dir_path, clean_appimage_env_std, clean_appimage_env_tokio, get_integration_status,
    is_running_as_appimage, resolve_appimage_setup_bin, resolve_persistent_executable,
    sync_desktop_launchers_for_executable,
};
use crate::system::{shared_http_client, shared_updater_http_client};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{info, warn};

pub const GITHUB_OWNER: &str = "avaloslucas";
pub const GITHUB_REPO: &str = "GNUSync";
pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/avaloslucas/GNUSync/releases/latest";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/avaloslucas/GNUSync/releases";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("Ya hay una actualización en curso.")]
    AlreadyInProgress,
    #[error("No se pudo consultar GitHub Releases: {0}")]
    Network(String),
    #[error("Respuesta inválida de GitHub Releases: {0}")]
    InvalidResponse(String),
    #[error("La publicación en GitHub no incluye un archivo .AppImage compatible.")]
    NoCompatibleAsset,
    #[error("URL de descarga no permitida por seguridad: {0}")]
    UntrustedDownloadUrl(String),
    #[error("El archivo descargado no es un AppImage/ELF válido o quedó incompleto.")]
    InvalidBinary,
    #[error("La verificación SHA-256 falló (esperado {expected}, obtenido {actual}).")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("No se pudo verificar el archivo SHA-256 oficial de la publicación: {0}")]
    ChecksumUnavailable(String),
    #[error("No se puede actualizar automáticamente en modo desarrollo (ejecutá GNUSync desde su .AppImage).")]
    NotRunningAsAppImage,
    #[error("Error aplicando la actualización: {0}")]
    InstallFailed(String),
    #[error("Error de E/S durante la actualización: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub asset_size: Option<u64>,
    pub checksum_url: Option<String>,
    pub can_auto_update: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgress {
    /// downloading | verifying | installing | restarting
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percentage: f64,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                // Una versión estable siempre es mayor que una pre-release del mismo número
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let trimmed = raw.trim();
    // Soportar "v0.1.4", "0.1.4", "GNUSync-v0.1.4", "0.1.4-rc.1"
    let start_idx = trimmed.find(|c: char| c.is_ascii_digit())?;
    let ver_part = &trimmed[start_idx..];
    let (core, pre) = match ver_part.split_once('-') {
        Some((c, p)) => (c, Some(p.trim().to_string()).filter(|s| !s.is_empty())),
        None => (ver_part, None),
    };
    let core = core.split('+').next().unwrap_or(core);
    let mut nums = core.split('.').map(|s| s.parse::<u64>().ok());
    let major = nums.next()??;
    let minor = nums.next().unwrap_or(Some(0))?;
    let patch = nums.next().unwrap_or(Some(0))?;
    Some(ParsedVersion {
        major,
        minor,
        patch,
        prerelease: pre,
    })
}

pub fn normalize_version_display(raw: &str) -> String {
    if let Some(v) = parse_version(raw) {
        match v.prerelease {
            Some(pre) => format!("{}.{}.{}-{pre}", v.major, v.minor, v.patch),
            None => format!("{}.{}.{}", v.major, v.minor, v.patch),
        }
    } else {
        raw.trim().trim_start_matches(['v', 'V']).to_string()
    }
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

fn select_appimage_asset(assets: &[GitHubAsset]) -> Option<&GitHubAsset> {
    let mut candidates: Vec<(&GitHubAsset, i32)> = assets
        .iter()
        .filter_map(|a| {
            let lower = a.name.to_lowercase();
            if !lower.ends_with(".appimage") {
                return None;
            }
            let mut score = 10;
            if lower.contains("amd64") || lower.contains("x86_64") || lower.contains("x64") {
                score += 50;
            }
            if lower.contains("arm64") || lower.contains("aarch64") {
                score -= 100;
            }
            if lower.contains("gnusync") {
                score += 20;
            }
            Some((a, score))
        })
        .collect();

    candidates.sort_by(|a, b| b.1.cmp(&a.1));
    candidates.into_iter().next().filter(|(_, s)| *s > 0).map(|(a, _)| a)
}

fn select_checksum_asset<'a>(
    assets: &'a [GitHubAsset],
    appimage_name: &str,
) -> Option<&'a GitHubAsset> {
    let exact_sha = format!("{}.sha256", appimage_name.to_lowercase());
    // Prioridad 1: archivo .sha256 exacto del AppImage elegido
    if let Some(exact) = assets.iter().find(|a| a.name.to_lowercase() == exact_sha) {
        return Some(exact);
    }
    // Prioridad 2: manifiesto unificado SHA256SUMS(.txt)
    if let Some(manifest) = assets.iter().find(|a| {
        let lower = a.name.to_lowercase();
        lower == "sha256sums" || lower == "sha256sums.txt"
    }) {
        return Some(manifest);
    }
    // Prioridad 3: otro archivo .sha256/.sha256sum no-ARM
    assets.iter().find(|a| {
        let lower = a.name.to_lowercase();
        (lower.ends_with(".sha256") || lower.ends_with(".sha256sum"))
            && !lower.contains("arm64")
            && !lower.contains("aarch64")
    })
}

fn is_trusted_github_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let expected_repo_prefix = format!(
        "https://github.com/{}/{}/releases/download/",
        GITHUB_OWNER.to_ascii_lowercase(),
        GITHUB_REPO.to_ascii_lowercase(),
    );
    lower.starts_with(&expected_repo_prefix)
        || lower.starts_with("https://objects.githubusercontent.com/")
        || lower.starts_with("https://release-assets.githubusercontent.com/")
        || lower.starts_with("https://github-releases.githubusercontent.com/")
}

fn parse_expected_sha256(content: &str, target_filename: &str) -> Option<String> {
    let target_lower = target_filename.to_lowercase();
    let mut single_hash: Option<String> = None;
    let mut line_count = 0usize;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        line_count += 1;
        let mut parts = line.split_whitespace();
        let Some(hash_tok) = parts.next() else {
            continue;
        };
        if hash_tok.len() != 64 || !hash_tok.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = parts.next().map(|s| s.trim_start_matches('*').to_lowercase());
        if let Some(ref fname) = rest {
            let base = Path::new(fname)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(fname);
            if base == target_lower {
                return Some(hash_tok.to_lowercase());
            }
        } else if single_hash.is_none() {
            single_hash = Some(hash_tok.to_lowercase());
        }
    }

    if line_count == 1 {
        single_hash
    } else {
        None
    }
}

/// Consulta GitHub Releases (`avaloslucas/GNUSync`) para detectar si existe una versión más nueva.
pub async fn check_for_updates(autostart_enabled: bool) -> Result<UpdateInfo, UpdateError> {
    let resp = shared_http_client()
        .get(GITHUB_LATEST_RELEASE_API)
        .timeout(Duration::from_secs(20))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;

    let status = resp.status();
    if status.as_u16() == 404 {
        return Ok(UpdateInfo {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: CURRENT_VERSION.to_string(),
            update_available: false,
            release_name: format!("GNUSync v{CURRENT_VERSION}"),
            release_notes: String::new(),
            release_url: GITHUB_RELEASES_URL.to_string(),
            published_at: None,
            asset_name: None,
            download_url: None,
            asset_size: None,
            checksum_url: None,
            can_auto_update: false,
        });
    }
    if !status.is_success() {
        return Err(UpdateError::Network(format!(
            "GitHub API devolvió HTTP {status}"
        )));
    }

    let release: GitHubRelease = resp
        .json()
        .await
        .map_err(|e| UpdateError::InvalidResponse(e.to_string()))?;

    let latest_version = normalize_version_display(&release.tag_name);
    let update_available =
        !release.draft && !release.prerelease && is_newer_version(CURRENT_VERSION, &latest_version);

    let asset = select_appimage_asset(&release.assets);
    let checksum_asset = asset.and_then(|a| select_checksum_asset(&release.assets, &a.name));
    let integration = get_integration_status(autostart_enabled);
    let can_auto_update = asset.is_some()
        && (is_running_as_appimage()
            || (integration.installed && resolve_appimage_setup_bin().is_some()));

    Ok(UpdateInfo {
        current_version: CURRENT_VERSION.to_string(),
        latest_version,
        update_available,
        release_name: release
            .name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("GNUSync {}", release.tag_name)),
        release_notes: release.body.unwrap_or_default().trim().to_string(),
        release_url: release.html_url,
        published_at: release.published_at,
        asset_name: asset.map(|a| a.name.clone()),
        download_url: asset.map(|a| a.browser_download_url.clone()),
        asset_size: asset.map(|a| a.size),
        checksum_url: checksum_asset.map(|a| a.browser_download_url.clone()),
        can_auto_update,
    })
}

struct UpdateGuard;
impl Drop for UpdateGuard {
    fn drop(&mut self) {
        UPDATE_IN_PROGRESS.store(false, AtomicOrdering::SeqCst);
    }
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Descarga el `.AppImage` de la última publicación de GitHub en `cache_dir/updates` (evita
/// consumir RAM en `/tmp` tmpfs), verifica su integridad (ELF + SHA-256 fail-closed si existe),
/// actualiza la instalación (`appimage-setup` o reemplazo atómico portable) y devuelve la ruta final.
pub async fn download_and_install_update<F>(
    paths: &AppPaths,
    autostart_enabled: bool,
    cached_info: Option<UpdateInfo>,
    mut on_progress: F,
) -> Result<PathBuf, UpdateError>
where
    F: FnMut(UpdateProgress),
{
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
        .is_err()
    {
        return Err(UpdateError::AlreadyInProgress);
    }
    let _guard = UpdateGuard;

    let info = match cached_info {
        Some(i) if i.update_available && i.download_url.is_some() => i,
        _ => check_for_updates(autostart_enabled).await?,
    };
    if !info.update_available {
        return Err(UpdateError::InstallFailed(format!(
            "Ya tenés la última versión instalada (v{}).",
            info.current_version
        )));
    }

    let download_url = info.download_url.ok_or(UpdateError::NoCompatibleAsset)?;
    let raw_asset_name = info
        .asset_name
        .unwrap_or_else(|| format!("GNUSync_{}_amd64.AppImage", info.latest_version));
    // Sanitizar nombre de archivo para evitar path traversal desde la respuesta de GitHub
    let asset_name = Path::new(&raw_asset_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != ".." && !n.contains('/') && !n.contains('\\'))
        .map(str::to_string)
        .unwrap_or_else(|| format!("GNUSync_{}_amd64.AppImage", info.latest_version));
    let expected_size = info.asset_size.unwrap_or(0);

    if !is_trusted_github_url(&download_url) {
        return Err(UpdateError::UntrustedDownloadUrl(download_url));
    }

    let integration = get_integration_status(autostart_enabled);
    let use_appimage_setup = integration.installed && resolve_appimage_setup_bin().is_some();

    if !use_appimage_setup && !is_running_as_appimage() {
        return Err(UpdateError::NotRunningAsAppImage);
    }

    let temp_dir = paths
        .cache_dir
        .join("updates")
        .join(format!("dl-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&temp_dir).await?;
    let _temp_guard = TempDirGuard(temp_dir.clone());
    let downloaded_path = temp_dir.join(&asset_name);

    on_progress(UpdateProgress {
        stage: "downloading".into(),
        downloaded_bytes: 0,
        total_bytes: expected_size,
        percentage: 0.0,
        message: format!("Descargando GNUSync v{}…", info.latest_version),
    });

    // Descarga async en streaming calculando SHA-256 al vuelo (redirects validados en cada salto)
    let mut resp = shared_updater_http_client()
        .get(&download_url)
        .timeout(Duration::from_secs(900))
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;

    if !resp.status().is_success() {
        return Err(UpdateError::Network(format!(
            "GitHub devolvió HTTP {} al descargar el AppImage",
            resp.status()
        )));
    }

    let total_bytes = resp.content_length().unwrap_or(expected_size);
    let mut out_file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&downloaded_path)
        .await?;

    let mut hasher = Sha256::new();
    let mut downloaded_bytes: u64 = 0;
    let mut magic = [0u8; 4];
    let mut magic_filled = 0usize;
    let mut last_emit = Instant::now();

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?
    {
        if magic_filled < 4 {
            let take = (4 - magic_filled).min(chunk.len());
            magic[magic_filled..magic_filled + take].copy_from_slice(&chunk[..take]);
            magic_filled += take;
        }
        out_file.write_all(&chunk).await?;
        hasher.update(&chunk);
        downloaded_bytes += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(150) {
            last_emit = Instant::now();
            let pct = if total_bytes > 0 {
                ((downloaded_bytes as f64 / total_bytes as f64) * 100.0).min(100.0)
            } else {
                0.0
            };
            on_progress(UpdateProgress {
                stage: "downloading".into(),
                downloaded_bytes,
                total_bytes,
                percentage: pct,
                message: format!("Descargando GNUSync v{}…", info.latest_version),
            });
        }
    }
    out_file.sync_all().await?;
    drop(out_file);

    on_progress(UpdateProgress {
        stage: "verifying".into(),
        downloaded_bytes,
        total_bytes: total_bytes.max(downloaded_bytes),
        percentage: 100.0,
        message: "Verificando integridad del paquete descargado…".into(),
    });

    // Validar cabecera ELF y tamaño mínimo (> 1 MB)
    if magic_filled < 4 || &magic != b"\x7fELF" || downloaded_bytes < 1024 * 1024 {
        return Err(UpdateError::InvalidBinary);
    }
    if expected_size > 0 && downloaded_bytes != expected_size {
        return Err(UpdateError::InvalidBinary);
    }

    let actual_sha256 = hex::encode(hasher.finalize());
    if let Some(ref csum_url) = info.checksum_url {
        if !is_trusted_github_url(csum_url) {
            return Err(UpdateError::UntrustedDownloadUrl(csum_url.clone()));
        }
        // Fail-closed: si la publicación ofrece checksum oficial, exigir descarga y coincidencia
        let cs_resp = shared_updater_http_client()
            .get(csum_url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| UpdateError::ChecksumUnavailable(e.to_string()))?;
        if !cs_resp.status().is_success() {
            return Err(UpdateError::ChecksumUnavailable(format!(
                "HTTP {}",
                cs_resp.status()
            )));
        }
        let body = cs_resp
            .text()
            .await
            .map_err(|e| UpdateError::ChecksumUnavailable(e.to_string()))?;
        let expected_sha = parse_expected_sha256(&body, &asset_name).ok_or_else(|| {
            UpdateError::ChecksumUnavailable(format!(
                "No se encontró el hash para '{asset_name}' en el manifiesto SHA-256"
            ))
        })?;
        if expected_sha != actual_sha256 {
            return Err(UpdateError::ChecksumMismatch {
                expected: expected_sha,
                actual: actual_sha256,
            });
        }
        info!("SHA-256 verificado correctamente ({actual_sha256})");
    }

    fs::set_permissions(&downloaded_path, fs::Permissions::from_mode(0o755))?;

    on_progress(UpdateProgress {
        stage: "installing".into(),
        downloaded_bytes,
        total_bytes: total_bytes.max(downloaded_bytes),
        percentage: 100.0,
        message: format!("Instalando GNUSync v{}…", info.latest_version),
    });

    let launch_target = if use_appimage_setup {
        let setup_bin = resolve_appimage_setup_bin()
            .ok_or_else(|| UpdateError::InstallFailed("No se encontró appimage-setup".into()))?;
        let old_installed = integration.installed_appimage_path.map(PathBuf::from);
        let expected_installed = appimage_dir_path().map(|d| d.join(&asset_name));

        let mut cmd = Command::new(&setup_bin);
        cmd.arg("--install")
            .arg(&downloaded_path)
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
            return Err(UpdateError::InstallFailed(format!(
                "appimage-setup --install falló: {detail}"
            )));
        }

        let new_installed = expected_installed
            .filter(|p| p.is_file())
            .or_else(|| {
                get_integration_status(autostart_enabled)
                    .installed_appimage_path
                    .map(PathBuf::from)
                    .filter(|p| p.is_file())
            })
            .ok_or_else(|| {
                UpdateError::InstallFailed(
                    "No se encontró el .AppImage recién instalado en ~/AppImages".into(),
                )
            })?;

        // Limpiar el .AppImage anterior y cualquier versión vieja residual en ~/AppImages
        if let Some(old_p) = old_installed {
            if old_p != new_installed && old_p.is_file() {
                if let Err(e) = fs::remove_file(&old_p) {
                    warn!("No se pudo eliminar la versión anterior {}: {e}", old_p.display());
                }
            }
        }
        if let Some(dir) = appimage_dir_path() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p == new_installed || !p.is_file() {
                        continue;
                    }
                    let lower = entry.file_name().to_string_lossy().to_lowercase();
                    if lower.starts_with("gnusync") && lower.ends_with(".appimage") {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }

        // Garantizar que el .desktop de GNOME, cualquier lanzador duplicado y el autostart
        // apunten al nuevo archivo .AppImage y refrescar las cachés XDG.
        sync_desktop_launchers_for_executable(&new_installed, autostart_enabled);
        new_installed
    } else {
        // Modo portable: si el archivo actual tiene nombre versionado (GNUSync_0.x.y_amd64.AppImage),
        // instalar junto a él con el nuevo nombre y limpiar el anterior; si no, reemplazar en sitio.
        let current_appimage = resolve_persistent_executable();
        let parent = current_appimage.parent().ok_or_else(|| {
            UpdateError::InstallFailed("No se pudo resolver la carpeta del .AppImage actual".into())
        })?;
        let current_name_lower = current_appimage
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let target_path = if current_name_lower.starts_with("gnusync_")
            && current_name_lower.ends_with(".appimage")
        {
            parent.join(&asset_name)
        } else {
            current_appimage.clone()
        };

        let staged = parent.join(format!(".GNUSync.update.{}.tmp", uuid::Uuid::new_v4()));
        if fs::rename(&downloaded_path, &staged).is_err() {
            fs::copy(&downloaded_path, &staged).map_err(|e| {
                UpdateError::InstallFailed(format!(
                    "Sin permisos para escribir en {}: {e}",
                    parent.display()
                ))
            })?;
        }
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
        fs::rename(&staged, &target_path).map_err(|e| {
            let _ = fs::remove_file(&staged);
            UpdateError::InstallFailed(format!(
                "No se pudo instalar {}: {e}",
                target_path.display()
            ))
        })?;

        if target_path != current_appimage && current_appimage.is_file() {
            let _ = fs::remove_file(&current_appimage);
        }

        sync_desktop_launchers_for_executable(&target_path, autostart_enabled);
        target_path
    };

    on_progress(UpdateProgress {
        stage: "restarting".into(),
        downloaded_bytes,
        total_bytes: total_bytes.max(downloaded_bytes),
        percentage: 100.0,
        message: format!("Reiniciando GNUSync v{}…", info.latest_version),
    });

    info!(
        "Actualización a GNUSync v{} lista en {}",
        info.latest_version,
        launch_target.display()
    );
    Ok(launch_target)
}

/// Relanza el nuevo `.AppImage` totalmente desacoplado, esperando primero a que el PID actual
/// termine por completo (evita que `tauri-plugin-single-instance` descarte la nueva instancia)
/// y limpiando todas las variables de entorno inyectadas por `linuxdeploy`/AppImage.
pub fn spawn_restarted_appimage(target: &Path) -> Result<(), UpdateError> {
    let current_pid = std::process::id().to_string();
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("i=0; while kill -0 \"$2\" 2>/dev/null && [ \"$i\" -lt 100 ]; do sleep 0.1; i=$((i+1)); done; exec \"$1\"")
        .arg("_")
        .arg(target)
        .arg(current_pid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    clean_appimage_env_std(&mut cmd);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    cmd.spawn()
        .map_err(|e| UpdateError::InstallFailed(format!("No se pudo relanzar la nueva versión: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("0.1.3", "0.1.4"));
        assert!(is_newer_version("0.1.9", "0.2.0"));
        assert!(is_newer_version("0.1.3", "v0.1.4"));
        assert!(is_newer_version("0.1.4-beta.1", "0.1.4"));
        assert!(!is_newer_version("0.1.4", "0.1.4"));
        assert!(!is_newer_version("0.1.4", "0.1.3"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert_eq!(normalize_version_display("v0.1.4"), "0.1.4");
    }

    #[test]
    fn selects_amd64_appimage_and_checksum_assets() {
        let assets = vec![
            GitHubAsset {
                name: "GNUSync_0.1.5_arm64.AppImage".into(),
                browser_download_url: "https://github.com/avaloslucas/GNUSync/releases/download/v0.1.5/GNUSync_0.1.5_arm64.AppImage".into(),
                size: 100,
            },
            GitHubAsset {
                name: "GNUSync_0.1.5_arm64.AppImage.sha256".into(),
                browser_download_url: "https://github.com/avaloslucas/GNUSync/releases/download/v0.1.5/GNUSync_0.1.5_arm64.AppImage.sha256".into(),
                size: 90,
            },
            GitHubAsset {
                name: "GNUSync_0.1.5_amd64.AppImage".into(),
                browser_download_url: "https://github.com/avaloslucas/GNUSync/releases/download/v0.1.5/GNUSync_0.1.5_amd64.AppImage".into(),
                size: 200,
            },
            GitHubAsset {
                name: "GNUSync_0.1.5_amd64.AppImage.sha256".into(),
                browser_download_url: "https://github.com/avaloslucas/GNUSync/releases/download/v0.1.5/GNUSync_0.1.5_amd64.AppImage.sha256".into(),
                size: 90,
            },
        ];

        let chosen = select_appimage_asset(&assets).expect("debe elegir amd64");
        assert_eq!(chosen.name, "GNUSync_0.1.5_amd64.AppImage");
        let csum = select_checksum_asset(&assets, &chosen.name).expect("debe priorizar exact .sha256 de amd64");
        assert_eq!(csum.name, "GNUSync_0.1.5_amd64.AppImage.sha256");
    }

    #[test]
    fn parses_sha256_manifest_and_validates_trusted_urls() {
        let hash = "6e6f762c5502348419314afacffc4402f8619565b4d11e61023dcc8b7d23f1f6";
        let manifest = format!("{hash}  dist-appimage/GNUSync_0.1.4_amd64.AppImage\n");
        assert_eq!(
            parse_expected_sha256(&manifest, "GNUSync_0.1.4_amd64.AppImage"),
            Some(hash.to_string())
        );
        assert_eq!(
            parse_expected_sha256(hash, "GNUSync_0.1.4_amd64.AppImage"),
            Some(hash.to_string())
        );
        assert!(is_trusted_github_url(
            "https://github.com/avaloslucas/GNUSync/releases/download/v0.1.5/GNUSync_0.1.5_amd64.AppImage"
        ));
        assert!(is_trusted_github_url(
            "https://github.com/avaloslucas/gnusync/releases/download/v0.1.5/GNUSync_0.1.5_amd64.AppImage"
        ));
        assert!(is_trusted_github_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/12345"
        ));
        assert!(!is_trusted_github_url(
            "https://github.com/attacker/gnusync/releases/download/v0.1.5/GNUSync_0.1.5_amd64.AppImage"
        ));
        assert!(!is_trusted_github_url(
            "https://evil.example.com/GNUSync_0.1.5_amd64.AppImage"
        ));
    }
}
