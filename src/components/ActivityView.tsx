import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowDownCircle,
  ArrowUpCircle,
  History,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
} from "lucide-react";
import type { ActivityEntry, SyncStats, TrashItem } from "../types/gnusync";
import { formatBytes, formatRelativeTime, formatSpeed } from "../types/gnusync";

interface ActivityViewProps {
  liveStats: Record<string, SyncStats>;
  refreshKey?: string;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function ActivityView({ liveStats, refreshKey, showToast }: ActivityViewProps) {
  const [subTab, setSubTab] = useState<"history" | "trash">("history");
  const [activity, setActivity] = useState<ActivityEntry[]>([]);
  const [trash, setTrash] = useState<TrashItem[]>([]);
  const [filter, setFilter] = useState("all");
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [restoringId, setRestoringId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    const t = window.setTimeout(() => setDebouncedQuery(query.trim()), 250);
    return () => window.clearTimeout(t);
  }, [query]);

  const loadData = useCallback(async () => {
    setRefreshing(true);
    try {
      if (subTab === "history") {
        const list = await invoke<ActivityEntry[]>("list_activity", {
          limit: 150,
          actionFilter: filter === "all" ? null : filter,
          query: debouncedQuery || null,
        });
        setActivity(list);
      } else {
        const items = await invoke<TrashItem[]>("list_trash");
        setTrash(items);
      }
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setRefreshing(false);
    }
  }, [subTab, filter, debouncedQuery, showToast]);

  useEffect(() => {
    loadData();
  }, [loadData, refreshKey]);

  const handleRestore = async (item: TrashItem) => {
    setRestoringId(item.id);
    try {
      const restored = await invoke<string>("restore_from_trash", { trashId: item.id });
      showToast("success", `Archivo restaurado en: ${restored}`);
      loadData();
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setRestoringId(null);
    }
  };

  const activeTransfers = Object.entries(liveStats).flatMap(([pairId, st]) =>
    st.transferring.map((t) => ({ pairId, ...t }))
  );

