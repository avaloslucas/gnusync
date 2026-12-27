use crate::config::AppPaths;
use crate::rclone::auth::{OAuthTokenCoordinator, REMOTE_NAME};
use crate::rclone::{build_rclone_command, run_rclone_capture, RcloneError};
use crate::system::secrets::{sanitize_secrets, SecretManager};
use crate::system::shared_http_client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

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
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "MimeType")]
    mime_type: Option<String>,
    #[serde(rename = "IsDir")]
    is_dir: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct DriveFilesListResp {
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
    #[serde(default)]
    files: Vec<DriveFileSimple>,
}

#[derive(Debug, Deserialize)]
struct DriveFileSimple {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    parents: Vec<String>,
}

fn escape_drive_query_literal(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Resuelve el `folder_id` real en Google Drive para una ruta relativa (`"Documentos/Proyectos"`).
/// Devuelve `Ok(Some(id))`, `Ok(None)` si alguna carpeta del camino no existe, o `Err(())` en fallo HTTP.
async fn resolve_drive_folder_id(token: &str, remote_path: &str) -> Result<Option<String>, ()> {
    let clean = remote_path.trim_matches('/');
    let client = shared_http_client();

    if clean.is_empty() {
        let resp = client
            .get("https://www.googleapis.com/drive/v3/files/root?fields=id")
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| ())?;
        if !resp.status().is_success() {
            return Err(());
        }
        let val: serde_json::Value = resp.json().await.map_err(|_| ())?;
        return Ok(val
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()));
    }

    let mut current_id = "root".to_string();
    for seg in clean.split('/').filter(|s| !s.is_empty()) {
        let q = format!(
            "'{}' in parents and name = '{}' and mimeType = 'application/vnd.google-apps.folder' and trashed = false",
            escape_drive_query_literal(&current_id),
            escape_drive_query_literal(seg),
        );
        let resp = client
            .get("https://www.googleapis.com/drive/v3/files")
            .query(&[
                ("q", q.as_str()),
                ("pageSize", "1"),
                ("fields", "files(id)"),
            ])
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| ())?;
        if !resp.status().is_success() {
            return Err(());
        }
        let body: DriveFilesListResp = resp.json().await.map_err(|_| ())?;
        match body.files.into_iter().next() {
            Some(f) => current_id = f.id,
            None => return Ok(None),
        }
    }

    Ok(Some(current_id))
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
/// con reintento único en HTTP 401 y fallback automático a `rclone about --json`.
pub async fn get_drive_profile(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
) -> Result<DriveProfile, RcloneError> {
    const ABOUT_URL: &str = "https://www.googleapis.com/drive/v3/about?fields=user(displayName,emailAddress,photoLink),storageQuota(limit,usage,usageInDriveTrash)";

    for force_refresh in [false, true] {
        let Ok(token) = token_coord
            .get_valid_access_token(paths, secrets, force_refresh)
            .await
        else {
            break;
        };

        let Ok(resp) = shared_http_client()
            .get(ABOUT_URL)
            .bearer_auth(&token)
            .send()
            .await
        else {
            break;
        };

        if resp.status().as_u16() == 401 && !force_refresh {
            continue;
        }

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
                        sq.get(k).and_then(|v| {
                            v.as_str()
                                .and_then(|s| s.parse::<u64>().ok())
                                .or_else(|| v.as_u64())
                        })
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
        break;
    }

    let quota = get_drive_quota(paths, secrets).await?;
    Ok(DriveProfile {
        email: None,
        display_name: None,
        photo_link: None,
        quota,
    })
}

