use crate::rclone::parser::strip_ansi_codes;
use crate::rclone::RcloneError;
use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    AuthExpired,
    RateLimited,
    DriveQuotaExceeded,
    LocalDiskFull,
    NetworkOffline,
    PermissionDenied,
    BisyncNeedsResync,
    BisyncLockStale,
    ConfigDecryptFailed,
    SafetyBlock,
    InotifyLimitReached,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    RetrySync,
    ForceResync,
    ReconnectOAuth,
    UpgradeCustomOAuth,
    OpenDriveWeb,
    OpenLocalFolder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredError {
    pub code: ErrorCode,
    pub title: String,
    pub message: String,
    pub technical_detail: Option<String>,
    pub actions: Vec<RecoveryAction>,
    pub retryable: bool,
    pub occurred_at: String,
}

fn truncate_detail(raw: &str, max_chars: usize) -> Option<String> {
    let clean = strip_ansi_codes(raw).trim().to_string();
    if clean.is_empty() {
        return None;
    }
    if clean.chars().count() <= max_chars {
        Some(clean)
    } else {
        let mut s: String = clean.chars().take(max_chars).collect();
        s.push('…');
        Some(s)
    }
}

/// Fuente única de verdad para traducir errores de `rclone` / Google Drive a mensajes
/// claros en español, detalle técnico sanitizado y acciones directas de recuperación.
pub fn classify_rclone_error(err: &RcloneError, using_custom_oauth: bool) -> StructuredError {
    let now = Utc::now().to_rfc3339();
    let raw = strip_ansi_codes(&err.to_string());
    let lower = raw.to_lowercase();
    let detail = truncate_detail(&raw, 600);

    if matches!(err, RcloneError::AuthExpired)
        || lower.contains("invalid_grant")
        || lower.contains("token has been expired or revoked")
        || lower.contains("oauth2: cannot fetch token")
    {
        return StructuredError {
            code: ErrorCode::AuthExpired,
            title: "Sesión de Google Drive expirada".into(),
            message: "Google revocó o venció el token de acceso. Reconectá tu cuenta para reanudar la sincronización.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::ReconnectOAuth],
            retryable: false,
            occurred_at: now,
        };
    }

    if lower.contains("unable to decrypt")
        || lower.contains("rclone_encrypt")
        || lower.contains("bad password")
        || lower.contains("failed to read configuration")
    {
        return StructuredError {
            code: ErrorCode::ConfigDecryptFailed,
            title: "No se pudo descifrar la configuración".into(),
            message: "GNOME Keyring puede estar bloqueado o la clave de cifrado de rclone.conf no coincide. Desbloqueá tu llavero de sesión o reconectá tu cuenta.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::RetrySync, RecoveryAction::ReconnectOAuth],
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("storagequotaexceeded")
        || lower.contains("storage quota has been exceeded")
        || lower.contains("insufficient storage")
    {
        return StructuredError {
            code: ErrorCode::DriveQuotaExceeded,
            title: "Espacio lleno en Google Drive".into(),
            message: "Tu cuenta de Google Drive alcanzó su límite de almacenamiento. Liberá espacio o vaciá la Papelera de Drive y reintentá.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::OpenDriveWeb, RecoveryAction::RetrySync],
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("ratelimitexceeded")
        || lower.contains("userratelimitexceeded")
        || lower.contains("error 429")
        || lower.contains("429 too many requests")
        || lower.contains("quota exceeded for quota metric")
    {
        let mut actions = vec![RecoveryAction::RetrySync];
        if !using_custom_oauth {
            actions.push(RecoveryAction::UpgradeCustomOAuth);
        }
        let message = if using_custom_oauth {
            "Google Drive limitó temporalmente la tasa de peticiones (429). Podés reintentar en unos segundos o bajar las transferencias paralelas en Ajustes.".into()
        } else {
            "La clave OAuth compartida alcanzó el límite temporal de Google Drive (429). Configurá tu API Propia para eliminar estos límites.".into()
        };
        return StructuredError {
            code: ErrorCode::RateLimited,
            title: "Límite temporal de Google Drive (429)".into(),
            message,
            technical_detail: detail,
            actions,
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("no space left on device") || lower.contains("enospc") {
        return StructuredError {
            code: ErrorCode::LocalDiskFull,
            title: "Sin espacio en el disco local".into(),
            message: "No queda espacio suficiente en la partición local para completar la sincronización.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::OpenLocalFolder, RecoveryAction::RetrySync],
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("no such host")
        || lower.contains("network is unreachable")
        || lower.contains("connection refused")
        || lower.contains("dial tcp")
        || lower.contains("i/o timeout")
        || lower.contains("tls handshake timeout")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("connection reset by peer")
    {
        return StructuredError {
            code: ErrorCode::NetworkOffline,
            title: "Sin conexión con Google Drive".into(),
            message: "No se pudo conectar con los servidores de Google. GNUSync reintentará automáticamente cuando vuelva la red.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::RetrySync],
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("must run --resync")
        || lower.contains("resync to recover")
        || lower.contains("cannot find prior path1 or path2 listings")
        || lower.contains("all files were changed")
    {
        let message = if lower.contains("all files were changed") {
            "Todos los archivos cambiaron desde la última sincronización. Ejecutá una resincronización segura (--resync) para reconciliar ambos lados sin borrar tus archivos.".into()
        } else {
            "El estado interno de sincronización bidireccional necesita reconstruirse con una pasada segura (--resync).".into()
        };
        return StructuredError {
            code: ErrorCode::BisyncNeedsResync,
            title: "Se requiere resincronización (resync)".into(),
            message,
            technical_detail: detail,
            actions: vec![RecoveryAction::ForceResync],
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("prior lock file found") || lower.contains("lock file") {
        return StructuredError {
            code: ErrorCode::BisyncLockStale,
            title: "Bloqueo previo de sincronización".into(),
            message: "Quedó un archivo de bloqueo de una ejecución interrumpida. Reintentá o ejecutá una resincronización.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::RetrySync, RecoveryAction::ForceResync],
            retryable: true,
            occurred_at: now,
        };
    }

    if lower.contains("permission denied")
        || lower.contains("eacces")
        || lower.contains("operation not permitted")
    {
        return StructuredError {
            code: ErrorCode::PermissionDenied,
            title: "Permiso denegado en archivo o carpeta".into(),
            message: "GNUSync no tiene permisos de lectura/escritura sobre uno o más archivos de esta carpeta. Revisá los permisos o agregalos a Exclusiones.".into(),
            technical_detail: detail,
            actions: vec![RecoveryAction::OpenLocalFolder, RecoveryAction::RetrySync],
            retryable: true,
            occurred_at: now,
        };
    }

    StructuredError {
        code: ErrorCode::Unknown,
        title: "Error durante la sincronización".into(),
        message: "Ocurrió un error al sincronizar esta carpeta. Abrí el detalle técnico o reintentá.".into(),
        technical_detail: detail,
        actions: vec![RecoveryAction::RetrySync],
        retryable: true,
        occurred_at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_rclone_and_drive_errors() {
        let e_auth = classify_rclone_error(&RcloneError::AuthExpired, true);
        assert_eq!(e_auth.code, ErrorCode::AuthExpired);
        assert!(e_auth.actions.contains(&RecoveryAction::ReconnectOAuth));

        let e_rate = classify_rclone_error(
            &RcloneError::CommandFailed {
                code: Some(1),
                message: "googleapi: Error 403: User Rate Limit Exceeded, userRateLimitExceeded".into(),
            },
            false,
        );
        assert_eq!(e_rate.code, ErrorCode::RateLimited);
        assert!(e_rate.actions.contains(&RecoveryAction::UpgradeCustomOAuth));

        let e_resync = classify_rclone_error(
            &RcloneError::CommandFailed {
                code: Some(7),
                message: "\x1b[31mBisync aborted. Must run --resync to recover.\x1b[0m".into(),
            },
            true,
        );
        assert_eq!(e_resync.code, ErrorCode::BisyncNeedsResync);
        assert_eq!(e_resync.actions, vec![RecoveryAction::ForceResync]);
        assert!(!e_resync.technical_detail.unwrap().contains('\x1b'));

        let e_net = classify_rclone_error(
            &RcloneError::CommandFailed {
                code: Some(1),
                message: "Post \"https://www.googleapis.com\": dial tcp: lookup www.googleapis.com: temporary failure in name resolution".into(),
            },
            true,
        );
        assert_eq!(e_net.code, ErrorCode::NetworkOffline);

        let e_quota = classify_rclone_error(
            &RcloneError::CommandFailed {
                code: Some(1),
                message: "googleapi: Error 403: The user's Drive storage quota has been exceeded., storageQuotaExceeded".into(),
            },
            true,
        );
        assert_eq!(e_quota.code, ErrorCode::DriveQuotaExceeded);
        assert!(e_quota.actions.contains(&RecoveryAction::OpenDriveWeb));
    }
}
