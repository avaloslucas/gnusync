use crate::config::AppPaths;
use crate::rclone::auth::{OAuthTokenCoordinator, REMOTE_NAME};
use crate::rclone::{run_rclone_capture, RcloneError};
use crate::system::secrets::SecretManager;
use serde::{Deserialize, Serialize};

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

/// Obtiene email, nombre y cuota real desde Google Drive API `about?fields=user,storageQuota`
/// con fallback automático a `rclone about --json`.
pub async fn get_drive_profile(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
) -> Result<DriveProfile, RcloneError> {
    let quota = get_drive_quota(paths, secrets).await?;

    let mut email = None;
    let mut display_name = None;
    let mut photo_link = None;

    if let Ok(token) = token_coord
        .get_valid_access_token(paths, secrets, false)
        .await
    {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        if let Ok(resp) = client
            .get("https://www.googleapis.com/drive/v3/about?fields=user(displayName,emailAddress,photoLink)")
            .bearer_auth(&token)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(user) = val.get("user") {
                        email = user
                            .get("emailAddress")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        display_name = user
                            .get("displayName")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        photo_link = user
                            .get("photoLink")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                    }
                }
            }
        }
    }

    Ok(DriveProfile {
        email,
        display_name,
        photo_link,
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

/// Comprueba si una carpeta remota existe y cuenta archivos no-gdoc (para el disyuntor de vaciado).
pub async fn count_remote_regular_files(
    paths: &AppPaths,
    secrets: &SecretManager,
    remote_target: &str,
) -> Result<Option<u64>, RcloneError> {
    let raw = match run_rclone_capture(
        paths,
        secrets,
        &[
            "lsjson".to_string(),
            remote_target.to_string(),
            "--recursive".to_string(),
            "--fast-list".to_string(),
            "--files-only".to_string(),
            "--drive-skip-gdocs".to_string(),
            "--no-modtime".to_string(),
            "--no-mimetype".to_string(),
        ],
    )
    .await
    {
        Ok(s) => s,
        Err(RcloneError::CommandFailed { message, .. })
            if message.to_lowercase().contains("directory not found") =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };

    let items: Vec<serde_json::Value> =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;
    Ok(Some(items.len() as u64))
}