/// Lista subcarpetas de Google Drive en `parent_path` usando Drive API v3 directo (0 spawns de rclone),
/// con fallback a `rclone lsjson` si falla la ruta HTTP.
pub async fn list_remote_dirs(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
    parent_path: &str,
) -> Result<Vec<RemoteDirEntry>, RcloneError> {
    let clean = parent_path.trim_matches('/');

    // Vía rápida HTTP directa (ahorra spawnear 61 MB de rclone en cada clic del explorador)
    if let Ok(token) = token_coord
        .get_valid_access_token(paths, secrets, false)
        .await
    {
        if let Ok(parent_id_opt) = resolve_drive_folder_id(&token, clean).await {
            let Some(parent_id) = parent_id_opt else {
                return Ok(Vec::new());
            };
            let q = format!(
                "'{}' in parents and mimeType = 'application/vnd.google-apps.folder' and trashed = false",
                escape_drive_query_literal(&parent_id)
            );
            let mut dirs = Vec::new();
            let mut page_token: Option<String> = None;
            let mut http_ok = true;
            for _ in 0..10 {
                let mut params: Vec<(&str, &str)> = vec![
                    ("q", q.as_str()),
                    ("pageSize", "1000"),
                    ("fields", "nextPageToken,files(id,name)"),
                ];
                if let Some(pt) = page_token.as_deref() {
                    params.push(("pageToken", pt));
                }
                let Ok(resp) = shared_http_client()
                    .get("https://www.googleapis.com/drive/v3/files")
                    .query(&params)
                    .bearer_auth(&token)
                    .send()
                    .await
                else {
                    http_ok = false;
                    break;
                };
                if !resp.status().is_success() {
                    http_ok = false;
                    break;
                }
                let Ok(body) = resp.json::<DriveFilesListResp>().await else {
                    http_ok = false;
                    break;
                };
                for f in body.files {
                    let full_path = if clean.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{clean}/{}", f.name)
                    };
                    dirs.push(RemoteDirEntry {
                        name: f.name,
                        path: full_path,
                        id: Some(f.id),
                    });
                }
                if body.next_page_token.is_some() {
                    page_token = body.next_page_token;
                } else {
                    break;
                }
            }
            if http_ok {
                dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                return Ok(dirs);
            }
        }
    }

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

/// Cuenta cuántos archivos nativos de Google Docs/Sheets/Slides hay dentro de `remote_path`
/// usando una consulta filtrada en servidor de Drive API v3 (solo descarga Google Docs,
/// evitando bajar el `lsjson --recursive` de todo el árbol a RAM).
pub async fn count_remote_google_docs(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
    remote_path: &str,
) -> Result<u64, RcloneError> {
    let clean = remote_path.trim_matches('/');

    if let Ok(token) = token_coord
        .get_valid_access_token(paths, secrets, false)
        .await
    {
        if let Ok(count) = count_gdocs_via_drive_api(&token, clean).await {
            return Ok(count);
        }
    }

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

async fn count_gdocs_via_drive_api(token: &str, clean_remote_path: &str) -> Result<u64, ()> {
    let client = shared_http_client();
    let target_folder_id = if clean_remote_path.is_empty() {
        None
    } else {
        match resolve_drive_folder_id(token, clean_remote_path).await? {
            Some(id) => Some(id),
            None => return Ok(0),
        }
    };

    // 1. Obtener solo los archivos nativos de Google (Docs/Sheets/Slides/etc.) no en papelera
    const GDOCS_Q: &str = "mimeType contains 'application/vnd.google-apps.' and mimeType != 'application/vnd.google-apps.folder' and mimeType != 'application/vnd.google-apps.shortcut' and trashed = false";
    let mut gdoc_parents: Vec<Vec<String>> = Vec::new();
    let mut page_token: Option<String> = None;
    for _ in 0..10 {
        let mut params: Vec<(&str, &str)> = vec![
            ("q", GDOCS_Q),
            ("pageSize", "1000"),
            ("fields", "nextPageToken,files(id,parents)"),
        ];
        if let Some(pt) = page_token.as_deref() {
            params.push(("pageToken", pt));
        }
        let resp = client
            .get("https://www.googleapis.com/drive/v3/files")
            .query(&params)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| ())?;
        if !resp.status().is_success() {
            return Err(());
        }
        let body: DriveFilesListResp = resp.json().await.map_err(|_| ())?;
        for f in body.files {
            gdoc_parents.push(f.parents);
        }
        if body.next_page_token.is_some() {
            page_token = body.next_page_token;
        } else {
            break;
        }
    }

    let Some(target_id) = target_folder_id else {
        return Ok(gdoc_parents.len() as u64);
    };
    if gdoc_parents.is_empty() {
        return Ok(0);
    }

    // 2. Construir mapa ligero folder_id -> parent_id para verificar pertenencia al subárbol
    let mut folder_parents: HashMap<String, Option<String>> = HashMap::new();
    let mut f_page: Option<String> = None;
    for _ in 0..15 {
        let mut params: Vec<(&str, &str)> = vec![
            (
                "q",
                "mimeType = 'application/vnd.google-apps.folder' and trashed = false",
            ),
            ("pageSize", "1000"),
            ("fields", "nextPageToken,files(id,parents)"),
        ];
        if let Some(pt) = f_page.as_deref() {
            params.push(("pageToken", pt));
        }
        let resp = client
            .get("https://www.googleapis.com/drive/v3/files")
            .query(&params)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| ())?;
        if !resp.status().is_success() {
            return Err(());
        }
        let body: DriveFilesListResp = resp.json().await.map_err(|_| ())?;
        for f in body.files {
            folder_parents.insert(f.id, f.parents.into_iter().next());
        }
        if body.next_page_token.is_some() {
            f_page = body.next_page_token;
        } else {
            break;
        }
    }

    let mut count = 0u64;
    for parents in gdoc_parents {
        let mut in_subtree = false;
        'parent_loop: for p in parents {
            let mut cur: Option<&str> = Some(p.as_str());
            let mut visited = HashSet::new();
            let mut depth = 0usize;
            while let Some(id) = cur {
                if id == target_id {
                    in_subtree = true;
                    break 'parent_loop;
                }
                if depth > 64 || !visited.insert(id) {
                    break;
                }
                depth += 1;
                cur = folder_parents.get(id).and_then(|o| o.as_deref());
            }
        }
        if in_subtree {
            count += 1;
        }
    }

    Ok(count)
}

