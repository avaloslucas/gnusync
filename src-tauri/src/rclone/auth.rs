use crate::config::{atomic_write, AppPaths};
use crate::rclone::{resolve_rclone_binary, RcloneError};
use crate::system::instance::clean_appimage_env_tokio;
use crate::system::secrets::{sanitize_secrets, SecretManager};
use crate::system::shared_http_client;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fs2::FileExt;
use notify::{Config as NotifyConfig, Event, RecommendedWatcher, RecursiveMode, Watcher};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::{watch, Mutex};
use tracing::{info, warn};

pub const REMOTE_NAME: &str = "gdrive";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthClientCredentials {
    pub client_id: String,
    pub client_secret: String,
    pub project_id: Option<String>,
    pub source_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExistingRcloneRemote {
    pub name: String,
    pub has_custom_oauth: bool,
    pub client_id_preview: Option<String>,
    pub has_token: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GcloudStatus {
    pub installed: bool,
    pub authenticated_account: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredToken {
    pub access_token: String,
    pub token_type: Option<String>,
    pub refresh_token: Option<String>,
    pub expiry: Option<String>,
}

/// Coordina acceso exclusivo y serializado a `rclone.conf` (Mutex async + flock SO)
/// y cachea el `StoredToken` vigente en memoria para evitar lanzar `rclone config dump`
/// (61 MB) cada 20 s en reposo.
pub struct OAuthTokenCoordinator {
    refresh_mutex: Mutex<()>,
    cached_token: std::sync::Mutex<Option<StoredToken>>,
}

impl OAuthTokenCoordinator {
    pub fn new() -> Self {
        Self {
            refresh_mutex: Mutex::new(()),
            cached_token: std::sync::Mutex::new(None),
        }
    }

    /// Invalida la caché en memoria (al desconectar, reconectar o reescribir `rclone.conf`).
    pub fn invalidate_cache(&self) {
        if let Ok(mut guard) = self.cached_token.lock() {
            *guard = None;
        }
    }

    /// Devuelve un `access_token` vigente para Google Drive API.
    /// Si el token cacheado en memoria no vence en los próximos 10 min y `!force_refresh`,
    /// responde al instante (~1 µs) sin adquirir `flock` ni spawnear `rclone`.
    pub async fn get_valid_access_token(
        &self,
        paths: &AppPaths,
        secrets: &SecretManager,
        force_refresh: bool,
    ) -> Result<String, RcloneError> {
        if force_refresh {
            // Invalidar inmediatamente un token posiblemente revocado antes de intentar refrescar
            self.invalidate_cache();
        } else if let Ok(guard) = self.cached_token.lock() {
            if let Some(ref tok) = *guard {
                if !is_token_expiring_soon(tok, 10) {
                    return Ok(tok.access_token.clone());
                }
            }
        }

        let _guard = self.refresh_mutex.lock().await;

        // Re-chequear bajo mutex por si otra tarea ya refrescó el token mientras esperábamos
        if !force_refresh {
            if let Ok(guard) = self.cached_token.lock() {
                if let Some(ref tok) = *guard {
                    if !is_token_expiring_soon(tok, 10) {
                        return Ok(tok.access_token.clone());
                    }
                }
            }
        }

        let lock_path = paths.rclone_lock_path();
        let _flock = tokio::task::spawn_blocking(move || acquire_rclone_conf_flock(&lock_path))
            .await
            .map_err(|e| RcloneError::Parse(format!("Error adquiriendo lock de rclone.conf: {e}")))??;

        if !force_refresh {
            if let Ok(tok) = read_stored_token(paths, secrets).await {
                if !is_token_expiring_soon(&tok, 10) {
                    if let Ok(mut guard) = self.cached_token.lock() {
                        *guard = Some(tok.clone());
                    }
                    return Ok(tok.access_token);
                }
            }
        }

        // Disparar refresh atómico vía rclone (que renueva y reescribe el conf cifrado)
        let args = vec![
            "about".to_string(),
            format!("{REMOTE_NAME}:"),
            "--json".to_string(),
        ];
        let _ = crate::rclone::run_rclone_capture(paths, secrets, &args).await?;

        let refreshed = read_stored_token(paths, secrets).await?;
        if let Ok(mut guard) = self.cached_token.lock() {
            *guard = Some(refreshed.clone());
        }
        Ok(refreshed.access_token)
    }
}

fn acquire_rclone_conf_flock(lock_path: &Path) -> Result<fs::File, RcloneError> {
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    file.lock_exclusive()?;
    Ok(file)
}

fn is_token_expiring_soon(tok: &StoredToken, margin_mins: i64) -> bool {
    let Some(exp_str) = tok.expiry.as_deref() else {
        return true;
    };
    let Ok(exp) = DateTime::parse_from_rfc3339(exp_str) else {
        return true;
    };
    let now_plus_margin = Utc::now() + ChronoDuration::minutes(margin_mins);
    exp.with_timezone(&Utc) <= now_plus_margin
}

/// Lee el token JSON desde `rclone config dump` (funciona tanto con `rclone.conf` cifrado como plano).
pub async fn read_stored_token(
    paths: &AppPaths,
    secrets: &SecretManager,
) -> Result<StoredToken, RcloneError> {
    let args = vec!["config".to_string(), "dump".to_string()];
    let raw = crate::rclone::run_rclone_capture(paths, secrets, &args).await?;
    let dumped: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;
    let token_str = dumped
        .get(REMOTE_NAME)
        .and_then(|r| r.get("token"))
        .and_then(|t| t.as_str())
        .ok_or_else(|| RcloneError::Parse("No hay token de Google Drive guardado".into()))?;
    let parsed: StoredToken =
        serde_json::from_str(token_str).map_err(|e| RcloneError::Parse(e.to_string()))?;
    Ok(parsed)
}

/// Lee `(client_id, client_secret)` almacenados en `rclone.conf` (si el usuario usa API Propia)
/// para permitir reconectar en 1 clic tras expiración de sesión sin reingresar el JSON.
pub async fn read_stored_oauth_client(
    paths: &AppPaths,
    secrets: &SecretManager,
) -> Result<Option<(String, String)>, RcloneError> {
    if !paths.rclone_conf_path().is_file() {
        return Ok(None);
    }
    let args = vec!["config".to_string(), "dump".to_string()];
    let raw = crate::rclone::run_rclone_capture(paths, secrets, &args).await?;
    let dumped: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| RcloneError::Parse(e.to_string()))?;
    let Some(remote) = dumped.get(REMOTE_NAME) else {
        return Ok(None);
    };
    let cid = remote
        .get("client_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let csec = remote
        .get("client_secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (cid, csec) {
        (Some(id), Some(sec)) => Ok(Some((id.to_string(), sec.to_string()))),
        _ => Ok(None),
    }
}

/// Parsea un archivo `client_secret_*.json` descargado desde Google Cloud Console.
/// Soporta el esquema oficial `installed` (Desktop app) y avisa claramente si el usuario creó `web`.
pub fn parse_google_client_secret_json(
    content: &str,
    source_file: Option<String>,
) -> Result<OAuthClientCredentials, String> {
    let val: serde_json::Value =
        serde_json::from_str(content).map_err(|e| format!("JSON inválido: {e}"))?;

    if let Some(installed) = val.get("installed") {
        let client_id = installed
            .get("client_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "El JSON no contiene `installed.client_id`".to_string())?;
        let client_secret = installed
            .get("client_secret")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "El JSON no contiene `installed.client_secret`".to_string())?;
        let project_id = installed
            .get("project_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        validate_oauth_pair(client_id, client_secret)?;
        return Ok(OAuthClientCredentials {
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
            project_id,
            source_file,
        });
    }

    if val.get("web").is_some() {
        return Err(
            "Este archivo corresponde a una 'Aplicación web'. En Google Cloud debés elegir 'Aplicación de escritorio' (Desktop app) para que el login local funcione sin redirect URI manual."
                .to_string(),
        );
    }

    Err("El archivo no tiene formato de credencial OAuth de Google Cloud (`installed`).".to_string())
}

pub fn validate_oauth_pair(client_id: &str, client_secret: &str) -> Result<(), String> {
    let cid = client_id.trim();
    let csec = client_secret.trim();
    if cid.len() < 15 || !cid.ends_with(".apps.googleusercontent.com") {
        return Err(
            "El Client ID debe terminar en `.apps.googleusercontent.com`.".to_string(),
        );
    }
    if csec.len() < 10 {
        return Err("El Client Secret parece incompleto o demasiado corto.".to_string());
    }
    Ok(())
}

pub fn mask_client_id(client_id: &str) -> String {
    let trimmed = client_id.trim();
    if trimmed.len() <= 16 {
        return "••••".to_string();
    }
    let prefix = &trimmed[..8];
    format!("{prefix}…apps.googleusercontent.com")
}

/// Sobrescribe el archivo con bytes aleatorios, hace fsync y lo elimina del disco.
pub fn secure_delete_file(path: &Path) -> Result<(), std::io::Error> {
    if !path.is_file() {
        return Ok(());
    }
    let len = fs::metadata(path)?.len().min(1024 * 1024) as usize;
    if len > 0 {
        let mut junk = vec![0u8; len];
        rand::thread_rng().fill_bytes(&mut junk);
        if let Ok(mut f) = OpenOptions::new().write(true).open(path) {
            let _ = f.write_all(&junk);
            let _ = f.sync_all();
        }
    }
    fs::remove_file(path)?;
    Ok(())
}

/// Inspecciona en modo solo-lectura `~/.config/rclone/rclone.conf` para ofrecer
/// importación en 1 clic si el usuario ya tenía remotes de Google Drive configurados.
pub fn detect_existing_rclone_drive_remotes() -> Vec<ExistingRcloneRemote> {
    let Some(conf_path) = dirs::config_dir().map(|d| d.join("rclone").join("rclone.conf")) else {
        return Vec::new();
    };
    let Ok(content) = fs::read_to_string(&conf_path) else {
        return Vec::new();
    };
    parse_rclone_ini_drive_remotes(&content)
}

pub fn parse_rclone_ini_drive_remotes(ini: &str) -> Vec<ExistingRcloneRemote> {
    let mut results = Vec::new();
    let mut current_name: Option<String> = None;
    let mut is_drive = false;
    let mut client_id: Option<String> = None;
    let mut has_secret = false;
    let mut has_token = false;

    let flush = |results: &mut Vec<ExistingRcloneRemote>,
                 name: Option<String>,
                 is_drive: bool,
                 cid: Option<String>,
                 has_secret: bool,
                 has_token: bool| {
        if let Some(n) = name {
            if is_drive {
                let custom = cid.as_ref().is_some_and(|s| !s.is_empty()) && has_secret;
                results.push(ExistingRcloneRemote {
                    name: n,
                    has_custom_oauth: custom,
                    client_id_preview: cid.as_deref().map(mask_client_id),
                    has_token,
                });
            }
        }
    };

    for raw_line in ini.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush(
                &mut results,
                current_name.take(),
                is_drive,
                client_id.take(),
                has_secret,
                has_token,
            );
            current_name = Some(line[1..line.len() - 1].trim().to_string());
            is_drive = false;
            has_secret = false;
            has_token = false;
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "type" if val == "drive" => is_drive = true,
                "client_id" if !val.is_empty() => client_id = Some(val.to_string()),
                "client_secret" if !val.is_empty() => has_secret = true,
                "token" if !val.is_empty() => has_token = true,
                _ => {}
            }
        }
    }

    flush(
        &mut results,
        current_name,
        is_drive,
        client_id,
        has_secret,
        has_token,
    );
    results
}

/// Extrae `client_id`, `client_secret` y `token` de un remote específico en `~/.config/rclone/rclone.conf`.
pub fn extract_existing_rclone_remote(
    remote_name: &str,
) -> Result<(Option<String>, Option<String>, Option<String>), String> {
    let conf_path = dirs::config_dir()
        .map(|d| d.join("rclone").join("rclone.conf"))
        .ok_or_else(|| "No se pudo localizar ~/.config/rclone/rclone.conf".to_string())?;
    let content =
        fs::read_to_string(&conf_path).map_err(|e| format!("No se pudo leer rclone.conf: {e}"))?;

    let mut in_section = false;
    let mut client_id = None;
    let mut client_secret = None;
    let mut token = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim();
            in_section = name == remote_name;
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let val = v.trim().to_string();
            if val.is_empty() {
                continue;
            }
            match k.trim() {
                "client_id" => client_id = Some(val),
                "client_secret" => client_secret = Some(val),
                "token" => token = Some(val),
                _ => {}
            }
        }
    }

    Ok((client_id, client_secret, token))
}

