import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  CheckCircle2,
  ExternalLink,
  FileJson,
  KeyRound,
  Loader2,
  Radar,
  X,
} from "lucide-react";
import type { OAuthClientCredentials } from "../types/gnusync";

interface OAuthCredentialsModalProps {
  detectedJson: OAuthClientCredentials | null;
  onClearDetectedJson: () => void;
  canReconnectShared?: boolean;
  onClose: () => void;
  onSuccess: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function OAuthCredentialsModal({
  detectedJson,
  onClearDetectedJson,
  canReconnectShared = false,
  onClose,
  onSuccess,
  showToast,
}: OAuthCredentialsModalProps) {
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [sourceJsonPath, setSourceJsonPath] = useState<string | null>(null);
  const [secureDeleteJson, setSecureDeleteJson] = useState(true);
  const [watching, setWatching] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<boolean>("start_downloads_oauth_watcher")
      .then(setWatching)
      .catch(() => {});
    return () => {
      invoke("stop_downloads_oauth_watcher").catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!detectedJson) return;
    setClientId(detectedJson.client_id);
    setClientSecret(detectedJson.client_secret);
    setSourceJsonPath(detectedJson.source_file);
    setError(null);
    onClearDetectedJson();
  }, [detectedJson, onClearDetectedJson]);

  const handlePickJson = async () => {
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "Google OAuth JSON", extensions: ["json"] }],
      });
      if (!selected || typeof selected !== "string") return;
      const creds = await invoke<OAuthClientCredentials>("parse_oauth_json_file", {
        path: selected,
      });
      setClientId(creds.client_id);
      setClientSecret(creds.client_secret);
      setSourceJsonPath(creds.source_file);
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  };

  const handleSave = async () => {
    setBusy(true);
    setError(null);
    try {
      await invoke("connect_google_drive", {
        clientId: clientId.trim(),
        clientSecret: clientSecret.trim(),
        sourceJsonPath,
        secureDeleteSourceJson: secureDeleteJson,
      });
      showToast(
        "success",
        "Credenciales propias actualizadas. Tus carpetas y su historial siguen intactos."
      );
      onSuccess();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleReconnectShared = async () => {
    setBusy(true);
    setError(null);
    try {
      await invoke("connect_google_drive", {
        clientId: null,
        clientSecret: null,
        sourceJsonPath: null,
        secureDeleteSourceJson: false,
      });
      showToast("success", "Sesión de Google Drive reconectada.");
      onSuccess();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, busy]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Credenciales OAuth propias de Google Cloud"
      className="fixed inset-0 z-50 bg-black/45 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-lg p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto">
        <div className="flex items-start justify-between">
          <div>
            <h3 className="text-base font-semibold">
              Credenciales OAuth propias de Google Cloud
            </h3>
            <p className="text-xs text-black/55 dark:text-white/55 mt-0.5">
              Migra a cuota dedicada sin perder carpetas vinculadas ni historial.
            </p>
          </div>
          <button
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2 text-xs">
          <button
            onClick={() =>
              openUrl(
                "https://console.cloud.google.com/flows/enableapi?apiid=drive.googleapis.com"
              )
            }
            className="icloud-btn-secondary text-xs py-1.5"
          >
            1. Habilitar Drive API <ExternalLink className="w-3 h-3" />
          </button>
          <button
            onClick={() =>
              openUrl("https://console.cloud.google.com/apis/credentials/oauthclient")
            }
            className="icloud-btn-secondary text-xs py-1.5"
          >
            2. Crear cliente Desktop <ExternalLink className="w-3 h-3" />
          </button>
          <button
            onClick={handlePickJson}
            className="icloud-btn-secondary text-xs py-1.5"
          >
            <FileJson className="w-3.5 h-3.5" />
            Importar JSON
          </button>
        </div>

        {watching && (
          <div className="inline-flex items-center gap-1.5 text-[0.6875rem] text-emerald-700 dark:text-emerald-300">
            <Radar className="w-3.5 h-3.5 animate-pulse" />
            Vigilando ~/Descargas para capturar client_secret_*.json automáticamente…
          </div>
        )}

        <div className="space-y-3">
          <div>
            <label className="block text-xs font-medium mb-1">Client ID</label>
            <input
              value={clientId}
              onChange={(e) => setClientId(e.target.value)}
              placeholder="123456-abc.apps.googleusercontent.com"
              className="icloud-input font-mono text-xs"
            />
          </div>
          <div>
            <label className="block text-xs font-medium mb-1">Client Secret</label>
            <input
              type="password"
              value={clientSecret}
              onChange={(e) => setClientSecret(e.target.value)}
              placeholder="GOCSPX-..."
              className="icloud-input font-mono text-xs"
            />
          </div>

          {sourceJsonPath && (
            <label className="flex items-center gap-2 text-xs text-black/65 dark:text-white/65 cursor-pointer">
              <input
                type="checkbox"
                checked={secureDeleteJson}
                onChange={(e) => setSecureDeleteJson(e.target.checked)}
                className="rounded accent-[#007AFF]"
              />
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-500" />
              Eliminar {sourceJsonPath.split("/").pop()} de Descargas tras importar
            </label>
          )}
        </div>

        {error && (
          <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-600 dark:text-red-300 select-text">
            {error}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
          <div>
            {canReconnectShared && (
              <button
                type="button"
                disabled={busy}
                onClick={handleReconnectShared}
                className="text-xs text-black/60 dark:text-white/60 hover:text-[#007AFF] underline underline-offset-2 cursor-pointer disabled:opacity-50"
              >
                Reconectar con clave compartida
              </button>
            )}
          </div>
          <div className="flex items-center gap-2">
            <button onClick={onClose} className="icloud-btn-secondary">
              Cancelar
            </button>
            <button
              disabled={busy || !clientId.trim() || !clientSecret.trim()}
              onClick={handleSave}
              className="icloud-btn-primary"
            >
              {busy ? (
                <>
                  <Loader2 className="w-4 h-4 animate-spin" />
                  Re-autorizando…
                </>
              ) : (
                <>
                  <KeyRound className="w-4 h-4" />
                  Guardar y re-autorizar
                </>
              )}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