/// Comprueba con corte temprano si una carpeta remota existe y contiene al menos 1 archivo
/// regular (no-gdoc) para el disyuntor de vaciado Capa 2.
/// Primero hace una sonda HTTP de 1 archivo (`pageSize=1`, ~100ms, 0 spawns de rclone);
/// solo cae a `rclone lsf` recursivo si la raíz contiene únicamente subcarpetas o es un mock local.
pub async fn count_remote_regular_files(
    paths: &AppPaths,
    secrets: &SecretManager,
    token_coord: &OAuthTokenCoordinator,
    remote_target: &str,
) -> Result<Option<u64>, RcloneError> {
    let prefix = format!("{REMOTE_NAME}:");
    if let Some(remote_rel) = remote_target.strip_prefix(&prefix) {
        if let Ok(token) = token_coord
            .get_valid_access_token(paths, secrets, false)
            .await
        {
            if let Ok(folder_id_opt) = resolve_drive_folder_id(&token, remote_rel).await {
                let Some(folder_id) = folder_id_opt else {
                    // Si la subcarpeta vinculada fue eliminada o movida a papelera en Drive,
                    // reportar 0 archivos para activar el Disyuntor Capa 2 en pares ya inicializados.
                    return Ok(if remote_rel.trim_matches('/').is_empty() {
                        None
                    } else {
                        Some(0)
                    });
                };
                // Sonda directa de 1 archivo regular en la raíz de la carpeta sincronizada
                let q = format!(
                    "'{}' in parents and trashed = false and not mimeType contains 'application/vnd.google-apps.'",
                    escape_drive_query_literal(&folder_id)
                );
                if let Ok(resp) = shared_http_client()
                    .get("https://www.googleapis.com/drive/v3/files")
                    .query(&[
                        ("q", q.as_str()),
                        ("pageSize", "1"),
                        ("fields", "files(id)"),
                    ])
                    .bearer_auth(&token)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(body) = resp.json::<DriveFilesListResp>().await {
                            if !body.files.is_empty() {
                                return Ok(Some(1));
                            }
                        }
                    }
                }
            }
        }
    }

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
    // Drenar stderr en paralelo (máx 16 KiB) para evitar deadlock si rclone emite >64 KiB de errores
    let stderr_task = child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.take(16 * 1024).read_to_end(&mut buf).await;
            buf
        })
    });
    let mut reader = BufReader::new(stdout).lines();

    while let Some(line) = reader.next_line().await? {
        if !line.trim().is_empty() {
            // Al menos 1 archivo regular encontrado: corte temprano inmediato
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(t) = stderr_task {
                t.abort();
            }
            return Ok(Some(1));
        }
    }

    let status = child.wait().await?;
    let stderr_bytes = match stderr_task {
        Some(t) => t.await.unwrap_or_default(),
        None => Vec::new(),
    };
    if status.success() {
        return Ok(Some(0));
    }

    let stderr_raw = String::from_utf8_lossy(&stderr_bytes);
    let stderr_lower = stderr_raw.to_lowercase();
    if stderr_lower.contains("directory not found") || stderr_lower.contains("not found") {
        return Ok(None);
    }
    Err(RcloneError::CommandFailed {
        code: status.code(),
        message: sanitize_secrets(stderr_raw.trim(), &[]),
    })
}