/// Guarda las credenciales OAuth (opcionales) y el remote `gdrive` en `~/.config/gnusync/rclone.conf`
/// de forma atómica y cifrada, sin invocar el webserver de `rclone config create` ni pasar secretos en `argv`.
pub async fn write_gdrive_remote(
    paths: &AppPaths,
    secrets: &SecretManager,
    client_id: Option<&str>,
    client_secret: Option<&str>,
    token_json: Option<&str>,
) -> Result<(), RcloneError> {
    let lock_path = paths.rclone_lock_path();
    let _flock = tokio::task::spawn_blocking(move || acquire_rclone_conf_flock(&lock_path))
        .await
        .map_err(|e| RcloneError::Parse(format!("Error adquiriendo lock de rclone.conf: {e}")))??;
    persist_drive_fields_secure(paths, secrets, client_id, client_secret, token_json).await?;
    Ok(())
}

/// Persiste `[gdrive]` con `client_id`, `client_secret` y `token` de manera atómica y cifrada,
/// sin exponer jamás secretos en `argv`.
async fn persist_drive_fields_secure(
    paths: &AppPaths,
    secrets: &SecretManager,
    client_id: Option<&str>,
    client_secret: Option<&str>,
    token_json: Option<&str>,
) -> Result<(), RcloneError> {
    let mut ini = String::from("[gdrive]\ntype = drive\nscope = drive\n");
    if let Some(cid) = client_id.filter(|s| !s.trim().is_empty()) {
        ini.push_str(&format!("client_id = {}\n", cid.trim()));
    }
    if let Some(csec) = client_secret.filter(|s| !s.trim().is_empty()) {
        ini.push_str(&format!("client_secret = {}\n", csec.trim()));
    }
    if let Some(tok) = token_json.filter(|s| !s.trim().is_empty()) {
        ini.push_str(&format!("token = {}\n", tok.trim()));
    }

    // Reintentar cargar clave del llavero si estaba bloqueado al arranque antes de persistir
    let _ = secrets.try_reload_from_keyring();

    // Escribimos en un archivo temporal con permisos 0600 en el mismo directorio, lo ciframos
    // antes del rename atómico para que `~/.config/gnusync/rclone.conf` nunca quede plano.
    let conf_path = paths.rclone_conf_path();
    let tmp_path = paths.config_dir.join(format!(".rclone.{}.tmp", uuid::Uuid::new_v4()));
    atomic_write(&tmp_path, ini.as_bytes(), Some(0o600))?;

    if let Some(pass) = secrets.config_passphrase() {
        let bin = resolve_rclone_binary()?;
        let mut cmd = Command::new(bin);
        cmd.args([
            "config",
            "encryption",
            "set",
            "--password-command",
            "printenv GNUSYNC_NEW_PASS",
        ]);
        cmd.env("RCLONE_CONFIG", &tmp_path);
        cmd.env("GNUSYNC_NEW_PASS", &pass);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        let out = cmd.output().await?;
        if !out.status.success() {
            let _ = secure_delete_file(&tmp_path);
            let msg = sanitize_secrets(&String::from_utf8_lossy(&out.stderr), &[pass.as_str()]);
            return Err(RcloneError::CommandFailed {
                code: out.status.code(),
                message: format!("Error al cifrar configuración temporal: {msg}"),
            });
        }
    }

    let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp_path, &conf_path)?;
    Ok(())
}

