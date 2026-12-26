use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferItem {
    pub name: String,
    pub size: i64,
    pub bytes: i64,
    pub percentage: f64,
    pub speed: f64,
    pub eta: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStats {
    pub bytes: i64,
    pub total_bytes: i64,
    pub speed: f64,
    pub eta: Option<f64>,
    pub transfers: u64,
    pub total_transfers: u64,
    pub deletes: u64,
    pub renames: u64,
    pub errors: u64,
    pub transferring: Vec<TransferItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileOpKind {
    Uploaded,
    Downloaded,
    Copied,
    Deleted,
    Renamed,
    Conflict,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DryRunSide {
    Local,
    Remote,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DryRunChange {
    pub action: String, // create | update | delete | rename
    pub side: DryRunSide,
    pub path: String,
}

#[derive(Debug, Clone)]
pub enum RcloneLogEvent {
    Stats(SyncStats),
    FileOp {
        kind: FileOpKind,
        object: String,
        size: i64,
        message: String,
    },
    DryRun(DryRunChange),
    ConflictDetected {
        original_path: String,
        conflict_path: String,
    },
    AuthExpired(String),
    MaxDeleteExceeded(String),
    Error(String),
    Info(String),
}

pub fn is_auth_expired_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("invalid_grant")
        || lower.contains("token has been expired or revoked")
        || lower.contains("couldn't fetch token")
        || lower.contains("oauth2: cannot fetch token")
}

pub fn is_all_files_changed_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("all files were changed")
}

pub fn is_max_delete_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("all files were changed") {
        return false;
    }
    lower.contains("too many deletes")
        || lower.contains("max-delete")
        || lower.contains("safety abort")
        || lower.contains("exceeds max delete")
}

/// Elimina secuencias de escape ANSI (p. ej. `\x1b[31m...\x1b[0m` emitidas por `rclone bisync`)
/// para mostrar mensajes limpios en la interfaz y en el historial SQLite.
pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Parsea una línea NDJSON emitida por `rclone --use-json-log --stats 1s`.
pub fn parse_json_log_line(line: &str) -> Option<RcloneLogEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        let clean = strip_ansi_codes(trimmed);
        // Fallback para texto plano ocasional en stderr (p. ej. errores fatales o de descifrado)
        if is_auth_expired_text(&clean) {
            return Some(RcloneLogEvent::AuthExpired(clean));
        }
        if is_max_delete_text(&clean) {
            return Some(RcloneLogEvent::MaxDeleteExceeded(clean));
        }
        let lower = clean.to_lowercase();
        if lower.contains("error")
            || lower.contains("fatal")
            || lower.contains("critical")
            || lower.contains("failed")
            || lower.contains("decrypt")
            || lower.contains("permission denied")
            || lower.contains("no space left")
        {
            return Some(RcloneLogEvent::Error(clean));
        }
        return None;
    };

    let raw_msg = val.get("msg").and_then(|v| v.as_str()).unwrap_or("");
    let clean_msg = strip_ansi_codes(raw_msg);
    let msg = clean_msg.as_str();
    let level = val.get("level").and_then(|v| v.as_str()).unwrap_or("info");
    let object = val.get("object").and_then(|v| v.as_str()).unwrap_or("");
    let object_type = val.get("objectType").and_then(|v| v.as_str()).unwrap_or("");
    let size = val.get("size").and_then(|v| v.as_i64()).unwrap_or(0);

    // 1. Detectar errores críticos de OAuth o --max-delete
    if is_auth_expired_text(msg) {
        return Some(RcloneLogEvent::AuthExpired(msg.to_string()));
    }
    if is_max_delete_text(msg) {
        return Some(RcloneLogEvent::MaxDeleteExceeded(msg.to_string()));
    }

    // 2. Estadísticas de progreso en vivo (--stats 1s)
    if let Some(stats) = val.get("stats") {
        let transferring = stats
            .get("transferring")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|item| TransferItem {
                        name: item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        size: item.get("size").and_then(|v| v.as_i64()).unwrap_or(0),
                        bytes: item.get("bytes").and_then(|v| v.as_i64()).unwrap_or(0),
                        percentage: item
                            .get("percentage")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0),
                        speed: item.get("speed").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        eta: item.get("eta").and_then(|v| v.as_f64()),
                    })
                    .collect()
            })
            .unwrap_or_default();

        return Some(RcloneLogEvent::Stats(SyncStats {
            bytes: stats.get("bytes").and_then(|v| v.as_i64()).unwrap_or(0),
            total_bytes: stats
                .get("totalBytes")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            speed: stats.get("speed").and_then(|v| v.as_f64()).unwrap_or(0.0),
            eta: stats.get("eta").and_then(|v| v.as_f64()),
            transfers: stats.get("transfers").and_then(|v| v.as_u64()).unwrap_or(0),
            total_transfers: stats
                .get("totalTransfers")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            deletes: stats.get("deletes").and_then(|v| v.as_u64()).unwrap_or(0),
            renames: stats.get("renames").and_then(|v| v.as_u64()).unwrap_or(0),
            errors: stats.get("errors").and_then(|v| v.as_u64()).unwrap_or(0),
            transferring,
        }));
    }

    // 3. Eventos --dry-run (Skipped delete / Skipped copy / Skipped move)
    let lower_msg = msg.to_lowercase();
    if lower_msg.contains("skipped delete as --dry-run is set")
        || lower_msg.contains("would delete")
        || lower_msg.contains("not deleting as --dry-run")
    {
        let side = infer_side(msg, object_type);
        return Some(RcloneLogEvent::DryRun(DryRunChange {
            action: "delete".into(),
            side,
            path: if !object.is_empty() {
                object.to_string()
            } else {
                extract_path_from_bisync_msg(msg)
            },
        }));
    }
    if lower_msg.contains("skipped copy as --dry-run is set")
        || lower_msg.contains("skipped update")
    {
        return Some(RcloneLogEvent::DryRun(DryRunChange {
            action: "create".into(),
            side: infer_side(msg, object_type),
            path: object.to_string(),
        }));
    }
    if lower_msg.contains("skipped move as --dry-run is set")
        || lower_msg.contains("skipped rename as --dry-run is set")
    {
        return Some(RcloneLogEvent::DryRun(DryRunChange {
            action: "rename".into(),
            side: infer_side(msg, object_type),
            path: object.to_string(),
        }));
    }

    // 4. Detección de conflictos en bisync
    if lower_msg.contains("conflict") && (lower_msg.contains("renaming") || !object.is_empty()) {
        let orig = if !object.is_empty() {
            object.to_string()
        } else {
            extract_path_from_bisync_msg(msg)
        };
        if !orig.is_empty() {
            return Some(RcloneLogEvent::ConflictDetected {
                original_path: orig.clone(),
                conflict_path: orig,
            });
        }
    }

    // 5. Operaciones individuales de archivo
    if !object.is_empty() {
        if lower_msg.starts_with("copied") {
            let ot_lower = object_type.to_lowercase();
            let kind = if ot_lower.contains("drive") {
                FileOpKind::Downloaded
            } else if ot_lower.contains("local") {
                FileOpKind::Uploaded
            } else {
                FileOpKind::Copied
            };
            return Some(RcloneLogEvent::FileOp {
                kind,
                object: object.to_string(),
                size,
                message: msg.to_string(),
            });
        }
        if lower_msg.starts_with("deleted") || lower_msg.contains("moved into backup dir") {
            return Some(RcloneLogEvent::FileOp {
                kind: FileOpKind::Deleted,
                object: object.to_string(),
                size,
                message: msg.to_string(),
            });
        }
        if lower_msg.starts_with("moved") || lower_msg.contains("renamed") {
            return Some(RcloneLogEvent::FileOp {
                kind: FileOpKind::Renamed,
                object: object.to_string(),
                size,
                message: msg.to_string(),
            });
        }
    }

    if level == "error" || level == "critical" {
        return Some(RcloneLogEvent::Error(msg.to_string()));
    }

    if !msg.is_empty() {
        return Some(RcloneLogEvent::Info(msg.to_string()));
    }

    None
}

