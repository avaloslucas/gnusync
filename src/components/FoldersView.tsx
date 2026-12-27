import { lazy, Suspense, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { openPath, openUrl } from "@tauri-apps/plugin-opener";
import {
  AlertTriangle,
  Archive,
  ArrowLeftRight,
  ArrowRight,
  ArrowLeft,
  CheckCircle2,
  Clock,
  CloudOff,
  ExternalLink,
  Folder,
  FolderOpen,
  HelpCircle,
  KeyRound,
  Loader2,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Shield,
  ShieldAlert,
  SlidersHorizontal,
  Trash2,
  WifiOff,
  Zap,
} from "lucide-react";
import { usePairLiveStats } from "../hooks/liveStatsStore";
import type {
  FileSyncExplanation,
  GlobalSyncSnapshot,
  PairRuntimeState,
  PairRuntimeStatus,
  RecoveryAction,
  StructuredError,
  SyncPair,
} from "../types/gnusync";

const EditFolderModal = lazy(() =>
  import("./EditFolderModal").then((m) => ({ default: m.EditFolderModal }))
);
const ExcludedItemsModal = lazy(() =>
  import("./ExcludedItemsModal").then((m) => ({ default: m.ExcludedItemsModal }))
);
import {
  formatCountdown,
  formatEta,
  formatRelativeTime,
  formatSpeed,
  syncModeLabel,
} from "../types/gnusync";
import { useI18n } from "../i18n";

interface FoldersViewProps {
  pairs: SyncPair[];
  snapshot: GlobalSyncSnapshot;
  driveQuotaTotal?: number | null;
  onAddFolder: () => void;
  onOpenSafetyApproval: (pairId: string) => void;
  onOpenConflicts: () => void;
  onOpenOAuthUpgrade: () => void;
  onRefresh: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function FoldersView({
  pairs,
  snapshot,
  driveQuotaTotal,
  onAddFolder,
  onOpenSafetyApproval,
  onOpenConflicts,
  onOpenOAuthUpgrade,
  onRefresh,
  showToast,
}: FoldersViewProps) {
  const { lang, t } = useI18n();
  const [inspectResult, setInspectResult] = useState<{
    pairId: string;
    explanation: FileSyncExplanation;
  } | null>(null);
  const [confirmRemoveId, setConfirmRemoveId] = useState<string | null>(null);
  const [editingTarget, setEditingTarget] = useState<{
    pairId: string;
    focusBackup: boolean;
  } | null>(null);
  const [excludedModalPairId, setExcludedModalPairId] = useState<string | null>(null);
  const [busyPairCounts, setBusyPairCounts] = useState<Record<string, number>>({});
  const [, setTimeTick] = useState(0);

  const runPairAction = async (pairId: string, fn: () => Promise<void>) => {
    setBusyPairCounts((prev) => ({ ...prev, [pairId]: (prev[pairId] ?? 0) + 1 }));
    try {
      await fn();
    } finally {
      setBusyPairCounts((prev) => {
        const nextCount = (prev[pairId] ?? 1) - 1;
        if (nextCount <= 0) {
          const { [pairId]: _removed, ...rest } = prev;
          return rest;
        }
        return { ...prev, [pairId]: nextCount };
      });
    }
  };

  const hasSyncedPairs = pairs.some((p) =>
    Boolean(
      p.last_sync_at ||
        snapshot.pair_meta?.[p.id]?.last_sync_at ||
        p.backup?.last_backup_at ||
        snapshot.pair_meta?.[p.id]?.last_backup_at
    )
  );
  const needsClockTick = hasSyncedPairs || Boolean(snapshot.paused_until);

  // Refrescar etiquetas de tiempo relativo y countdown de pausa cada 30 s solo si la ventana es visible
  useEffect(() => {
    if (!needsClockTick) return;
    let id: number | null = null;
    const start = () => {
      if (id === null) {
        id = window.setInterval(() => setTimeTick((tick) => tick + 1), 30000);
      }
    };
    const stop = () => {
      if (id !== null) {
        window.clearInterval(id);
        id = null;
      }
    };
    const onVisibility = () => {
      if (document.hidden) {
        stop();
      } else {
        setTimeTick((tick) => tick + 1);
        start();
      }
    };
    if (!document.hidden) start();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [needsClockTick]);

  const handleTogglePause = (pair: SyncPair) =>
    runPairAction(pair.id, async () => {
      try {
        await invoke("toggle_pair_pause", { pairId: pair.id, paused: !pair.paused });
        onRefresh();
      } catch (e) {
        showToast("error", String(e));
      }
    });

  const handleToggleProtectDeletes = (pair: SyncPair) =>
    runPairAction(pair.id, async () => {
      try {
        await invoke("update_sync_pair", {
          pairId: pair.id,
          name: pair.name,
          mode: pair.mode,
          protectDeletes: !pair.protect_deletes,
          excludes: pair.excludes,
          backup: pair.backup ?? null,
        });
        showToast(
          "info",
          !pair.protect_deletes
            ? t("folders.protect_on_toast", { name: pair.name })
            : t("folders.protect_off_toast", { name: pair.name })
        );
        onRefresh();
      } catch (e) {
        showToast("error", String(e));
      }
    });

  const handleRunBackupNow = (pair: SyncPair) =>
    runPairAction(pair.id, async () => {
      try {
        await invoke("run_pair_backup_now", { pairId: pair.id });
        showToast("info", t("backup.started_toast", { name: pair.name }));
      } catch (e) {
        showToast("error", String(e));
      }
    });

  const handleSyncNow = (pair: SyncPair, forceResync = false) =>
    runPairAction(pair.id, async () => {
      try {
        await invoke("sync_pair_now", { pairId: pair.id, forceResync });
      } catch (e) {
        showToast("error", String(e));
      }
    });

  const handleRemove = (pair: SyncPair) =>
    runPairAction(pair.id, async () => {
      try {
        await invoke("remove_sync_pair", { pairId: pair.id });
        setConfirmRemoveId(null);
        showToast("info", t("folders.unlinked_toast", { name: pair.name }));
        onRefresh();
      } catch (e) {
        showToast("error", String(e));
      }
    });

  const handleInspectFile = async (pair: SyncPair) => {
    try {
      const selected = await open({
        multiple: false,
        defaultPath: pair.local_path,
        title: t("folders.inspect_dialog_title", { name: pair.name }),
      });
      if (!selected || typeof selected !== "string") return;
      const explanation = await invoke<FileSyncExplanation>("inspect_why_not_synced", {
        pairId: pair.id,
        filePath: selected,
      });
      setInspectResult({ pairId: pair.id, explanation });
    } catch (e) {
      showToast("error", String(e));
    }
  };

  const handleOverrideContext = async () => {
    try {
      await invoke("override_context_pause_now");
      showToast("info", t("app.resume_forced_toast"));
    } catch (e) {
      showToast("error", t("folders.force_sync_error", { error: String(e) }));
    }
  };

  const handleResumeGlobal = async () => {
    try {
      await invoke("resume_all_sync");
    } catch (e) {
      showToast("error", t("folders.resume_error", { error: String(e) }));
    }
  };

  const safeOpenLocal = (path: string) => {
    openPath(path).catch((e) =>
      showToast("error", t("folders.open_folder_error", { error: String(e) }))
    );
  };

  const safeOpenDriveWeb = () => {
    openUrl("https://drive.google.com/drive/my-drive").catch((e) =>
      showToast("error", t("folders.open_drive_error", { error: String(e) }))
    );
  };

  const countdown = formatCountdown(snapshot.paused_until, lang);
  const isGloballyPaused = snapshot.global_paused || Boolean(snapshot.context_paused_reason);

  return (
    <div className="h-full overflow-y-auto p-6 md:p-8 space-y-5">
      {/* Encabezado */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">{t("folders.title")}</h2>
          <p className="text-xs text-black/60 dark:text-white/60 mt-0.5">
            {t("folders.subtitle")}
          </p>
        </div>
        <button type="button" onClick={onAddFolder} className="icloud-btn-primary shrink-0">
          <Plus className="w-4 h-4" />
          {t("folders.add_btn")}
        </button>
      </div>

      {/* Banners contextuales persistentes */}
      {snapshot.auth_expired && (
        <div className="icloud-card p-3.5 border-red-500/30 bg-red-500/[0.08] flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 text-xs text-red-700 dark:text-red-300 min-w-0">
            <AlertTriangle className="w-4 h-4 shrink-0" />
            <span>
              {t("folders.auth_expired_prefix")}
              <code>invalid_grant</code>
              {t("folders.auth_expired_suffix")}
            </span>
          </div>
          <button type="button" onClick={onOpenOAuthUpgrade} className="icloud-btn-primary text-xs py-1.5 shrink-0">
            {t("folders.reconnect_account")}
          </button>
        </div>
      )}

      {snapshot.unresolved_conflicts > 0 && (
        <div className="icloud-card p-3.5 border-amber-500/35 bg-amber-500/[0.08] flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 text-xs text-amber-800 dark:text-amber-200 min-w-0">
            <AlertTriangle className="w-4 h-4 shrink-0" />
            <span>
              <strong>
                {t("folders.conflicts_banner_strong", { count: snapshot.unresolved_conflicts })}
              </strong>{" "}
              {t("folders.conflicts_banner_tail")}
            </span>
          </div>
          <button type="button" onClick={onOpenConflicts} className="icloud-btn-primary text-xs py-1.5 shrink-0">
            {t("folders.resolve_conflicts")}
          </button>
        </div>
      )}

      {snapshot.context_paused_reason && (
        <div className="icloud-card p-3.5 border-blue-500/25 bg-blue-500/[0.06] flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 text-xs text-blue-800 dark:text-blue-200 min-w-0">
            <WifiOff className="w-4 h-4 shrink-0" />
            <span>{snapshot.context_paused_reason}</span>
          </div>
          <button type="button" onClick={handleOverrideContext} className="icloud-btn-secondary text-xs py-1.5 shrink-0">
            {t("folders.sync_anyway_now")}
          </button>
        </div>
      )}

      {snapshot.global_paused && (
        <div className="icloud-card p-3.5 border-black/10 dark:border-white/10 flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 text-xs text-black/75 dark:text-white/75 min-w-0">
            <Pause className="w-4 h-4 text-amber-500 shrink-0" />
            <span>
              {t("folders.global_paused", { countdown: countdown ? ` · ${countdown}` : "" })}
            </span>
          </div>
          <button type="button" onClick={handleResumeGlobal} className="icloud-btn-primary text-xs py-1.5 shrink-0">
            {t("folders.resume_now")}
          </button>
        </div>
      )}

      {/* Estado vacío */}
      {pairs.length === 0 ? (
        <div className="icloud-card p-12 text-center space-y-4">
          <div className="w-14 h-14 mx-auto rounded-2xl bg-[#007AFF]/10 text-[#007AFF] flex items-center justify-center">
            <Folder className="w-7 h-7" />
          </div>
          <div className="space-y-1">
            <h3 className="text-base font-semibold">{t("folders.empty_title")}</h3>
            <p className="text-xs text-black/55 dark:text-white/55 max-w-sm mx-auto">
              {t("folders.empty_desc")}
            </p>
          </div>
          <button type="button" onClick={onAddFolder} className="icloud-btn-primary">
            <Plus className="w-4 h-4" />
            {t("folders.empty_cta")}
          </button>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-3.5">
          {pairs.map((rawPair) => {
            const liveMeta = snapshot.pair_meta?.[rawPair.id];
            const pair: SyncPair = liveMeta
              ? {
                  ...rawPair,
                  last_sync_at: liveMeta.last_sync_at,
                  skipped_gdocs_count: liveMeta.skipped_gdocs_count,
                  skipped_excluded_count: liveMeta.skipped_excluded_count,
                  backup: rawPair.backup
                    ? {
                        ...rawPair.backup,
                        last_backup_at:
                          liveMeta.last_backup_at ?? rawPair.backup.last_backup_at,
                        last_backup_status:
                          liveMeta.last_backup_status ?? rawPair.backup.last_backup_status,
                      }
                    : rawPair.backup,
                }
              : rawPair;
            const rt = snapshot.pair_states[pair.id];
            return (
              <PairCard
                key={pair.id}
                pair={pair}
                runtime={rt}
                isGloballyPaused={isGloballyPaused}
                isCardBusy={(busyPairCounts[pair.id] ?? 0) > 0}
                confirmingRemove={confirmRemoveId === pair.id}
                inspectExplanation={
                  inspectResult?.pairId === pair.id ? inspectResult.explanation : null
                }
                onDismissInspect={() => setInspectResult(null)}
                onSyncNow={() => handleSyncNow(pair, false)}
                onForceResync={() => handleSyncNow(pair, true)}
                onRunBackupNow={() => handleRunBackupNow(pair)}
                onConfigureBackup={() =>
                  setEditingTarget({ pairId: pair.id, focusBackup: true })
                }
                onEdit={() => setEditingTarget({ pairId: pair.id, focusBackup: false })}
                onTogglePause={() => handleTogglePause(pair)}
                onToggleProtect={() => handleToggleProtectDeletes(pair)}
                onOpenLocal={() => safeOpenLocal(pair.local_path)}
                onOpenDriveWeb={safeOpenDriveWeb}
                onReconnectOAuth={onOpenOAuthUpgrade}
                onInspectWhy={() => handleInspectFile(pair)}
                onShowExcluded={() => setExcludedModalPairId(pair.id)}
                onReviewSafety={() => {
                  if (rt?.pending_approval) {
                    onOpenSafetyApproval(pair.id);
                  } else {
                    showToast("warn", t("folders.safety_missing_warn"));
                  }
                }}
                onRequestRemove={() => setConfirmRemoveId(pair.id)}
                onCancelRemove={() => setConfirmRemoveId(null)}
                onConfirmRemove={() => handleRemove(pair)}
              />
            );
          })}
        </div>
      )}

      <Suspense fallback={null}>
        {(() => {
          const editingRaw = editingTarget
            ? pairs.find((p) => p.id === editingTarget.pairId) ?? null
            : null;
          if (!editingRaw || !editingTarget) return null;
          const liveMeta = snapshot.pair_meta?.[editingRaw.id];
          const liveEditingPair: SyncPair =
            liveMeta && editingRaw.backup
              ? {
                  ...editingRaw,
                  backup: {
                    ...editingRaw.backup,
                    last_backup_at:
                      liveMeta.last_backup_at ?? editingRaw.backup.last_backup_at,
                    last_backup_status:
                      liveMeta.last_backup_status ?? editingRaw.backup.last_backup_status,
                  },
                }
              : editingRaw;
          return (
            <EditFolderModal
              pair={liveEditingPair}
              focusBackup={editingTarget.focusBackup}
              driveQuotaTotal={driveQuotaTotal}
              onClose={() => setEditingTarget(null)}
              onSaved={onRefresh}
              showToast={showToast}
            />
          );
        })()}

        {(() => {
          const exclRaw = excludedModalPairId
            ? pairs.find((p) => p.id === excludedModalPairId) ?? null
            : null;
          if (!exclRaw) return null;
          const liveMeta = snapshot.pair_meta?.[exclRaw.id];
          const liveExclPair: SyncPair = liveMeta
            ? {
                ...exclRaw,
                last_sync_at: liveMeta.last_sync_at,
                skipped_gdocs_count: liveMeta.skipped_gdocs_count,
                skipped_excluded_count: liveMeta.skipped_excluded_count,
              }
            : exclRaw;
          return (
            <ExcludedItemsModal
              pair={liveExclPair}
              onClose={() => setExcludedModalPairId(null)}
              onOpenEditExcludes={() =>
                setEditingTarget({ pairId: liveExclPair.id, focusBackup: false })
              }
            />
          );
        })()}
      </Suspense>
    </div>
  );
}

function PairCard({
  pair,
  runtime,
  isGloballyPaused,
  isCardBusy,
  confirmingRemove,
  inspectExplanation,
  onDismissInspect,
  onSyncNow,
  onForceResync,
  onRunBackupNow,
  onConfigureBackup,
  onEdit,
  onTogglePause,
  onToggleProtect,
  onOpenLocal,
  onOpenDriveWeb,
  onReconnectOAuth,
  onInspectWhy,
  onShowExcluded,
  onReviewSafety,
  onRequestRemove,
  onCancelRemove,
  onConfirmRemove,
}: {
  pair: SyncPair;
  runtime?: PairRuntimeState;
  isGloballyPaused: boolean;
  isCardBusy: boolean;
  confirmingRemove: boolean;
  inspectExplanation: FileSyncExplanation | null;
  onDismissInspect: () => void;
  onSyncNow: () => void;
  onForceResync: () => void;
  onRunBackupNow: () => void;
  onConfigureBackup: () => void;
  onEdit: () => void;
  onTogglePause: () => void;
  onToggleProtect: () => void;
  onOpenLocal: () => void;
  onOpenDriveWeb: () => void;
  onReconnectOAuth: () => void;
  onInspectWhy: () => void;
  onShowExcluded: () => void;
  onReviewSafety: () => void;
  onRequestRemove: () => void;
  onCancelRemove: () => void;
  onConfirmRemove: () => void;
}) {
  const { lang, t } = useI18n();
  const status: PairRuntimeStatus = runtime?.status ?? (pair.paused ? "paused" : "idle");
  const isSyncing = status === "syncing";
  const isQueued = status === "queued";
  const isApproval = status === "awaiting_approval";
  const backupEnabled = Boolean(pair.backup?.enabled && pair.backup.remote_path);
  const isBackupRunning = Boolean(runtime?.backup_running);

  const ModeIcon =
    pair.mode === "bidirectional"
      ? ArrowLeftRight
      : pair.mode === "download_mirror"
      ? ArrowLeft
      : ArrowRight;

  return (
    <div className="icloud-card p-4 space-y-3 transition-all">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-3 min-w-0 flex-1 basis-[17rem]">
          <div className="w-10 h-10 rounded-2xl bg-[#007AFF]/12 text-[#007AFF] flex items-center justify-center shrink-0 mt-0.5">
            <Folder className="w-5 h-5" />
          </div>
          <div className="min-w-0 flex-1 space-y-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <h3 className="text-[0.9375rem] font-semibold truncate max-w-full" title={pair.name}>
                {pair.name}
              </h3>
              <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-black/[0.05] dark:bg-white/[0.08] text-black/75 dark:text-white/80">
                <ModeIcon className="w-3 h-3" />
                {syncModeLabel(pair.mode, lang)}
              </span>
              {pair.protect_deletes && (
                <span
                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                  title={t("folders.no_deletes_tooltip")}
                >
                  <Shield className="w-3 h-3" />
                  {t("folders.no_deletes_badge")}
                </span>
              )}
              {backupEnabled && pair.backup && (
                <button
                  type="button"
                  onClick={onConfigureBackup}
                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-indigo-500/12 hover:bg-indigo-500/20 text-indigo-700 dark:text-indigo-300 transition cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
                  title={`${t("backup.edit_tip")} · Drive:/${pair.backup.remote_path}${
                    pair.backup.last_backup_status ? ` · ${pair.backup.last_backup_status}` : ""
                  }`}
                >
                  {isBackupRunning ? (
                    <Loader2 className="w-3 h-3 animate-spin" />
                  ) : (
                    <Archive className="w-3 h-3" />
                  )}
                  {isBackupRunning
                    ? t("backup.running_pill")
                    : pair.backup.last_backup_at
                    ? t("backup.badge_with_time", {
                        time: formatRelativeTime(pair.backup.last_backup_at, lang),
                      })
                    : t("backup.badge_scheduled")}
                </button>
              )}
              <StatusPill status={status} lastSyncAt={pair.last_sync_at} />
            </div>

            <p
              className="text-xs text-black/60 dark:text-white/60 truncate font-mono select-text"
              title={`${pair.local_path} ↔ Drive:/${pair.remote_path || t("common.root")}`}
            >
              {pair.local_path} ↔ Drive:/{pair.remote_path || t("common.root")}
            </p>

            {/* Pills de transparencia (Google Docs omitidos + archivos excluidos) */}
            <div className="flex flex-wrap items-center gap-2 pt-0.5">
              {pair.skipped_gdocs_count > 0 && (
                <button
                  type="button"
                  onClick={onOpenDriveWeb}
                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded-lg text-[0.6875rem] bg-blue-500/10 text-blue-700 dark:text-blue-300 hover:bg-blue-500/15 transition cursor-pointer"
                  title={t("folders.gdocs_tooltip")}
                >
                  {t("folders.gdocs_badge", { count: pair.skipped_gdocs_count })}
                  <ExternalLink className="w-3 h-3" />
                </button>
              )}
              {pair.skipped_excluded_count > 0 && (
                <button
                  type="button"
                  onClick={onShowExcluded}
                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded-lg text-[0.6875rem] bg-black/[0.06] hover:bg-black/[0.11] dark:bg-white/[0.08] dark:hover:bg-white/[0.14] text-black/70 dark:text-white/75 transition cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
                  title={t("folders.excluded_tooltip")}
                >
                  {t("folders.excluded_badge", { count: pair.skipped_excluded_count })}
                </button>
              )}
              <button
                type="button"
                onClick={onInspectWhy}
                className="inline-flex items-center gap-1 text-[0.6875rem] text-black/60 dark:text-white/60 hover:text-[#007AFF] transition cursor-pointer"
                title={t("folders.why_not_synced_tooltip")}
              >
                <HelpCircle className="w-3 h-3" />
                {t("folders.why_not_synced")}
              </button>
              <button
                type="button"
                onClick={onConfigureBackup}
                disabled={isCardBusy}
                className="inline-flex items-center gap-1 max-w-full text-[0.6875rem] text-indigo-600/85 dark:text-indigo-300/90 hover:text-indigo-700 dark:hover:text-indigo-200 hover:underline transition cursor-pointer disabled:opacity-40"
                title={
                  backupEnabled && pair.backup
                    ? `${t("backup.edit_tip")} (Drive:/${pair.backup.remote_path})`
                    : t("backup.configure_tip")
                }
              >
                <Archive className="w-3 h-3 shrink-0" />
                <span className="truncate">
                  {backupEnabled && pair.backup
                    ? t("backup.card_summary", {
                        path: pair.backup.remote_path,
                        freq:
                          pair.backup.schedule_kind === "weekly"
                            ? pair.backup.interval_value === 1
                              ? t("backup.schedule_weekly")
                              : `${t("backup.every_prefix")} ${pair.backup.interval_value} ${t(
                                  "backup.unit_week_many"
                                )}`
                            : pair.backup.interval_value === 1
                            ? t("backup.schedule_monthly")
                            : `${t("backup.every_prefix")} ${pair.backup.interval_value} ${t(
                                "backup.unit_month_many"
                              )}`,
                      })
                    : t("backup.configure_link")}
                </span>
              </button>
            </div>
          </div>
        </div>

        {/* Acciones rápidas */}
        <div className="flex items-center gap-1 shrink-0 ml-auto">
          <IconAction
            title={
              isGloballyPaused
                ? t("folders.action_sync_paused_tip")
                : isQueued
                ? t("folders.action_sync_queued_tip")
                : t("folders.action_sync_now_tip")
            }
            onClick={onSyncNow}
            disabled={isSyncing || isQueued || pair.paused || isGloballyPaused || isCardBusy}
          >
            <RefreshCw className={`w-4 h-4 ${isSyncing ? "animate-spin text-[#007AFF]" : ""}`} />
          </IconAction>
          <IconAction
            title={pair.paused ? t("folders.action_resume_tip") : t("folders.action_pause_tip")}
            onClick={onTogglePause}
            disabled={isCardBusy}
          >
            {pair.paused ? <Play className="w-4 h-4 text-emerald-600" /> : <Pause className="w-4 h-4" />}
          </IconAction>
          <IconAction
            title={
              pair.protect_deletes
                ? t("folders.action_protect_off_tip")
                : t("folders.action_protect_on_tip")
            }
            onClick={onToggleProtect}
            disabled={isCardBusy}
          >
            <Shield
              className={`w-4 h-4 ${pair.protect_deletes ? "text-emerald-500" : ""}`}
            />
          </IconAction>
          <IconAction
            title={
              backupEnabled
                ? isBackupRunning
                  ? t("backup.running_pill")
                  : t("backup.run_now_tip")
                : t("backup.configure_tip")
            }
            onClick={backupEnabled ? onRunBackupNow : onConfigureBackup}
            disabled={
              backupEnabled
                ? isBackupRunning || isGloballyPaused || isCardBusy
                : isCardBusy
            }
          >
            {isBackupRunning ? (
              <Loader2 className="w-4 h-4 animate-spin text-indigo-500" />
            ) : (
              <Archive
                className={`w-4 h-4 ${backupEnabled ? "text-indigo-500" : ""}`}
              />
            )}
          </IconAction>
          <IconAction title={t("folders.action_edit_tip")} onClick={onEdit} disabled={isCardBusy}>
            <SlidersHorizontal className="w-4 h-4" />
          </IconAction>
          <IconAction title={t("folders.action_open_local_tip")} onClick={onOpenLocal}>
            <FolderOpen className="w-4 h-4" />
          </IconAction>
          <IconAction
            title={t("folders.action_unlink_tip")}
            onClick={onRequestRemove}
            disabled={isCardBusy}
            danger
          >
            <Trash2 className="w-4 h-4" />
          </IconAction>
        </div>
      </div>

      {/* Progreso en vivo (aislado por useSyncExternalStore para 0 re-renders en el resto de la app) */}
      {isSyncing && (
        <PairProgressBar
          pairId={pair.id}
          fallbackMessage={runtime?.status_message ?? null}
        />
      )}

      {/* Alerta de Escudo Anti-Borrado */}
      {isApproval && (
        <div className="rounded-xl bg-amber-500/12 border border-amber-500/30 p-3 flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-start gap-2.5 text-xs text-amber-800 dark:text-amber-200 min-w-0 flex-1">
            <ShieldAlert className="w-4 h-4 shrink-0 mt-0.5" />
            <span>
              {runtime?.status_message ?? t("folders.safety_default_msg")}
            </span>
          </div>
          <button type="button" onClick={onReviewSafety} className="icloud-btn-primary text-xs py-1.5 shrink-0">
            {t("folders.review_deletes")}
          </button>
        </div>
      )}

      {/* Banner estructurado de error / recuperación / sin conexión */}
      {(status === "error" || status === "needs_resync" || status === "offline") &&
        (runtime?.last_error || runtime?.status_message) && (
          <PairErrorBanner
            status={status}
            error={runtime?.last_error ?? null}
            fallbackMessage={runtime?.status_message ?? null}
            onAction={(action) => {
              switch (action) {
                case "retry_sync":
                  onSyncNow();
                  break;
                case "force_resync":
                  onForceResync();
                  break;
                case "reconnect_oauth":
                case "upgrade_custom_oauth":
                  onReconnectOAuth();
                  break;
                case "open_drive_web":
                  onOpenDriveWeb();
                  break;
                case "open_local_folder":
                  onOpenLocal();
                  break;
              }
            }}
          />
        )}

      {runtime?.watcher_warning && (
        <div className="rounded-xl bg-amber-500/10 border border-amber-500/20 px-3 py-2 text-[0.6875rem] text-amber-800 dark:text-amber-200 select-text">
          {runtime.watcher_warning}
        </div>
      )}

      {/* Resultado del micro-inspector "¿Por qué no sincroniza?" */}
      {inspectExplanation && (
        <div
          className={`rounded-xl border px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-3 text-xs ${
            inspectExplanation.will_sync
              ? "bg-emerald-500/[0.08] border-emerald-500/25"
              : "bg-amber-500/[0.08] border-amber-500/25"
          }`}
        >
          <div className="flex items-start gap-2.5 min-w-0 flex-1">
            {inspectExplanation.will_sync ? (
              <CheckCircle2 className="w-4 h-4 text-emerald-600 dark:text-emerald-400 shrink-0 mt-0.5" />
            ) : (
              <AlertTriangle className="w-4 h-4 text-amber-600 dark:text-amber-400 shrink-0 mt-0.5" />
            )}
            <div className="space-y-1 min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <p className="font-medium truncate">
                  {inspectExplanation.file_path.split("/").pop()}
                </p>
                {inspectExplanation.matched_rule && (
                  <code className="px-1.5 py-0.5 rounded bg-black/[0.08] dark:bg-white/[0.12] font-mono text-[0.6875rem] select-text">
                    {inspectExplanation.matched_rule}
                  </code>
                )}
              </div>
              <p className="text-black/75 dark:text-white/75">{inspectExplanation.reason}</p>
            </div>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {!inspectExplanation.will_sync && inspectExplanation.matched_rule && (
              <button
                type="button"
                onClick={onEdit}
                className="icloud-btn-secondary text-xs py-1 px-2.5"
              >
                {t("folders.edit_excludes")}
              </button>
            )}
            <button
              type="button"
              onClick={onDismissInspect}
              className="text-xs text-[#007AFF] font-medium cursor-pointer"
            >
              {t("common.understood")}
            </button>
          </div>
        </div>
      )}

      {/* Confirmación segura de desvinculación */}
      {confirmingRemove && (
        <div className="rounded-xl bg-black/[0.04] dark:bg-white/[0.06] p-3 flex flex-wrap items-center justify-between gap-3 text-xs">
          <span>
            {t("folders.confirm_unlink_1")} <strong>{pair.name}</strong>
            {t("folders.confirm_unlink_2")} <strong>{t("folders.confirm_unlink_3")}</strong>.
          </span>
          <div className="flex items-center gap-2 shrink-0">
            <button type="button" onClick={onCancelRemove} className="icloud-btn-secondary text-xs py-1">
              {t("common.cancel")}
            </button>
            <button
              type="button"
              onClick={onConfirmRemove}
              className="px-3 py-1 rounded-xl text-xs font-medium bg-red-600 hover:bg-red-700 text-white cursor-pointer"
            >
              {t("folders.unlink_btn")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function PairErrorBanner({
  status,
  error,
  fallbackMessage,
  onAction,
}: {
  status: PairRuntimeStatus;
  error: StructuredError | null;
  fallbackMessage: string | null;
  onAction: (action: RecoveryAction) => void;
}) {
  const { t } = useI18n();
  const isAmber = status === "needs_resync";
  const isNeutral = status === "offline";
  const boxClass = isNeutral
    ? "bg-black/[0.04] dark:bg-white/[0.06] border-black/10 dark:border-white/10 text-black/75 dark:text-white/80"
    : isAmber
    ? "bg-amber-500/12 border-amber-500/30 text-amber-900 dark:text-amber-200"
    : "bg-red-500/10 border-red-500/25 text-red-700 dark:text-red-300";

  const actions: RecoveryAction[] =
    error?.actions && error.actions.length > 0
      ? error.actions
      : status === "needs_resync"
      ? ["force_resync"]
      : ["retry_sync"];

  const renderActionLabel = (a: RecoveryAction) => {
    switch (a) {
      case "retry_sync":
        return { label: t("folders.err_action_retry"), icon: <RefreshCw className="w-3.5 h-3.5" />, primary: false };
      case "force_resync":
        return { label: t("folders.err_action_resync"), icon: <RefreshCw className="w-3.5 h-3.5" />, primary: true };
      case "reconnect_oauth":
        return { label: t("folders.err_action_reconnect"), icon: <KeyRound className="w-3.5 h-3.5" />, primary: true };
      case "upgrade_custom_oauth":
        return { label: t("folders.err_action_upgrade"), icon: <Zap className="w-3.5 h-3.5" />, primary: true };
      case "open_drive_web":
        return { label: t("folders.err_action_drive_web"), icon: <ExternalLink className="w-3.5 h-3.5" />, primary: false };
      case "open_local_folder":
        return { label: t("folders.err_action_open_folder"), icon: <FolderOpen className="w-3.5 h-3.5" />, primary: false };
    }
  };

  return (
    <div className={`rounded-xl border p-3 space-y-2 text-xs ${boxClass}`}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-2 min-w-0 flex-1 select-text">
          {isNeutral ? (
            <CloudOff className="w-4 h-4 shrink-0 mt-0.5" />
          ) : (
            <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
          )}
          <div className="min-w-0 space-y-0.5">
            {error?.title && <p className="font-semibold">{error.title}</p>}
            <p className="break-words opacity-90">{error?.message ?? fallbackMessage}</p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-1.5 shrink-0">
          {actions.map((act) => {
            const cfg = renderActionLabel(act);
            return (
              <button
                key={act}
                type="button"
                onClick={() => onAction(act)}
                className={
                  cfg.primary
                    ? "icloud-btn-primary text-xs py-1.5 px-3"
                    : "icloud-btn-secondary text-xs py-1.5 px-3"
                }
              >
                {cfg.icon}
                {cfg.label}
              </button>
            );
          })}
        </div>
      </div>

      {error?.technical_detail && (
        <details className="text-[0.6875rem] opacity-80">
          <summary className="cursor-pointer font-medium hover:underline">
            {t("folders.err_tech_detail")}
          </summary>
          <pre className="mt-1.5 p-2 rounded-lg bg-black/[0.06] dark:bg-black/30 font-mono whitespace-pre-wrap break-all select-text">
            {error.technical_detail}
          </pre>
        </details>
      )}
    </div>
  );
}

function StatusPill({
  status,
  lastSyncAt,
}: {
  status: PairRuntimeStatus;
  lastSyncAt: string | null;
}) {
  const { lang, t } = useI18n();
  switch (status) {
    case "queued":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-[#007AFF]/10 text-[#007AFF]">
          <Clock className="w-3 h-3" />
          {t("folders.pill_queued")}
        </span>
      );
    case "syncing":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-[#007AFF]/12 text-[#007AFF]">
          <RefreshCw className="w-3 h-3 animate-spin" />
          {t("folders.pill_syncing")}
        </span>
      );
    case "awaiting_approval":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-amber-500/15 text-amber-700 dark:text-amber-300">
          <ShieldAlert className="w-3 h-3" />
          {t("folders.pill_approval")}
        </span>
      );
    case "paused":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-black/[0.06] dark:bg-white/[0.09] text-black/60 dark:text-white/60">
          <Pause className="w-3 h-3" />
          {t("folders.pill_paused")}
        </span>
      );
    case "paused_timed":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-amber-500/12 text-amber-700 dark:text-amber-300">
          <Clock className="w-3 h-3" />
          {t("folders.pill_paused_timed")}
        </span>
      );
    case "paused_context":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-blue-500/12 text-blue-700 dark:text-blue-300">
          <WifiOff className="w-3 h-3" />
          {t("folders.pill_paused_context")}
        </span>
      );
    case "offline":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-black/[0.06] dark:bg-white/[0.09] text-black/60 dark:text-white/60">
          <CloudOff className="w-3 h-3" />
          {t("folders.pill_offline")}
        </span>
      );
    case "needs_resync":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-amber-500/15 text-amber-700 dark:text-amber-300">
          <AlertTriangle className="w-3 h-3" />
          {t("folders.pill_needs_resync")}
        </span>
      );
    case "error":
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-red-500/12 text-red-600 dark:text-red-300">
          <AlertTriangle className="w-3 h-3" />
          {t("folders.pill_error")}
        </span>
      );
    default:
      if (!lastSyncAt) {
        return (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-black/[0.06] dark:bg-white/[0.09] text-black/65 dark:text-white/65">
            <Clock className="w-3 h-3" />
            {t("folders.pill_pending_first")}
          </span>
        );
      }
      return (
        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-emerald-500/12 text-emerald-700 dark:text-emerald-300">
          <CheckCircle2 className="w-3 h-3" />
          {t("folders.pill_synced", { time: formatRelativeTime(lastSyncAt, lang) })}
        </span>
      );
  }
}

function PairProgressBar({
  pairId,
  fallbackMessage,
}: {
  pairId: string;
  fallbackMessage: string | null;
}) {
  const { t } = useI18n();
  const stats = usePairLiveStats(pairId);
  const pct =
    stats && stats.total_bytes > 0
      ? Math.min(100, Math.round((stats.bytes / stats.total_bytes) * 100))
      : null;
  const liveTransferSpeed =
    stats?.transferring?.reduce((acc, item) => acc + (item.speed > 0 ? item.speed : 0), 0) ?? 0;
  const displaySpeed = liveTransferSpeed > 0 ? liveTransferSpeed : (stats?.speed ?? 0);
  const activeCount = stats?.transferring?.length ?? 0;
  const activeLabel = stats?.transferring?.[0]?.name
    ? activeCount > 1
      ? t("folders.transferring_multi", {
          name: stats.transferring[0].name,
          more: activeCount - 1,
        })
      : t("folders.transferring_single", { name: stats.transferring[0].name })
    : fallbackMessage ?? t("folders.analyzing_changes");

  return (
    <div className="rounded-xl bg-[#007AFF]/[0.06] border border-[#007AFF]/15 p-3 space-y-2">
      <div className="flex flex-wrap items-center justify-between text-xs gap-2">
        <span className="font-medium text-[#007AFF] truncate min-w-0" title={activeLabel}>
          {activeLabel}
        </span>
        <span className="text-black/65 dark:text-white/65 shrink-0 font-mono">
          {stats
            ? [
                stats.total_transfers > 0 ? `${stats.transfers}/${stats.total_transfers}` : null,
                displaySpeed > 0 ? formatSpeed(displaySpeed) : null,
                pct !== null ? `${pct}%` : null,
                formatEta(stats.eta) ? `ETA ${formatEta(stats.eta)}` : null,
              ]
                .filter(Boolean)
                .join(" · ") || t("folders.analyzing_short")
            : t("folders.analyzing_short")}
        </span>
      </div>
      <div className="h-1.5 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden">
        {pct !== null ? (
          <div
            className="h-full bg-[#007AFF] transition-all duration-300"
            style={{ width: `${pct}%` }}
          />
        ) : (
          <div className="h-full bg-[#007AFF] rounded-full gnusync-indeterminate-bar" />
        )}
      </div>
    </div>
  );
}

function IconAction({
  children,
  title,
  onClick,
  disabled,
  danger,
}: {
  children: React.ReactNode;
  title: string;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
}) {
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      onClick={onClick}
      disabled={disabled}
      className={`p-2 rounded-xl disabled:opacity-40 disabled:cursor-not-allowed transition cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF] ${
        danger
          ? "text-black/65 dark:text-white/70 hover:text-red-600 dark:hover:text-red-400 hover:bg-red-500/10"
          : "text-black/65 dark:text-white/70 hover:bg-black/[0.06] dark:hover:bg-white/[0.09]"
      }`}
    >
      {children}
    </button>
  );
}
