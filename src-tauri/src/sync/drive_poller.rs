use crate::config::{AppPaths, SyncPair};
use crate::rclone::auth::OAuthTokenCoordinator;
use crate::rclone::RcloneError;
use crate::system::secrets::SecretManager;
use crate::system::shared_http_client;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use tracing::{debug, warn};

/// Caché jerárquica ligera `folder_id -> (name, parent_id)` para resolver
/// cambios en subcarpetas anidadas de Google Drive vía `changes.list`.
#[derive(Default)]
pub struct DriveFolderHierarchyCache {
    /// folder_id -> (name, parent_id)
    folders: HashMap<String, (String, Option<String>)>,
    /// remote_path normalizado ("Documentos/Proyectos") -> folder_id
    path_to_id: HashMap<String, String>,
    root_id: Option<String>,
}

impl DriveFolderHierarchyCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_root_id(&mut self, root_id: String) {
        self.root_id = Some(root_id);
    }

    pub fn upsert_folder(&mut self, id: String, name: String, parent_id: Option<String>) {
        self.folders.insert(id, (name, parent_id));
    }

    pub fn remove_folder(&mut self, id: &str) {
        self.folders.remove(id);
    }

    /// Reconstruye `path_to_id` conservando únicamente las rutas necesarias para `pairs`
    /// (evita almacenar hasta 15.000 paths completos en RAM).
    pub fn rebuild_path_index_for_pairs(&mut self, pairs: &[SyncPair]) {
        self.path_to_id.clear();
        let wanted: HashSet<&str> = pairs
            .iter()
            .filter(|p| p.enabled && !p.remote_path.starts_with("local://"))
            .map(|p| p.remote_path.trim_matches('/'))
            .filter(|r| !r.is_empty())
            .collect();
        if wanted.is_empty() {
            return;
        }
        let ids: Vec<String> = self.folders.keys().cloned().collect();
        for id in ids {
            if let Some(full_path) = self.resolve_path_for_folder(&id) {
                if wanted.contains(full_path.as_str()) {
                    self.path_to_id.insert(full_path, id);
                    if self.path_to_id.len() == wanted.len() {
                        break;
                    }
                }
            }
        }
    }

    pub fn resolve_path_for_folder(&self, folder_id: &str) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur: &str = folder_id;
        let mut guard = 0usize;
        let mut reached_root = false;

        while guard < 64 {
            guard += 1;
            if self.root_id.as_deref() == Some(cur) {
                reached_root = true;
                break;
            }
            let Some((name, parent)) = self.folders.get(cur) else {
                break;
            };
            parts.push(name.as_str());
            match parent.as_deref() {
                Some(p) => cur = p,
                None => break,
            }
        }

        if parts.is_empty() || (self.root_id.is_some() && !reached_root) {
            return None;
        }
        parts.reverse();
        Some(parts.join("/"))
    }

    /// Determina qué `SyncPair`s resultan afectados por un cambio en Drive.
    /// Incluye `changed_id` (para renombres/borrados de la propia carpeta vinculada),
    /// `direct_parents` actuales y `previous_parent` (si una subcarpeta se movió fuera del par).
    pub fn match_pairs_for_change(
        &self,
        changed_id: Option<&str>,
        direct_parents: &[String],
        previous_parent: Option<&str>,
        pairs: &[SyncPair],
    ) -> HashSet<String> {
        let mut affected = HashSet::new();

        // Recolectar todos los folder_id ancestros (del propio ítem, padres nuevos y padre previo)
        let mut ancestor_ids: HashSet<&str> = HashSet::new();
        let seeds = changed_id
            .into_iter()
            .chain(direct_parents.iter().map(|s| s.as_str()))
            .chain(previous_parent);
        for start in seeds {
            let mut cur = Some(start);
            let mut depth = 0usize;
            while let Some(id) = cur {
                if depth > 64 || !ancestor_ids.insert(id) {
                    break;
                }
                depth += 1;
                cur = self.folders.get(id).and_then(|(_, parent)| parent.as_deref());
            }
        }

        for pair in pairs {
            if !pair.enabled || pair.remote_path.starts_with("local://") {
                continue;
            }
            let clean_remote = pair.remote_path.trim_matches('/');
            if clean_remote.is_empty() {
                // Vinculado a raíz de Drive: cualquier cambio aplica
                affected.insert(pair.id.clone());
                continue;
            }
            if let Some(target_folder_id) = self.path_to_id.get(clean_remote) {
                if ancestor_ids.contains(target_folder_id.as_str()) {
                    affected.insert(pair.id.clone());
                }
            } else {
                // Si la carpeta aún no estaba indexada, conservadoramente verificamos este par
                affected.insert(pair.id.clone());
            }
        }

        affected
    }

    pub fn parent_of(&self, folder_id: &str) -> Option<String> {
        self.folders.get(folder_id).and_then(|(_, p)| p.clone())
    }
}

