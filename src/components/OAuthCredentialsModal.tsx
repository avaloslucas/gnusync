import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  AlertTriangle,
  CheckCircle2,
  ExternalLink,
  FileJson,
  KeyRound,
  Loader2,
  Radar,
  RefreshCw,
  X,
} from "lucide-react";
import type { OAuthClientCredentials } from "../types/gnusync";
import { useI18n } from "../i18n";

interface OAuthCredentialsModalProps {
  detectedJson: OAuthClientCredentials | null;
  onClearDetectedJson: () => void;
  usingCustomOAuth?: boolean;
  clientIdPreview?: string | null;
  onClose: () => void;
  onSuccess: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function OAuthCredentialsModal({
  detectedJson,
  onClearDetectedJson,
  usingCustomOAuth = false,
  clientIdPreview = null,
  onClose,
  onSuccess,
  showToast,
}: OAuthCredentialsModalProps) {
  const { t } = useI18n();
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [sourceJsonPath, setSourceJsonPath] = useState<string | null>(null);
  const [secureDeleteJson, setSecureDeleteJson] = useState(true);
  const [watching, setWatching] = useState(false);
  const [busyMode, setBusyMode] = useState<"save" | "reconnect-existing" | "reconnect-shared" | null>(
    null
  );
  const [error, setError] = useState<string | null>(null);

  const busy = busyMode !== null;

  useEffect(() => {
    let cancelled = false;
    invoke<boolean>("start_downloads_oauth_watcher")
      .then((ok) => {
        if (cancelled) {
          invoke("stop_downloads_oauth_watcher").catch(() => {});
        } else {
          setWatching(ok);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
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

  const setErrorIfNotCancelled = (e: unknown) => {
    const msg = String(e);
    if (!msg.toLowerCase().includes("cancelad") && !msg.toLowerCase().includes("cancel")) {
      setError(msg);
    }
  };

  const handleSave = async () => {
    setBusyMode("save");
    setError(null);
    try {
      await invoke("connect_google_drive", {
        clientId: clientId.trim(),
        clientSecret: clientSecret.trim(),
        sourceJsonPath,
        secureDeleteSourceJson: secureDeleteJson,
      });
      showToast("success", t("oauth.saved_toast"));
      onSuccess();
      onClose();
    } catch (e) {
      setErrorIfNotCancelled(e);
    } finally {
      setBusyMode(null);
    }
  };

  const handleReconnectExisting = async () => {
    setBusyMode("reconnect-existing");
    setError(null);
    try {
      await invoke("reconnect_existing_oauth");
      showToast("success", t("oauth.reconnected_existing_toast"));
      onSuccess();
      onClose();
    } catch (e) {
      setErrorIfNotCancelled(e);
    } finally {
      setBusyMode(null);
    }
  };

  const handleReconnectShared = async () => {
    setBusyMode("reconnect-shared");
    setError(null);
    try {
      await invoke("connect_google_drive", {
        clientId: null,
        clientSecret: null,
        sourceJsonPath: null,
        secureDeleteSourceJson: false,
      });
      showToast("success", t("oauth.reconnected_shared_toast"));
      onSuccess();
      onClose();
    } catch (e) {
      setErrorIfNotCancelled(e);
    } finally {
      setBusyMode(null);
    }
  };

  const handleCancelActiveLogin = async () => {
    try {
      await invoke("cancel_oauth_login");
    } catch {
      // noop
    }
  };

  const safeOpenUrl = (url: string) => {
    openUrl(url).catch((e) =>
      showToast("error", t("onboarding.open_url_error", { error: String(e) }))
    );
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
      aria-label={t("oauth.title")}
      className="fixed inset-0 z-50 bg-black/45 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-lg p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 className="text-base font-semibold">{t("oauth.title")}</h3>
            <p className="text-xs text-black/60 dark:text-white/60 mt-0.5">
              {t("oauth.subtitle")}
            </p>
          </div>
          <button
            type="button"
            disabled={busy}
            aria-label={t("common.close")}
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Reconexión rápida en 1 clic si ya usa API Propia */}
        {usingCustomOAuth && (
          <div className="rounded-xl bg-[#007AFF]/[0.08] border border-[#007AFF]/20 p-3.5 flex flex-wrap items-center justify-between gap-3">
            <div className="text-xs space-y-0.5 min-w-0 flex-1">
              <p className="font-semibold text-[#007AFF]">
                {t("oauth.reauth_title")}
              </p>
              <p className="text-[0.6875rem] text-black/65 dark:text-white/65 truncate font-mono">
                {clientIdPreview ?? t("oauth.reauth_fallback")}
              </p>
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={handleReconnectExisting}
              className="icloud-btn-primary text-xs py-1.5 shrink-0"
            >
              {busyMode === "reconnect-existing" ? (
                <>
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  {t("oauth.authorizing")}
                </>
              ) : (
                <>
                  <RefreshCw className="w-3.5 h-3.5" />
                  {t("oauth.reconnect_1click")}
                </>
              )}
            </button>
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2 text-xs">
          <button
            type="button"
            onClick={() =>
              safeOpenUrl(
                "https://console.cloud.google.com/flows/enableapi?apiid=drive.googleapis.com"
              )
            }
            className="icloud-btn-secondary text-xs py-1.5"
          >
            {t("oauth.btn_enable_api")} <ExternalLink className="w-3 h-3" />
          </button>
          <button
            type="button"
            onClick={() =>
              safeOpenUrl("https://console.cloud.google.com/apis/credentials/oauthclient")
            }
            className="icloud-btn-secondary text-xs py-1.5"
          >
            {t("oauth.btn_create_client")} <ExternalLink className="w-3 h-3" />
          </button>
          <button
            type="button"
            onClick={handlePickJson}
            className="icloud-btn-secondary text-xs py-1.5"
          >
            <FileJson className="w-3.5 h-3.5" />
            {t("oauth.btn_import_json")}
          </button>
        </div>

        <div className="rounded-xl bg-amber-500/[0.08] border border-amber-500/20 px-3 py-2 flex items-start gap-2 text-[0.6875rem] text-amber-900 dark:text-amber-200">
          <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
          <span>
            <strong>{t("oauth.tip_strong")}</strong> {t("oauth.tip_1")}{" "}
            <em>{t("oauth.tip_consent")}</em>
            {t("oauth.tip_2")} <strong>Publish App</strong> {t("oauth.tip_3")}
          </span>
        </div>

        {watching && (
          <div className="inline-flex items-center gap-1.5 text-[0.6875rem] text-emerald-700 dark:text-emerald-300">
            <Radar className="w-3.5 h-3.5 animate-pulse" />
            {t("oauth.watching_downloads")}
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
            <label className="flex items-center gap-2 text-xs text-black/70 dark:text-white/70 cursor-pointer">
              <input
                type="checkbox"
                checked={secureDeleteJson}
                onChange={(e) => setSecureDeleteJson(e.target.checked)}
                className="rounded accent-[#007AFF]"
              />
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
              <span className="truncate">
                {t("oauth.delete_json_after", { file: sourceJsonPath.split("/").pop() ?? "" })}
              </span>
            </label>
          )}
        </div>

        {error && (
          <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text">
            {error}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
          <div>
            {!usingCustomOAuth && (
              <button
                type="button"
                disabled={busy}
                onClick={handleReconnectShared}
                className="text-xs text-black/65 dark:text-white/65 hover:text-[#007AFF] underline underline-offset-2 cursor-pointer disabled:opacity-50"
              >
                {busyMode === "reconnect-shared"
                  ? t("oauth.reconnecting")
                  : t("oauth.reconnect_shared")}
              </button>
            )}
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={busy ? handleCancelActiveLogin : onClose}
              className="icloud-btn-secondary"
            >
              {t("common.cancel")}
            </button>
            <button
              type="button"
              disabled={busy || !clientId.trim() || !clientSecret.trim()}
              onClick={handleSave}
              className="icloud-btn-primary"
            >
              {busyMode === "save" ? (
                <>
                  <Loader2 className="w-4 h-4 animate-spin" />
                  {t("oauth.reauthorizing")}
                </>
              ) : (
                <>
                  <KeyRound className="w-4 h-4" />
                  {t("oauth.save_reauth")}
                </>
              )}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