/// Extrae la URL de autorización OAuth desde una línea emitida por `rclone config reconnect`.
pub fn extract_rclone_auth_url(line: &str) -> Option<String> {
    for tok in line.split_whitespace() {
        let cleaned = tok.trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ',' | ';'));
        if cleaned.starts_with("http://127.0.0.1:")
            || cleaned.starts_with("https://accounts.google.com/")
        {
            return Some(cleaned.to_string());
        }
    }
    None
}

/// Lanza el flujo interactivo OAuth en el navegador del sistema con soporte de cancelación
/// instantánea (`cancel_rx`) y callback `on_auth_url` para ofrecer enlace copiable en la UI.
/// - Con credenciales propias (Desktop app): usa flujo nativo RFC 8252 + PKCE sobre un puerto
///   efímero libre (`127.0.0.1:0`), evitando por completo colisiones en el puerto 53682.
/// - Sin credenciales propias (1 clic estilo Insync): usa el cliente OAuth verificado de `rclone`.
pub async fn run_browser_oauth_flow<F>(
    paths: &AppPaths,
    secrets: &SecretManager,
    client_id: Option<&str>,
    client_secret: Option<&str>,
    cancel_rx: watch::Receiver<bool>,
    on_auth_url: F,
) -> Result<(), RcloneError>
where
    F: FnMut(String) + Send,
{
    if *cancel_rx.borrow() {
        return Err(RcloneError::Cancelled);
    }

    if let (Some(cid), Some(csec)) = (
        client_id.map(str::trim).filter(|s| !s.is_empty()),
        client_secret.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        return run_native_loopback_oauth(paths, secrets, cid, csec, cancel_rx, on_auth_url).await;
    }

    run_rclone_verified_browser_oauth(paths, secrets, cancel_rx, on_auth_url).await
}

