use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::sync::RwLock;
use tracing::{info, warn};

const SERVICE_NAME: &str = "org.gnusync.app";
const RCLONE_PASS_ACCOUNT: &str = "rclone-config-pass";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretBackendInfo {
    pub keyring_available: bool,
    pub encrypted_config_enabled: bool,
    pub warning: Option<String>,
}

struct SecretState {
    passphrase: Option<String>,
    keyring_available: bool,
    warning: Option<String>,
    allow_keyring_reload: bool,
}

/// Gestiona la contraseña maestra de 256 bits para el cifrado nativo de `rclone.conf`
/// almacenada en el llavero de sesión Linux vía Secret Service (GNOME Keyring / KWallet).
pub struct SecretManager {
    state: RwLock<SecretState>,
}

impl SecretManager {
    /// Inicializa o recupera la clave de 256 bits desde GNOME Keyring (Secret Service).
    /// Si el entorno no tiene un llavero activo (p.ej. sesión headless/CI o llavero bloqueado
    /// en autostart), permite reintentar luego mediante `try_reload_from_keyring()`.
    pub fn initialize() -> Self {
        if std::env::var("GNUSYNC_DISABLE_KEYRING").ok().as_deref() == Some("1") {
            return Self {
                state: RwLock::new(SecretState {
                    passphrase: None,
                    keyring_available: false,
                    warning: Some("Llavero desactivado por configuración de entorno.".into()),
                    allow_keyring_reload: false,
                }),
            };
        }

        match Self::load_or_create_keyring_passphrase() {
            Ok(pass) => Self {
                state: RwLock::new(SecretState {
                    passphrase: Some(pass),
                    keyring_available: true,
                    warning: None,
                    allow_keyring_reload: true,
                }),
            },
            Err(err) => {
                warn!("Secret Service / GNOME Keyring no disponible: {err}");
                Self {
                    state: RwLock::new(SecretState {
                        passphrase: None,
                        keyring_available: false,
                        warning: Some(format!(
                            "GNOME Keyring / Secret Service no disponible ({err}). rclone.conf se protegerá solo con permisos 0600."
                        )),
                        allow_keyring_reload: true,
                    }),
                }
            }
        }
    }

    /// Constructor determinista para tests unitarios e integración sin tocar el llavero real.
    pub fn with_in_memory_passphrase(passphrase: Option<String>) -> Self {
        let has_pass = passphrase.is_some();
        Self {
            state: RwLock::new(SecretState {
                passphrase,
                keyring_available: has_pass,
                warning: None,
                allow_keyring_reload: false,
            }),
        }
    }

    /// Reintenta cargar la clave desde GNOME Keyring si al arrancar (p. ej. autostart)
    /// el llavero todavía estaba bloqueado. Devuelve `true` si ahora hay clave disponible.
    pub fn try_reload_from_keyring(&self) -> bool {
        let should_try = self
            .state
            .read()
            .map(|s| s.allow_keyring_reload && s.passphrase.is_none())
            .unwrap_or(false);
        if !should_try {
            return self.config_passphrase().is_some();
        }
        match Self::load_or_create_keyring_passphrase() {
            Ok(pass) => {
                if let Ok(mut s) = self.state.write() {
                    s.passphrase = Some(pass);
                    s.keyring_available = true;
                    s.warning = None;
                }
                info!("Clave maestra recuperada tras desbloquear GNOME Keyring");
                true
            }
            Err(err) => {
                warn!("Reintento de GNOME Keyring sigue sin estar disponible: {err}");
                false
            }
        }
    }

    /// Elimina la entrada de GNUSync del llavero del sistema (al desinstalar con borrado de datos).
    pub fn delete_keyring_passphrase(&self) {
        let allow = self
            .state
            .read()
            .map(|s| s.allow_keyring_reload)
            .unwrap_or(false);
        if allow {
            if let Ok(entry) = keyring::Entry::new(SERVICE_NAME, RCLONE_PASS_ACCOUNT) {
                let _ = entry.delete_credential();
            }
        }
        if let Ok(mut s) = self.state.write() {
            s.passphrase = None;
        }
    }

    fn load_or_create_keyring_passphrase() -> Result<String, String> {
        let entry = keyring::Entry::new(SERVICE_NAME, RCLONE_PASS_ACCOUNT)
            .map_err(|e| e.to_string())?;

        match entry.get_password() {
            Ok(existing) if !existing.trim().is_empty() => Ok(existing),
            Ok(_) | Err(keyring::Error::NoEntry) => {
                let generated = generate_random_passphrase();
                entry.set_password(&generated).map_err(|e| e.to_string())?;
                // Verificar lectura inmediata para asegurar persistencia real en el llavero
                let verified = entry.get_password().map_err(|e| e.to_string())?;
                Ok(verified)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn config_passphrase(&self) -> Option<String> {
        self.state.read().ok().and_then(|s| s.passphrase.clone())
    }

    pub fn info(&self) -> SecretBackendInfo {
        self.state
            .read()
            .map(|s| SecretBackendInfo {
                keyring_available: s.keyring_available,
                encrypted_config_enabled: s.passphrase.is_some(),
                warning: s.warning.clone(),
            })
            .unwrap_or(SecretBackendInfo {
                keyring_available: false,
                encrypted_config_enabled: false,
                warning: None,
            })
    }
}

pub fn generate_random_passphrase() -> String {
    let mut bytes = [0u8; 32]; // 256 bits
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Sanitiza cualquier rastro de secretos en mensajes de error o logs antes de persistir o emitir a UI.
pub fn sanitize_secrets(input: &str, secrets: &[&str]) -> String {
    let mut out = input.to_string();
    for secret in secrets {
        let s = secret.trim();
        if s.len() >= 6 {
            out = out.replace(s, "[REDACTED]");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_passphrase_is_256_bits_and_unique() {
        let a = generate_random_passphrase();
        let b = generate_random_passphrase();
        assert_ne!(a, b);
        assert!(a.len() >= 43); // 32 bytes base64url = 43 chars
    }

    #[test]
    fn sanitize_redacts_secrets() {
        let msg = "Failed auth with secret=GOCSPX-supersecret123 and token=ya29.abcdef999";
        let clean = sanitize_secrets(msg, &["GOCSPX-supersecret123", "ya29.abcdef999", ""]);
        assert!(!clean.contains("GOCSPX-supersecret123"));
        assert!(!clean.contains("ya29.abcdef999"));
        assert!(clean.contains("[REDACTED]"));
    }
}
