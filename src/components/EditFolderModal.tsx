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
import { SYNC_MODE_OPTIONS, type SyncMode, type SyncPair } from "../types/gnusync";

interface EditFolderModalProps {
  pair: SyncPair;
  onClose: () => void;
  onSaved: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function EditFolderModal({
  pair,
  onClose,
  onSaved,
  showToast,
}: EditFolderModalProps) {
  const [name, setName] = useState<string>(pair.name);
  const [mode, setMode] = useState<SyncMode>(pair.mode);
  const [protectDeletes, setProtectDeletes] = useState<boolean>(pair.protect_deletes);
  const [excludesText, setExcludesText] = useState<string>(pair.excludes.join("\n"));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleSave = useCallback(async () => {
    setSaving(true);
    setError(null);
    const trimmedName = name.trim() || pair.name;
    try {
      const excludes = excludesText
        .split("\n")
        .map((s) => s.trim())
        .filter(Boolean);
      await invoke("update_sync_pair", {
        pairId: pair.id,
        name: trimmedName,
        mode,
        protectDeletes,
        excludes,
      });
      showToast("success", `Opciones de '${trimmedName}' actualizadas y aplicadas.`);
      onSaved();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }, [excludesText, mode, name, onClose, onSaved, pair.id, pair.name, protectDeletes, showToast]);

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
      aria-label={`Editar carpeta ${pair.name}`}
      className="fixed inset-0 z-50 bg-black/45 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-xl p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto">
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0">
            <h3 className="text-base font-semibold truncate">
              Editar carpeta · {pair.name}
            </h3>
            <p className="text-xs text-black/55 dark:text-white/55 mt-0.5 font-mono truncate select-text">
              {pair.local_path} ↔ Drive:/{pair.remote_path || "(Raíz)"}
            </p>
          </div>
          <button
            type="button"
            disabled={saving}
            onClick={onClose}
            aria-label="Cerrar"
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer shrink-0 disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div>
          <label className="block text-xs font-medium mb-1">Nombre visible</label>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={pair.name}
            className="icloud-input text-xs"
          />
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
          {SYNC_MODE_OPTIONS.map(({ mode: m, title, desc }) => {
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
              Proteger contra borrados
            </span>
            <p className="text-[0.6875rem] text-black/60 dark:text-white/60 mt-0.5">
              Propaga archivos nuevos y ediciones, pero bloquea cualquier eliminación.
            </p>
          </div>
        </label>

        <div>
          <label className="block text-xs font-medium mb-1">
            Exclusiones específicas de esta carpeta (una regla por línea)
          </label>
          <textarea
            rows={4}
            value={excludesText}
            onChange={(e) => setExcludesText(e.target.value)}
            placeholder=".*&#10;*.log&#10;cache/**"
            className="icloud-input font-mono text-xs"
          />
          <p className="text-[0.6875rem] text-black/50 dark:text-white/50 mt-1">
            Si había una sincronización en curso, se reiniciará automáticamente con las nuevas reglas.
          </p>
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
            Cancelar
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
                Guardando…
              </>
            ) : (
              <>
                <Save className="w-4 h-4" />
                Guardar cambios
              </>
            )}
          </button>
        </div>
      </div>
    </div>
  );
}