async fn run_rclone_verified_browser_oauth<F>(
    paths: &AppPaths,
    secrets: &SecretManager,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_auth_url: F,
) -> Result<(), RcloneError>
where
    F: FnMut(String) + Send,
{
    if *cancel_rx.borrow() {
        return Err(RcloneError::Cancelled);
    }

    // Operamos sobre un archivo temporal para NO destruir la sesión existente si el usuario cancela.
    if TcpListener::bind("127.0.0.1:53682").await.is_err() {
        return Err(RcloneError::CommandFailed {
            code: None,
            message: "Otro programa está usando temporalmente el inicio de sesión local (puerto 53682). Cerrá cualquier otro proceso de sincronización y volvé a intentar.".into(),
        });
    }

    let _ = secrets.try_reload_from_keyring();
    let tmp_conf = paths
        .config_dir
        .join(format!(".rclone.oauth.{}.tmp", uuid::Uuid::new_v4()));
    atomic_write(&tmp_conf, b"[gdrive]\ntype = drive\nscope = drive\n", Some(0o600))?;

    let bin = resolve_rclone_binary()?;
    let pass_opt = secrets.config_passphrase();
    if let Some(ref pass) = pass_opt {
        let mut enc_cmd = Command::new(&bin);
        enc_cmd
            .args([
                "config",
                "encryption",
                "set",
                "--password-command",
                "printenv GNUSYNC_NEW_PASS",
            ])
            .env("RCLONE_CONFIG", &tmp_conf)
            .env("GNUSYNC_NEW_PASS", pass)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let enc_out = enc_cmd.output().await?;
        if !enc_out.status.success() {
            let _ = secure_delete_file(&tmp_conf);
            let msg = sanitize_secrets(&String::from_utf8_lossy(&enc_out.stderr), &[pass.as_str()]);
            return Err(RcloneError::CommandFailed {
                code: enc_out.status.code(),
                message: format!("Error preparando configuración cifrada: {msg}"),
            });
        }
    }

    let mut cmd = Command::new(&bin);
    cmd.args(["config", "reconnect", &format!("{REMOTE_NAME}:")]);
    cmd.kill_on_drop(true);
    clean_appimage_env_tokio(&mut cmd);
    cmd.env("RCLONE_CONFIG", &tmp_conf);
    cmd.env("RCLONE_ASK_PASSWORD", "false");
    if let Some(ref pass) = pass_opt {
        cmd.env("RCLONE_CONFIG_PASS", pass);
    }
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    #[cfg(target_os = "linux")]
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn()?;
    // "Use web browser? (y/n)" -> y, "Configure as Shared Drive? (y/n)" -> n
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"y\nn\n").await;
        let _ = stdin.shutdown().await;
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<(bool, String)>();

    if let Some(out) = stdout_pipe {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = tx.send((false, line));
            }
        });
    }
    if let Some(err) = stderr_pipe {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(err).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let _ = tx.send((true, line));
            }
        });
    }
    drop(line_tx);

    let mut emitted_url = false;
    let mut stderr_lines: Vec<String> = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(180);

    let exit_status = loop {
        tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    let _ = secure_delete_file(&tmp_conf);
                    return Err(RcloneError::Cancelled);
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = secure_delete_file(&tmp_conf);
                return Err(RcloneError::CommandFailed {
                    code: None,
                    message: "Tiempo agotado esperando la autorización en el navegador (3 minutos). Intentá nuevamente.".into(),
                });
            }
            maybe_line = line_rx.recv() => {
                match maybe_line {
                    Some((is_err, line)) => {
                        if !emitted_url {
                            if let Some(url) = extract_rclone_auth_url(&line) {
                                emitted_url = true;
                                on_auth_url(url);
                            }
                        }
                        if is_err && stderr_lines.len() < 24 {
                            stderr_lines.push(line);
                        }
                    }
                    None => {
                        break child.wait().await?;
                    }
                }
            }
        }
    };

    if !exit_status.success() {
        let _ = secure_delete_file(&tmp_conf);
        let to_redact: Vec<&str> = pass_opt.as_deref().into_iter().collect();
        let raw_err = stderr_lines.join("\n");
        let msg = sanitize_secrets(&raw_err, &to_redact);
        return Err(RcloneError::CommandFailed {
            code: exit_status.code(),
            message: format!("No se completó el inicio de sesión con Google: {}", msg.trim()),
        });
    }

    let lock_path = paths.rclone_lock_path();
    let _flock = tokio::task::spawn_blocking(move || acquire_rclone_conf_flock(&lock_path))
        .await
        .map_err(|e| RcloneError::Parse(format!("Error adquiriendo lock de rclone.conf: {e}")))??;
    let _ = fs::set_permissions(&tmp_conf, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp_conf, paths.rclone_conf_path())?;

    let _ = read_stored_token(paths, secrets).await?;
    info!("Autorización OAuth en navegador completada correctamente");
    Ok(())
}

