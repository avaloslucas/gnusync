import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Cloud,
  CloudOff,
  FolderSync,
  Pause,
  Play,
  RefreshCw,
  Settings,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  WifiOff,
  Zap,
  ChevronDown,
} from "lucide-react";
import type {
  AccountConfig,
  DriveProfile,
  GlobalSyncSnapshot,
  PauseDurationOption,
} from "../types/gnusync";
import { formatBytes, formatCountdown } from "../types/gnusync";
import { useI18n } from "../i18n";

export type NavTab = "folders" | "activity" | "settings";

interface SidebarProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
  account: AccountConfig;
  profile: DriveProfile | null;
  profileError: boolean;
  onRetryProfile: () => void;
  snapshot: GlobalSyncSnapshot;
  hasActivePairs: boolean;
  updateAvailableVersion?: string | null;
  onOpenUpdate?: () => void;
  onPauseGlobal: (dur: PauseDurationOption) => void;
  onResumeGlobal: () => void;
  onSyncAll: () => void;
  onOpenOAuthUpgrade: () => void;
  onStatusClick: () => void;
}

export const Sidebar = memo(function Sidebar({
  activeTab,
  onSelectTab,
  account,
  profile,
  profileError,
  onRetryProfile,
  snapshot,
  hasActivePairs,
  updateAvailableVersion = null,
  onOpenUpdate,
  onPauseGlobal,
  onResumeGlobal,
  onSyncAll,
  onOpenOAuthUpgrade,
  onStatusClick,
}: SidebarProps) {
  const { lang, t } = useI18n();
  const [pauseMenuOpen, setPauseMenuOpen] = useState(false);
  const [, setClockTick] = useState(0);
  const pauseMenuRef = useRef<HTMLDivElement>(null);

  // Cerrar menú desplegable de pausa al clic externo o pulsar Escape
  useEffect(() => {
    if (!pauseMenuOpen) return;
    const onMouseDown = (e: MouseEvent) => {
      if (pauseMenuRef.current && !pauseMenuRef.current.contains(e.target as Node)) {
        setPauseMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPauseMenuOpen(false);
    };
    window.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [pauseMenuOpen]);

  const isContextPaused = Boolean(snapshot.context_paused_reason);
  const isPaused = snapshot.global_paused || isContextPaused;

  // Cerrar el menú de pausa si el estado pasa a pausado (ej. desde el tray o D-Bus)
  useEffect(() => {
    if (isPaused && pauseMenuOpen) {
      setPauseMenuOpen(false);
    }
  }, [isPaused, pauseMenuOpen]);

  // Refrescar el contador regresivo de pausa cada 30 s solo si hay pausa temporal Y ventana visible
  useEffect(() => {
    if (!snapshot.paused_until) return;
    let id: number | null = null;
    const start = () => {
      if (id === null) {
        id = window.setInterval(() => setClockTick((t) => t + 1), 30000);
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
        setClockTick((t) => t + 1);
        start();
      }
    };
    if (!document.hidden) start();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [snapshot.paused_until]);

  const { syncingCount, approvalCount, errorCount, offlineCount, attentionCount } = useMemo(() => {
    let syncing = 0;
    let approval = 0;
    let errors = 0;
    let offline = 0;
    for (const s of Object.values(snapshot.pair_states)) {
      if (s.status === "syncing" || s.status === "queued") syncing++;
      else if (s.status === "awaiting_approval") approval++;
      else if (s.status === "error" || s.status === "needs_resync") errors++;
      else if (s.status === "offline") offline++;
    }
    return {
      syncingCount: syncing,
      approvalCount: approval,
      errorCount: errors,
      offlineCount: offline,
      attentionCount: errors + approval + snapshot.unresolved_conflicts,
    };
  }, [snapshot.pair_states, snapshot.unresolved_conflicts]);

  const used = profile?.quota.used ?? 0;
  const total = profile?.quota.total ?? 0;
  const trashed = profile?.quota.trashed ?? 0;
  const usedPct = total > 0 ? Math.min(100, (used / total) * 100) : 0;
  const trashedPct = total > 0 ? Math.min(100 - usedPct, (trashed / total) * 100) : 0;

  const countdown = formatCountdown(snapshot.paused_until, lang);
  const hasCriticalStatus =
    snapshot.auth_expired ||
    errorCount > 0 ||
    approvalCount > 0 ||
    snapshot.unresolved_conflicts > 0;

  return (
    <aside className="icloud-sidebar w-[clamp(220px,16rem,280px)] shrink-0 flex flex-col justify-between p-4 h-screen">
      <div className="space-y-5 overflow-y-auto min-h-0 pr-0.5">
        {/* Marca GNUSync + Perfil */}
        <div className="px-1.5 pt-1">
          <div className="flex items-center gap-2.5 mb-3">
            <div className="w-9 h-9 rounded-xl bg-gradient-to-b from-[#45ABFF] via-[#147AFA] to-[#0A4FD9] flex items-center justify-center shadow-sm shrink-0">
              <Cloud className="w-5 h-5 text-white" strokeWidth={2.2} />
            </div>
            <div className="min-w-0">
              <h1 className="text-[0.9375rem] font-semibold tracking-tight leading-tight">
                GNUSync
              </h1>
              <p
                className="text-[0.6875rem] text-black/60 dark:text-white/60 truncate"
                title={profile?.email ?? account.email ?? t("sidebar.connected_fallback")}
              >
                {profile?.email ?? account.email ?? t("sidebar.connected_fallback")}
              </p>
            </div>
          </div>

          {/* Badge API Propia vs Compartida */}
          {account.using_custom_oauth ? (
            <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-xl text-[0.6875rem] font-medium bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border border-emerald-500/20 max-w-full">
              <Zap className="w-3 h-3 shrink-0" />
              <span className="truncate">{t("sidebar.own_api_badge")}</span>
            </div>
          ) : (
            <button
              type="button"
              onClick={onOpenOAuthUpgrade}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-xl text-[0.6875rem] font-medium bg-amber-500/12 text-amber-700 dark:text-amber-300 border border-amber-500/25 hover:bg-amber-500/20 transition cursor-pointer max-w-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
              title={t("sidebar.shared_key_tooltip")}
            >
              <AlertTriangle className="w-3 h-3 shrink-0" />
              <span className="truncate">{t("sidebar.shared_key_badge")}</span>
            </button>
          )}
        </div>

        {/* Barra de almacenamiento estilo iCloud */}
        <div className="rounded-2xl bg-white/75 dark:bg-white/[0.05] border border-black/[0.06] dark:border-white/[0.07] p-3">
          <div className="flex items-center justify-between text-[0.6875rem] font-medium mb-2">
            <span className="text-black/75 dark:text-white/80">{t("sidebar.drive_storage")}</span>
            {total > 0 ? (
              <span className="text-black/60 dark:text-white/60">{usedPct.toFixed(0)}%</span>
            ) : (
              <span className="text-black/50 dark:text-white/50">—</span>
            )}
          </div>
          <div
            className="h-2 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden flex"
            title={
              total > 0
                ? t("sidebar.storage_tooltip", {
                    used: formatBytes(used),
                    trashed:
                      trashed > 0
                        ? t("sidebar.storage_tooltip_trashed", { trashed: formatBytes(trashed) })
                        : "",
                    total: formatBytes(total),
                  })
                : undefined
            }
          >
            <div
              className="h-full bg-[#007AFF] transition-all duration-500"
              style={{ width: `${usedPct}%` }}
            />
            {trashedPct > 0.5 && (
              <div
                className="h-full bg-amber-400 transition-all duration-500"
                style={{ width: `${trashedPct}%` }}
                title={t("sidebar.drive_trash_tooltip", { trashed: formatBytes(trashed) })}
              />
            )}
          </div>
          <div className="flex items-center justify-between gap-2 text-[0.6875rem] text-black/60 dark:text-white/60 mt-1.5">
            <span className="truncate">
              {total > 0
                ? t("sidebar.storage_used_of", {
                    used: formatBytes(used),
                    total: formatBytes(total),
                  })
                : profileError
                ? t("sidebar.quota_unavailable")
                : t("sidebar.quota_loading")}
            </span>
            {profileError && total === 0 && (
              <button
                type="button"
                onClick={onRetryProfile}
                className="text-[#007AFF] hover:underline font-medium cursor-pointer shrink-0"
              >
                {t("common.retry")}
              </button>
            )}
          </div>
        </div>

        {/* Navegación */}
        <nav className="space-y-1" aria-label={t("sidebar.nav_aria")}>
          <NavButton
            active={activeTab === "folders"}
            onClick={() => onSelectTab("folders")}
            icon={<FolderSync className="w-4 h-4" />}
            label={t("sidebar.nav_folders")}
            badge={attentionCount > 0 ? attentionCount : undefined}
            badgeTone={errorCount > 0 || snapshot.auth_expired ? "red" : "amber"}
          />
          <NavButton
            active={activeTab === "activity"}
            onClick={() => onSelectTab("activity")}
            icon={<Activity className="w-4 h-4" />}
            label={t("sidebar.nav_activity")}
            badge={syncingCount > 0 ? syncingCount : undefined}
            badgeTone="blue"
          />
          <NavButton
            active={activeTab === "settings"}
            onClick={() => onSelectTab("settings")}
            icon={<Settings className="w-4 h-4" />}
            label={t("sidebar.nav_settings")}
          />
        </nav>
      </div>

      {/* Footer de estado y pausa con temporizador (prioridad consistente con Tray) */}
      <div className="space-y-2 pt-3 border-t border-black/[0.06] dark:border-white/[0.07]">
        {updateAvailableVersion && onOpenUpdate && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="w-full flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-xl text-xs font-medium bg-[#007AFF]/12 text-[#007AFF] hover:bg-[#007AFF]/18 transition cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <span className="inline-flex items-center gap-1.5 truncate">
              <Sparkles className="w-3.5 h-3.5 shrink-0" />
              {t("sidebar.update_to", { version: updateAvailableVersion })}
            </span>
          </button>
        )}
        {(() => {
          const statusBody = snapshot.auth_expired ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-red-500 shrink-0" />
              <span className="font-medium text-red-600 dark:text-red-400 truncate">
                {t("sidebar.status_auth_expired")}
              </span>
            </>
          ) : errorCount > 0 ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-red-500 shrink-0" />
              <span className="font-medium text-red-600 dark:text-red-400 truncate">
                {errorCount === 1
                  ? t("sidebar.status_errors_one")
                  : t("sidebar.status_errors_many", { count: errorCount })}
              </span>
            </>
          ) : approvalCount > 0 ? (
            <>
              <ShieldAlert className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="font-medium text-amber-700 dark:text-amber-300 truncate">
                {t("sidebar.status_approval", { count: approvalCount })}
              </span>
            </>
          ) : snapshot.unresolved_conflicts > 0 ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="font-medium text-amber-700 dark:text-amber-300 truncate">
                {t("sidebar.status_conflicts", { count: snapshot.unresolved_conflicts })}
              </span>
            </>
          ) : syncingCount > 0 ? (
            <>
              <RefreshCw className="w-3.5 h-3.5 text-[#007AFF] animate-spin shrink-0" />
              <span className="font-medium text-[#007AFF] truncate">
                {t("sidebar.status_syncing", { count: syncingCount })}
              </span>
            </>
          ) : offlineCount > 0 ? (
            <>
              <CloudOff className="w-3.5 h-3.5 text-black/60 dark:text-white/60 shrink-0" />
              <span className="text-black/70 dark:text-white/70 truncate">
                {t("sidebar.status_offline")}
              </span>
            </>
          ) : isContextPaused && !snapshot.global_paused ? (
            <>
              <WifiOff className="w-3.5 h-3.5 text-blue-500 shrink-0" />
              <span className="text-black/70 dark:text-white/70 truncate">
                {t("sidebar.status_smart_pause")}
              </span>
            </>
          ) : isPaused ? (
            <>
              <Pause className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="text-black/70 dark:text-white/70 truncate">
                {countdown
                  ? t("sidebar.status_paused_countdown", { countdown })
                  : t("sidebar.status_paused")}
              </span>
            </>
          ) : (
            <>
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
              <span className="text-black/70 dark:text-white/70 truncate">
                {t("sidebar.status_up_to_date")}
              </span>
            </>
          );

          if (hasCriticalStatus) {
            return (
              <button
                type="button"
                onClick={onStatusClick}
                title={snapshot.context_paused_reason ?? t("sidebar.status_click_hint")}
                className="w-full flex items-center gap-2 px-1.5 py-1 rounded-lg text-xs text-left transition hover:bg-black/[0.05] dark:hover:bg-white/[0.07] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
              >
                {statusBody}
              </button>
            );
          }
          return (
            <div
              title={snapshot.context_paused_reason ?? undefined}
              className="w-full flex items-center gap-2 px-1.5 py-1 rounded-lg text-xs text-left cursor-default"
            >
              {statusBody}
            </div>
          );
        })()}

        <div className="flex items-center gap-1.5 relative">
          <button
            type="button"
            onClick={onSyncAll}
            disabled={isPaused || !hasActivePairs}
            className="icloud-btn-secondary flex-1 py-1.5 text-xs"
            title={
              isPaused
                ? t("sidebar.sync_disabled_paused")
                : !hasActivePairs
                ? t("sidebar.sync_disabled_empty")
                : t("sidebar.sync_all_title")
            }
          >
            <RefreshCw className="w-3.5 h-3.5" />
            {t("sidebar.sync_btn")}
          </button>

          {isPaused ? (
            <button
              type="button"
              onClick={onResumeGlobal}
              className="icloud-btn-primary py-1.5 px-3 text-xs"
              aria-label={
                isContextPaused && !snapshot.global_paused
                  ? t("sidebar.resume_override_aria")
                  : t("sidebar.resume_aria")
              }
              title={
                isContextPaused && !snapshot.global_paused
                  ? t("sidebar.resume_override_title")
                  : t("sidebar.resume_aria")
              }
            >
              <Play className="w-3.5 h-3.5" />
            </button>
          ) : (
            <div ref={pauseMenuRef} className="relative">
              <button
                type="button"
                onClick={() => setPauseMenuOpen((v) => !v)}
                aria-haspopup="menu"
                aria-expanded={pauseMenuOpen}
                aria-label={t("sidebar.pause_timer_aria")}
                className="icloud-btn-secondary py-1.5 px-2.5 text-xs"
                title={t("sidebar.pause_timer_aria")}
              >
                <Pause className="w-3.5 h-3.5" />
                <ChevronDown className="w-3 h-3 opacity-60" />
              </button>

              {pauseMenuOpen && (
                <div
                  role="menu"
                  className="absolute bottom-full mb-2 right-0 w-48 rounded-xl bg-white dark:bg-[#2C2C2E] border border-black/10 dark:border-white/10 shadow-xl py-1 z-50"
                >
                  {(
                    [
                      ["minutes30", t("sidebar.pause_30m")],
                      ["hour1", t("sidebar.pause_1h")],
                      ["until_tomorrow", t("sidebar.pause_tomorrow")],
                      ["indefinite", t("sidebar.pause_indef")],
                    ] as [PauseDurationOption, string][]
                  ).map(([opt, label]) => (
                    <button
                      key={opt}
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setPauseMenuOpen(false);
                        onPauseGlobal(opt);
                      }}
                      className="w-full text-left px-3 py-2 text-xs hover:bg-black/[0.05] dark:hover:bg-white/[0.08] transition cursor-pointer focus-visible:outline-none focus-visible:bg-black/[0.08] dark:focus-visible:bg-white/[0.12]"
                    >
                      {label}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>

        {account.keyring_backed && (
          <div className="flex items-center gap-1.5 px-1.5 pt-1 text-[0.6875rem] text-black/60 dark:text-white/60">
            <ShieldCheck className="w-3 h-3 text-emerald-500 shrink-0" />
            <span className="truncate">{t("sidebar.keyring_encrypted")}</span>
          </div>
        )}
      </div>
    </aside>
  );
});

function NavButton({
  active,
  onClick,
  icon,
  label,
  badge,
  badgeTone = "blue",
}: {
  active: boolean;
  onClick: () => void;
  icon: React.ReactNode;
  label: string;
  badge?: number;
  badgeTone?: "blue" | "amber" | "red";
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      className={`w-full flex items-center justify-between px-3 py-2 rounded-xl text-[0.8125rem] font-medium transition cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF] ${
        active
          ? "bg-[#007AFF] text-white shadow-sm"
          : "text-black/75 dark:text-white/80 hover:bg-black/[0.05] dark:hover:bg-white/[0.06]"
      }`}
    >
      <span className="flex items-center gap-2.5 min-w-0">
        {icon}
        <span className="truncate">{label}</span>
      </span>
      {badge !== undefined && badge > 0 && (
        <span
          className={`px-1.5 py-0.5 rounded-full text-[0.625rem] font-semibold shrink-0 ${
            active
              ? "bg-white/25 text-white"
              : badgeTone === "red"
              ? "bg-red-500/20 text-red-700 dark:text-red-300"
              : badgeTone === "amber"
              ? "bg-amber-500/20 text-amber-700 dark:text-amber-300"
              : "bg-[#007AFF]/15 text-[#007AFF]"
          }`}
        >
          {badge}
        </span>
      )}
    </button>
  );
}
