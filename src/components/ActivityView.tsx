import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  Archive,
  ArrowDownCircle,
  ArrowUpCircle,
  History,
  Loader2,
  RefreshCw,
  RotateCcw,
  Search,
  Trash2,
} from "lucide-react";
import { useAllLiveStats } from "../hooks/liveStatsStore";
import type { ActivityEntry, TrashItem } from "../types/gnusync";
import { formatBytes, formatRelativeTime, formatSpeed } from "../types/gnusync";
import { useI18n } from "../i18n";

interface ActivityViewProps {
  refreshKey?: string;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function ActivityView({ refreshKey, showToast }: ActivityViewProps) {
  const { lang, t } = useI18n();
  const [subTab, setSubTab] = useState<"history" | "trash">("history");
  const [activity, setActivity] = useState<ActivityEntry[]>([]);
  const [trash, setTrash] = useState<TrashItem[]>([]);
  const [filter, setFilter] = useState("all");
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [restoringId, setRestoringId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(true);
  const [loadedHistoryOnce, setLoadedHistoryOnce] = useState(false);
  const [loadedTrashOnce, setLoadedTrashOnce] = useState(false);
  const reqSeqRef = useRef(0);

  useEffect(() => {
    const t = window.setTimeout(() => setDebouncedQuery(query.trim()), 250);
    return () => window.clearTimeout(t);
  }, [query]);

  const historyQuery = subTab === "history" ? debouncedQuery : "";
  const historyFilter = subTab === "history" ? filter : "all";

  const loadData = useCallback(async () => {
    const seq = ++reqSeqRef.current;
    setRefreshing(true);
    try {
      if (subTab === "history") {
        const list = await invoke<ActivityEntry[]>("list_activity", {
          limit: 150,
          actionFilter: historyFilter === "all" ? null : historyFilter,
          query: historyQuery || null,
        });
        if (seq !== reqSeqRef.current) return;
        setActivity(list);
        setLoadedHistoryOnce(true);
      } else {
        const items = await invoke<TrashItem[]>("list_trash");
        if (seq !== reqSeqRef.current) return;
        setTrash(items);
        setLoadedTrashOnce(true);
      }
    } catch (e) {
      if (seq === reqSeqRef.current) {
        showToast("error", String(e));
      }
    } finally {
      if (seq === reqSeqRef.current) {
        setRefreshing(false);
      }
    }
  }, [subTab, historyFilter, historyQuery, showToast]);

  // Un solo efecto evita disparar 2 IPC `list_activity` en paralelo al montar o cambiar filtros
  const liveRefreshSignal = subTab === "history" ? refreshKey : undefined;
  useEffect(() => {
    loadData();
  }, [loadData, liveRefreshSignal]);

  const handleRestore = async (item: TrashItem) => {
    setRestoringId(item.id);
    try {
      const restored = await invoke<string>("restore_from_trash", { trashId: item.id });
      showToast("success", t("activity.restored_toast", { path: restored }));
      loadData();
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setRestoringId(null);
    }
  };

  const filteredTrash = useMemo(() => {
    if (!debouncedQuery) return trash;
    const q = debouncedQuery.toLowerCase();
    return trash.filter(
      (item) =>
        item.original_local_path.toLowerCase().includes(q) ||
        item.pair_name.toLowerCase().includes(q)
    );
  }, [trash, debouncedQuery]);

  return (
    <div className="h-full overflow-y-auto p-6 md:p-8 space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">{t("activity.title")}</h2>
          <p className="text-xs text-black/60 dark:text-white/60 mt-0.5">
            {t("activity.subtitle")}
          </p>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={loadData}
            disabled={refreshing}
            title={t("activity.refresh_title")}
            aria-label={t("activity.refresh_title")}
            className="icloud-btn-secondary py-1.5 px-2.5 text-xs"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${refreshing ? "animate-spin" : ""}`} />
          </button>
          <div className="inline-flex rounded-xl bg-black/[0.05] dark:bg-white/[0.08] p-1">
            <button
              type="button"
              onClick={() => setSubTab("history")}
              className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
                subTab === "history"
                  ? "bg-white dark:bg-[#2C2C2E] shadow-sm"
                  : "text-black/65 dark:text-white/65"
              }`}
            >
              <span className="inline-flex items-center gap-1.5">
                <History className="w-3.5 h-3.5" />
                {t("activity.tab_history")}
              </span>
            </button>
            <button
              type="button"
              onClick={() => setSubTab("trash")}
              className={`px-3 py-1.5 rounded-lg text-xs font-medium transition cursor-pointer ${
                subTab === "trash"
                  ? "bg-white dark:bg-[#2C2C2E] shadow-sm"
                  : "text-black/65 dark:text-white/65"
              }`}
            >
              <span className="inline-flex items-center gap-1.5">
                <RotateCcw className="w-3.5 h-3.5" />
                {t("activity.tab_trash")}
              </span>
            </button>
          </div>
        </div>
      </div>

      {/* Transferencias activas aisladas del historial (0 re-renders en la lista de 150 filas) */}
      <ActiveTransfersCard />

      {/* Buscador compartido entre Historial y Papelera */}
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative flex-1 min-w-52">
          <Search className="w-3.5 h-3.5 absolute left-3 top-1/2 -translate-y-1/2 text-black/50 dark:text-white/50" />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={
              subTab === "history"
                ? t("activity.search_history")
                : t("activity.search_trash")
            }
            aria-label={
              subTab === "history"
                ? t("activity.search_history")
                : t("activity.search_trash")
            }
            className="icloud-input pl-9 text-xs"
          />
        </div>

        {subTab === "history" && (
          <div className="flex flex-wrap gap-1">
            {[
              ["all", t("activity.filter_all")],
              ["uploaded", t("activity.filter_uploaded")],
              ["downloaded", t("activity.filter_downloaded")],
              ["backup", t("activity.filter_backup")],
              ["deleted", t("activity.filter_deleted")],
              ["conflict", t("activity.filter_conflict")],
              ["error", t("activity.filter_error")],
            ].map(([id, label]) => (
              <button
                type="button"
                key={id}
                onClick={() => setFilter(id)}
                className={`px-2.5 py-1.5 rounded-xl text-xs font-medium transition cursor-pointer ${
                  filter === id
                    ? "bg-[#007AFF] text-white"
                    : "bg-black/[0.05] dark:bg-white/[0.08] text-black/70 dark:text-white/75"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        )}
      </div>

      {subTab === "history" ? (
        <div className="icloud-card divide-y divide-black/[0.05] dark:divide-white/[0.06] overflow-hidden">
          {!loadedHistoryOnce && refreshing ? (
            <div className="p-10 flex items-center justify-center gap-2 text-xs text-black/60 dark:text-white/60">
              <Loader2 className="w-4 h-4 animate-spin" />
              {t("activity.loading_history")}
            </div>
          ) : activity.length === 0 ? (
            <div className="p-10 text-center text-xs text-black/60 dark:text-white/60">
              {t("activity.empty_history")}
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
                    <p className="font-medium truncate font-mono" title={item.file_path}>
                      {item.file_path}
                    </p>
                    <p
                      className="text-[0.6875rem] text-black/60 dark:text-white/60 truncate"
                      title={item.message ?? undefined}
                    >
                      {item.pair_name}
                      {item.size_bytes > 0 ? ` · ${formatBytes(item.size_bytes)}` : ""}
                      {item.message ? ` · ${item.message}` : ""}
                    </p>
                  </div>
                </div>
                <span className="text-[0.6875rem] text-black/60 dark:text-white/60 shrink-0">
                  {formatRelativeTime(item.created_at, lang)}
                </span>
              </div>
            ))
          )}
        </div>
      ) : (
        <div className="icloud-card divide-y divide-black/[0.05] dark:divide-white/[0.06] overflow-hidden">
          {!loadedTrashOnce && refreshing ? (
            <div className="p-10 flex items-center justify-center gap-2 text-xs text-black/60 dark:text-white/60">
              <Loader2 className="w-4 h-4 animate-spin" />
              {t("activity.loading_trash")}
            </div>
          ) : filteredTrash.length === 0 ? (
            <div className="p-10 text-center space-y-1.5">
              <RotateCcw className="w-6 h-6 mx-auto text-black/45 dark:text-white/45" />
              <p className="text-xs font-medium">
                {trash.length === 0
                  ? t("activity.empty_trash_title")
                  : t("activity.empty_trash_search")}
              </p>
              <p className="text-[0.6875rem] text-black/60 dark:text-white/60 max-w-sm mx-auto">
                {t("activity.empty_trash_desc")}
              </p>
            </div>
          ) : (
            filteredTrash.map((item) => (
              <div
                key={item.id}
                className="px-4 py-3 flex items-center justify-between gap-4 text-xs"
              >
                <div className="min-w-0 select-text">
                  <p className="font-medium truncate font-mono" title={item.original_local_path}>
                    {item.original_local_path}
                  </p>
                  <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
                    {item.pair_name} · {formatBytes(item.size_bytes)} ·{" "}
                    {t("activity.trash_backed_up", { time: formatRelativeTime(item.moved_at, lang) })}
                  </p>
                </div>
                <button
                  type="button"
                  disabled={restoringId === item.id}
                  onClick={() => handleRestore(item)}
                  className="icloud-btn-secondary text-xs py-1.5 shrink-0"
                >
                  {restoringId === item.id ? (
                    <>
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      {t("activity.restoring")}
                    </>
                  ) : (
                    <>
                      <RotateCcw className="w-3.5 h-3.5" />
                      {t("activity.restore")}
                    </>
                  )}
                </button>
              </div>
            ))
          )}
        </div>
      )}
    </div>
  );
}

function ActiveTransfersCard() {
  const { t } = useI18n();
  const liveStats = useAllLiveStats();
  const activeTransfers = Object.entries(liveStats).flatMap(([pairId, st]) =>
    st.transferring.map((item) => ({ pairId, ...item }))
  );

  if (activeTransfers.length === 0) return null;

  return (
    <div className="icloud-card p-4 space-y-3 border-[#007AFF]/25">
      <div className="flex items-center gap-2 text-xs font-semibold text-[#007AFF]">
        <RefreshCw className="w-3.5 h-3.5 animate-spin" />
        {t("activity.active_transfers", { count: activeTransfers.length })}
      </div>
      <div className="space-y-2.5">
        {activeTransfers.map((t, idx) => (
          <div key={`${t.pairId}-${t.name}-${idx}`} className="space-y-1">
            <div className="flex items-center justify-between text-xs">
              <span className="font-mono truncate" title={t.name}>
                {t.name}
              </span>
              <span className="text-black/60 dark:text-white/60 shrink-0 ml-2">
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
  );
}

function ActionBadgeIcon({ action }: { action: string }) {
  switch (action) {
    case "uploaded":
      return <ArrowUpCircle className="w-4 h-4 text-[#007AFF] shrink-0" />;
    case "downloaded":
      return <ArrowDownCircle className="w-4 h-4 text-emerald-500 shrink-0" />;
    case "backup":
      return <Archive className="w-4 h-4 text-indigo-500 shrink-0" />;
    case "deleted":
      return <Trash2 className="w-4 h-4 text-amber-500 shrink-0" />;
    case "error":
    case "conflict":
      return <AlertTriangle className="w-4 h-4 text-red-500 shrink-0" />;
    default:
      return <History className="w-4 h-4 text-black/55 dark:text-white/55 shrink-0" />;
  }
}
