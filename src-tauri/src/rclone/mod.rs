pub mod auth;
pub mod parser;
pub mod remote;

use crate::config::AppPaths;
use crate::system::secrets::{sanitize_secrets, SecretManager};
use std::path::PathBuf;
use std::process::Stdio;
use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum RcloneError {
    #[error("No se encontró el binario embebido de rclone")]
    BinaryNotFound,
    #[error("Error al ejecutar rclone: {0}")]
    Io(#[from] std::io::Error),
    #[error("rclone falló (código {code:?}): {message}")]
    CommandFailed { code: Option<i32>, message: String },
    #[error("Error al parsear respuesta de rclone: {0}")]
    Parse(String),
    #[error("Token de Google Drive expirado o revocado (invalid_grant)")]
    AuthExpired,
    #[error("Se superó el umbral de seguridad --max-delete")]
    MaxDeleteExceeded,
    #[error("Sincronización pausada o cancelada por el usuario")]
    Cancelled,
}

/// Resuelve la ruta del sidecar `rclone` embebido:
/// 1. Override de entorno `GNUSYNC_RCLONE_BIN` (útil en tests/CI)
/// 2. Junto al ejecutable actual (dentro de AppImage `/tmp/.mount_.../usr/bin/rclone` o bundle Tauri)
/// 3. Ruta de desarrollo `src-tauri/binaries/rclone-x86_64-unknown-linux-gnu`
pub fn resolve_rclone_binary() -> Result<PathBuf, RcloneError> {
    if let Ok(custom) = std::env::var("GNUSYNC_RCLONE_BIN") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Ok(p);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["rclone", "rclone-x86_64-unknown-linux-gnu"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    // Ruta de desarrollo relativa a CARGO_MANIFEST_DIR (solo debug/test para no embeber rutas locales en release)
    #[cfg(any(debug_assertions, test))]
    {
        let manifest_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join("rclone-x86_64-unknown-linux-gnu");
        if manifest_candidate.is_file() {
            return Ok(manifest_candidate);
        }
    }

    let dev_candidates = [
        PathBuf::from("src-tauri/binaries/rclone-x86_64-unknown-linux-gnu"),
        PathBuf::from("binaries/rclone-x86_64-unknown-linux-gnu"),
    ];

    for c in dev_candidates {
        if c.is_file() {
            return Ok(c);
        }
    }

    Err(RcloneError::BinaryNotFound)
}

/// Construye un `tokio::process::Command` para el sidecar `rclone` con:
/// - `RCLONE_CONFIG` apuntando al archivo aislado de GNUSync
/// - `RCLONE_CONFIG_PASS` pasado exclusivamente por variable de entorno (nunca en argv)
/// - `prctl(PR_SET_PDEATHSIG, SIGTERM)` en Linux para garantizar que ningún proceso `rclone`
///   quede huérfano si GNUSync termina abruptamente.
pub fn build_rclone_command(
    paths: &AppPaths,
    secrets: &SecretManager,
    args: &[String],
) -> Result<Command, RcloneError> {
    let bin = resolve_rclone_binary()?;
    let mut cmd = Command::new(bin);
    cmd.args(args);
    cmd.kill_on_drop(true);
    cmd.env("RCLONE_CONFIG", paths.rclone_conf_path());
    cmd.env("RCLONE_ASK_PASSWORD", "false");
    // Acotar retención de heap del runtime Go en rclone sin afectar el throughput
    if std::env::var_os("GOGC").is_none() {
        cmd.env("GOGC", "50");
    }
    if std::env::var_os("GOMEMLIMIT").is_none() {
        cmd.env("GOMEMLIMIT", "256MiB");
    }
    if let Some(pass) = secrets.config_passphrase() {
        cmd.env("RCLONE_CONFIG_PASS", pass);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    #[cfg(target_os = "linux")]
    unsafe {
        cmd.pre_exec(|| {
            // Si el proceso padre (gnusync) muere, el kernel envía SIGTERM al hijo rclone.
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    Ok(cmd)
}

/// Ejecuta un subcomando corto de rclone y retorna stdout sanitizado.
/// Si falla por descifrado de configuración (p. ej. GNOME Keyring bloqueado al arranque),
/// reintenta una vez tras `try_reload_from_keyring()`.
pub async fn run_rclone_capture(
    paths: &AppPaths,
    secrets: &SecretManager,
    args: &[String],
) -> Result<String, RcloneError> {
    let mut retried_keyring = false;
    loop {
        let mut cmd = build_rclone_command(paths, secrets, args)?;
        let output = cmd.output().await?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        if output.status.success() {
            return Ok(stdout);
        }

        let pass_opt = secrets.config_passphrase();
        let redact_list: Vec<&str> = pass_opt.as_deref().into_iter().collect();
        let clean_err = parser::strip_ansi_codes(&sanitize_secrets(
            if stderr.trim().is_empty() {
                &stdout
            } else {
                &stderr
            },
            &redact_list,
        ));

        let lower = clean_err.to_lowercase();
        if !retried_keyring
            && (lower.contains("unable to decrypt")
                || lower.contains("rclone_encrypt")
                || lower.contains("bad password"))
            && secrets.try_reload_from_keyring()
        {
            retried_keyring = true;
            continue;
        }

        if parser::is_auth_expired_text(&clean_err) {
            return Err(RcloneError::AuthExpired);
        }
        if parser::is_max_delete_text(&clean_err) {
            return Err(RcloneError::MaxDeleteExceeded);
        }

        return Err(RcloneError::CommandFailed {
            code: output.status.code(),
            message: clean_err.trim().to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn embedded_rclone_binary_resolves_and_runs_version() {
        let bin = resolve_rclone_binary().expect("rclone embebido debe existir");
        assert!(bin.is_file());
        let out = Command::new(bin).arg("version").output().await.unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("rclone v"));
    }
}
