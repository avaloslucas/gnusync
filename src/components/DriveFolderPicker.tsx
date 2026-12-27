import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ChevronRight, Folder, FolderPlus, Loader2 } from "lucide-react";
import type { RemoteDirEntry } from "../types/gnusync";
import { useI18n } from "../i18n";

interface DriveFolderPickerProps {
  value: string;
  onChange: (nextPath: string) => void;
  onError?: (msg: string | null) => void;
  compact?: boolean;
}

export function DriveFolderPicker({
  value,
  onChange,
  onError,
  compact = false,
}: DriveFolderPickerProps) {
  const { t } = useI18n();
  const [dirs, setDirs] = useState<RemoteDirEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [localErr, setLocalErr] = useState<string | null>(null);
  const [newFolderName, setNewFolderName] = useState("");
  const [creating, setCreating] = useState(false);
  const reqSeqRef = useRef(0);
  const onErrorRef = useRef(onError);
  onErrorRef.current = onError;
  const tRef = useRef(t);
  tRef.current = t;

  useEffect(() => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setLocalErr(null);
    onErrorRef.current?.(null);

    invoke<RemoteDirEntry[]>("browse_remote_dirs", { parentPath: value })
      .then((list) => {
        if (seq !== reqSeqRef.current) return;
        setDirs(list);
      })
      .catch((e) => {
        if (seq !== reqSeqRef.current) return;
        const msg = tRef.current("add_folder.list_dirs_error", { error: String(e) });
        setLocalErr(msg);
        onErrorRef.current?.(msg);
      })
      .finally(() => {
        if (seq === reqSeqRef.current) {
          setLoading(false);
        }
      });
  }, [value]);

  const handleCreate = async () => {
    const clean = newFolderName.trim().replace(/^\/+|\/+$/g, "");
    if (!clean) return;
    setCreating(true);
    setLocalErr(null);
    onErrorRef.current?.(null);
    try {
      const target = value ? `${value}/${clean}` : clean;
      await invoke("create_drive_folder", { remotePath: target });
      setNewFolderName("");
      onChange(target);
    } catch (e) {
      const msg = String(e);
      setLocalErr(msg);
      onErrorRef.current?.(msg);
    } finally {
      setCreating(false);
    }
  };

  const breadcrumbs = value ? value.split("/").filter(Boolean) : [];

  return (
    <div className="space-y-2.5">
      {!onError && localErr && (
        <div className="rounded-xl bg-red-500/10 border border-red-500/25 px-3 py-2 text-xs text-red-700 dark:text-red-300 select-text">
          {localErr}
        </div>
      )}

      <div className="flex items-center gap-1 text-xs flex-wrap bg-black/[0.03] dark:bg-white/[0.05] px-3 py-2 rounded-xl">
        <button
          type="button"
          onClick={() => onChange("")}
          className="font-medium text-[#007AFF] hover:underline cursor-pointer"
        >
          {t("add_folder.my_drive")}
        </button>
        {breadcrumbs.map((seg, idx) => {
          const sub = breadcrumbs.slice(0, idx + 1).join("/");
          return (
            <span key={sub} className="inline-flex items-center gap-1">
              <ChevronRight className="w-3 h-3 opacity-50" />
              <button
                type="button"
                onClick={() => onChange(sub)}
                className="font-medium hover:underline cursor-pointer"
              >
                {seg}
              </button>
            </span>
          );
        })}
      </div>

      <div
        className={`${
          compact ? "h-[140px]" : "h-[clamp(140px,28vh,220px)]"
        } overflow-y-auto rounded-xl border border-black/10 dark:border-white/10 divide-y divide-black/[0.05] dark:divide-white/[0.06]`}
      >
        {loading ? (
          <div className="h-full flex items-center justify-center gap-2 text-xs text-black/50 dark:text-white/50">
            <Loader2 className="w-4 h-4 animate-spin" />
            {t("add_folder.loading_dirs")}
          </div>
        ) : dirs.length === 0 ? (
          <div className="h-full flex items-center justify-center text-xs text-black/45 dark:text-white/45 px-4 text-center">
            {t("add_folder.empty_dirs")}
          </div>
        ) : (
          dirs.map((dir) => (
            <button
              type="button"
              key={dir.path}
              onClick={() => onChange(dir.path)}
              className="w-full flex items-center justify-between px-3.5 py-2 text-left text-xs hover:bg-black/[0.04] dark:hover:bg-white/[0.06] transition cursor-pointer"
            >
              <span className="flex items-center gap-2.5 font-medium truncate">
                <Folder className="w-4 h-4 text-[#007AFF] shrink-0" />
                <span className="truncate">{dir.name}</span>
              </span>
              <ChevronRight className="w-3.5 h-3.5 opacity-45 shrink-0" />
            </button>
          ))
        )}
      </div>

      <div className="flex gap-2">
        <input
          value={newFolderName}
          onChange={(e) => setNewFolderName(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && newFolderName.trim() && !creating) {
              e.preventDefault();
              handleCreate();
            }
          }}
          placeholder={t("add_folder.new_folder_placeholder")}
          className="icloud-input text-xs"
        />
        <button
          type="button"
          disabled={creating || !newFolderName.trim()}
          onClick={handleCreate}
          className="icloud-btn-secondary shrink-0 text-xs"
        >
          {creating ? (
            <Loader2 className="w-3.5 h-3.5 animate-spin" />
          ) : (
            <FolderPlus className="w-3.5 h-3.5" />
          )}
          {t("common.create")}
        </button>
      </div>
    </div>
  );
}
