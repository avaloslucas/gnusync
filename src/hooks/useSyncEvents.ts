import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  BootstrapPayload,
  DriveProfile,
  GlobalSyncSnapshot,
  OAuthClientCredentials,
  SyncStats,
  ThemeMode,
} from "../types/gnusync";

export function useGNUSync() {
  const [bootstrap, setBootstrap] = useState<BootstrapPayload | null>(null);
  const [bootstrapError, setBootstrapError] = useState<string | null>(null);
  const [profile, setProfile] = useState<DriveProfile | null>(null);
  const [profileError, setProfileError] = useState(false);
  const [liveStats, setLiveStats] = useState<Record<string, SyncStats>>({});
  const [detectedOAuthJson, setDetectedOAuthJson] = useState<OAuthClientCredentials | null>(null);
  const [toast, setToast] = useState<{ kind: "info" | "success" | "warn" | "error"; text: string } | null>(null);
  const [loading, setLoading] = useState(true);

  const showToast = useCallback(
    (kind: "info" | "success" | "warn" | "error", text: string) => {
      setToast({ kind, text });
    },
    []
  );

  const dismissToast = useCallback(() => setToast(null), []);

  useEffect(() => {
    if (!toast) return;
    const ms = toast.kind === "error" ? 9000 : 5000;
    const t = setTimeout(() => setToast(null), ms);
    return () => clearTimeout(t);
  }, [toast]);

  const fetchProfile = useCallback(async () => {
    setProfileError(false);
    try {
      const p = await invoke<DriveProfile>("get_drive_account_profile");
      setProfile(p);
    } catch {
      setProfileError(true);
    }
  }, []);

  const refreshBootstrap = useCallback(async () => {
    setBootstrapError(null);
    try {
      const data = await invoke<BootstrapPayload>("get_bootstrap");
      setBootstrap(data);
      if (data.config.account) {
        fetchProfile();
      } else {
        setProfile(null);
        setProfileError(false);
      }
    } catch (e) {
      const msg = `Error cargando GNUSync: ${String(e)}`;
      setBootstrapError(msg);
      showToast("error", msg);
    } finally {
      setLoading(false);
    }
  }, [fetchProfile, showToast]);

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
    refreshBootstrap();

    const unlistenState = listen<GlobalSyncSnapshot>("gnusync:state", (ev) => {
      setBootstrap((prev) => (prev ? { ...prev, snapshot: ev.payload } : prev));
      // Limpiar stats de pares que ya no estén en syncing
      setLiveStats((prev) => {
        const next = { ...prev };
        for (const [pid, st] of Object.entries(ev.payload.pair_states)) {
          if (st.status !== "syncing") {
            delete next[pid];
          }
        }
        return next;
      });
    });

    const unlistenStats = listen<{ pair_id: string; stats: SyncStats }>("gnusync:stats", (ev) => {
      setLiveStats((prev) => ({ ...prev, [ev.payload.pair_id]: ev.payload.stats }));
    });

    const unlistenOAuth = listen<OAuthClientCredentials>("gnusync:oauth-json-detected", (ev) => {
      setDetectedOAuthJson(ev.payload);
      showToast("success", "¡Credenciales de Google Cloud detectadas automáticamente en Descargas!");
    });

    const unlistenTray = listen<string>("gnusync:tray-unavailable", (ev) => {
      showToast("warn", ev.payload);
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
    liveStats,
    detectedOAuthJson,
    clearDetectedOAuthJson: () => setDetectedOAuthJson(null),
    toast,
    showToast,
    dismissToast,
    loading,
    refreshBootstrap,
  };
}
