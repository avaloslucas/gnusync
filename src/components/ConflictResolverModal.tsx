import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openPath } from "@tauri-apps/plugin-opener";
import {
  AlertTriangle,
  CheckCircle2,
  Cloud,
  Copy,
  ExternalLink,
  HardDrive,
  Loader2,
  X,
} from "lucide-react";
import type { ConflictPreview, ConflictRecord } from "../types/gnusync";
import { formatBytes, formatRelativeTime } from "../types/gnusync";
import { useI18n } from "../i18n";

interface ConflictResolverModalProps {
  onClose: () => void;
  onResolvedAll: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function ConflictResolverModal({
  onClose,
  onResolvedAll,
  showToast,
}: ConflictResolverModalProps) {
  const { lang, t } = useI18n();
  const tRef = useRef(t);
  tRef.current = t;
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const [conflicts, setConflicts] = useState<ConflictRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [preview, setPreview] = useState<ConflictPreview | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [resolvingChoice, setResolvingChoice] = useState<
    "keep_local" | "keep_drive" | "keep_both" | null
  >(null);

  const loadConflicts = useCallback(async () => {
    setLoading(true);
    setListError(null);
    try {
      const list = await invoke<ConflictRecord[]>("list_conflicts");
      if (!mountedRef.current) return;
      setConflicts(list);
      if (list.length > 0) {
        setSelectedId(list[0].id);
      } else {
        setSelectedId(null);
        setPreview(null);
      }
    } catch (e) {
      if (mountedRef.current) {
        setListError(tRef.current("conflicts.load_error", { error: String(e) }));
      }
    } finally {
      if (mountedRef.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    loadConflicts();
  }, [loadConflicts]);

  useEffect(() => {
    if (!selectedId) return;
    let cancelled = false;
    setPreview(null);
    setPreviewError(null);
    setLoadingPreview(true);
    invoke<ConflictPreview>("preview_conflict", { conflictId: selectedId })
      .then((p) => {
        if (!cancelled) setPreview(p);
      })
      .catch((e) => {
        if (!cancelled) {
          setPreview(null);
          setPreviewError(tRef.current("conflicts.preview_error", { error: String(e) }));
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingPreview(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedId]);

  const handleResolve = async (choice: "keep_local" | "keep_drive" | "keep_both") => {
    if (!selectedId) return;
    setResolvingChoice(choice);
    try {
      await invoke("resolve_conflict", { conflictId: selectedId, choice });
      showToast(
        "success",
        choice === "keep_both"
          ? t("conflicts.resolved_both_toast")
          : t("conflicts.resolved_one_toast")
      );
      const next = conflicts.filter((c) => c.id !== selectedId);
      setConflicts(next);
      if (next.length > 0) {
        setSelectedId(next[0].id);
      } else {
        onResolvedAll();
        onClose();
      }
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setResolvingChoice(null);
    }
  };

  const safeOpenFile = (path: string) => {
    openPath(path).catch((e) =>
      showToast("error", t("conflicts.open_file_error", { error: String(e) }))
    );
  };

  const resolving = resolvingChoice !== null;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !resolving) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, resolving]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("conflicts.aria")}
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-3xl p-5 sm:p-6 gap-4 shadow-2xl max-h-[90vh] flex flex-col">
        <div className="flex items-start justify-between gap-3 shrink-0">
          <div>
            <h3 className="text-base font-semibold">
              {t("conflicts.title", { count: conflicts.length })}
            </h3>
            <p className="text-xs text-black/60 dark:text-white/60 mt-0.5">
              {t("conflicts.subtitle")}
            </p>
          </div>
          <button
            type="button"
            disabled={resolving}
            aria-label={t("common.close")}
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {loading ? (
          <div className="py-12 flex items-center justify-center gap-2 text-xs text-black/60 dark:text-white/60">
            <Loader2 className="w-4 h-4 animate-spin" />
            {t("conflicts.loading")}
          </div>
        ) : listError ? (
          <div className="py-8 text-center space-y-3">
            <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text">
              {listError}
            </div>
            <button type="button" onClick={loadConflicts} className="icloud-btn-secondary text-xs">
              {t("common.retry")}
            </button>
          </div>
        ) : conflicts.length === 0 ? (
          <div className="py-12 text-center space-y-2">
            <CheckCircle2 className="w-8 h-8 text-emerald-500 mx-auto" />
            <p className="text-sm font-medium">{t("conflicts.none")}</p>
          </div>
        ) : (
          <>
            <div className="space-y-4 flex-1 min-h-0 overflow-y-auto pr-0.5">
              {conflicts.length > 1 && (
                <div className="flex gap-2 overflow-x-auto pb-1">
                  {conflicts.map((c) => (
                    <button
                      type="button"
                      key={c.id}
                      disabled={resolving}
                      onClick={() => setSelectedId(c.id)}
                      className={`px-3 py-1.5 rounded-xl text-xs font-medium shrink-0 cursor-pointer disabled:opacity-50 transition ${
                        selectedId === c.id
                          ? "bg-[#007AFF] text-white"
                          : "bg-black/[0.05] dark:bg-white/[0.08]"
                      }`}
                    >
                      <span className="opacity-75 mr-1">[{c.pair_name}]</span>
                      {c.original_rel_path}
                    </button>
                  ))}
                </div>
              )}

              {previewError && (
                <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text">
                  {previewError}
                </div>
              )}

              {loadingPreview && (
                <div className="py-10 flex items-center justify-center gap-2 text-xs text-black/60 dark:text-white/60">
                  <Loader2 className="w-4 h-4 animate-spin" />
                  {t("conflicts.loading_preview")}
                </div>
              )}

              {preview && !loadingPreview && (
                <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
                  {/* Versión principal (más reciente) */}
                  <div className="rounded-2xl border border-black/10 dark:border-white/10 p-4 space-y-3 bg-white/60 dark:bg-white/[0.03]">
                    <div className="flex items-center justify-between gap-2">
                      <span className="flex items-center gap-2 text-xs font-semibold">
                        <HardDrive className="w-4 h-4 text-[#007AFF] shrink-0" />
                        {t("conflicts.main_version")}
                      </span>
                      {preview.local_exists && (
                        <button
                          type="button"
                          onClick={() => safeOpenFile(preview.conflict.local_path)}
                          className="text-[0.6875rem] text-[#007AFF] hover:underline inline-flex items-center gap-1 cursor-pointer shrink-0"
                        >
                          {t("common.open")} <ExternalLink className="w-3 h-3" />
                        </button>
                      )}
                    </div>
                    <div className="text-[0.6875rem] text-black/60 dark:text-white/60 space-y-0.5">
                      <p className="font-mono truncate select-text" title={preview.conflict.original_rel_path}>
                        {preview.conflict.original_rel_path}
                      </p>
                      {preview.local_exists ? (
                        <p>
                          {formatBytes(preview.local_size)} ·{" "}
                          {t("conflicts.edited", { time: formatRelativeTime(preview.local_modified, lang) })}
                        </p>
                      ) : (
                        <p className="text-amber-700 dark:text-amber-300 inline-flex items-center gap-1">
                          <AlertTriangle className="w-3 h-3" />
                          {t("conflicts.missing_local")}
                        </p>
                      )}
                    </div>
                    {preview.local_text_preview ? (
                      <pre className="text-[0.6875rem] font-mono p-2.5 rounded-xl bg-black/[0.04] dark:bg-black/30 max-h-44 overflow-auto whitespace-pre-wrap select-text">
                        {preview.local_text_preview}
                      </pre>
                    ) : preview.local_exists ? (
                      <p className="text-[0.6875rem] text-black/60 dark:text-white/60 italic">
                        {preview.is_image ? t("conflicts.image_hint") : t("conflicts.binary_hint")}
                      </p>
                    ) : null}
                  </div>

                  {/* Versión alternativa (en conflicto) */}
                  <div className="rounded-2xl border border-black/10 dark:border-white/10 p-4 space-y-3 bg-white/60 dark:bg-white/[0.03]">
                    <div className="flex items-center justify-between gap-2">
                      <span className="flex items-center gap-2 text-xs font-semibold">
                        <Cloud className="w-4 h-4 text-emerald-500 shrink-0" />
                        {t("conflicts.alt_version")}
                      </span>
                      {preview.conflict_exists && (
                        <button
                          type="button"
                          onClick={() => safeOpenFile(preview.conflict.conflict_path)}
                          className="text-[0.6875rem] text-[#007AFF] hover:underline inline-flex items-center gap-1 cursor-pointer shrink-0"
                        >
                          {t("common.open")} <ExternalLink className="w-3 h-3" />
                        </button>
                      )}
                    </div>
                    <div className="text-[0.6875rem] text-black/60 dark:text-white/60 space-y-0.5">
                      <p className="font-mono truncate select-text" title={preview.conflict.conflict_rel_path}>
                        {preview.conflict.conflict_rel_path}
                      </p>
                      {preview.conflict_exists ? (
                        <p>
                          {formatBytes(preview.conflict_size)} ·{" "}
                          {t("conflicts.edited", { time: formatRelativeTime(preview.conflict_modified, lang) })}
                        </p>
                      ) : (
                        <p className="text-amber-700 dark:text-amber-300 inline-flex items-center gap-1">
                          <AlertTriangle className="w-3 h-3" />
                          {t("conflicts.missing_alt")}
                        </p>
                      )}
                    </div>
                    {preview.conflict_text_preview ? (
                      <pre className="text-[0.6875rem] font-mono p-2.5 rounded-xl bg-black/[0.04] dark:bg-black/30 max-h-44 overflow-auto whitespace-pre-wrap select-text">
                        {preview.conflict_text_preview}
                      </pre>
                    ) : preview.conflict_exists ? (
                      <p className="text-[0.6875rem] text-black/60 dark:text-white/60 italic">
                        {preview.is_image ? t("conflicts.image_hint") : t("conflicts.binary_hint")}
                      </p>
                    ) : null}
                  </div>
                </div>
              )}
            </div>

            <div className="flex flex-wrap justify-end gap-2 pt-2 border-t border-black/[0.06] dark:border-white/[0.08] shrink-0">
              <button
                type="button"
                disabled={resolving || loadingPreview}
                onClick={() => handleResolve("keep_both")}
                className="icloud-btn-secondary"
              >
                {resolvingChoice === "keep_both" ? (
                  <Loader2 className="w-4 h-4 animate-spin" />
                ) : (
                  <Copy className="w-4 h-4" />
                )}
                {t("conflicts.keep_both")}
              </button>
              <button
                type="button"
                disabled={resolving || loadingPreview || (preview !== null && !preview.conflict_exists)}
                onClick={() => handleResolve("keep_drive")}
                className="icloud-btn-secondary"
              >
                {resolvingChoice === "keep_drive" ? (
                  <Loader2 className="w-4 h-4 animate-spin" />
                ) : (
                  <Cloud className="w-4 h-4 text-emerald-600" />
                )}
                {t("conflicts.use_alt")}
              </button>
              <button
                type="button"
                disabled={resolving || loadingPreview}
                onClick={() => handleResolve("keep_local")}
                className="icloud-btn-primary"
              >
                {resolvingChoice === "keep_local" ? (
                  <Loader2 className="w-4 h-4 animate-spin" />
                ) : (
                  <HardDrive className="w-4 h-4" />
                )}
                {t("conflicts.keep_main")}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