/// Flujo OAuth2 + PKCE nativo según RFC 8252 (Loopback IP en puerto efímero libre `127.0.0.1:0`).
async fn run_native_loopback_oauth<F>(
    paths: &AppPaths,
    secrets: &SecretManager,
    client_id: &str,
    client_secret: &str,
    mut cancel_rx: watch::Receiver<bool>,
    mut on_auth_url: F,
) -> Result<(), RcloneError>
where
    F: FnMut(String) + Send,
{
    if *cancel_rx.borrow() {
        return Err(RcloneError::Cancelled);
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");

    let mut state_bytes = [0u8; 24];
    let mut verifier_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut state_bytes);
    rand::thread_rng().fill_bytes(&mut verifier_bytes);

    let expected_state = URL_SAFE_NO_PAD.encode(state_bytes);
    let code_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
    let challenge_hash = Sha256::digest(code_verifier.as_bytes());
    let code_challenge = URL_SAFE_NO_PAD.encode(challenge_hash);

    let auth_url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&state={}&code_challenge={}&code_challenge_method=S256",
        url_encode(client_id),
        url_encode(&redirect_uri),
        url_encode("https://www.googleapis.com/auth/drive"),
        url_encode(&expected_state),
        url_encode(&code_challenge),
    );

    on_auth_url(auth_url.clone());

    // Abrir navegador del sistema limpiando variables AppImage (evita conflictos de librerías)
    let mut open_cmd = Command::new("xdg-open");
    open_cmd
        .arg(&auth_url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    clean_appimage_env_tokio(&mut open_cmd);
    let _ = open_cmd.spawn();

    info!("Esperando callback OAuth de Google en {redirect_uri} (máx. 180s)");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(180);
    let auth_code = loop {
        let (mut stream, _) = tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Err(RcloneError::Cancelled);
                }
                continue;
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Err(RcloneError::CommandFailed {
                    code: None,
                    message: "Tiempo agotado esperando la autorización en el navegador (3 minutos). Intentá nuevamente.".into(),
                });
            }
            accepted = listener.accept() => accepted?,
        };

        let mut buf = vec![0u8; 8192];
        let n = stream.read(&mut buf).await?;
        // Ignorar pre-conexiones TCP especulativas vacías (habituales en Chromium/Chrome)
        if n == 0 {
            continue;
        }
        let req_text = String::from_utf8_lossy(&buf[..n]);
        let first_line = req_text.lines().next().unwrap_or("");
        let req_target = first_line.split_whitespace().nth(1).unwrap_or("/");

        let req_path = req_target.split('?').next().unwrap_or("/");
        if req_path != "/" {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }

        match parse_oauth_callback_query(req_target, &expected_state) {
            Ok(code) => {
                let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>GNUSync</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#f5f5f7;color:#1d1d1f}@media(prefers-color-scheme:dark){body{background:#1c1c1e;color:#f5f5f7}.card{background:#2c2c2e!important;box-shadow:0 12px 36px rgba(0,0,0,.45)!important}p{color:#aeaeb2!important}}.card{background:#fff;padding:32px 36px;border-radius:18px;box-shadow:0 10px 30px rgba(0,0,0,.08);text-align:center;max-width:420px}h1{font-size:20px;margin:0 0 8px}p{font-size:14px;color:#555;margin:0}</style></head><body><div class=\"card\"><h1>Google Drive conectado</h1><p>Ya podés cerrar esta pestaña y volver a GNUSync. / You can close this tab and return to GNUSync.</p></div></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
                break code;
            }
            Err(err_msg) => {
                let safe_err = escape_html(&err_msg);
                let html = format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>GNUSync</title></head><body style=\"font-family:sans-serif;padding:40px;text-align:center\"><h2>No se pudo completar el inicio de sesión</h2><p>{safe_err}</p></body></html>");
                let resp = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
                return Err(RcloneError::CommandFailed {
                    code: None,
                    message: err_msg,
                });
            }
        }
    };

    // Intercambiar código por access_token + refresh_token en Google OAuth2
    let resp = shared_http_client()
        .post("https://oauth2.googleapis.com/token")
        .timeout(std::time::Duration::from_secs(30))
        .form(&[
            ("code", auth_code.as_str()),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", code_verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| RcloneError::CommandFailed {
            code: None,
            message: format!("Error de red al obtener token OAuth de Google: {e}"),
        })?;

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let clean = sanitize_secrets(&body_text, &[client_secret]);
        return Err(RcloneError::CommandFailed {
            code: Some(status.as_u16() as i32),
            message: format!("Google rechazó el intercambio de token OAuth ({status}): {clean}"),
        });
    }

    let val: serde_json::Value =
        serde_json::from_str(&body_text).map_err(|e| RcloneError::Parse(e.to_string()))?;
    let access_token = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| RcloneError::Parse("Respuesta de Google sin access_token".into()))?
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let token_type = val
        .get("token_type")
        .and_then(|v| v.as_str())
        .unwrap_or("Bearer")
        .to_string();
    let expires_in = val
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(3599);
    let expiry = (Utc::now() + ChronoDuration::seconds(expires_in)).to_rfc3339();

    let stored = StoredToken {
        access_token,
        token_type: Some(token_type),
        refresh_token,
        expiry: Some(expiry),
    };
    let token_json =
        serde_json::to_string(&stored).map_err(|e| RcloneError::Parse(e.to_string()))?;

    write_gdrive_remote(
        paths,
        secrets,
        Some(client_id),
        Some(client_secret),
        Some(&token_json),
    )
    .await?;

    info!("Autorización OAuth nativa (puerto {port}) completada y guardada cifrada");
    Ok(())
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_oauth_callback_query(target: &str, expected_state: &str) -> Result<String, String> {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut code = None;
    let mut state = None;
    let mut error = None;

    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let val = url_decode(v);
            match k {
                "code" => code = Some(val),
                "state" => state = Some(val),
                "error" => error = Some(val),
                _ => {}
            }
        }
    }

    if let Some(err) = error {
        return Err(format!("Google devolvió error de autorización: {err}"));
    }
    if state.as_deref() != Some(expected_state) {
        return Err("El parámetro state OAuth no coincide (posible intento antiguo o inválido).".into());
    }
    code.filter(|c| !c.is_empty())
        .ok_or_else(|| "Google no devolvió ningún código de autorización.".into())
}

