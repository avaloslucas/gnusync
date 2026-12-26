import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  CheckCircle2,
  Cloud,
  ExternalLink,
  FileJson,
  KeyRound,
  Loader2,
  Radar,
  ShieldCheck,
  Sparkles,
  Terminal,
  Zap,
} from "lucide-react";
import type {
  ExistingRcloneRemote,
  GcloudStatus,
  OAuthClientCredentials,
  SecretBackendInfo,
} from "../types/gnusync";

interface OnboardingViewProps {
  existingRemotes: ExistingRcloneRemote[];
  gcloud: GcloudStatus;
  secretsInfo: SecretBackendInfo;
  detectedJson: OAuthClientCredentials | null;
  onClearDetectedJson: () => void;
  onConnected: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function OnboardingView({
  existingRemotes,
  gcloud,
  secretsInfo,
  detectedJson,
  onClearDetectedJson,
  onConnected,
  showToast,
}: OnboardingViewProps) {
  const [clientId, setClientId] = useState("");
  const [clientSecret, setClientSecret] = useState("");
  const [sourceJsonPath, setSourceJsonPath] = useState<string | null>(null);
  const [secureDeleteJson, setSecureDeleteJson] = useState(true);
  const [watchingDownloads, setWatchingDownloads] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [gcloudBusy, setGcloudBusy] = useState(false);
  const [createdProject, setCreatedProject] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const busy = busyAction !== null;

  const safeOpenUrl = (url: string) => {
    openUrl(url).catch((e) =>
      showToast("error", `No se pudo abrir el enlace en el navegador: ${String(e)}`)
    );
  };

  // Activar vigilancia automática de ~/Descargas mientras el asistente está abierto
  useEffect(() => {
    invoke<boolean>("start_downloads_oauth_watcher")
      .then(setWatchingDownloads)
      .catch(() => setWatchingDownloads(false));
    return () => {
      invoke("stop_downloads_oauth_watcher").catch(() => {});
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
      showToast("success", "Credenciales OAuth extraídas del archivo JSON.");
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
      showToast("success", `Proyecto ${projectId} creado y Drive API habilitada.`);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setGcloudBusy(false);
    }
  };

  const handleConnect = async (useShared: boolean) => {
    setBusyAction(useShared ? "connect-shared" : "connect-custom");
    setErrorMsg(null);
    try {
      await invoke("connect_google_drive", {
        clientId: useShared ? null : clientId.trim(),
        clientSecret: useShared ? null : clientSecret.trim(),
        sourceJsonPath: useShared ? null : sourceJsonPath,
        secureDeleteSourceJson: !useShared && secureDeleteJson,
      });
      showToast("success", "¡Google Drive conectado correctamente!");
      onConnected();
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const handleImportExisting = async (remoteName: string) => {
    setBusyAction(`import:${remoteName}`);
    setErrorMsg(null);
    try {
      await invoke("import_existing_rclone_remote", { remoteName });
      showToast("success", `Remote '${remoteName}' importado en GNUSync.`);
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
        {/* Encabezado estilo Apple */}
        <div className="text-center space-y-2.5 pt-2">
          <div className="w-16 h-16 mx-auto rounded-[20px] bg-gradient-to-b from-[#45ABFF] via-[#147AFA] to-[#0A4FD9] flex items-center justify-center shadow-lg shadow-blue-500/25">
            <Cloud className="w-9 h-9 text-white" strokeWidth={2} />
          </div>
          <h1 className="text-2xl font-semibold tracking-tight">
            Bienvenido a GNUSync
          </h1>
          <p className="text-sm text-black/60 dark:text-white/60 max-w-md mx-auto">
            Sincronizá tus carpetas locales con Google Drive en tiempo real, con
            cifrado local, escudo anti-borrado y sensación nativa estilo iCloud.
          </p>
        </div>

        {/* Atajo #1: Importar remote existente de ~/.config/rclone/rclone.conf */}
        {existingRemotes.length > 0 && (
          <div className="icloud-card p-4 border-emerald-500/30 bg-emerald-500/[0.06]">
            <div className="flex items-start justify-between gap-4">
              <div className="space-y-1">
                <div className="flex items-center gap-2 text-sm font-semibold text-emerald-700 dark:text-emerald-300">
                  <Sparkles className="w-4 h-4" />
                  Detectamos credenciales de rclone existentes (0 pasos en Google Cloud)
                </div>
                <p className="text-xs text-black/60 dark:text-white/65">
                  Podemos importar tus credenciales sin modificar tu archivo original{" "}
                  <code className="text-[0.6875rem]">~/.config/rclone/rclone.conf</code>.
                </p>
              </div>
            </div>
            <div className="mt-3 flex flex-wrap gap-2">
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
                  Importar [{rem.name}]{" "}
                  {rem.has_custom_oauth ? "(API Propia)" : "(Clave compartida)"}
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Asistente guiado OAuth Propio (3 clics + autodetección en ~/Descargas) */}
        <div className="icloud-card p-6 space-y-5">
          <div className="flex items-start justify-between gap-3">
            <div>
              <div className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium bg-[#007AFF]/12 text-[#007AFF] mb-1.5">
                <Zap className="w-3 h-3" />
                Recomendado · Máxima velocidad sin límites compartidos
              </div>
              <h2 className="text-base font-semibold">
                Conectar con OAuth propio de Google Cloud
              </h2>
              <p className="text-xs text-black/55 dark:text-white/55 mt-0.5">
                Te lleva ~60 segundos una sola vez y elimina los límites de cuota y
                velocidad de carga de Google Drive.
              </p>
            </div>
            {watchingDownloads && (
              <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[0.6875rem] bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 shrink-0">
                <Radar className="w-3.5 h-3.5 animate-pulse" />
                Vigilando Descargas
              </div>
            )}
          </div>

          {/* 3 pasos compactos */}
          <div className="space-y-3">
            {/* Paso 1 */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] p-3.5 flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-start gap-3 min-w-0 flex-1">
                <span className="w-6 h-6 rounded-full bg-[#007AFF]/15 text-[#007AFF] text-xs font-semibold flex items-center justify-center shrink-0 mt-0.5">
                  1
                </span>
                <div className="text-xs space-y-0.5">
                  <p className="font-medium text-sm">Activar Google Drive API</p>
                  <p className="text-black/55 dark:text-white/55">
                    Abre la pantalla directa oficial de Google para elegir/crear proyecto y habilitar Drive API en 1 clic.
                  </p>
                </div>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                {gcloud.authenticated_account && (
                  <button
                    type="button"
                    disabled={gcloudBusy}
                    onClick={handleGcloudSetup}
                    className="icloud-btn-secondary text-xs py-1.5"
                    title={`Usar gcloud (${gcloud.authenticated_account})`}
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
                  Abrir flujo
                  <ExternalLink className="w-3.5 h-3.5" />
                </button>
              </div>
            </div>

            {/* Paso 2 */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] p-3.5 space-y-2.5">
              <div className="flex items-start justify-between gap-3">
                <div className="flex items-start gap-3">
                  <span className="w-6 h-6 rounded-full bg-[#007AFF]/15 text-[#007AFF] text-xs font-semibold flex items-center justify-center shrink-0 mt-0.5">
                    2
                  </span>
                  <div className="text-xs space-y-1">
                    <p className="font-medium text-sm">
                      Publicar pantalla OAuth y crear cliente de escritorio
                    </p>
                    <p className="text-black/55 dark:text-white/55">
                      En <strong>Audience</strong> elegí <em>Externo</em> y pulsá{" "}
                      <strong>"Publish App" (En producción)</strong> para que el token{" "}
                      <strong>no caduque cada 7 días</strong> (no requiere verificación para uso personal).
                      Luego creá un cliente <strong>Aplicación de escritorio</strong> y tocá{" "}
                      <strong>Descargar JSON</strong>.
                    </p>
                  </div>
                </div>
              </div>
              <div className="flex flex-wrap gap-2 pl-9">
                <button
                  type="button"
                  onClick={() => safeOpenUrl(authOverviewUrl)}
                  className="icloud-btn-secondary text-xs py-1.5"
                >
                  Abrir Google Auth Platform
                  <ExternalLink className="w-3 h-3" />
                </button>
                <button
                  type="button"
                  onClick={() => safeOpenUrl(createClientUrl)}
                  className="icloud-btn-secondary text-xs py-1.5"
                >
                  Crear cliente Desktop
                  <ExternalLink className="w-3 h-3" />
                </button>
              </div>
            </div>

            {/* Paso 3 */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] p-3.5 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-start gap-3 min-w-0 flex-1">
                  <span className="w-6 h-6 rounded-full bg-[#007AFF]/15 text-[#007AFF] text-xs font-semibold flex items-center justify-center shrink-0 mt-0.5">
                    3
                  </span>
                  <div className="text-xs">
                    <p className="font-medium text-sm">
                      Captura automática de <code className="text-xs">client_secret_*.json</code>
                    </p>
                    <p className="text-black/55 dark:text-white/55">
                      Apenas descargues el JSON, GNUSync lo completará solo. También podés seleccionarlo o pegarlo acá:
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={handlePickJson}
                  className="icloud-btn-secondary text-xs py-1.5 shrink-0"
                >
                  <FileJson className="w-3.5 h-3.5" />
                  Elegir JSON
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
                    Cargado desde: {sourceJsonPath.split("/").pop()}
                  </span>
                  <label className="flex items-center gap-1.5 text-black/65 dark:text-white/65 shrink-0 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={secureDeleteJson}
                      onChange={(e) => setSecureDeleteJson(e.target.checked)}
                      className="rounded accent-[#007AFF]"
                    />
                    Eliminar JSON de Descargas de forma segura
                  </label>
                </div>
              )}
            </div>
          </div>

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
              className="text-xs text-black/55 dark:text-white/55 hover:text-black dark:hover:text-white underline underline-offset-2 cursor-pointer disabled:opacity-50"
            >
              {busyAction === "connect-shared"
                ? "Autorizando clave compartida…"
                : "Inicio rápido con clave compartida (velocidad limitada)"}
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
                  Autorizando en el navegador…
                </>
              ) : (
                <>
                  <KeyRound className="w-4 h-4" />
                  Autorizar y conectar Google Drive
                </>
              )}
            </button>
          </div>
        </div>

        {/* Aviso de seguridad / Keyring */}
        <div className="flex items-center justify-center gap-2 text-xs text-black/50 dark:text-white/50">
          <ShieldCheck className="w-4 h-4 text-emerald-500 shrink-0" />
          {secretsInfo.encrypted_config_enabled ? (
            <span>
              Tus credenciales se cifrarán automáticamente con una clave de 256 bits en GNOME Keyring.
            </span>
          ) : (
            <span>
              {secretsInfo.warning ?? "Configuración aislada con permisos 0600 en ~/.config/gnusync/."}
            </span>
          )}
        </div>
      </div>
    </div>
  );
}
