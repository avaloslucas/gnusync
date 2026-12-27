import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowLeftRight,
  ArrowRight,
  ChevronRight,
  Folder,
  FolderPlus,
  Loader2,
  Shield,
  Sparkles,
  X,
} from "lucide-react";
import {
  getSyncModeOptions,
  type PreSyncSummary,
  type RemoteDirEntry,
  type SyncMode,
} from "../types/gnusync";
import { useI18n } from "../i18n";

interface AddFolderModalProps {
  onClose: () => void;
  onAdded: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function AddFolderModal({ onClose, onAdded, showToast }: AddFolderModalProps) {
  const { lang, t } = useI18n();
  const syncModeOptions = getSyncModeOptions(lang);
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [localPath, setLocalPath] = useState("");
  const [name, setName] = useState("");

  // Explorador remoto de Drive
  const [remotePath, setRemotePath] = useState("");
  const [remoteDirs, setRemoteDirs] = useState<RemoteDirEntry[]>([]);
  const [loadingDirs, setLoadingDirs] = useState(false);
  const [newFolderName, setNewFolderName] = useState("");
  const [creatingDir, setCreatingDir] = useState(false);

  // Modo y opciones
  const [mode, setMode] = useState<SyncMode>("bidirectional");
  const [protectDeletes, setProtectDeletes] = useState(false);
  const [excludesText, setExcludesText] = useState("");

  // Resumen humano pre-sync
  const [preview, setPreview] = useState<PreSyncSummary | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const dirReqSeqRef = useRef(0);
  const previewReqSeqRef = useRef(0);

  const invalidatePreview = () => {
    previewReqSeqRef.current += 1;
    setPreview(null);
    setLoadingPreview(false);
  };

  const loadRemoteDirs = async (path: string) => {
    const seq = ++dirReqSeqRef.current;
    setLoadingDirs(true);
    setError(null);
    try {
      const list = await invoke<RemoteDirEntry[]>("browse_remote_dirs", {
        parentPath: path,
      });
      if (seq !== dirReqSeqRef.current) return;
      setRemoteDirs(list);
    } catch (e) {
      if (seq === dirReqSeqRef.current) {
        setError(t("add_folder.list_dirs_error", { error: String(e) }));
      }
    } finally {
      if (seq === dirReqSeqRef.current) {
        setLoadingDirs(false);
      }
    }
  };

  useEffect(() => {
    if (step === 2) {
      loadRemoteDirs(remotePath);
    }
  }, [step, remotePath]);

  const handlePickLocal = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: t("add_folder.pick_title"),
      });
      if (selected && typeof selected === "string") {
        setLocalPath(selected);
        invalidatePreview();
        const base = selected.split("/").filter(Boolean).pop() ?? t("common.folder_fallback");
        setName(base);
      }
    } catch (e) {
      setError(t("add_folder.pick_error", { error: String(e) }));
    }
  };

  const handleCreateRemoteFolder = async () => {
    const clean = newFolderName.trim().replace(/^\/+|\/+$/g, "");
    if (!clean) return;
    setCreatingDir(true);
    try {
      const target = remotePath ? `${remotePath}/${clean}` : clean;
      await invoke("create_drive_folder", { remotePath: target });
      setNewFolderName("");
      setRemotePath(target);
      invalidatePreview();
    } catch (e) {
      setError(String(e));
    } finally {
      setCreatingDir(false);
    }
  };

  const parsedExcludes = () =>
    excludesText
      .split("\n")
      .map((s) => s.trim())
      .filter(Boolean);

  const handleRunPreview = async () => {
    const seq = ++previewReqSeqRef.current;
    setLoadingPreview(true);
    setError(null);
    try {
      const summary = await invoke<PreSyncSummary>("preview_new_pair", {
        name: name.trim() || t("common.folder_fallback"),
        localPath: localPath.trim(),
        remotePath,
        mode,
        protectDeletes,
        excludes: parsedExcludes(),
      });
      if (seq !== previewReqSeqRef.current) return;
      setPreview(summary);
    } catch (e) {
      if (seq === previewReqSeqRef.current) {
        setError(t("add_folder.preview_error", { error: String(e) }));
      }
    } finally {
      if (seq === previewReqSeqRef.current) {
        setLoadingPreview(false);
      }
    }
  };

  const handleConfirmAdd = async () => {
    setSaving(true);
    setError(null);
    const displayName = name.trim() || t("common.folder_fallback");
    try {
      await invoke("add_sync_pair", {
        name: displayName,
        localPath: localPath.trim(),
        remotePath,
        mode,
        protectDeletes,
        excludes: parsedExcludes(),
      });
      showToast("success", t("add_folder.linked_toast", { name: displayName }));
      onAdded();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  };

  const goToStep = (next: 1 | 2 | 3) => {
    setError(null);
    setStep(next);
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !saving) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, saving]);

  const breadcrumbs = remotePath ? remotePath.split("/").filter(Boolean) : [];

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("add_folder.title")}
      className="fixed inset-0 z-50 bg-black/45 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-xl p-6 space-y-5 shadow-2xl max-h-[90vh] overflow-y-auto">
        <div className="flex items-start justify-between">
          <div>
            <h3 className="text-base font-semibold">{t("add_folder.title")}</h3>
            <p className="text-xs text-black/55 dark:text-white/55 mt-0.5">
              {t("add_folder.step_label", { step })}{" "}
              {step === 1
                ? t("add_folder.step1_sub")
                : step === 2
                ? t("add_folder.step2_sub")
                : t("add_folder.step3_sub")}
            </p>
          </div>
          <button
            type="button"
            disabled={saving}
            aria-label={t("common.close")}
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {error && (
          <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text">
            {error}
          </div>
        )}

        {/* Paso 1: Carpeta Local */}
        {step === 1 && (
          <div className="space-y-4">
            <div className="space-y-2">
              <label className="block text-xs font-medium">{t("add_folder.local_label")}</label>
              <div className="flex gap-2">
                <input
                  value={localPath}
                  onChange={(e) => {
                    setLocalPath(e.target.value);
                    invalidatePreview();
                  }}
                  placeholder={t("add_folder.local_placeholder")}
                  className="icloud-input font-mono text-xs"
                />
                <button type="button" onClick={handlePickLocal} className="icloud-btn-secondary shrink-0">
                  {t("add_folder.browse")}
                </button>
              </div>
            </div>

            <div className="space-y-1.5">
              <label className="block text-xs font-medium">{t("add_folder.name_label")}</label>
              <input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("add_folder.name_placeholder")}
                className="icloud-input"
              />
            </div>

            <div className="flex justify-end gap-2 pt-2">
              <button type="button" onClick={onClose} className="icloud-btn-secondary">
                {t("common.cancel")}
              </button>
              <button
                type="button"
                disabled={!localPath.trim()}
                onClick={() => goToStep(2)}
                className="icloud-btn-primary"
              >
                {t("add_folder.next_drive")}
              </button>
            </div>
          </div>
        )}

        {/* Paso 2: Explorador remoto real de Google Drive */}
        {step === 2 && (
          <div className="space-y-4">
            <div className="flex items-center gap-1 text-xs flex-wrap bg-black/[0.03] dark:bg-white/[0.05] px-3 py-2 rounded-xl">
              <button
                type="button"
                onClick={() => {
                  setRemotePath("");
                  invalidatePreview();
                }}
                className="font-medium text-[#007AFF] hover:underline cursor-pointer"
              >
                {t("add_folder.my_drive")}
              </button>
              {breadcrumbs.map((seg, idx) => {
                const sub = breadcrumbs.slice(0, idx + 1).join("/");
                return (
                  <span key={sub} className="inline-flex items-center gap-1">
                    <ChevronRight className="w-3 h-3 opacity-50" />
                    <button
                      type="button"
                      onClick={() => {
                        setRemotePath(sub);
                        invalidatePreview();
                      }}
                      className="font-medium hover:underline cursor-pointer"
                    >
                      {seg}
                    </button>
                  </span>
                );
              })}
            </div>

            <div className="h-[clamp(140px,28vh,220px)] overflow-y-auto rounded-xl border border-black/10 dark:border-white/10 divide-y divide-black/[0.05] dark:divide-white/[0.06]">
              {loadingDirs ? (
                <div className="h-full flex items-center justify-center gap-2 text-xs text-black/50 dark:text-white/50">
                  <Loader2 className="w-4 h-4 animate-spin" />
                  {t("add_folder.loading_dirs")}
                </div>
              ) : remoteDirs.length === 0 ? (
                <div className="h-full flex items-center justify-center text-xs text-black/45 dark:text-white/45 px-4 text-center">
                  {t("add_folder.empty_dirs")}
                </div>
              ) : (
                remoteDirs.map((dir) => (
                  <button
                    type="button"
                    key={dir.path}
                    onClick={() => {
                      setRemotePath(dir.path);
                      invalidatePreview();
                    }}
                    className="w-full flex items-center justify-between px-3.5 py-2.5 text-left text-xs hover:bg-black/[0.04] dark:hover:bg-white/[0.06] transition cursor-pointer"
                  >
                    <span className="flex items-center gap-2.5 font-medium">
                      <Folder className="w-4 h-4 text-[#007AFF]" />
                      {dir.name}
                    </span>
                    <ChevronRight className="w-3.5 h-3.5 opacity-45" />
                  </button>
                ))
              )}
            </div>

            {/* Crear carpeta nueva en Drive */}
            <div className="flex gap-2">
              <input
                value={newFolderName}
                onChange={(e) => setNewFolderName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && newFolderName.trim() && !creatingDir) {
                    e.preventDefault();
                    handleCreateRemoteFolder();
                  }
                }}
                placeholder={t("add_folder.new_folder_placeholder")}
                className="icloud-input text-xs"
              />
              <button
                type="button"
                disabled={creatingDir || !newFolderName.trim()}
                onClick={handleCreateRemoteFolder}
                className="icloud-btn-secondary shrink-0 text-xs"
              >
                {creatingDir ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <FolderPlus className="w-3.5 h-3.5" />
                )}
                {t("common.create")}
              </button>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 pt-2">
              <button type="button" onClick={() => goToStep(1)} className="icloud-btn-secondary">
                {t("common.back")}
              </button>
              <button
                type="button"
                onClick={() => goToStep(3)}
                className="icloud-btn-primary max-w-full"
                title={`Drive:/${remotePath || t("common.root")}`}
              >
                <span className="truncate max-w-[16rem]">
                  {t("add_folder.use_dest", { path: remotePath || t("common.root") })}
                </span>
              </button>
            </div>
          </div>
        )}

        {/* Paso 3: Modo + Resumen Humano Pre-Sync */}
        {step === 3 && (
          <div className="space-y-4">
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
              {syncModeOptions.map(({ mode: m, title, desc }) => {
                const Icon =
                  m === "bidirectional"
                    ? ArrowLeftRight
                    : m === "download_mirror"
                    ? ArrowLeft
                    : ArrowRight;
                return (
                  <button
                    type="button"
                    key={m}
                    onClick={() => {
                      setMode(m);
                      invalidatePreview();
                    }}
                    className={`p-3 rounded-xl border text-left transition cursor-pointer ${
                      mode === m
                        ? "border-[#007AFF] bg-[#007AFF]/[0.08]"
                        : "border-black/10 dark:border-white/10 hover:bg-black/[0.03] dark:hover:bg-white/[0.04]"
                    }`}
                  >
                    <div className="flex items-center gap-2 text-xs font-semibold">
                      <Icon className="w-3.5 h-3.5 text-[#007AFF]" />
                      {title}
                    </div>
                    <p className="text-[0.6875rem] text-black/55 dark:text-white/55 mt-1 leading-snug">
                      {desc}
                    </p>
                  </button>
                );
              })}
            </div>

            <label className="flex items-start gap-2.5 p-3 rounded-xl bg-emerald-500/[0.06] border border-emerald-500/20 cursor-pointer">
              <input
                type="checkbox"
                checked={protectDeletes}
                onChange={(e) => {
                  setProtectDeletes(e.target.checked);
                  invalidatePreview();
                }}
                className="mt-0.5 rounded accent-emerald-600"
              />
              <div className="text-xs">
                <span className="font-semibold flex items-center gap-1.5 text-emerald-800 dark:text-emerald-300">
                  <Shield className="w-3.5 h-3.5" />
                  {t("add_folder.protect_title")}
                </span>
                <p className="text-[0.6875rem] text-black/60 dark:text-white/60 mt-0.5">
                  {t("add_folder.protect_desc")}
                </p>
              </div>
            </label>

            <div>
              <label className="block text-xs font-medium mb-1">
                {t("add_folder.excludes_label")}
              </label>
              <textarea
                rows={2}
                value={excludesText}
                onChange={(e) => {
                  setExcludesText(e.target.value);
                  invalidatePreview();
                }}
                placeholder="*.log&#10;cache/**"
                className="icloud-input font-mono text-xs"
              />
            </div>

            {/* Tarjeta de confirmación humana Pre-Sync */}
            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.05] p-3.5 space-y-2.5">
              <div className="flex items-center justify-between">
                <span className="text-xs font-semibold flex items-center gap-1.5">
                  <Sparkles className="w-3.5 h-3.5 text-[#007AFF]" />
                  {t("add_folder.preview_title")}
                </span>
                <button
                  type="button"
                  disabled={loadingPreview || saving}
                  onClick={handleRunPreview}
                  className="text-xs font-medium text-[#007AFF] hover:underline cursor-pointer disabled:opacity-45"
                >
                  {loadingPreview
                    ? t("add_folder.preview_analyzing")
                    : preview
                    ? t("add_folder.preview_rerun")
                    : t("add_folder.preview_run")}
                </button>
              </div>

              {preview ? (
                <div className="space-y-1.5 text-xs">
                  <p className="text-black/75 dark:text-white/80">
                    <strong>{preview.creates + preview.updates}</strong>{" "}
                    {t("add_folder.preview_stats_1")}{" "}
                    <strong>{preview.deletes}</strong> {t("add_folder.preview_stats_2")}{" "}
                    <strong>{preview.gdocs_skipped}</strong> {t("add_folder.preview_stats_3")}{" "}
                    <strong>{preview.excluded_local_count}</strong> {t("add_folder.preview_stats_4")}
                  </p>
                  {preview.deletes > 0 && (
                    <div className="flex items-start gap-2 text-[0.6875rem] text-amber-800 dark:text-amber-300 bg-amber-500/10 rounded-lg p-2">
                      <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                      <span>
                        {t("add_folder.preview_delete_warn_1", { count: preview.deletes })}{" "}
                        <strong>{t("add_folder.preview_delete_warn_2")}</strong>{" "}
                        {t("add_folder.preview_delete_warn_3")}{" "}
                        <strong>{t("add_folder.preview_delete_warn_4")}</strong>.
                      </span>
                    </div>
                  )}
                  {preview.changes.length > 0 && (
                    <details className="text-[0.6875rem] text-black/65 dark:text-white/65 pt-0.5">
                      <summary className="cursor-pointer font-medium hover:underline">
                        {t("add_folder.preview_details", { count: preview.changes.length })}
                      </summary>
                      <ul className="mt-1.5 max-h-32 overflow-y-auto space-y-1 font-mono bg-black/[0.04] dark:bg-black/30 rounded-lg p-2 select-text">
                        {preview.changes.slice(0, 40).map((c, idx) => (
                          <li key={`${c.action}-${c.path}-${idx}`} className="truncate">
                            [{c.action}] {c.path}
                          </li>
                        ))}
                        {preview.changes.length > 40 && (
                          <li className="italic opacity-75">
                            {t("add_folder.preview_more", { count: preview.changes.length - 40 })}
                          </li>
                        )}
                      </ul>
                    </details>
                  )}
                </div>
              ) : (
                <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
                  {t("add_folder.preview_hint")}
                </p>
              )}
            </div>

            <div className="flex justify-between pt-2">
              <button
                type="button"
                disabled={saving}
                onClick={() => goToStep(2)}
                className="icloud-btn-secondary"
              >
                {t("common.back")}
              </button>
              <button
                type="button"
                disabled={saving}
                onClick={handleConfirmAdd}
                className="icloud-btn-primary"
              >
                {saving ? (
                  <>
                    <Loader2 className="w-4 h-4 animate-spin" />
                    {t("add_folder.linking")}
                  </>
                ) : (
                  t("add_folder.link_and_sync")
                )}
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
