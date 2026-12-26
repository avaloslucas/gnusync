import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  GitMerge,
  HardDrive,
  Loader2,
  Pause,
  RefreshCw,
  ShieldAlert,
  Trash2,
  X,
} from "lucide-react";
import type { PendingSafetyApproval } from "../types/gnusync";

interface SafetyApprovalModalProps {
  approval: PendingSafetyApproval;
  onClose: () => void;
  onResolved: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function SafetyApprovalModal({
  approval,
  onClose,
  onResolved,
  showToast,
}: SafetyApprovalModalProps) {
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const runAction = async (
    cmd: string,
    label: string,
    toastText: string,
    extraArgs: Record<string, unknown> = {}
  ) => {
    setBusyAction(label);
    setError(null);
    try {
      await invoke(cmd, { pairId: approval.pair_id, ...extraArgs });
      showToast("info", toastText);
      onResolved();
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const isCircuitBreaker = Boolean(approval.is_circuit_breaker);
  const isMountChange = Boolean(approval.is_mount_change);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && busyAction === null) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, busyAction]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`Escudo Anti-Borrado ${approval.pair_name}`}
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-xl p-5 sm:p-6 gap-4 shadow-2xl max-h-[90vh] flex flex-col">
        <div className="flex items-start justify-between gap-3 shrink-0">
          <div className="flex items-start gap-3 min-w-0">
            <div className="w-10 h-10 rounded-xl bg-amber-500/15 text-amber-600 dark:text-amber-300 flex items-center justify-center shrink-0">
              <ShieldAlert className="w-5 h-5" />
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-base font-semibold truncate">
                  Escudo Anti-Borrado · {approval.pair_name}
                </h3>
                {!isCircuitBreaker && approval.delete_count > 0 && (
                  <span className="px-2 py-0.5 rounded-full text-[0.6875rem] font-semibold bg-red-500/12 text-red-700 dark:text-red-300">
                    {approval.delete_count} de {approval.total_known_files} ({approval.delete_percent.toFixed(1)}%)
                  </span>
                )}
              </div>
              <p className="text-xs text-black/65 dark:text-white/65 mt-0.5">
                {approval.reason}
              </p>
            </div>
          </div>
          <button
            type="button"
            disabled={busyAction !== null}
            aria-label="Cerrar"
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer disabled:opacity-40 shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Cuerpo scrolleable con altura mínima garantizada para la lista */}
        <div className="flex-1 min-h-0 overflow-y-auto space-y-3 pr-0.5">
          <div className="min-h-[120px] max-h-[38vh] overflow-y-auto rounded-xl border border-black/10 dark:border-white/10 bg-black/[0.02] dark:bg-white/[0.03] divide-y divide-black/[0.05] dark:divide-white/[0.06]">
            {approval.deletes.length === 0 ? (
              <div className="p-4 text-xs text-black/65 dark:text-white/65">
                La carpeta fue bloqueada preventivamente antes de borrar archivos.
              </div>
            ) : (
              <>
                {approval.deletes.slice(0, 150).map((d, idx) => (
                  <div
                    key={`${d.side}-${d.path}-${idx}`}
                    className="px-3.5 py-2 flex items-center justify-between gap-2 text-xs"
                  >
                    <span className="font-mono truncate select-text" title={d.path}>
                      {d.path || "(archivo sin ruta)"}
                    </span>
                    <span className="px-2 py-0.5 rounded-md text-[0.625rem] font-medium bg-red-500/12 text-red-700 dark:text-red-300 shrink-0">
                      {d.side === "local"
                        ? "Borrar en PC"
                        : d.side === "remote"
                        ? "Papelera Drive"
                        : "Eliminar"}
                    </span>
                  </div>
                ))}
                {approval.deletes.length > 150 && (
                  <div className="px-3.5 py-2 text-[0.6875rem] text-black/60 dark:text-white/60 text-center">
                    …y {approval.deletes.length - 150} archivo(s) más
                  </div>
                )}
              </>
            )}
          </div>

          <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
            {isCircuitBreaker
              ? "Verificación preventiva de seguridad: comprobá que el disco o carpeta estén disponibles antes de reanudar, o elegí Fusionar sin borrar nada."
              : "Verificación de seguridad antes de borrar: si elegís Aprobar esta vez, GNUSync volverá a comprobar que no hayan aparecido borrados adicionales antes de ejecutar."}
          </p>

          {error && (
            <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text">
              {error}
            </div>
          )}
        </div>

        <div className="flex flex-wrap justify-end gap-2 pt-2 border-t border-black/[0.06] dark:border-white/[0.08] shrink-0">
          <button
            type="button"
            disabled={busyAction !== null}
            onClick={() =>
              runAction(
                "cancel_safety_block",
                "cancel",
                "Sincronización cancelada y carpeta pausada por seguridad."
              )
            }
            className="icloud-btn-secondary"
          >
            {busyAction === "cancel" ? (
              <Loader2 className="w-4 h-4 animate-spin" />
            ) : (
              <Pause className="w-4 h-4" />
            )}
            Cancelar y pausar
          </button>

          <button
            type="button"
            disabled={busyAction !== null}
            onClick={() =>
              runAction(
                "safe_merge_safety_block",
                "merge",
                "Ejecutando fusión segura sin borrar ningún archivo."
              )
            }
            className="icloud-btn-primary"
          >
            {busyAction === "merge" ? (
              <Loader2 className="w-4 h-4 animate-spin" />
            ) : (
              <GitMerge className="w-4 h-4" />
            )}
            Fusionar sin borrar nada
          </button>

          {isCircuitBreaker ? (
            <>
              <button
                type="button"
                disabled={busyAction !== null}
                onClick={() =>
                  runAction(
                    "recheck_safety_block",
                    "recheck",
                    "Re-verificando estado de la carpeta…",
                    { acceptMountChange: false }
                  )
                }
                className="icloud-btn-secondary"
              >
                {busyAction === "recheck" ? (
                  <Loader2 className="w-4 h-4 animate-spin" />
                ) : (
                  <RefreshCw className="w-4 h-4" />
                )}
                Re-verificar ahora
              </button>

              {isMountChange && (
                <button
                  type="button"
                  disabled={busyAction !== null}
                  onClick={() =>
                    runAction(
                      "recheck_safety_block",
                      "accept-mount",
                      "Nuevo disco/montaje aceptado. Verificando carpeta…",
                      { acceptMountChange: true }
                    )
                  }
                  className="inline-flex items-center justify-center gap-2 px-3.5 py-2 rounded-xl text-sm font-medium bg-amber-600 hover:bg-amber-700 text-white transition cursor-pointer disabled:opacity-50"
                >
                  {busyAction === "accept-mount" ? (
                    <Loader2 className="w-4 h-4 animate-spin" />
                  ) : (
                    <HardDrive className="w-4 h-4" />
                  )}
                  Aceptar disco actual
                </button>
              )}
            </>
          ) : (
            <button
              type="button"
              disabled={busyAction !== null}
              onClick={() =>
                runAction(
                  "approve_safety_block",
                  "approve",
                  "Borrados aprobados y verificados (anti-TOCTOU)."
                )
              }
              className="inline-flex items-center justify-center gap-2 px-3.5 py-2 rounded-xl text-sm font-medium bg-red-600 hover:bg-red-700 text-white transition cursor-pointer disabled:opacity-50"
            >
              {busyAction === "approve" ? (
                <Loader2 className="w-4 h-4 animate-spin" />
              ) : (
                <Trash2 className="w-4 h-4" />
              )}
              Aprobar esta vez ({approval.delete_count})
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