#[derive(Debug, Deserialize)]
struct StartPageTokenResp {
    #[serde(rename = "startPageToken")]
    start_page_token: String,
}

#[derive(Debug, Deserialize)]
struct ChangesListResp {
    #[serde(rename = "newStartPageToken")]
    new_start_page_token: Option<String>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
    #[serde(default)]
    changes: Vec<DriveChangeItem>,
}

#[derive(Debug, Deserialize)]
struct DriveChangeItem {
    #[serde(default)]
    removed: bool,
    file: Option<DriveFileMeta>,
}

#[derive(Debug, Deserialize)]
struct DriveFileMeta {
    id: String,
    name: Option<String>,
    #[serde(default)]
    parents: Vec<String>,
    #[serde(rename = "mimeType")]
    mime_type: Option<String>,
    #[serde(default)]
    trashed: bool,
}

#[derive(Debug, Deserialize)]
struct FolderListResp {
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
    #[serde(default)]
    files: Vec<DriveFileMeta>,
}

#[derive(Debug)]
pub enum PollError {
    AuthExpired,
    Transient(String),
}

impl std::fmt::Display for PollError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthExpired => write!(f, "Token de Google Drive expirado o revocado (401)"),
            Self::Transient(msg) => write!(f, "{msg}"),
        }
    }
}

/// Poller ultraligero de cambios remotos vía Google Drive `changes.list`.
/// Solo dispara sincronizaciones cuando Drive reporta cambios reales.
pub struct DriveChangesPoller {
    page_token: Option<String>,
    cache: DriveFolderHierarchyCache,
    cache_initialized: bool,
    cached_pairs_signature: Vec<String>,
}

impl DriveChangesPoller {
    pub fn new() -> Self {
        Self {
            page_token: None,
            cache: DriveFolderHierarchyCache::new(),
            cache_initialized: false,
            cached_pairs_signature: Vec::new(),
        }
    }

    /// Resetea `page_token` y la caché de carpetas (al desconectar o cambiar de cuenta).
    pub fn reset(&mut self) {
        self.page_token = None;
        self.cache = DriveFolderHierarchyCache::new();
        self.cache_initialized = false;
        self.cached_pairs_signature.clear();
    }

