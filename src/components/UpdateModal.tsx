import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  ArrowRight,
  Download,
  ExternalLink,
  Loader2,
  Sparkles,
  X,
} from "lucide-react";
import type { UpdateInfo, UpdateProgress } from "../types/gnusync";
import { formatBytes } from "../types/gnusync";

interface UpdateModalProps {
  updateInfo: UpdateInfo;
  autoStart?: boolean;
  onClose: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function UpdateModal({
  updateInfo,
  autoStart = false,
  onClose,
  showToast,
}: UpdateModalProps) {
  const [updating, setUpdating] = useState(false);
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const autoStartedRef = useRef(false);

  useEffect(() => {
    const unlisten = listen<UpdateProgress>("gnusync:update-progress", (ev) => {
      setProgress(ev.payload);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  const handleStartUpdate = useCallback(async () => {
    setUpdating(true);
    setError(null);
    setProgress({
      stage: "downloading",
      downloaded_bytes: 0,
      total_bytes: updateInfo.asset_size ?? 0,
      percentage: 0,
      message: `Iniciando descarga de GNUSync v${updateInfo.latest_version}…`,
    });
    try {
      await invoke("download_and_apply_update");
    } catch (e) {
      setError(String(e));
      setUpdating(false);
    }
  }, [updateInfo.asset_size, updateInfo.latest_version]);

  useEffect(() => {
    if (autoStart && updateInfo.can_auto_update && !autoStartedRef.current) {
      autoStartedRef.current = true;
      handleStartUpdate();
    }
  }, [autoStart, updateInfo.can_auto_update, handleStartUpdate]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !updating) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, updating]);

  const handleOpenGitHub = () => {
    openUrl(updateInfo.release_url).catch((e) =>
      showToast("error", `No se pudo abrir GitHub: ${String(e)}`)
    );
  };

  const handleOpenDownload = () => {
    openUrl(updateInfo.download_url ?? updateInfo.release_url).catch((e) =>
      showToast("error", `No se pudo abrir la descarga: ${String(e)}`)
    );
  };

  const publishedDate = (() => {
    if (!updateInfo.published_at) return null;
    const d = new Date(updateInfo.published_at);
    if (Number.isNaN(d.getTime())) return null;
    return d.toLocaleDateString("es-AR", {
      year: "numeric",
      month: "short",
      day: "numeric",
    });
  })();

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`Actualización disponible GNUSync v${updateInfo.latest_version}`}
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-lg p-5 sm:p-6 gap-4 shadow-2xl max-h-[90vh] flex flex-col">
        <div className="flex items-start justify-between gap-3 shrink-0">
          <div className="flex items-start gap-3 min-w-0">
            <div className="w-10 h-10 rounded-xl bg-[#007AFF]/15 text-[#007AFF] flex items-center justify-center shrink-0">
              <Sparkles className="w-5 h-5" />
            </div>
            <div className="min-w-0">
              <h3 className="text-base font-semibold truncate">
                Actualización disponible
              </h3>
              <div className="flex flex-wrap items-center gap-1.5 text-xs text-black/65 dark:text-white/65 mt-0.5">
                <span className="font-mono">v{updateInfo.current_version}</span>
                <ArrowRight className="w-3 h-3" />
                <span className="font-mono font-semibold text-[#007AFF]">
                  v{updateInfo.latest_version}
                </span>
                {updateInfo.asset_size ? (
                  <span>· {formatBytes(updateInfo.asset_size)}</span>
                ) : null}
                {publishedDate ? <span>· {publishedDate}</span> : null}
              </div>
            </div>
          </div>
          <button
            type="button"
            disabled={updating}
            aria-label="Cerrar"
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer disabled:opacity-40 shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Notas del release */}
        <div className="flex-1 min-h-0 overflow-y-auto space-y-3 pr-0.5">
          <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] border border-black/[0.06] dark:border-white/[0.08] p-3.5 space-y-1.5">
            <p className="text-xs font-semibold">{updateInfo.release_name}</p>
            {updateInfo.release_notes ? (
              <div className="text-xs text-black/75 dark:text-white/80 leading-relaxed select-text max-h-52 overflow-y-auto space-y-1.5 pr-1">
                <ReleaseNotesBody notes={updateInfo.release_notes} />
              </div>
            ) : (
              <p className="text-xs text-black/60 dark:text-white/60">
                Nueva publicación disponible en GitHub (avaloslucas/GNUSync).
              </p>
            )}
          </div>

