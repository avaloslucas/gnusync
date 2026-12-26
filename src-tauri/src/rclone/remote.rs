use crate::config::AppPaths;
use crate::rclone::auth::{OAuthTokenCoordinator, REMOTE_NAME};
use crate::rclone::{build_rclone_command, run_rclone_capture, RcloneError};
use crate::system::secrets::SecretManager;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use tokio::io::{AsyncBufReadExt, BufReader};

fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveQuota {
    pub total: Option<u64>,
    pub used: Option<u64>,
    pub trashed: Option<u64>,
    pub free: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveProfile {
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub photo_link: Option<String>,
    pub quota: DriveQuota,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDirEntry {
    pub name: String,
    pub path: String,
    pub id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RcloneAboutJson {
    total: Option<u64>,
    used: Option<u64>,
    trashed: Option<u64>,
    free: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RcloneLsJsonItem {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Path")]
    _path: String,
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "MimeType")]
    mime_type: Option<String>,
    #[serde(rename = "IsDir")]
    is_dir: Option<bool>,
}

pub async fn get_drive_quota(
    paths: &AppPaths,
    secrets: &SecretManager,
) -> Result<DriveQuota, RcloneError> {
    let raw = run_rclone_capture(
        paths,
        secrets,
        &[
            "about".to_string(),
            format!("{REMOTE_NAME}:"),
            "--json".to_string(),
        ],
    )
    .await?;
    let parsed: RcloneAboutJson =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;
    Ok(DriveQuota {
        total: parsed.total,
        used: parsed.used,
        trashed: parsed.trashed,
        free: parsed.free,
    })
}

/// Obtiene email, nombre y cuota real en una ÚNICA llamada HTTP a Google Drive API
/// (`about?fields=user,storageQuota`) usando el token cacheado (0 spawns de rclone),
/// con fallback automático a `rclone about --json` si falla la petición directa.
pub async fn get_drive_profile(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
) -> Result<DriveProfile, RcloneError> {
    if let Ok(token) = token_coord
        .get_valid_access_token(paths, secrets, false)
        .await
    {
        if let Ok(resp) = shared_http_client()
            .get("https://www.googleapis.com/drive/v3/about?fields=user(displayName,emailAddress,photoLink),storageQuota(limit,usage,usageInDriveTrash)")
            .bearer_auth(&token)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    let user = val.get("user");
                    let email = user
                        .and_then(|u| u.get("emailAddress"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let display_name = user
                        .and_then(|u| u.get("displayName"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let photo_link = user
                        .and_then(|u| u.get("photoLink"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());

                    if let Some(sq) = val.get("storageQuota") {
                        let parse_u64 = |k: &str| {
                            sq.get(k)
                                .and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| v.as_u64()))
                        };
                        let total = parse_u64("limit");
                        let used = parse_u64("usage");
                        let trashed = parse_u64("usageInDriveTrash");
                        let free = match (total, used) {
                            (Some(t), Some(u)) => Some(t.saturating_sub(u)),
                            _ => None,
                        };
                        return Ok(DriveProfile {
                            email,
                            display_name,
                            photo_link,
                            quota: DriveQuota {
                                total,
                                used,
                                trashed,
                                free,
                            },
                        });
                    }
                }
            }
        }
    }

    let quota = get_drive_quota(paths, secrets).await?;
    Ok(DriveProfile {
        email: None,
        display_name: None,
        photo_link: None,
        quota,
    })
}

/// Lista subcarpetas de Google Drive en `parent_path` para el selector visual de carpetas remotas.
pub async fn list_remote_dirs(
    paths: &AppPaths,
    secrets: &SecretManager,
    parent_path: &str,
) -> Result<Vec<RemoteDirEntry>, RcloneError> {
    let clean = parent_path.trim_matches('/');
    let target = if clean.is_empty() {
        format!("{REMOTE_NAME}:")
    } else {
        format!("{REMOTE_NAME}:{clean}")
    };

    let raw = run_rclone_capture(
        paths,
        secrets,
        &[
            "lsjson".to_string(),
            target,
            "--dirs-only".to_string(),
            "--no-modtime".to_string(),
            "--no-mimetype".to_string(),
        ],
    )
    .await?;

    let items: Vec<RcloneLsJsonItem> =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;

    let mut dirs: Vec<RemoteDirEntry> = items
        .into_iter()
        .filter(|i| i.is_dir.unwrap_or(true))
        .map(|i| {
            let full_path = if clean.is_empty() {
                i.name.clone()
            } else {
                format!("{clean}/{}", i.name)
            };
            RemoteDirEntry {
                name: i.name,
                path: full_path,
                id: i.id,
            }
        })
        .collect();

    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(dirs)
}

pub async fn create_remote_dir(
    paths: &AppPaths,
    secrets: &SecretManager,
    remote_path: &str,
) -> Result<(), RcloneError> {
    let clean = remote_path.trim_matches('/');
    if clean.is_empty() {
        return Ok(());
    }
    let _ = run_rclone_capture(
        paths,
        secrets,
        &["mkdir".to_string(), format!("{REMOTE_NAME}:{clean}")],
    )
    .await?;
    Ok(())
}

/// Cuenta cuántos archivos nativos de Google Docs/Sheets/Slides hay en la carpeta remota
/// (omitidos por `--drive-skip-gdocs`) para mostrarlo de forma transparente en la tarjeta.
pub async fn count_remote_google_docs(
    paths: &AppPaths,
    secrets: &SecretManager,
    remote_path: &str,
) -> Result<u64, RcloneError> {
    let clean = remote_path.trim_matches('/');
    let target = if clean.is_empty() {
        format!("{REMOTE_NAME}:")
    } else {
        format!("{REMOTE_NAME}:{clean}")
    };

    let raw = run_rclone_capture(
        paths,
        secrets,
        &[
            "lsjson".to_string(),
            target,
            "--recursive".to_string(),
            "--fast-list".to_string(),
            "--files-only".to_string(),
            "--no-modtime".to_string(),
        ],
    )
    .await?;

    let items: Vec<RcloneLsJsonItem> =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;

    let count = items
        .into_iter()
        .filter(|i| {
            i.mime_type
                .as_deref()
                .map(|m| m.starts_with("application/vnd.google-apps."))
                .unwrap_or(false)
        })
        .count() as u64;

    Ok(count)
}

/// Comprueba con corte temprano si una carpeta remota existe y contiene al menos 1 archivo
/// regular (no-gdoc) para el disyuntor de vaciado Capa 2.
/// Streamea `rclone lsf` (sin `--fast-list`, para emitir el primer archivo en <300ms) y
/// termina el proceso apenas encuentra 1 línea → ahorra 5–25s y ~100 MB RAM por sync.
/// Devuelve `Ok(Some(1))` si tiene archivos, `Ok(Some(0))` si existe pero está vacía,
/// `Ok(None)` si el directorio remoto aún no existe.
pub async fn count_remote_regular_files(
    paths: &AppPaths,
    secrets: &SecretManager,
    remote_target: &str,
) -> Result<Option<u64>, RcloneError> {
    let args = vec![
        "lsf".to_string(),
        remote_target.to_string(),
        "--recursive".to_string(),
        "--files-only".to_string(),
        "--drive-skip-gdocs".to_string(),
    ];
    let mut cmd = build_rclone_command(paths, secrets, &args)?;
    let mut child = cmd.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RcloneError::Parse("No se pudo leer stdout de rclone lsf".into()))?;
    let mut reader = BufReader::new(stdout).lines();

    while let Some(line) = reader.next_line().await? {
        if !line.trim().is_empty() {
            // Al menos 1 archivo regular encontrado: corte temprano inmediato
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Ok(Some(1));
        }
    }

    let output = child.wait_with_output().await?;
    if output.status.success() {
        return Ok(Some(0));
    }

    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    if stderr.contains("directory not found") || stderr.contains("not found") {
        return Ok(None);
    }
    Err(RcloneError::CommandFailed {
        code: output.status.code(),
        message: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}