    /// Consulta Google Drive Changes API y devuelve el conjunto de `pair_id`s con cambios remotos.
    /// Si el token venció (401), serializa un único refresh vía `OAuthTokenCoordinator` y reintenta
    /// como máximo UNA vez por ciclo (nunca bucle infinito).
    pub async fn poll_affected_pairs(
        &mut self,
        paths: &AppPaths,
        secrets: &SecretManager,
        token_coord: &OAuthTokenCoordinator,
        pairs: &[SyncPair],
    ) -> Result<HashSet<String>, PollError> {
        let mut token = token_coord
            .get_valid_access_token(paths, secrets, false)
            .await
            .map_err(|e| match e {
                RcloneError::AuthExpired => PollError::AuthExpired,
                other => PollError::Transient(other.to_string()),
            })?;

        let needs_folder_hierarchy = pairs
            .iter()
            .any(|p| p.enabled && !p.remote_path.starts_with("local://") && !p.remote_path.trim_matches('/').is_empty());

        let current_sig: Vec<String> = pairs
            .iter()
            .filter(|p| p.enabled && !p.remote_path.starts_with("local://"))
            .map(|p| p.remote_path.trim_matches('/').to_string())
            .collect();

        if needs_folder_hierarchy && !self.cache_initialized {
            if let Err(e) = self.refresh_folder_cache(&token, pairs).await {
                debug!("No se pudo poblar caché inicial de carpetas Drive: {e}");
            } else {
                self.cache_initialized = true;
                self.cached_pairs_signature = current_sig;
            }
        } else if self.cache_initialized && current_sig != self.cached_pairs_signature {
            self.cache.rebuild_path_index_for_pairs(pairs);
            self.cached_pairs_signature = current_sig;
        }

        if self.page_token.is_none() {
            match self.fetch_start_page_token(&token).await {
                Ok(pt) => {
                    self.page_token = Some(pt);
                    return Ok(HashSet::new());
                }
                Err(status_or_msg) if status_or_msg.contains("401") => {
                    token = token_coord
                        .get_valid_access_token(paths, secrets, true)
                        .await
                        .map_err(|e| match e {
                            RcloneError::AuthExpired => PollError::AuthExpired,
                            other => PollError::Transient(other.to_string()),
                        })?;
                    let pt = self.fetch_start_page_token(&token).await.map_err(|e| {
                        if e.contains("401") {
                            PollError::AuthExpired
                        } else {
                            PollError::Transient(e)
                        }
                    })?;
                    self.page_token = Some(pt);
                    return Ok(HashSet::new());
                }
                Err(e) => return Err(PollError::Transient(e)),
            }
        }

        let mut affected_pairs = HashSet::new();
        let mut current_token = self.page_token.clone().unwrap();
        let mut any_folder_changed = false;
        let mut retried_401 = false;

        loop {
            let resp = shared_http_client()
                .get("https://www.googleapis.com/drive/v3/changes")
                .query(&[
                    ("pageToken", current_token.as_str()),
                    ("pageSize", "1000"),
                    ("includeItemsFromAllDrives", "false"),
                    ("supportsAllDrives", "false"),
                    (
                        "fields",
                        "newStartPageToken,nextPageToken,changes(removed,file(id,name,parents,mimeType,trashed))",
                    ),
                ])
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| PollError::Transient(e.to_string()))?;

            if resp.status().as_u16() == 401 {
                if retried_401 {
                    return Err(PollError::AuthExpired);
                }
                retried_401 = true;
                token = token_coord
                    .get_valid_access_token(paths, secrets, true)
                    .await
                    .map_err(|e| match e {
                        RcloneError::AuthExpired => PollError::AuthExpired,
                        other => PollError::Transient(other.to_string()),
                    })?;
                continue;
            }

            if !resp.status().is_success() {
                return Err(PollError::Transient(format!(
                    "Drive changes.list devolvió HTTP {}",
                    resp.status()
                )));
            }

            let body: ChangesListResp = resp
                .json()
                .await
                .map_err(|e| PollError::Transient(e.to_string()))?;

            for ch in body.changes {
                if ch.removed {
                    // Ante borrado definitivo (`removed: true`), Google no envía `parents`;
                    // encolamos verificación en los pares bidireccionales/descarga activos.
                    for p in pairs.iter().filter(|p| p.enabled) {
                        affected_pairs.insert(p.id.clone());
                    }
                    continue;
                }

                if let Some(file) = ch.file {
                    let prev_parent = self.cache.parent_of(&file.id);
                    let matched = self.cache.match_pairs_for_change(
                        Some(&file.id),
                        &file.parents,
                        prev_parent.as_deref(),
                        pairs,
                    );
                    affected_pairs.extend(matched);

                    if file.mime_type.as_deref() == Some("application/vnd.google-apps.folder") {
                        if file.trashed {
                            self.cache.remove_folder(&file.id);
                        } else {
                            self.cache.upsert_folder(
                                file.id.clone(),
                                file.name.clone().unwrap_or_default(),
                                file.parents.first().cloned(),
                            );
                        }
                        any_folder_changed = true;
                    }
                }
            }

            if let Some(next) = body.next_page_token {
                current_token = next;
            } else {
                if let Some(new_start) = body.new_start_page_token {
                    self.page_token = Some(new_start);
                }
                break;
            }
        }

        if any_folder_changed {
            self.cache.rebuild_path_index_for_pairs(pairs);
        }

