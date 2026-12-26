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
import { useI18n } from "../i18n";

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
  const { t } = useI18n();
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
      aria-label={t("safety.aria", { name: approval.pair_name })}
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
                  {t("safety.title", { name: approval.pair_name })}
                </h3>
                {!isCircuitBreaker && approval.delete_count > 0 && (
                  <span className="px-2 py-0.5 rounded-full text-[0.6875rem] font-semibold bg-red-500/12 text-red-700 dark:text-red-300">
                    {t("safety.count_badge", {
                      count: approval.delete_count,
                      total: approval.total_known_files,
                      pct: approval.delete_percent.toFixed(1),
                    })}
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
            aria-label={t("common.close")}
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
                {t("safety.empty_list")}
              </div>
            ) : (
              <>
                {approval.deletes.slice(0, 150).map((d, idx) => (
                  <div
                    key={`${d.side}-${d.path}-${idx}`}
                    className="px-3.5 py-2 flex items-center justify-between gap-2 text-xs"
                  >
                    <span className="font-mono truncate select-text" title={d.path}>
                      {d.path || t("safety.no_path")}
                    </span>
                    <span className="px-2 py-0.5 rounded-md text-[0.625rem] font-medium bg-red-500/12 text-red-700 dark:text-red-300 shrink-0">
                      {d.side === "local"
                        ? t("safety.side_local")
                        : d.side === "remote"
                        ? t("safety.side_remote")
                        : t("safety.side_unknown")}
                    </span>
                  </div>
                ))}
                {approval.deletes.length > 150 && (
                  <div className="px-3.5 py-2 text-[0.6875rem] text-black/60 dark:text-white/60 text-center">
                    {t("safety.more_files", { count: approval.deletes.length - 150 })}
                  </div>
                )}
              </>
            )}
          </div>

          <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
            {isCircuitBreaker ? t("safety.cb_note") : t("safety.delete_note")}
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
            onClick={() => runAction("cancel_safety_block", "cancel", t("safety.cancel_toast"))}
            className="icloud-btn-secondary"
          >
            {busyAction === "cancel" ? (
              <Loader2 className="w-4 h-4 animate-spin" />
            ) : (
              <Pause className="w-4 h-4" />
            )}
            {t("safety.cancel_btn")}
          </button>

          <button
            type="button"
            disabled={busyAction !== null}
            onClick={() => runAction("safe_merge_safety_block", "merge", t("safety.merge_toast"))}
            className="icloud-btn-primary"
          >
            {busyAction === "merge" ? (
              <Loader2 className="w-4 h-4 animate-spin" />
            ) : (
              <GitMerge className="w-4 h-4" />
            )}
            {t("safety.merge_btn")}
          </button>

          {isCircuitBreaker ? (
            <>
              <button
                type="button"
                disabled={busyAction !== null}
                onClick={() =>
                  runAction("recheck_safety_block", "recheck", t("safety.recheck_toast"), {
                    acceptMountChange: false,
                  })
                }
                className="icloud-btn-secondary"
              >
                {busyAction === "recheck" ? (
                  <Loader2 className="w-4 h-4 animate-spin" />
                ) : (
                  <RefreshCw className="w-4 h-4" />
                )}
                {t("safety.recheck_btn")}
              </button>

              {isMountChange && (
                <button
                  type="button"
                  disabled={busyAction !== null}
                  onClick={() =>
                    runAction(
                      "recheck_safety_block",
                      "accept-mount",
                      t("safety.accept_mount_toast"),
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
                  {t("safety.accept_mount_btn")}
                </button>
              )}
            </>
          ) : (
            <button
              type="button"
              disabled={busyAction !== null}
              onClick={() =>
                runAction("approve_safety_block", "approve", t("safety.approve_toast"))
              }
              className="inline-flex items-center justify-center gap-2 px-3.5 py-2 rounded-xl text-sm font-medium bg-red-600 hover:bg-red-700 text-white transition cursor-pointer disabled:opacity-50"
            >
              {busyAction === "approve" ? (
                <Loader2 className="w-4 h-4 animate-spin" />
              ) : (
                <Trash2 className="w-4 h-4" />
              )}
              {t("safety.approve_btn", { count: approval.delete_count })}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