  return (
    <div className="h-full overflow-y-auto p-6 md:p-8 space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">Actividad y Papelera</h2>
          <p className="text-xs text-black/55 dark:text-white/55 mt-0.5">
            Transferencias en tiempo real, historial y restauración local en 1 clic.
          </p>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={loadData}
            disabled={refreshing}
            title="Actualizar lista"
            aria-label="Actualizar lista"
            className="icloud-btn-secondary py-1.5 px-2.5 text-xs"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${refreshing ? "animate-spin" : ""}`} />
          </button>
          <div className="inline-flex rounded-xl bg-black/[0.05] dark:bg-white/[0.08] p-1">
          <button
            onClick={() => setSubTab("history")}
            className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
              subTab === "history"
                ? "bg-white dark:bg-[#2C2C2E] shadow-sm"
                : "text-black/60 dark:text-white/60"
            }`}
          >
            <span className="inline-flex items-center gap-1.5">
              <History className="w-3.5 h-3.5" />
              Historial
            </span>
          </button>
          <button
            onClick={() => setSubTab("trash")}
            className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
              subTab === "trash"
                ? "bg-white dark:bg-[#2C2C2E] shadow-sm"
                : "text-black/60 dark:text-white/60"
            }`}
          >
            <span className="inline-flex items-center gap-1.5">
              <RotateCcw className="w-3.5 h-3.5" />
              Papelera de Recuperación
            </span>
          </button>
        </div>
        </div>
      </div>

      {/* Transferencias activas */}
      {activeTransfers.length > 0 && (
        <div className="icloud-card p-4 space-y-3 border-[#007AFF]/25">
          <div className="flex items-center gap-2 text-xs font-semibold text-[#007AFF]">
            <RefreshCw className="w-3.5 h-3.5 animate-spin" />
            Transferencias activas ({activeTransfers.length})
          </div>
          <div className="space-y-2.5">
            {activeTransfers.map((t, idx) => (
              <div key={`${t.pairId}-${t.name}-${idx}`} className="space-y-1">
                <div className="flex items-center justify-between text-xs">
                  <span className="font-mono truncate">{t.name}</span>
                  <span className="text-black/55 dark:text-white/55 shrink-0 ml-2">
                    {formatSpeed(t.speed)} · {t.percentage.toFixed(0)}%
                  </span>
                </div>
                <div className="h-1.5 rounded-full bg-black/[0.08] dark:bg-white/[0.1] overflow-hidden">
                  <div
                    className="h-full bg-[#007AFF] transition-all duration-300"
                    style={{ width: `${Math.min(100, t.percentage)}%` }}
                  />
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {subTab === "history" ? (
        <div className="space-y-3">
          {/* Filtros y búsqueda */}
          <div className="flex flex-wrap items-center gap-2">
            <div className="relative flex-1 min-w-52">
              <Search className="w-3.5 h-3.5 absolute left-3 top-1/2 -translate-y-1/2 text-black/40 dark:text-white/40" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Buscar archivo o carpeta…"
                className="icloud-input pl-9 text-xs"
              />
            </div>

            <div className="flex flex-wrap gap-1">
              {[
                ["all", "Todos"],
                ["uploaded", "Subidos"],
                ["downloaded", "Descargados"],
                ["deleted", "Eliminados"],
                ["conflict", "Conflictos"],
                ["error", "Errores"],
              ].map(([id, label]) => (
                <button
                  key={id}
                  onClick={() => setFilter(id)}
                  className={`px-2.5 py-1.5 rounded-xl text-xs font-medium transition cursor-pointer ${
                    filter === id
                      ? "bg-[#007AFF] text-white"
                      : "bg-black/[0.05] dark:bg-white/[0.08] text-black/65 dark:text-white/70"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="icloud-card divide-y divide-black/[0.05] dark:divide-white/[0.06] overflow-hidden">
            {activity.length === 0 ? (
              <div className="p-10 text-center text-xs text-black/50 dark:text-white/50">
                Todavía no hay eventos registrados con este filtro.
              </div>
            ) : (
              activity.map((item) => (
                <div
                  key={item.id}
                  className="px-4 py-3 flex items-center justify-between gap-4 text-xs"
                >
                  <div className="flex items-center gap-3 min-w-0">
                    <ActionBadgeIcon action={item.action} />
                    <div className="min-w-0 select-text">
                      <p className="font-medium truncate font-mono">{item.file_path}</p>
                      <p className="text-[0.6875rem] text-black/50 dark:text-white/50 truncate">
                        {item.pair_name}
                        {item.size_bytes > 0 ? ` · ${formatBytes(item.size_bytes)}` : ""}
                        {item.message ? ` · ${item.message}` : ""}
                      </p>
                    </div>
                  </div>
                  <span className="text-[0.6875rem] text-black/45 dark:text-white/45 shrink-0">
                    {formatRelativeTime(item.created_at)}
                  </span>
                </div>
              ))
            )}
          </div>
        </div>
      ) : (
        <div className="icloud-card divide-y divide-black/[0.05] dark:divide-white/[0.06] overflow-hidden">
          {trash.length === 0 ? (
            <div className="p-10 text-center space-y-1.5">
              <RotateCcw className="w-6 h-6 mx-auto text-black/35 dark:text-white/35" />
              <p className="text-xs font-medium">Tu Papelera de Recuperación está vacía</p>
              <p className="text-[0.6875rem] text-black/50 dark:text-white/50 max-w-sm mx-auto">
                Cualquier archivo local desplazado por una sincronización entrante o
                resolución de conflicto se resguarda automáticamente aquí para restaurarlo en 1 clic.
              </p>
            </div>
          ) : (
            trash.map((item) => (
              <div
                key={item.id}
                className="px-4 py-3 flex items-center justify-between gap-4 text-xs"
              >
                <div className="min-w-0">
                  <p className="font-medium truncate font-mono">
                    {item.original_local_path}
                  </p>
                  <p className="text-[0.6875rem] text-black/50 dark:text-white/50">
                    {item.pair_name} · {formatBytes(item.size_bytes)} · Resguardado{" "}
                    {formatRelativeTime(item.moved_at)}
                  </p>
                </div>
                <button
                  disabled={restoringId === item.id}
                  onClick={() => handleRestore(item)}
                  className="icloud-btn-secondary text-xs py-1.5 shrink-0"
                >
                  <RotateCcw className="w-3.5 h-3.5" />
                  Restaurar
                </button>
              </div>
            ))
          )}
        </div>
      )}
    </div>
  );
}

function ActionBadgeIcon({ action }: { action: string }) {
  switch (action) {
    case "uploaded":
      return <ArrowUpCircle className="w-4 h-4 text-[#007AFF] shrink-0" />;
    case "downloaded":
      return <ArrowDownCircle className="w-4 h-4 text-emerald-500 shrink-0" />;
    case "deleted":
      return <Trash2 className="w-4 h-4 text-amber-500 shrink-0" />;
    case "error":
    case "conflict":
      return <AlertTriangle className="w-4 h-4 text-red-500 shrink-0" />;
    default:
      return <History className="w-4 h-4 text-black/45 dark:text-white/45 shrink-0" />;
  }
}