          {progress && updating && (
            <div className="rounded-xl bg-[#007AFF]/[0.07] border border-[#007AFF]/20 p-3.5 space-y-2">
              <div className="flex items-center justify-between gap-2 text-xs">
                <span
                  title={progress.message}
                  className="font-medium text-[#007AFF] inline-flex items-center gap-1.5 truncate"
                >
                  <Loader2 className="w-3.5 h-3.5 animate-spin shrink-0" />
                  {progress.message}
                </span>
                {progress.stage === "downloading" && progress.total_bytes > 0 && (
                  <span className="font-mono text-[0.6875rem] text-black/65 dark:text-white/65 shrink-0">
                    {progress.percentage.toFixed(0)}% · {formatBytes(progress.downloaded_bytes)} /{" "}
                    {formatBytes(progress.total_bytes)}
                  </span>
                )}
              </div>
              <div className="h-1.5 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden">
                {progress.stage === "downloading" && progress.total_bytes > 0 ? (
                  <div
                    className="h-full bg-[#007AFF] transition-all duration-200"
                    style={{ width: `${Math.min(100, progress.percentage)}%` }}
                  />
                ) : (
                  <div className="h-full bg-[#007AFF] rounded-full gnusync-indeterminate-bar" />
                )}
              </div>
            </div>
          )}

          {!updateInfo.can_auto_update && !updating && (
            <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
              {updateInfo.download_url
                ? "Para actualizar automáticamente, ejecutá GNUSync desde su archivo .AppImage o instalalo con appimage-setup. También podés descargar la nueva versión desde GitHub."
                : "Esta publicación en GitHub todavía no tiene un archivo .AppImage adjunto. Podés revisarla en GitHub."}
            </p>
          )}

          {error && (
            <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text break-words [overflow-wrap:anywhere]">
              {error}
            </div>
          )}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-black/[0.06] dark:border-white/[0.08] shrink-0">
          <button
            type="button"
            disabled={updating}
            onClick={handleOpenGitHub}
            className="icloud-btn-secondary text-xs"
          >
            Ver en GitHub
            <ExternalLink className="w-3.5 h-3.5" />
          </button>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={updating}
              onClick={onClose}
              className="icloud-btn-secondary text-xs"
            >
              Más tarde
            </button>
            {updateInfo.can_auto_update ? (
              <button
                type="button"
                disabled={updating}
                onClick={handleStartUpdate}
                className="icloud-btn-primary text-xs"
              >
                {updating ? (
                  <>
                    <Loader2 className="w-3.5 h-3.5 animate-spin" />
                    Actualizando…
                  </>
                ) : (
                  <>
                    <Download className="w-3.5 h-3.5" />
                    Actualizar automáticamente
                  </>
                )}
              </button>
            ) : (
              <button
                type="button"
                onClick={handleOpenDownload}
                className="icloud-btn-primary text-xs"
              >
                <Download className="w-3.5 h-3.5" />
                {updateInfo.download_url ? "Descargar AppImage" : "Abrir publicación"}
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

function renderInlineMarkdown(text: string): React.ReactNode[] {
  const tokens = text.split(/(\*\*[^*]+\*\*|`[^`]+`|\*[^*]+\*)/g);
  return tokens.map((tok, idx) => {
    if (tok.startsWith("**") && tok.endsWith("**") && tok.length > 4) {
      return (
        <strong key={idx} className="font-semibold text-black/90 dark:text-white/95">
          {tok.slice(2, -2)}
        </strong>
      );
    }
    if (tok.startsWith("`") && tok.endsWith("`") && tok.length > 2) {
      return (
        <code
          key={idx}
          className="px-1 py-0.5 rounded bg-black/[0.07] dark:bg-white/[0.1] font-mono text-[0.6875rem]"
        >
          {tok.slice(1, -1)}
        </code>
      );
    }
    if (tok.startsWith("*") && tok.endsWith("*") && tok.length > 2) {
      return (
        <em key={idx} className="italic">
          {tok.slice(1, -1)}
        </em>
      );
    }
    return <Fragment key={idx}>{tok}</Fragment>;
  });
}

function ReleaseNotesBody({ notes }: { notes: string }) {
  const lines = notes.split(/\r?\n/);
  return (
    <>
      {lines.map((raw, idx) => {
        const line = raw.trim();
        if (!line) return null;
        if (line.startsWith("### ")) {
          return (
            <p key={idx} className="font-semibold text-black/90 dark:text-white/95 pt-1">
              {renderInlineMarkdown(line.slice(4))}
            </p>
          );
        }
        if (line.startsWith("## ") || line.startsWith("# ")) {
          const text = line.replace(/^#+\s+/, "");
          return (
            <p key={idx} className="font-semibold text-[0.8125rem] text-black/90 dark:text-white/95 pt-1">
              {renderInlineMarkdown(text)}
            </p>
          );
        }
        if (line.startsWith("- ") || line.startsWith("* ")) {
          return (
            <div key={idx} className="flex items-start gap-2 pl-1">
              <span className="text-[#007AFF] mt-0.5 shrink-0">•</span>
              <span className="min-w-0 break-words">{renderInlineMarkdown(line.slice(2))}</span>
            </div>
          );
        }
        return (
          <p key={idx} className="break-words">
            {renderInlineMarkdown(line)}
          </p>
        );
      })}
    </>
  );
}
