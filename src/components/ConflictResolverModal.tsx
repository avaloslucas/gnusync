import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openPath } from "@tauri-apps/plugin-opener";
import {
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
  const [conflicts, setConflicts] = useState<ConflictRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [preview, setPreview] = useState<ConflictPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [resolving, setResolving] = useState(false);

  const loadConflicts = async () => {
    setLoading(true);
    try {
      const list = await invoke<ConflictRecord[]>("list_conflicts");
      setConflicts(list);
      if (list.length > 0) {
        setSelectedId(list[0].id);
      } else {
        setSelectedId(null);
        setPreview(null);
      }
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadConflicts();
  }, []);

  useEffect(() => {
    if (!selectedId) return;
    setPreviewError(null);
    invoke<ConflictPreview>("preview_conflict", { conflictId: selectedId })
      .then(setPreview)
      .catch((e) => {
        setPreview(null);
        setPreviewError(`No se pudo cargar la vista previa: ${String(e)}`);
      });
  }, [selectedId]);

  const handleResolve = async (choice: "keep_local" | "keep_drive" | "keep_both") => {
    if (!selectedId) return;
    setResolving(true);
    try {
      await invoke("resolve_conflict", { conflictId: selectedId, choice });
      showToast(
        "success",
        choice === "keep_both"
          ? "Ambas versiones conservadas (la copia alternativa fue renombrada para evitar bucles)."
          : "Conflicto resuelto. La versión descartada quedó en tu Papelera de Recuperación."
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
      setResolving(false);
    }
  };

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
      aria-label="Resolutor visual de conflictos"
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-3xl p-6 space-y-4 shadow-2xl max-h-[90vh] flex flex-col">
        <div className="flex items-start justify-between">
          <div>
            <h3 className="text-base font-semibold">
              Resolutor visual de conflictos ({conflicts.length})
            </h3>
            <p className="text-xs text-black/55 dark:text-white/55 mt-0.5">
              Compará ambas versiones lado a lado. La versión descartada siempre se guarda en tu Papelera de Recuperación.
            </p>
          </div>
          <button
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {loading ? (
          <div className="py-12 flex items-center justify-center gap-2 text-xs text-black/50 dark:text-white/50">
            <Loader2 className="w-4 h-4 animate-spin" />
            Cargando conflictos…
          </div>
        ) : conflicts.length === 0 ? (
          <div className="py-12 text-center space-y-2">
            <CheckCircle2 className="w-8 h-8 text-emerald-500 mx-auto" />
            <p className="text-sm font-medium">¡No hay conflictos pendientes!</p>
          </div>
        ) : (
          <div className="space-y-4 flex-1 min-h-0 overflow-y-auto">
            {conflicts.length > 1 && (
              <div className="flex gap-2 overflow-x-auto pb-1">
                {conflicts.map((c) => (
                  <button
                    key={c.id}
                    onClick={() => setSelectedId(c.id)}
                    className={`px-3 py-1.5 rounded-xl text-xs font-medium shrink-0 cursor-pointer transition ${
                      selectedId === c.id
                        ? "bg-[#007AFF] text-white"
                        : "bg-black/[0.05] dark:bg-white/[0.08]"
                    }`}
                  >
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

            {preview && (
              <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
                {/* Versión principal (más reciente) */}
                <div className="rounded-2xl border border-black/10 dark:border-white/10 p-4 space-y-3 bg-white/60 dark:bg-white/[0.03]">
                  <div className="flex items-center justify-between gap-2">
                    <span className="flex items-center gap-2 text-xs font-semibold">
                      <HardDrive className="w-4 h-4 text-[#007AFF] shrink-0" />
                      Versión principal (más reciente)
                    </span>
                    <button
                      onClick={() => openPath(preview.conflict.local_path)}
                      className="text-[0.6875rem] text-[#007AFF] hover:underline inline-flex items-center gap-1 cursor-pointer shrink-0"
                    >
                      Abrir <ExternalLink className="w-3 h-3" />
                    </button>
                  </div>
                  <div className="text-[0.6875rem] text-black/55 dark:text-white/55 space-y-0.5">
                    <p className="font-mono truncate select-text">{preview.conflict.original_rel_path}</p>
                    <p>
                      {formatBytes(preview.local_size)} · Editado{" "}
                      {formatRelativeTime(preview.local_modified)}
                    </p>
                  </div>
                  {preview.local_text_preview ? (
                    <pre className="text-[0.6875rem] font-mono p-2.5 rounded-xl bg-black/[0.04] dark:bg-black/30 max-h-44 overflow-auto whitespace-pre-wrap select-text">
                      {preview.local_text_preview}
                    </pre>
                  ) : (
                    <p className="text-[0.6875rem] text-black/50 dark:text-white/50 italic">
                      {preview.is_image
                        ? "Archivo de imagen: usá «Abrir» para compararlo visualmente."
                        : "Sin vista previa de texto (archivo binario o mayor a 128 KB)."}
                    </p>
                  )}
                </div>

                {/* Versión alternativa (en conflicto) */}
                <div className="rounded-2xl border border-black/10 dark:border-white/10 p-4 space-y-3 bg-white/60 dark:bg-white/[0.03]">
                  <div className="flex items-center justify-between gap-2">
                    <span className="flex items-center gap-2 text-xs font-semibold">
                      <Cloud className="w-4 h-4 text-emerald-500 shrink-0" />
                      Versión alternativa (en conflicto)
                    </span>
                    <button
                      onClick={() => openPath(preview.conflict.conflict_path)}
                      className="text-[0.6875rem] text-[#007AFF] hover:underline inline-flex items-center gap-1 cursor-pointer shrink-0"
                    >
                      Abrir <ExternalLink className="w-3 h-3" />
                    </button>
                  </div>
                  <div className="text-[0.6875rem] text-black/55 dark:text-white/55 space-y-0.5">
                    <p className="font-mono truncate select-text">{preview.conflict.conflict_rel_path}</p>
                    <p>
                      {formatBytes(preview.conflict_size)} · Editado{" "}
                      {formatRelativeTime(preview.conflict_modified)}
                    </p>
                  </div>
                  {preview.conflict_text_preview ? (
                    <pre className="text-[0.6875rem] font-mono p-2.5 rounded-xl bg-black/[0.04] dark:bg-black/30 max-h-44 overflow-auto whitespace-pre-wrap select-text">
                      {preview.conflict_text_preview}
                    </pre>
                  ) : (
                    <p className="text-[0.6875rem] text-black/50 dark:text-white/50 italic">
                      {preview.is_image
                        ? "Archivo de imagen: usá «Abrir» para compararlo visualmente."
                        : "Sin vista previa de texto (archivo binario o mayor a 128 KB)."}
                    </p>
                  )}
                </div>
              </div>
            )}

            <div className="flex flex-wrap justify-end gap-2 pt-2">
              <button
                disabled={resolving}
                onClick={() => handleResolve("keep_both")}
                className="icloud-btn-secondary"
              >
                <Copy className="w-4 h-4" />
                Conservar ambos
              </button>
              <button
                disabled={resolving}
                onClick={() => handleResolve("keep_drive")}
                className="icloud-btn-secondary"
              >
                <Cloud className="w-4 h-4 text-emerald-600" />
                Usar versión alternativa
              </button>
              <button
                disabled={resolving}
                onClick={() => handleResolve("keep_local")}
                className="icloud-btn-primary"
              >
                <HardDrive className="w-4 h-4" />
                Conservar versión principal
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
