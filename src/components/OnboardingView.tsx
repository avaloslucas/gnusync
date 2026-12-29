import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  CheckCircle2,
  Cloud,
  Copy,
  ExternalLink,
  FileJson,
  Globe,
  KeyRound,
  Loader2,
  Radar,
  ShieldCheck,
  Sparkles,
  Terminal,
  X,
  Zap,
} from "lucide-react";
import type {
  AppLanguage,
  ExistingRcloneRemote,
  GcloudStatus,
  OAuthClientCredentials,
  SecretBackendInfo,
} from "../types/gnusync";
import { useI18n } from "../i18n";

interface OnboardingViewProps {
  existingRemotes: ExistingRcloneRemote[];
  secretsInfo: SecretBackendInfo;
  detectedJson: OAuthClientCredentials | null;
  onClearDetectedJson: () => void;
  onConnected: () => void;
  onChangeLanguage: (lang: AppLanguage) => Promise<void>;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function OnboardingView({
  existingRemotes,
  secretsInfo,
  detectedJson,
  onClearDetectedJson,
  onConnected,
  onChangeLanguage,
  showToast,
}: OnboardingViewProps) {
  const { lang, t } = useI18n();
  const [gcloud, setGcloud] = useState<GcloudStatus | null>(null);
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [sourceJsonPath, setSourceJsonPath] = useState<string | null>(null);
  const [secureDeleteJson, setSecureDeleteJson] = useState(true);
  const [watchingDownloads, setWatchingDownloads] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [authUrl, setAuthUrl] = useState<string | null>(null);
  const [copiedLink, setCopiedLink] = useState(false);
  const copyTimerRef = useRef<number | null>(null);
  const [gcloudBusy, setGcloudBusy] = useState(false);
  const [createdProject, setCreatedProject] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const busy = busyAction !== null;
  const waitingBrowser = busyAction === "connect-shared" || busyAction === "connect-custom";

  const safeOpenUrl = (url: string) => {
    openUrl(url).catch((e) =>
      showToast("error", t("onboarding.open_url_error", { error: String(e) }))
    );
  };

  // Escuchar la URL de autorización emitida por el backend para ofrecer "Copiar enlace"
  useEffect(() => {
    const unlisten = listen<string>("gnusync:oauth-auth-url", (ev) => {
      if (typeof ev.payload === "string" && ev.payload.trim()) {
        setAuthUrl(ev.payload.trim());
      }
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // Activar vigilancia de ~/Descargas y detectar gcloud en segundo plano sin bloquear el arranque
  useEffect(() => {
    let cancelled = false;
    invoke<boolean>("start_downloads_oauth_watcher")
      .then((ok) => {
        if (cancelled) {
          invoke("stop_downloads_oauth_watcher").catch(() => {});
        } else {
          setWatchingDownloads(ok);
        }
      })
      .catch(() => {
        if (!cancelled) setWatchingDownloads(false);
      });

    invoke<GcloudStatus>("get_gcloud_status")
      .then((status) => {
        if (!cancelled) setGcloud(status);
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      invoke("stop_downloads_oauth_watcher").catch(() => {});
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  // Autocompletar al instante cuando Rust detecta `client_secret_*.json` en ~/Descargas
  useEffect(() => {
    if (!detectedJson) return;
    setClientId(detectedJson.client_id);
    setClientSecret(detectedJson.client_secret);
    setSourceJsonPath(detectedJson.source_file);
    setErrorMsg(null);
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
      setErrorMsg(null);
      showToast("success", t("onboarding.json_parsed_toast"));
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  const handleGcloudSetup = async () => {
    setGcloudBusy(true);
    setErrorMsg(null);
    try {
      const projectId = await invoke<string>("setup_gcloud_project");
      setCreatedProject(projectId);
      showToast("success", t("onboarding.gcloud_ok_toast", { projectId }));
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setGcloudBusy(false);
    }
  };

  const handleConnect = async (useSharedFallback: boolean) => {
    setBusyAction(useSharedFallback ? "connect-shared" : "connect-custom");
    setAuthUrl(null);
    setCopiedLink(false);
    setErrorMsg(null);
    try {
      await invoke("connect_google_drive", {
        clientId: useSharedFallback ? null : clientId.trim(),
        clientSecret: useSharedFallback ? null : clientSecret.trim(),
        sourceJsonPath: useSharedFallback ? null : sourceJsonPath,
        secureDeleteSourceJson: !useSharedFallback && secureDeleteJson,
      });
      showToast("success", t("onboarding.connected_toast"));
      onConnected();
    } catch (e) {
      const msg = String(e);
      if (!msg.toLowerCase().includes("cancelad") && !msg.toLowerCase().includes("cancel")) {
        setErrorMsg(msg);
      }
    } finally {
      setBusyAction(null);
      setAuthUrl(null);
    }
  };

  const handleCancelLogin = async () => {
    try {
      await invoke("cancel_oauth_login");
    } catch {
      // noop
    }
  };

  const handleCopyAuthUrl = async () => {
    if (!authUrl) return;
    try {
      await navigator.clipboard.writeText(authUrl);
      setCopiedLink(true);
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedLink(false);
        copyTimerRef.current = null;
      }, 2500);
    } catch {
      safeOpenUrl(authUrl);
    }
  };

  const handleImportExisting = async (remoteName: string) => {
    setBusyAction(`import:${remoteName}`);
    setErrorMsg(null);
    try {
      await invoke("import_existing_rclone_remote", { remoteName });
      showToast("success", t("onboarding.imported_toast", { name: remoteName }));
      onConnected();
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const authOverviewUrl = createdProject
    ? `https://console.cloud.google.com/apis/credentials/consent?project=${createdProject}`
    : "https://console.cloud.google.com/apis/credentials/consent";
  const createClientUrl = createdProject
    ? `https://console.cloud.google.com/apis/credentials/oauthclient?project=${createdProject}`
    : "https://console.cloud.google.com/apis/credentials/oauthclient";

  return (
    <div className="h-screen overflow-y-auto flex items-start justify-center p-6 md:p-10 bg-gradient-to-b from-[#F5F5F7] to-[#EAEAEE] dark:from-[#1C1C1E] dark:to-[#141416]">
      <div className="w-full max-w-2xl space-y-5">
        {/* Selector rápido de idioma */}
        <div className="flex justify-end">
          <div className="inline-flex items-center gap-1 rounded-xl bg-black/[0.05] dark:bg-white/[0.08] p-1 text-xs">
            <Globe className="w-3.5 h-3.5 text-[#007AFF] ml-1.5 mr-0.5" />
            {(
              [
                ["es", "Español"],
                ["en", "English"],
              ] as [AppLanguage, string][]
            ).map(([code, label]) => (
              <button
                key={code}
                type="button"
                onClick={() => onChangeLanguage(code)}
                className={`px-2.5 py-1 rounded-lg font-medium transition cursor-pointer ${
                  lang === code
                    ? "bg-[#007AFF] text-white shadow-sm"
                    : "text-black/65 dark:text-white/70 hover:text-black dark:hover:text-white"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {/* Encabezado limpio */}
        <div className="text-center space-y-2.5">
          <div className="w-16 h-16 mx-auto rounded-[20px] bg-gradient-to-b from-[#45ABFF] via-[#147AFA] to-[#0A4FD9] flex items-center justify-center shadow-lg shadow-blue-500/25">
            <Cloud className="w-9 h-9 text-white" strokeWidth={2} />
          </div>
          <h1 className="text-2xl font-semibold tracking-tight">
            {t("onboarding.welcome")}
          </h1>
          <p className="text-sm text-black/60 dark:text-white/60 max-w-md mx-auto">
            {t("onboarding.subtitle")}
          </p>
        </div>

        {/* Atajo #1: Importar remote existente de ~/.config/rclone/rclone.conf */}
        {existingRemotes.length > 0 && (
          <div className="icloud-card p-4 border-emerald-500/30 bg-emerald-500/[0.06] space-y-2.5">
            <div className="flex items-center gap-2 text-sm font-semibold text-emerald-700 dark:text-emerald-300">
              <Sparkles className="w-4 h-4 shrink-0" />
              {t("onboarding.existing_title")}
            </div>
            <p className="text-xs text-black/60 dark:text-white/65">
              {t("onboarding.existing_desc")}{" "}
              <code className="text-[0.6875rem]">~/.config/rclone/rclone.conf</code>.
            </p>
            <div className="flex flex-wrap gap-2">
              {existingRemotes.map((rem) => (
                <button
                  type="button"
                  key={rem.name}
                  disabled={busy}
                  onClick={() => handleImportExisting(rem.name)}
                  className="icloud-btn-primary text-xs py-1.5"
                >
                  {busyAction === `import:${rem.name}` ? (
                    <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  ) : (
                    <Zap className="w-3.5 h-3.5" />
                  )}
                  {t("onboarding.import_btn", { name: rem.name })}{" "}
                  {rem.has_custom_oauth ? t("onboarding.own_api_tag") : ""}
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Asistente guiado OAuth Propio (3 pasos, gratis, velocidad máxima, sin error 403 compartido) */}
        <div className="icloud-card p-6 space-y-5">
          <div className="flex items-start justify-between gap-3">
            <div>
              <div className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium bg-[#007AFF]/12 text-[#007AFF] mb-1.5">
                <Zap className="w-3 h-3" />
                {t("onboarding.recommended_badge")}
              </div>
              <h2 className="text-base font-semibold">
                {t("onboarding.oauth_title")}
              </h2>
              <p className="text-xs text-black/55 dark:text-white/55 mt-0.5">
                {t("onboarding.oauth_desc")}
              </p>
            </div>
            {watchingDownloads && (
              <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[0.6875rem] bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 shrink-0">
                <Radar className="w-3.5 h-3.5 animate-pulse" />
                {t("onboarding.watching_downloads")}
              </div>
            )}
          </div>

          <div className="space-y-3">
            {/* Paso 1 */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] p-3.5 flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-start gap-3 min-w-0 flex-1">
                <span className="w-6 h-6 rounded-full bg-[#007AFF]/15 text-[#007AFF] text-xs font-semibold flex items-center justify-center shrink-0 mt-0.5">
                  1
                </span>
                <div className="text-xs space-y-0.5">
                  <p className="font-medium text-sm">{t("onboarding.step1_title")}</p>
                  <p className="text-black/55 dark:text-white/55">
                    {t("onboarding.step1_desc")}
                  </p>
                </div>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                {gcloud?.authenticated_account && (
                  <button
                    type="button"
                    disabled={gcloudBusy}
                    onClick={handleGcloudSetup}
                    className="icloud-btn-secondary text-xs py-1.5"
                    title={t("onboarding.step1_gcloud_title", {
                      account: gcloud.authenticated_account,
                    })}
                  >
                    {gcloudBusy ? (
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                    ) : (
                      <Terminal className="w-3.5 h-3.5" />
                    )}
                    Auto (gcloud)
                  </button>
                )}
                <button
                  type="button"
                  onClick={() =>
                    safeOpenUrl(
                      "https://console.cloud.google.com/flows/enableapi?apiid=drive.googleapis.com"
                    )
                  }
                  className="icloud-btn-secondary text-xs py-1.5"
                >
                  {t("onboarding.step1_open_flow")}
                  <ExternalLink className="w-3.5 h-3.5" />
                </button>
              </div>
            </div>

            {/* Paso 2 */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] p-3.5 space-y-2.5">
              <div className="flex items-start gap-3 text-xs">
                <span className="w-6 h-6 rounded-full bg-[#007AFF]/15 text-[#007AFF] text-xs font-semibold flex items-center justify-center shrink-0 mt-0.5">
                  2
                </span>
                <div className="space-y-1">
                  <p className="font-medium text-sm">{t("onboarding.step2_title")}</p>
                  <p className="text-black/55 dark:text-white/55">
                    {t("onboarding.step2_desc_1")} <strong>Audience</strong>{" "}
                    {t("onboarding.step2_desc_ext")}{" "}
                    <strong>{t("onboarding.step2_desc_pub")}</strong>{" "}
                    {t("onboarding.step2_desc_2")}{" "}
                    <strong>{t("onboarding.step2_desc_7d")}</strong>{" "}
                    {t("onboarding.step2_desc_3")}{" "}
                    <strong>{t("onboarding.step2_desc_desktop")}</strong>{" "}
                    {t("onboarding.step2_desc_4")}{" "}
                    <strong>{t("onboarding.step2_desc_dl")}</strong>.
                  </p>
                </div>
              </div>
              <div className="flex flex-wrap gap-2 pl-9">
                <button
                  type="button"
                  onClick={() => safeOpenUrl(authOverviewUrl)}
                  className="icloud-btn-secondary text-xs py-1.5"
                >
                  {t("onboarding.step2_open_auth")}
                  <ExternalLink className="w-3 h-3" />
                </button>
                <button
                  type="button"
                  onClick={() => safeOpenUrl(createClientUrl)}
                  className="icloud-btn-secondary text-xs py-1.5"
                >
                  {t("onboarding.step2_create_client")}
                  <ExternalLink className="w-3 h-3" />
                </button>
              </div>
            </div>

            {/* Paso 3 */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] p-3.5 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-start gap-3 min-w-0 flex-1 text-xs">
                  <span className="w-6 h-6 rounded-full bg-[#007AFF]/15 text-[#007AFF] text-xs font-semibold flex items-center justify-center shrink-0 mt-0.5">
                    3
                  </span>
                  <div>
                    <p className="font-medium text-sm">
                      {t("onboarding.step3_title_prefix")}{" "}
                      <code className="text-xs">client_secret_*.json</code>
                    </p>
                    <p className="text-black/55 dark:text-white/55">
                      {t("onboarding.step3_desc")}
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={handlePickJson}
                  className="icloud-btn-secondary text-xs py-1.5 shrink-0"
                >
                  <FileJson className="w-3.5 h-3.5" />
                  {t("onboarding.step3_pick_json")}
                </button>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 pl-9">
                <div>
                  <label className="block text-[0.6875rem] font-medium text-black/60 dark:text-white/60 mb-1">
                    Client ID
                  </label>
                  <input
                    value={clientId}
                    onChange={(e) => setClientId(e.target.value)}
                    placeholder="123456-abc.apps.googleusercontent.com"
                    className="icloud-input text-xs font-mono"
                  />
                </div>
                <div>
                  <label className="block text-[0.6875rem] font-medium text-black/60 dark:text-white/60 mb-1">
                    Client Secret
                  </label>
                  <input
                    type="password"
                    value={clientSecret}
                    onChange={(e) => setClientSecret(e.target.value)}
                    placeholder="GOCSPX-..."
                    className="icloud-input text-xs font-mono"
                  />
                </div>
              </div>

              {sourceJsonPath && (
                <div className="pl-9 flex flex-wrap items-center justify-between gap-2 text-xs text-emerald-700 dark:text-emerald-300">
                  <span className="flex items-center gap-1.5 truncate">
                    <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
                    {t("onboarding.loaded_from", {
                      file: sourceJsonPath.split("/").pop() ?? "",
                    })}
                  </span>
                  <label className="flex items-center gap-1.5 text-black/65 dark:text-white/65 shrink-0 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={secureDeleteJson}
                      onChange={(e) => setSecureDeleteJson(e.target.checked)}
                      className="rounded accent-[#007AFF]"
                    />
                    {t("onboarding.secure_delete_json")}
                  </label>
                </div>
              )}
            </div>
          </div>

          {/* Espera activa del navegador con Cancelar / Abrir de nuevo / Copiar enlace */}
          {waitingBrowser && (
            <div className="rounded-xl bg-[#007AFF]/[0.07] border border-[#007AFF]/20 p-3.5 space-y-2.5">
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-2.5 min-w-0">
                  <Loader2 className="w-4 h-4 animate-spin text-[#007AFF] shrink-0" />
                  <div className="min-w-0">
                    <p className="text-xs font-semibold text-[#007AFF]">
                      {t("onboarding.waiting_browser_title")}
                    </p>
                    <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
                      {t("onboarding.waiting_browser_desc")}
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={handleCancelLogin}
                  className="icloud-btn-secondary text-xs py-1 px-2.5 shrink-0"
                >
                  <X className="w-3.5 h-3.5" />
                  {t("common.cancel")}
                </button>
              </div>

              {authUrl && (
                <div className="flex flex-wrap items-center gap-2 pt-1 border-t border-[#007AFF]/15">
                  <span className="text-[0.6875rem] text-black/60 dark:text-white/60">
                    {t("onboarding.browser_did_not_open")}
                  </span>
                  <button
                    type="button"
                    onClick={() => safeOpenUrl(authUrl)}
                    className="inline-flex items-center gap-1 text-[0.6875rem] font-medium text-[#007AFF] hover:underline cursor-pointer"
                  >
                    <ExternalLink className="w-3 h-3" />
                    {t("onboarding.open_again")}
                  </button>
                  <button
                    type="button"
                    onClick={handleCopyAuthUrl}
                    className="inline-flex items-center gap-1 text-[0.6875rem] font-medium text-[#007AFF] hover:underline cursor-pointer"
                  >
                    <Copy className="w-3 h-3" />
                    {copiedLink ? t("onboarding.link_copied") : t("onboarding.copy_link")}
                  </button>
                </div>
              )}
            </div>
          )}

          {errorMsg && (
            <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3.5 py-2.5 text-xs text-red-700 dark:text-red-300 select-text break-words">
              {errorMsg}
            </div>
          )}

          {/* Botones de acción */}
          <div className="flex flex-col sm:flex-row items-center justify-between gap-3 pt-1">
            <button
              type="button"
              disabled={busy}
              onClick={() => handleConnect(true)}
              className="text-xs text-black/55 dark:text-white/55 hover:text-black dark:hover:text-white underline underline-offset-2 cursor-pointer disabled:opacity-50 text-left"
              title={t("onboarding.shared_fallback_tip")}
            >
              {busyAction === "connect-shared"
                ? t("onboarding.shared_connecting")
                : t("onboarding.shared_fallback_cta")}
            </button>

            <button
              type="button"
              disabled={busy || !clientId.trim() || !clientSecret.trim()}
              onClick={() => handleConnect(false)}
              className="icloud-btn-primary w-full sm:w-auto px-5 py-2.5"
            >
              {busyAction === "connect-custom" ? (
                <>
                  <Loader2 className="w-4 h-4 animate-spin" />
                  {t("onboarding.custom_connecting")}
                </>
              ) : (
                <>
                  <KeyRound className="w-4 h-4" />
                  {t("onboarding.custom_cta")}
                </>
              )}
            </button>
          </div>
        </div>

        {/* Aviso de seguridad / Keyring */}
        <div className="flex items-center justify-center gap-2 text-xs text-black/50 dark:text-white/50">
          <ShieldCheck className="w-4 h-4 text-emerald-500 shrink-0" />
          {secretsInfo.encrypted_config_enabled ? (
            <span>{t("onboarding.keyring_notice")}</span>
          ) : (
            <span>{secretsInfo.warning ?? t("onboarding.fallback_notice")}</span>
          )}
        </div>
      </div>
    </div>
  );
}
