import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { pruneInactiveLiveStats, setPairLiveStats } from "./liveStatsStore";
import { useI18n } from "../i18n";
import type {
  BootstrapPayload,
  DriveProfile,
  GlobalSettings,
  GlobalSyncSnapshot,
  OAuthClientCredentials,
  SyncStats,
  ThemeMode,
} from "../types/gnusync";

export interface ToastItem {
  id: number;
  kind: "info" | "success" | "warn" | "error";
  text: string;
}

const PROFILE_TTL_MS = 5 * 60 * 1000;

export function useGNUSync() {
  const { setLangLocal, t } = useI18n();
  const tRef = useRef(t);
  tRef.current = t;
  const [bootstrap, setBootstrap] = useState<BootstrapPayload | null>(null);
  const [bootstrapError, setBootstrapError] = useState<string | null>(null);
  const [profile, setProfile] = useState<DriveProfile | null>(null);
  const [profileError, setProfileError] = useState(false);
  const [detectedOAuthJson, setDetectedOAuthJson] = useState<OAuthClientCredentials | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [loading, setLoading] = useState(true);

  const nextToastId = useRef(1);
  const toastTimersRef = useRef<Map<number, number>>(new Map());
  const lastProfileFetchAt = useRef(0);
  const lastAccountKey = useRef<string | null>(null);

  const dismissToast = useCallback((id: number) => {
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const showToast = useCallback(
    (kind: "info" | "success" | "warn" | "error", text: string) => {
      const id = nextToastId.current++;
      setToasts((prev) => {
        const deduped = prev.filter((item) => item.text !== text);
        const kept = deduped.slice(-2);
        const keptIds = new Set(kept.map((item) => item.id));
        for (const old of prev) {
          if (!keptIds.has(old.id)) {
            const timer = toastTimersRef.current.get(old.id);
            if (timer !== undefined) {
              window.clearTimeout(timer);
              toastTimersRef.current.delete(old.id);
            }
          }
        }
        return [...kept, { id, kind, text }];
      });
      const ms = kind === "error" ? 9000 : 5000;
      const timer = window.setTimeout(() => {
        toastTimersRef.current.delete(id);
        setToasts((prev) => prev.filter((item) => item.id !== id));
      }, ms);
      toastTimersRef.current.set(id, timer);
    },
    []
  );

  useEffect(() => {
    const timers = toastTimersRef.current;
    return () => {
      for (const timer of timers.values()) {
        window.clearTimeout(timer);
      }
      timers.clear();
    };
  }, []);

  const clearDetectedOAuthJson = useCallback(() => {
    setDetectedOAuthJson(null);
  }, []);

  const fetchProfile = useCallback(async () => {
    setProfileError(false);
    try {
      const p = await invoke<DriveProfile>("get_drive_account_profile");
      setProfile(p);
      lastProfileFetchAt.current = Date.now();
    } catch {
      setProfileError(true);
    }
  }, []);

  const refreshBootstrap = useCallback(
    async (forceProfile = false) => {
      setBootstrapError(null);
      try {
        const data = await invoke<BootstrapPayload>("get_bootstrap");
        setBootstrap(data);
        if (data.config.settings.language) {
          setLangLocal(data.config.settings.language);
        }
        const acc = data.config.account;
        if (acc) {
          const accKey = `${acc.email ?? ""}|${acc.connected_at}`;
          const accountChanged = lastAccountKey.current !== accKey;
          const stale = Date.now() - lastProfileFetchAt.current > PROFILE_TTL_MS;
          lastAccountKey.current = accKey;
          if (forceProfile || accountChanged || stale) {
            fetchProfile();
          }
        } else {
          lastAccountKey.current = null;
          lastProfileFetchAt.current = 0;
          setProfile(null);
          setProfileError(false);
        }
      } catch (e) {
        const msg = tRef.current("app.load_error", { error: String(e) });
        setBootstrapError(msg);
        showToast("error", msg);
      } finally {
        setLoading(false);
      }
    },
    [fetchProfile, setLangLocal, showToast]
  );

  const patchLocalSettings = useCallback((partial: Partial<GlobalSettings>) => {
    setBootstrap((prev) =>
      prev
        ? {
            ...prev,
            config: {
              ...prev.config,
              settings: { ...prev.config.settings, ...partial },
            },
          }
        : prev
    );
  }, []);

  // Aplicar tema Light / Dark / System
  const applyTheme = useCallback((mode: ThemeMode) => {
    const root = document.documentElement;
    const prefersDark = window.matchMedia("(prefers-color-scheme: dark)").matches;
    const useDark = mode === "dark" || (mode === "system" && prefersDark);
    root.classList.toggle("dark", useDark);
  }, []);

  useEffect(() => {
    const theme = bootstrap?.config.settings.theme ?? "system";
    applyTheme(theme);
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = () => applyTheme(theme);
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, [bootstrap?.config.settings.theme, applyTheme]);

  useEffect(() => {
    refreshBootstrap(true);

    const unlistenState = listen<GlobalSyncSnapshot>("gnusync:state", (ev) => {
      setBootstrap((prev) => (prev ? { ...prev, snapshot: ev.payload } : prev));
      pruneInactiveLiveStats(ev.payload.pair_states);
    });

    const unlistenStats = listen<{ pair_id: string; stats: SyncStats }>("gnusync:stats", (ev) => {
      setPairLiveStats(ev.payload.pair_id, ev.payload.stats);
    });

    const unlistenOAuth = listen<OAuthClientCredentials>("gnusync:oauth-json-detected", (ev) => {
      setDetectedOAuthJson(ev.payload);
      showToast("success", tRef.current("app.oauth_detected_toast"));
    });

    const unlistenTray = listen<string>("gnusync:tray-unavailable", () => {
      showToast("warn", tRef.current("app.tray_unavailable_toast"));
    });

    return () => {
      unlistenState.then((fn) => fn());
      unlistenStats.then((fn) => fn());
      unlistenOAuth.then((fn) => fn());
      unlistenTray.then((fn) => fn());
    };
  }, [refreshBootstrap, showToast]);

  return {
    bootstrap,
    bootstrapError,
    profile,
    profileError,
    retryProfile: fetchProfile,
    detectedOAuthJson,
    clearDetectedOAuthJson,
    toasts,
    showToast,
    dismissToast,
    loading,
    refreshBootstrap,
    patchLocalSettings,
  };
}
