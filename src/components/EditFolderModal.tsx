import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowLeft,
  ArrowLeftRight,
  ArrowRight,
  Loader2,
  Save,
  Shield,
  X,
} from "lucide-react";
import {
  getSyncModeOptions,
  type PairBackupConfig,
  type SyncMode,
  type SyncPair,
} from "../types/gnusync";
import { useI18n } from "../i18n";
import { BackupConfigSection, defaultBackupConfig } from "./BackupConfigSection";

interface EditFolderModalProps {
  pair: SyncPair;
  focusBackup?: boolean;
  driveQuotaTotal?: number | null;
  onClose: () => void;
  onSaved: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function EditFolderModal({
  pair,
  focusBackup = false,
  driveQuotaTotal,
  onClose,
  onSaved,
  showToast,
}: EditFolderModalProps) {
  const { lang, t } = useI18n();
  const syncModeOptions = getSyncModeOptions(lang);
  const [name, setName] = useState<string>(pair.name);
  const [mode, setMode] = useState<SyncMode>(pair.mode);
  const [protectDeletes, setProtectDeletes] = useState<boolean>(pair.protect_deletes);
  const [excludesText, setExcludesText] = useState<string>(pair.excludes.join("\n"));
  const [backup, setBackup] = useState<PairBackupConfig>(() => {
    const base = pair.backup ? { ...pair.backup } : defaultBackupConfig(pair.name);
    return focusBackup ? { ...base, enabled: true } : base;
  });
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const backupSectionRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!focusBackup) return;
    const raf = window.requestAnimationFrame(() => {
      backupSectionRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    });
    return () => window.cancelAnimationFrame(raf);
  }, [focusBackup]);

  const handleSave = useCallback(async () => {
    if (backup.enabled && !backup.remote_path.trim()) {
      setError(t("backup.dest_required_hint"));
      return;
    }
    setSaving(true);
    setError(null);
    const trimmedName = name.trim() || pair.name;
    try {
      const excludes = excludesText
        .split("\n")
        .map((s) => s.trim())
        .filter(Boolean);
      const backupPayload: PairBackupConfig | null =
        backup.enabled || pair.backup ? backup : null;
      await invoke("update_sync_pair", {
        pairId: pair.id,
        name: trimmedName,
        mode,
        protectDeletes,
        excludes,
        backup: backupPayload,
      });
      showToast("success", t("edit_folder.updated_toast", { name: trimmedName }));
      onSaved();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }, [
    backup,
    excludesText,
    mode,
    name,
    onClose,
    onSaved,
    pair.backup,
    pair.id,
    pair.name,
    protectDeletes,
    showToast,
    t,
  ]);

  const handleSaveRef = useRef(handleSave);
  handleSaveRef.current = handleSave;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !saving) onClose();
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s" && !saving) {
        e.preventDefault();
        handleSaveRef.current();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, saving]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("edit_folder.aria", { name: pair.name })}
      className="fixed inset-0 z-50 bg-black/45 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-xl p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto">
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0">
            <h3 className="text-base font-semibold truncate">
              {t("edit_folder.title", { name: pair.name })}
            </h3>
            <p className="text-xs text-black/55 dark:text-white/55 mt-0.5 font-mono truncate select-text">
              {pair.local_path} ↔ Drive:/{pair.remote_path || t("common.root")}
            </p>
          </div>
          <button
            type="button"
            disabled={saving}
            onClick={onClose}
            aria-label={t("common.close")}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer shrink-0 disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div>
          <label className="block text-xs font-medium mb-1">{t("edit_folder.name_label")}</label>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={pair.name}
            className="icloud-input text-xs"
          />
        </div>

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
                key={m}
                type="button"
                onClick={() => setMode(m)}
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
            onChange={(e) => setProtectDeletes(e.target.checked)}
            className="mt-0.5 rounded accent-emerald-600"
          />
          <div className="text-xs">
            <span className="font-semibold flex items-center gap-1.5 text-emerald-800 dark:text-emerald-300">
              <Shield className="w-3.5 h-3.5" />
              {t("edit_folder.protect_title")}
            </span>
            <p className="text-[0.6875rem] text-black/60 dark:text-white/60 mt-0.5">
              {t("edit_folder.protect_desc")}
            </p>
          </div>
        </label>

        <div>
          <label className="block text-xs font-medium mb-1">
            {t("edit_folder.excludes_label")}
          </label>
          <textarea
            rows={4}
            value={excludesText}
            onChange={(e) => setExcludesText(e.target.value)}
            placeholder=".*&#10;*.log&#10;cache/**"
            className="icloud-input font-mono text-xs"
          />
          <p className="text-[0.6875rem] text-black/50 dark:text-white/50 mt-1">
            {t("edit_folder.restart_hint")}
          </p>
        </div>

        <div
          ref={backupSectionRef}
          className={focusBackup ? "rounded-xl ring-2 ring-indigo-500/45" : undefined}
        >
          <BackupConfigSection
            value={backup}
            onChange={setBackup}
            driveQuotaTotal={driveQuotaTotal}
          />
        </div>

        {error && (
          <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-600 dark:text-red-300 select-text">
            {error}
          </div>
        )}

        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            disabled={saving}
            onClick={onClose}
            className="icloud-btn-secondary"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={saving}
            onClick={handleSave}
            className="icloud-btn-primary"
          >
            {saving ? (
              <>
                <Loader2 className="w-4 h-4 animate-spin" />
                {t("common.saving")}
              </>
            ) : (
              <>
                <Save className="w-4 h-4" />
                {t("common.save_changes")}
              </>
            )}
          </button>
        </div>
      </div>
    </div>
  );
}
