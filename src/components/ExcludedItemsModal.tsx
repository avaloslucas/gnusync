import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  File as FileIcon,
  Folder,
  Info,
  Loader2,
  Search,
  SlidersHorizontal,
  X,
} from "lucide-react";
import type { ExcludedItemInfo, SyncPair } from "../types/gnusync";
import { useI18n } from "../i18n";

interface ExcludedItemsModalProps {
  pair: SyncPair;
  onClose: () => void;
  onOpenEditExcludes: () => void;
}

type SourceFilter = "all" | "folder" | "global" | "internal";

export function ExcludedItemsModal({
  pair,
  onClose,
  onOpenEditExcludes,
}: ExcludedItemsModalProps) {
  const { t } = useI18n();
  const tRef = useRef(t);
  tRef.current = t;
  const [items, setItems] = useState<ExcludedItemInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    invoke<ExcludedItemInfo[]>("list_excluded_items", { pairId: pair.id })
      .then((res) => {
        if (!cancelled) setItems(res);
      })
      .catch((e) => {
        if (!cancelled) setError(tRef.current("excluded.load_error", { error: String(e) }));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [pair.id]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return items.filter((item) => {
      if (sourceFilter !== "all" && item.source !== sourceFilter) return false;
      if (!q) return true;
      return (
        item.rel_path.toLowerCase().includes(q) ||
        item.rule.toLowerCase().includes(q)
      );
    });
  }, [items, query, sourceFilter]);

  const counts = useMemo(() => {
    let pairCount = 0;
    let globalCount = 0;
    let internalCount = 0;
    for (const it of items) {
      if (it.source === "folder") pairCount++;
      else if (it.source === "internal") internalCount++;
      else globalCount++;
    }
    return { pairCount, globalCount, internalCount };
  }, [items]);

  const sourceLabel = (src: string) => {
    switch (src) {
      case "folder":
        return t("excluded.source_folder");
      case "internal":
        return t("excluded.source_internal");
      default:
        return t("excluded.source_global");
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("excluded.aria", { name: pair.name })}
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-sm flex items-center justify-center p-4"
    >
      <div className="icloud-card w-full max-w-2xl p-5 sm:p-6 gap-4 shadow-2xl max-h-[90vh] flex flex-col">
        <div className="flex items-start justify-between gap-3 shrink-0">
          <div className="min-w-0">
            <h3 className="text-base font-semibold truncate">
              {t("excluded.title", { name: pair.name })}
              {!loading ? ` (${items.length})` : ""}
            </h3>
            <p className="text-xs text-black/60 dark:text-white/60 mt-0.5 font-mono truncate select-text">
              {pair.local_path}
            </p>
          </div>
          <button
            type="button"
            aria-label={t("common.close")}
            onClick={onClose}
            className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="rounded-xl bg-[#007AFF]/[0.07] border border-[#007AFF]/20 px-3.5 py-2.5 flex items-start gap-2.5 text-xs text-black/75 dark:text-white/80 shrink-0">
          <Info className="w-4 h-4 text-[#007AFF] shrink-0 mt-0.5" />
          <span>
            {t("excluded.info_1")} <strong>{t("excluded.info_strong")}</strong>
            {t("excluded.info_2")} <em>{t("excluded.info_edit")}</em> {t("excluded.info_or")}{" "}
            <em>{t("excluded.info_settings")}</em>.
          </span>
        </div>

        {/* Buscador y filtros por origen */}
        <div className="flex flex-wrap items-center gap-2 shrink-0">
          <div className="relative flex-1 min-w-44">
            <Search className="w-3.5 h-3.5 absolute left-3 top-1/2 -translate-y-1/2 text-black/50 dark:text-white/50" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("excluded.search_placeholder")}
              aria-label={t("excluded.search_placeholder")}
              className="icloud-input pl-9 pr-8 text-xs"
            />
            {query && (
              <button
                type="button"
                aria-label={t("excluded.clear_search_aria")}
                onClick={() => setQuery("")}
                className="absolute right-2.5 top-1/2 -translate-y-1/2 p-0.5 rounded hover:bg-black/10 dark:hover:bg-white/10 text-black/50 dark:text-white/50 cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            )}
          </div>
          <div className="flex flex-wrap gap-1">
            {(
              [
                ["all", t("excluded.filter_all", { count: items.length })],
                ["folder", t("excluded.filter_folder", { count: counts.pairCount })],
                ["global", t("excluded.filter_global", { count: counts.globalCount })],
                ["internal", t("excluded.filter_internal", { count: counts.internalCount })],
              ] as [SourceFilter, string][]
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                onClick={() => setSourceFilter(key)}
                className={`px-2.5 py-1.5 rounded-xl text-xs font-medium transition cursor-pointer ${
                  sourceFilter === key
                    ? "bg-[#007AFF] text-white"
                    : "bg-black/[0.05] dark:bg-white/[0.08] text-black/70 dark:text-white/75"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {/* Lista de elementos omitidos */}
        <div className="flex-1 min-h-[160px] overflow-y-auto rounded-xl border border-black/10 dark:border-white/10 divide-y divide-black/[0.05] dark:divide-white/[0.06] bg-black/[0.02] dark:bg-white/[0.02]">
          {loading ? (
            <div className="py-12 flex items-center justify-center gap-2 text-xs text-black/60 dark:text-white/60">
              <Loader2 className="w-4 h-4 animate-spin" />
              {t("excluded.loading")}
            </div>
          ) : error ? (
            <div className="p-4 text-xs text-red-700 dark:text-red-300 select-text">{error}</div>
          ) : filtered.length === 0 ? (
            <div className="py-10 text-center text-xs text-black/60 dark:text-white/60">
              {t("excluded.empty")}
            </div>
          ) : (
            filtered.map((item) => (
              <div
                key={`${item.is_dir ? "d" : "f"}:${item.rel_path}`}
                className="px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs"
              >
                <div className="flex items-center gap-2 min-w-0 flex-1 select-text">
                  {item.is_dir ? (
                    <Folder className="w-3.5 h-3.5 text-[#007AFF] shrink-0" />
                  ) : (
                    <FileIcon className="w-3.5 h-3.5 text-black/50 dark:text-white/50 shrink-0" />
                  )}
                  <span className="font-mono truncate" title={item.rel_path}>
                    {item.rel_path}
                    {item.is_dir ? "/" : ""}
                  </span>
                </div>
                <div className="flex items-center gap-1.5 shrink-0">
                  <code className="px-1.5 py-0.5 rounded bg-black/[0.07] dark:bg-white/[0.1] font-mono text-[0.6875rem] select-text">
                    {item.rule}
                  </code>
                  <span className="text-[0.6875rem] text-black/60 dark:text-white/60">
                    {sourceLabel(item.source)}
                  </span>
                </div>
              </div>
            ))
          )}
        </div>

        {!loading && !error && (items.length >= 500 || pair.skipped_excluded_count > items.length) && (
          <p className="text-[0.6875rem] text-black/60 dark:text-white/60 shrink-0">
            {t("excluded.showing_first", {
              shown: items.length,
              extra:
                pair.skipped_excluded_count > items.length
                  ? t("excluded.showing_extra", { total: pair.skipped_excluded_count })
                  : "",
            })}
          </p>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-black/[0.06] dark:border-white/[0.08] shrink-0">
          <button
            type="button"
            onClick={() => {
              onClose();
              onOpenEditExcludes();
            }}
            className="icloud-btn-secondary text-xs"
          >
            <SlidersHorizontal className="w-3.5 h-3.5" />
            {t("excluded.edit_folder_excludes")}
          </button>
          <button type="button" onClick={onClose} className="icloud-btn-primary text-xs">
            {t("common.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