/// Detecta si `gcloud` CLI está instalado y autenticado para ofrecer creación automática de proyecto + Drive API.
pub async fn detect_gcloud_status() -> GcloudStatus {
    let mut cmd = Command::new("gcloud");
    cmd.args([
        "auth",
        "list",
        "--filter=status:ACTIVE",
        "--format=value(account)",
    ]);
    clean_appimage_env_tokio(&mut cmd);
    let Ok(out) = cmd.output().await else {
        return GcloudStatus {
            installed: false,
            authenticated_account: None,
        };
    };

    if !out.status.success() {
        return GcloudStatus {
            installed: true,
            authenticated_account: None,
        };
    }

    let account = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    GcloudStatus {
        installed: true,
        authenticated_account: account,
    }
}

/// Si el usuario tiene `gcloud` autenticado, crea un proyecto único y habilita `drive.googleapis.com`.
pub async fn setup_gcloud_project_and_drive_api() -> Result<String, String> {
    let suffix: u32 = rand::random::<u32>() % 900_000 + 100_000;
    let project_id = format!("gnusync-drive-{suffix}");

    let mut create_cmd = Command::new("gcloud");
    create_cmd.args(["projects", "create", &project_id, "--name=GNUSync Drive"]);
    clean_appimage_env_tokio(&mut create_cmd);
    let create = create_cmd
        .output()
        .await
        .map_err(|e| format!("Error ejecutando gcloud: {e}"))?;

    if !create.status.success() {
        return Err(format!(
            "No se pudo crear el proyecto en gcloud: {}",
            String::from_utf8_lossy(&create.stderr).trim()
        ));
    }

    let mut enable_cmd = Command::new("gcloud");
    enable_cmd.args([
        "services",
        "enable",
        "drive.googleapis.com",
        "--project",
        &project_id,
    ]);
    clean_appimage_env_tokio(&mut enable_cmd);
    let enable = enable_cmd
        .output()
        .await
        .map_err(|e| format!("Error habilitando Drive API: {e}"))?;

    if !enable.status.success() {
        return Err(format!(
            "Proyecto creado ({project_id}), pero falló habilitar Drive API: {}",
            String::from_utf8_lossy(&enable.stderr).trim()
        ));
    }

    Ok(project_id)
}