        Ok(affected_pairs)
    }

    async fn fetch_start_page_token(&self, token: &str) -> Result<String, String> {
        let resp = shared_http_client()
            .get("https://www.googleapis.com/drive/v3/changes/startPageToken")
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        let body: StartPageTokenResp = resp.json().await.map_err(|e| e.to_string())?;
        Ok(body.start_page_token)
    }

    async fn refresh_folder_cache(&mut self, token: &str, pairs: &[SyncPair]) -> Result<(), String> {
        let client = shared_http_client();
        // Obtener ID real de 'root'
        if let Ok(resp) = client
            .get("https://www.googleapis.com/drive/v3/files/root?fields=id")
            .bearer_auth(token)
            .send()
            .await
        {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if let Some(id) = val.get("id").and_then(|v| v.as_str()) {
                    self.cache.set_root_id(id.to_string());
                }
            }
        }

        let mut page_token: Option<String> = None;
        let mut pages = 0usize;
        while pages < 15 {
            pages += 1;
            let mut query_params: Vec<(&str, &str)> = vec![
                (
                    "q",
                    "mimeType='application/vnd.google-apps.folder' and trashed=false",
                ),
                ("pageSize", "1000"),
                ("fields", "nextPageToken,files(id,name,parents)"),
            ];
            if let Some(pt) = page_token.as_deref() {
                query_params.push(("pageToken", pt));
            }
            let resp = client
                .get("https://www.googleapis.com/drive/v3/files")
                .query(&query_params)
                .bearer_auth(token)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                let status = resp.status();
                warn!("Fallo poblando caché de carpetas Drive: HTTP {status}");
                return Err(format!("HTTP {status}"));
            }
            let body: FolderListResp = resp.json().await.map_err(|e| e.to_string())?;
            for f in body.files {
                self.cache.upsert_folder(
                    f.id,
                    f.name.unwrap_or_default(),
                    f.parents.first().cloned(),
                );
            }
            if body.next_page_token.is_some() {
                page_token = body.next_page_token;
            } else {
                break;
            }
        }

        self.cache.rebuild_path_index_for_pairs(pairs);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SyncMode;

    #[test]
    fn resolves_nested_subfolder_changes_to_matching_pair() {
        let mut cache = DriveFolderHierarchyCache::new();
        cache.set_root_id("root_id".into());
        cache.upsert_folder("f_docs".into(), "Documentos".into(), Some("root_id".into()));
        cache.upsert_folder("f_proj".into(), "Proyectos".into(), Some("f_docs".into()));
        cache.upsert_folder("f_deep".into(), "2026".into(), Some("f_proj".into()));
        cache.upsert_folder("f_other".into(), "Musica".into(), Some("root_id".into()));
        // Carpeta compartida/huérfana fuera de Mi Unidad con el mismo nombre no debe secuestrar el índice
        cache.upsert_folder("f_shared_music".into(), "Musica".into(), Some("external_parent".into()));

        let p1 = SyncPair::new(
            "Proyectos".into(),
            "/tmp/proyectos".into(),
            "Documentos/Proyectos".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let p2 = SyncPair::new(
            "Musica".into(),
            "/tmp/musica".into(),
            "Musica".into(),
            SyncMode::Bidirectional,
            false,
            vec![],
        );
        let pairs = vec![p1.clone(), p2.clone()];
        cache.rebuild_path_index_for_pairs(&pairs);
        assert_eq!(cache.resolve_path_for_folder("f_shared_music"), None);
        assert_eq!(cache.path_to_id.get("Musica").map(String::as_str), Some("f_other"));

        // Un archivo modificado dentro de Documentos/Proyectos/2026 (f_deep) debe matchear SOLO a p1
        let matched =
            cache.match_pairs_for_change(None, &["f_deep".into()], None, &[p1.clone(), p2.clone()]);
        assert!(matched.contains(&p1.id));
        assert!(!matched.contains(&p2.id));

        // Renombrar/enviar a papelera la propia carpeta vinculada (f_proj) también debe matchear p1
        let matched_self = cache.match_pairs_for_change(
            Some("f_proj"),
            &["f_docs".into()],
            Some("f_docs"),
            &[p1.clone(), p2.clone()],
        );
        assert!(matched_self.contains(&p1.id));
        assert!(!matched_self.contains(&p2.id));

        // Mover una subcarpeta (f_deep) FUERA de Proyectos hacia Musica debe matchear AMBOS pares
        let matched_move = cache.match_pairs_for_change(
            Some("f_deep"),
            &["f_other".into()],
            Some("f_proj"),
            &[p1.clone(), p2.clone()],
        );
        assert!(matched_move.contains(&p1.id));
        assert!(matched_move.contains(&p2.id));
    }
}
