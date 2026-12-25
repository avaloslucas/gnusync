import { useState } from "react";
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

export type NavTab = "folders" | "activity" | "settings";

interface SidebarProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
  account: AccountConfig;
  profile: DriveProfile | null;
  profileError: boolean;
  onRetryProfile: () => void;
  snapshot: GlobalSyncSnapshot;
  onPauseGlobal: (dur: PauseDurationOption) => void;
  onResumeGlobal: () => void;
  onSyncAll: () => void;
  onOpenOAuthUpgrade: () => void;
}

export function Sidebar({
  activeTab,
  onSelectTab,
  account,
  profile,
  profileError,
  onRetryProfile,
  snapshot,
  onPauseGlobal,
  onResumeGlobal,
  onSyncAll,
  onOpenOAuthUpgrade,
}: SidebarProps) {
  const [pauseMenuOpen, setPauseMenuOpen] = useState(false);

  const states = Object.values(snapshot.pair_states);
  const syncingCount = states.filter((s) => s.status === "syncing" || s.status === "queued").length;
  const approvalCount = states.filter((s) => s.status === "awaiting_approval").length;
  const errorCount = states.filter(
    (s) => s.status === "error" || s.status === "needs_resync"
  ).length;
  const offlineCount = states.filter((s) => s.status === "offline").length;
  const attentionCount = errorCount + approvalCount + snapshot.unresolved_conflicts;

  const used = profile?.quota.used ?? 0;
  const total = profile?.quota.total ?? 0;
  const trashed = profile?.quota.trashed ?? 0;
  const usedPct = total > 0 ? Math.min(100, (used / total) * 100) : 0;
  const trashedPct = total > 0 ? Math.min(100 - usedPct, (trashed / total) * 100) : 0;

  const isPaused = snapshot.global_paused || Boolean(snapshot.context_paused_reason);
  const countdown = formatCountdown(snapshot.paused_until);

  return (
    <aside className="icloud-sidebar w-[clamp(220px,16rem,280px)] shrink-0 flex flex-col justify-between p-4 h-screen">
      <div className="space-y-5 overflow-y-auto min-h-0 pr-0.5">
        {/* Marca GNUSync + Perfil */}
        <div className="px-1.5 pt-1">
          <div className="flex items-center gap-2.5 mb-3">
            <div className="w-9 h-9 rounded-xl bg-gradient-to-b from-[#45ABFF] via-[#147AFA] to-[#0A4FD9] flex items-center justify-center shadow-sm">
              <Cloud className="w-5 h-5 text-white" strokeWidth={2.2} />
            </div>
            <div className="min-w-0">
              <h1 className="text-[0.9375rem] font-semibold tracking-tight leading-tight">
                GNUSync
              </h1>
              <p className="text-[0.6875rem] text-black/50 dark:text-white/50 truncate">
                {profile?.email ?? account.email ?? "Google Drive conectado"}
              </p>
            </div>
          </div>

          {/* Badge API Propia vs Compartida */}
          {account.using_custom_oauth ? (
            <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border border-emerald-500/20">
              <Zap className="w-3 h-3" />
              API Propia · Velocidad completa
            </div>
          ) : (
            <button
              onClick={onOpenOAuthUpgrade}
              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium bg-amber-500/12 text-amber-700 dark:text-amber-300 border border-amber-500/25 hover:bg-amber-500/20 transition cursor-pointer"
              title="Configurá tus credenciales de Google Cloud para eliminar límites de velocidad"
            >
              <AlertTriangle className="w-3 h-3" />
              Clave compartida · Mejorar
            </button>
          )}
        </div>

        {/* Barra de almacenamiento estilo iCloud */}
        <div className="rounded-2xl bg-white/70 dark:bg-white/[0.05] border border-black/[0.06] dark:border-white/[0.07] p-3">
          <div className="flex items-center justify-between text-[0.6875rem] font-medium mb-2">
            <span className="text-black/70 dark:text-white/75">Almacenamiento Drive</span>
            {total > 0 ? (
              <span className="text-black/50 dark:text-white/50">{usedPct.toFixed(0)}%</span>
            ) : (
              <span className="text-black/40 dark:text-white/40">—</span>
            )}
          </div>
          <div className="h-2 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden flex">
            <div
              className="h-full bg-[#007AFF] transition-all duration-500"
              style={{ width: `${usedPct}%` }}
            />
            {trashedPct > 0.5 && (
              <div
                className="h-full bg-amber-400 transition-all duration-500"
                style={{ width: `${trashedPct}%` }}
              />
            )}
          </div>
          <div className="flex items-center justify-between gap-2 text-[0.6875rem] text-black/50 dark:text-white/50 mt-1.5">
            <span>
              {total > 0
                ? `${formatBytes(used)} de ${formatBytes(total)} usados`
                : profileError
                ? "Cuota no disponible"
                : "Consultando cuota…"}
            </span>
            {profileError && total === 0 && (
              <button
                type="button"
                onClick={onRetryProfile}
                className="text-[#007AFF] hover:underline font-medium cursor-pointer shrink-0"
              >
                Reintentar
              </button>
            )}
          </div>
        </div>

        {/* Navegación */}
        <nav className="space-y-1">
          <NavButton
            active={activeTab === "folders"}
            onClick={() => onSelectTab("folders")}
            icon={<FolderSync className="w-4 h-4" />}
            label="Carpetas"
            badge={attentionCount > 0 ? attentionCount : undefined}
            badgeTone={errorCount > 0 || snapshot.auth_expired ? "red" : "amber"}
          />
          <NavButton
            active={activeTab === "activity"}
            onClick={() => onSelectTab("activity")}
            icon={<Activity className="w-4 h-4" />}
            label="Actividad y Papelera"
            badge={syncingCount > 0 ? syncingCount : undefined}
            badgeTone="blue"
          />
          <NavButton
            active={activeTab === "settings"}
            onClick={() => onSelectTab("settings")}
            icon={<Settings className="w-4 h-4" />}
            label="Ajustes"
          />
        </nav>
      </div>

      {/* Footer de estado y pausa con temporizador (prioridad consistente con Tray) */}
      <div className="space-y-2 pt-3 border-t border-black/[0.06] dark:border-white/[0.07]">
        <div className="flex items-center gap-2 px-1.5 text-xs">
          {snapshot.auth_expired ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-red-500 shrink-0" />
              <span className="font-medium text-red-600 dark:text-red-400 truncate">
                Sesión expirada
              </span>
            </>
          ) : errorCount > 0 ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-red-500 shrink-0" />
              <span className="font-medium text-red-600 dark:text-red-400 truncate">
                {errorCount === 1 ? "1 carpeta con error" : `${errorCount} carpetas con error`}
              </span>
            </>
          ) : approvalCount > 0 ? (
            <>
              <ShieldAlert className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="font-medium text-amber-700 dark:text-amber-300 truncate">
                Revisión de seguridad ({approvalCount})
              </span>
            </>
          ) : snapshot.unresolved_conflicts > 0 ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="font-medium text-amber-700 dark:text-amber-300 truncate">
                {snapshot.unresolved_conflicts} conflicto(s) pendiente(s)
              </span>
            </>
          ) : syncingCount > 0 ? (
            <>
              <RefreshCw className="w-3.5 h-3.5 text-[#007AFF] animate-spin shrink-0" />
              <span className="font-medium text-[#007AFF] truncate">
                Sincronizando {syncingCount}…
              </span>
            </>
          ) : offlineCount > 0 ? (
            <>
              <CloudOff className="w-3.5 h-3.5 text-black/55 dark:text-white/55 shrink-0" />
              <span className="text-black/65 dark:text-white/65 truncate">
                Sin conexión a Drive
              </span>
            </>
          ) : isPaused ? (
            <>
              <Pause className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="text-black/65 dark:text-white/65 truncate">
                {countdown ? `Pausado · ${countdown}` : "Sincronización pausada"}
              </span>
            </>
          ) : (
            <>
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
              <span className="text-black/65 dark:text-white/65 truncate">
                Todo al día
              </span>
            </>
          )}
        </div>

        <div className="flex items-center gap-1.5 relative">
          <button
            onClick={onSyncAll}
            className="icloud-btn-secondary flex-1 py-1.5 text-xs"
            title="Sincronizar todas las carpetas activas ahora"
          >
            <RefreshCw className="w-3.5 h-3.5" />
            Sincronizar
          </button>

          {isPaused ? (
            <button
              onClick={onResumeGlobal}
              className="icloud-btn-primary py-1.5 px-3 text-xs"
              title="Reanudar sincronización"
            >
              <Play className="w-3.5 h-3.5" />
            </button>
          ) : (
            <div className="relative">
              <button
                onClick={() => setPauseMenuOpen((v) => !v)}
                className="icloud-btn-secondary py-1.5 px-2.5 text-xs"
                title="Pausar con temporizador"
              >
                <Pause className="w-3.5 h-3.5" />
                <ChevronDown className="w-3 h-3 opacity-60" />
              </button>

              {pauseMenuOpen && (
                <div className="absolute bottom-full mb-2 right-0 w-48 rounded-xl bg-white dark:bg-[#2C2C2E] border border-black/10 dark:border-white/10 shadow-xl py-1 z-50">
                  {(
                    [
                      ["minutes30", "Pausar 30 minutos"],
                      ["hour1", "Pausar 1 hora"],
                      ["until_tomorrow", "Hasta mañana (8:00)"],
                      ["indefinite", "Pausar indefinidamente"],
                    ] as [PauseDurationOption, string][]
                  ).map(([opt, label]) => (
                    <button
                      key={opt}
                      onClick={() => {
                        setPauseMenuOpen(false);
                        onPauseGlobal(opt);
                      }}
                      className="w-full text-left px-3 py-2 text-xs hover:bg-black/[0.05] dark:hover:bg-white/[0.08] transition cursor-pointer"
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
          <div className="flex items-center gap-1.5 px-1.5 pt-1 text-[0.625rem] text-black/45 dark:text-white/45">
            <ShieldCheck className="w-3 h-3 text-emerald-500" />
            <span>Cifrado con GNOME Keyring</span>
          </div>
        )}
      </div>
    </aside>
  );
}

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
      onClick={onClick}
      className={`w-full flex items-center justify-between px-3 py-2 rounded-xl text-[0.8125rem] font-medium transition cursor-pointer ${
        active
          ? "bg-[#007AFF] text-white shadow-sm"
          : "text-black/75 dark:text-white/80 hover:bg-black/[0.05] dark:hover:bg-white/[0.06]"
      }`}
    >
      <span className="flex items-center gap-2.5">
        {icon}
        {label}
      </span>
      {badge !== undefined && badge > 0 && (
        <span
          className={`px-1.5 py-0.5 rounded-full text-[0.625rem] font-semibold ${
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