/// Resuelve la carpeta XDG de descargas (`~/Descargas` o `~/Downloads`).
pub fn resolve_downloads_dir() -> Option<PathBuf> {
    if let Some(d) = dirs::download_dir() {
        if d.is_dir() {
            return Some(d);
        }
    }
    if let Some(h) = dirs::home_dir() {
        for name in ["Descargas", "Downloads"] {
            let p = h.join(name);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    None
}

/// Vigila temporalmente `~/Descargas` buscando archivos `client_secret_*.json` mientras
/// el asistente OAuth está abierto. Llama a `on_detected` apenas aparece uno válido.
pub struct DownloadsOAuthWatcher {
    stop_flag: Arc<AtomicBool>,
}

impl DownloadsOAuthWatcher {
    pub fn start<F>(on_detected: F) -> Option<Self>
    where
        F: Fn(OAuthClientCredentials) + Send + Sync + 'static,
    {
        let downloads_dir = resolve_downloads_dir()?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();

        std::thread::spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel::<notify::Result<Event>>();
            let Ok(mut watcher) = RecommendedWatcher::new(tx, NotifyConfig::default()) else {
                return;
            };
            if watcher
                .watch(&downloads_dir, RecursiveMode::NonRecursive)
                .is_err()
            {
                return;
            }
            info!(
                "Vigilando {} para detectar client_secret_*.json automáticamente",
                downloads_dir.display()
            );

            while !stop_clone.load(Ordering::Relaxed) {
                match rx.recv_timeout(std::time::Duration::from_millis(400)) {
                    Ok(Ok(event)) => {
                        for path in event.paths {
                            if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                                if fname.starts_with("client_secret") && fname.ends_with(".json") {
                                    // Pequeña espera para que el navegador termine de escribir el JSON
                                    std::thread::sleep(std::time::Duration::from_millis(250));
                                    if let Ok(content) = fs::read_to_string(&path) {
                                        if let Ok(creds) = parse_google_client_secret_json(
                                            &content,
                                            Some(path.to_string_lossy().to_string()),
                                        ) {
                                            on_detected(creds);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(Err(e)) => warn!("Error en watcher de Descargas: {e}"),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Some(Self { stop_flag })
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

impl Drop for DownloadsOAuthWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_desktop_client_secret_json_and_rejects_web() {
        let valid = r#"{
            "installed": {
                "client_id": "1234567890-abcdef123456.apps.googleusercontent.com",
                "project_id": "gnusync-test",
                "client_secret": "GOCSPX-mysecretvalue12345"
            }
        }"#;
        let creds = parse_google_client_secret_json(valid, None).unwrap();
        assert_eq!(creds.project_id.as_deref(), Some("gnusync-test"));
        assert!(creds.client_id.ends_with(".apps.googleusercontent.com"));

        let web = r#"{"web":{"client_id":"123.apps.googleusercontent.com","client_secret":"abc12345678"}}"#;
        let err = parse_google_client_secret_json(web, None).unwrap_err();
        assert!(err.contains("Aplicación de escritorio"));
    }

    #[test]
    fn detects_existing_rclone_drive_remotes() {
        let ini = r#"
[mi_drive]
type = drive
client_id = 1234567890-abcdef.apps.googleusercontent.com
client_secret = GOCSPX-secret123456
token = {"access_token":"x"}

[otro_s3]
type = s3
"#;
        let remotes = parse_rclone_ini_drive_remotes(ini);
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0].name, "mi_drive");
        assert!(remotes[0].has_custom_oauth);
        assert!(remotes[0].has_token);
    }

    #[tokio::test]
    async fn encrypts_and_reads_rclone_conf_with_passphrase() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let secrets = SecretManager::with_in_memory_passphrase(Some(
            "test-256bit-passphrase-gnusync-001".to_string(),
        ));

        let fake_token = r#"{"access_token":"ya29.fake","token_type":"Bearer","refresh_token":"1//fake","expiry":"2099-01-01T00:00:00Z"}"#;
        write_gdrive_remote(
            &paths,
            &secrets,
            Some("1234567890-abc.apps.googleusercontent.com"),
            Some("GOCSPX-secret99999"),
            Some(fake_token),
        )
        .await
        .unwrap();

        // El archivo en disco NO debe contener secretos en texto plano
        let raw_disk = fs::read_to_string(paths.rclone_conf_path()).unwrap();
        assert!(raw_disk.contains("RCLONE_ENCRYPT_V0"));
        assert!(!raw_disk.contains("GOCSPX-secret99999"));
        assert!(!raw_disk.contains("ya29.fake"));

        // Y debemos poder leer el token usando RCLONE_CONFIG_PASS por entorno
        let tok = read_stored_token(&paths, &secrets).await.unwrap();
        assert_eq!(tok.access_token, "ya29.fake");
    }

    #[test]
    fn parses_native_oauth_callback_and_validates_state() {
        let code = parse_oauth_callback_query(
            "/?state=abc123&code=4%2F0AfJohX-test%2Bcode&scope=https://www.googleapis.com/auth/drive",
            "abc123",
        )
        .unwrap();
        assert_eq!(code, "4/0AfJohX-test+code");

        assert!(parse_oauth_callback_query("/?state=wrong&code=123", "abc123").is_err());
        assert!(parse_oauth_callback_query("/?error=access_denied&state=abc123", "abc123").is_err());
        assert_eq!(url_encode("http://127.0.0.1:41234"), "http%3A%2F%2F127.0.0.1%3A41234");
    }

    #[test]
    fn extracts_auth_url_from_rclone_output() {
        let line = "2026/12/28 NOTICE: If your browser doesn't open automatically go to the following link: http://127.0.0.1:53682/auth?state=xyz123";
        assert_eq!(
            extract_rclone_auth_url(line).as_deref(),
            Some("http://127.0.0.1:53682/auth?state=xyz123")
        );
        assert!(extract_rclone_auth_url("Waiting for code...").is_none());
    }

    #[tokio::test]
    async fn browser_oauth_cancels_immediately_when_signaled() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths {
            config_dir: tmp.path().join("cfg"),
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
        };
        paths.ensure_dirs().unwrap();
        let secrets = SecretManager::with_in_memory_passphrase(None);

        let (_tx, rx) = watch::channel(true);
        let res = run_browser_oauth_flow(&paths, &secrets, None, None, rx, |_| {}).await;
        assert!(matches!(res, Err(RcloneError::Cancelled)));
    }
}