fn infer_side(msg: &str, object_type: &str) -> DryRunSide {
    let ot = object_type.to_lowercase();
    if ot.contains("local") {
        return DryRunSide::Local;
    }
    if ot.contains("drive") {
        return DryRunSide::Remote;
    }
    let l = msg.to_lowercase();
    if l.contains("path1") || l.contains("local") {
        DryRunSide::Local
    } else if l.contains("path2") || l.contains("drive") || l.contains("remote") {
        DryRunSide::Remote
    } else {
        DryRunSide::Unknown
    }
}

fn extract_path_from_bisync_msg(msg: &str) -> String {
    // Extrae ruta entre comillas si rclone bisync la incluye en el mensaje
    if let Some(start) = msg.find('"') {
        let rest = &msg[start + 1..];
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stats_and_transfers() {
        let line = r#"{"level":"info","msg":"Transferred: 1 MiB","stats":{"bytes":1048576,"totalBytes":2097152,"speed":524288.0,"eta":2.0,"transfers":1,"totalTransfers":2,"deletes":0,"renames":0,"errors":0,"transferring":[{"name":"docs/reporte.pdf","size":1048576,"bytes":524288,"percentage":50.0,"speed":524288.0,"eta":1.0}]}}"#;
        match parse_json_log_line(line) {
            Some(RcloneLogEvent::Stats(s)) => {
                assert_eq!(s.bytes, 1048576);
                assert_eq!(s.total_transfers, 2);
                assert_eq!(s.transferring.len(), 1);
                assert_eq!(s.transferring[0].name, "docs/reporte.pdf");
            }
            other => panic!("Se esperaba Stats, llegó: {other:?}"),
        }
    }

    #[test]
    fn parses_dry_run_delete_and_max_delete_and_auth_expired() {
        let dry = r#"{"level":"notice","msg":"Skipped delete as --dry-run is set (size 100)","object":"fotos/vacaciones.jpg","objectType":"*drive.Object"}"#;
        match parse_json_log_line(dry) {
            Some(RcloneLogEvent::DryRun(c)) => {
                assert_eq!(c.action, "delete");
                assert_eq!(c.side, DryRunSide::Remote);
                assert_eq!(c.path, "fotos/vacaciones.jpg");
            }
            other => panic!("Se esperaba DryRun, llegó: {other:?}"),
        }

        let dl = r#"{"level":"info","msg":"Copied (new)","object":"notas/celular.pdf","objectType":"*drive.Object","size":4096}"#;
        assert!(matches!(
            parse_json_log_line(dl),
            Some(RcloneLogEvent::FileOp { kind: FileOpKind::Downloaded, .. })
        ));
        let ul = r#"{"level":"info","msg":"Copied (new)","object":"notas/laptop.pdf","objectType":"*local.Object","size":2048}"#;
        assert!(matches!(
            parse_json_log_line(ul),
            Some(RcloneLogEvent::FileOp { kind: FileOpKind::Uploaded, .. })
        ));

        let max_del = r#"{"level":"error","msg":"ERROR : Bisync aborted. Safety abort: too many deletes (>15%)"}"#;
        assert!(matches!(
            parse_json_log_line(max_del),
            Some(RcloneLogEvent::MaxDeleteExceeded(_))
        ));

        let all_changed = r#"{"level":"error","msg":"ERROR : Safety abort: all files were changed on Path1. Run with --force if desired."}"#;
        assert!(matches!(
            parse_json_log_line(all_changed),
            Some(RcloneLogEvent::Error(_))
        ));
        assert!(is_all_files_changed_text("Safety abort: all files were changed"));

        let expired = r#"{"level":"error","msg":"oauth2: cannot fetch token: 400 Bad Request Response: {\"error\":\"invalid_grant\"}"}"#;
        assert!(matches!(
            parse_json_log_line(expired),
            Some(RcloneLogEvent::AuthExpired(_))
        ));

        let ansi_err = "{\"level\":\"error\",\"msg\":\"\\u001b[31mBisync critical error: destination and parameter to --backup-dir mustn't overlap\\u001b[0m\"}";
        match parse_json_log_line(ansi_err) {
            Some(RcloneLogEvent::Error(m)) => {
                assert_eq!(
                    m,
                    "Bisync critical error: destination and parameter to --backup-dir mustn't overlap"
                );
            }
            other => panic!("Se esperaba Error sin ANSI, llegó: {other:?}"),
        }
    }
}
