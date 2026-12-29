import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  AlertTriangle,
  BatteryCharging,
  Bell,
  Download,
  ExternalLink,
  Gauge,
  Globe,
  Info,
  KeyRound,
  Laptop,
  Loader2,
  LogOut,
  Mail,
  RefreshCw,
  RotateCcw,
  Save,
  ShieldCheck,
  Sparkles,
  Trash2,
  Wifi,
  X,
  Zap,
} from "lucide-react";
import { version as appVersion } from "../../package.json";
import { UI_SCALE_MAX, UI_SCALE_MIN } from "../hooks/useUiScale";
import type {
  AccountConfig,
  AppImageIntegrationStatus,
  AppLanguage,
  GlobalSettings,
  SecretBackendInfo,
  ThemeMode,
  UninstallDataPathInfo,
  UpdateInfo,
} from "../types/gnusync";
import { formatBytes } from "../types/gnusync";
import { useI18n } from "../i18n";

const DEFAULT_GLOBAL_EXCLUDES = [
  ".git/**",
  "node_modules/**",
  "target/**",
  ".DS_Store",
  "Thumbs.db",
  "*.tmp",
  "*.part",
  "*.partial",
  "*.crdownload",
  ".goutputstream-*",
  ".~lock.*",
  "~$*",
  ".gnusync-trash/**",
];

type NumericFieldKey =
  | "low_battery_threshold"
  | "transfers"
  | "remote_poll_secs"
  | "max_delete_count"
  | "max_delete_percent"
  | "trash_retention_days";

const NUMERIC_BOUNDS: Record<NumericFieldKey, { min: number; max: number; fallback: number }> = {
  low_battery_threshold: { min: 5, max: 90, fallback: 15 },
  transfers: { min: 1, max: 16, fallback: 8 },
  remote_poll_secs: { min: 10, max: 300, fallback: 20 },
  max_delete_count: { min: 1, max: 5000, fallback: 10 },
  max_delete_percent: { min: 1, max: 100, fallback: 15 },
  trash_retention_days: { min: 1, max: 365, fallback: 30 },
};

function clampInt(raw: string, bounds: { min: number; max: number; fallback: number }): number {
  const n = Number.parseInt(raw.trim(), 10);
  if (!Number.isFinite(n)) return bounds.fallback;
  return Math.max(bounds.min, Math.min(bounds.max, n));
}

function makeNumericStrings(s: GlobalSettings): Record<NumericFieldKey, string> {
  return {
    low_battery_threshold: String(s.low_battery_threshold),
    transfers: String(s.transfers),
    remote_poll_secs: String(s.remote_poll_secs),
    max_delete_count: String(s.max_delete_count),
    max_delete_percent: String(s.max_delete_percent),
    trash_retention_days: String(s.trash_retention_days),
  };
}

interface SettingsViewProps {
  account: AccountConfig;
  settings: GlobalSettings;
  secretsInfo: SecretBackendInfo;
  integration: AppImageIntegrationStatus;
  traySupported: boolean;
  uiScale: number;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onResetScale: () => void;
  onDirtyChange?: (dirty: boolean) => void;
  onSaved: () => void;
  onPatchLocalSettings: (partial: Partial<GlobalSettings>) => void;
  onChangeLanguage: (lang: AppLanguage) => Promise<void>;
  onOpenOAuthUpgrade: () => void;
  onDisconnected: () => void;
  updateInfo: UpdateInfo | null;
  checkingUpdates: boolean;
  onCheckUpdates: () => void;
  onOpenUpdateModal: () => void;
  showToast: (kind: "info" | "success" | "warn" | "error", text: string) => void;
}

export function SettingsView({
  account,
  settings,
  secretsInfo,
  integration,
  traySupported,
  uiScale,
  onZoomIn,
  onZoomOut,
  onResetScale,
  onDirtyChange,
  onSaved,
  onPatchLocalSettings,
  onChangeLanguage,
  onOpenOAuthUpgrade,
  onDisconnected,
  updateInfo,
  checkingUpdates,
  onCheckUpdates,
  onOpenUpdateModal,
  showToast,
}: SettingsViewProps) {
  const { lang, t } = useI18n();
  const [draft, setDraft] = useState<GlobalSettings>(settings);
  const [numText, setNumText] = useState<Record<NumericFieldKey, string>>(() =>
    makeNumericStrings(settings)
  );
  const [liveIntegration, setLiveIntegration] = useState<AppImageIntegrationStatus>(integration);
  const [excludesText, setExcludesText] = useState(settings.global_excludes.join("\n"));
  const [saving, setSaving] = useState(false);
  const [autostartBusy, setAutostartBusy] = useState(false);
  const [setupBusy, setSetupBusy] = useState(false);
  const [uninstallMode, setUninstallMode] = useState<"keep" | "wipe" | null>(null);
  const [confirmDisconnect, setConfirmDisconnect] = useState(false);
  const [disconnecting, setDisconnecting] = useState(false);
  const [showUninstallModal, setShowUninstallModal] = useState(false);
  const [uninstallDataPaths, setUninstallDataPaths] = useState<UninstallDataPathInfo[]>([]);
  const [loadingUninstallPreview, setLoadingUninstallPreview] = useState(false);

  // Sincronizar cambios externos de settings SIN pisar ediciones en curso del usuario
  const isDirtyRef = useRef(false);
  useEffect(() => {
    if (!isDirtyRef.current) {
      setDraft(settings);
      setNumText(makeNumericStrings(settings));
      setExcludesText(settings.global_excludes.join("\n"));
    } else {
      // Mantener sincronizados los ajustes de aplicación instantánea
      setDraft((prev) => ({
        ...prev,
        autostart: settings.autostart,
        theme: settings.theme,
        language: settings.language,
        ui_scale: settings.ui_scale,
      }));
    }
  }, [settings]);

  useEffect(() => {
    setLiveIntegration(integration);
  }, [integration]);

  // Re-detectar estado real en disco al abrir Ajustes o al volver el foco a la ventana
  useEffect(() => {
    const refreshStatus = () => {
      invoke<AppImageIntegrationStatus>("get_appimage_integration_status")
        .then(setLiveIntegration)
        .catch(() => {});
    };
    refreshStatus();
    window.addEventListener("focus", refreshStatus);
    return () => window.removeEventListener("focus", refreshStatus);
  }, []);

  const handleToggleAutostart = async (enabled: boolean) => {
    setAutostartBusy(true);
    setDraft((prev) => ({ ...prev, autostart: enabled }));
    try {
      await invoke<boolean>("set_autostart", { enabled });
      onPatchLocalSettings({ autostart: enabled });
      showToast(
        "success",
        enabled ? t("settings.autostart_on_toast") : t("settings.autostart_off_toast")
      );
    } catch (e) {
      setDraft((prev) => ({ ...prev, autostart: !enabled }));
      showToast("error", t("settings.autostart_error", { error: String(e) }));
    } finally {
      setAutostartBusy(false);
    }
  };

  const handleSelectTheme = async (theme: ThemeMode) => {
    const prevTheme = draft.theme;
    setDraft((prev) => ({ ...prev, theme }));
    onPatchLocalSettings({ theme });
    try {
      await invoke<ThemeMode>("set_theme", { theme });
    } catch (e) {
      setDraft((prev) => ({ ...prev, theme: prevTheme }));
      onPatchLocalSettings({ theme: prevTheme });
      showToast("error", t("settings.theme_error", { error: String(e) }));
    }
  };

  const handleSelectLanguage = async (nextLang: AppLanguage) => {
    setDraft((prev) => ({ ...prev, language: nextLang }));
    await onChangeLanguage(nextLang);
  };

  const handleNumChange = (key: NumericFieldKey, val: string) => {
    setNumText((prev) => ({ ...prev, [key]: val }));
    const parsed = Number.parseInt(val.trim(), 10);
    if (Number.isFinite(parsed)) {
      setDraft((prev) => ({ ...prev, [key]: parsed }));
    }
  };

  const handleNumBlur = (key: NumericFieldKey) => {
    const clamped = clampInt(numText[key], NUMERIC_BOUNDS[key]);
    setNumText((prev) => ({ ...prev, [key]: String(clamped) }));
    setDraft((prev) => ({ ...prev, [key]: clamped }));
  };

  const isDirty = useMemo(() => {
    const parsedDraftExcludes = excludesText
      .split("\n")
      .map((s) => s.trim())
      .filter(Boolean);
    const eff = (k: NumericFieldKey) => clampInt(numText[k], NUMERIC_BOUNDS[k]);
    return (
      (draft.bandwidth_limit?.trim() || null) !== (settings.bandwidth_limit?.trim() || null) ||
      draft.drive_chunk_size !== settings.drive_chunk_size ||
      eff("transfers") !== settings.transfers ||
      eff("remote_poll_secs") !== settings.remote_poll_secs ||
      eff("max_delete_count") !== settings.max_delete_count ||
      eff("max_delete_percent") !== settings.max_delete_percent ||
      eff("trash_retention_days") !== settings.trash_retention_days ||
      draft.pause_on_metered !== settings.pause_on_metered ||
      draft.pause_on_low_battery !== settings.pause_on_low_battery ||
      eff("low_battery_threshold") !== settings.low_battery_threshold ||
      draft.notify_on_conflicts !== settings.notify_on_conflicts ||
      parsedDraftExcludes.length !== settings.global_excludes.length ||
      parsedDraftExcludes.some((rule, idx) => rule !== settings.global_excludes[idx])
    );
  }, [draft, numText, excludesText, settings]);

  isDirtyRef.current = isDirty;

  useEffect(() => {
    onDirtyChange?.(isDirty);
    return () => {
      onDirtyChange?.(false);
    };
  }, [isDirty, onDirtyChange]);

  const handleDiscard = () => {
    setDraft(settings);
    setNumText(makeNumericStrings(settings));
    setExcludesText(settings.global_excludes.join("\n"));
  };

  const handleSave = useCallback(async () => {
    setSaving(true);
    try {
      const clampedNums = {
        low_battery_threshold: clampInt(
          numText.low_battery_threshold,
          NUMERIC_BOUNDS.low_battery_threshold
        ),
        transfers: clampInt(numText.transfers, NUMERIC_BOUNDS.transfers),
        remote_poll_secs: clampInt(numText.remote_poll_secs, NUMERIC_BOUNDS.remote_poll_secs),
        max_delete_count: clampInt(numText.max_delete_count, NUMERIC_BOUNDS.max_delete_count),
        max_delete_percent: clampInt(
          numText.max_delete_percent,
          NUMERIC_BOUNDS.max_delete_percent
        ),
        trash_retention_days: clampInt(
          numText.trash_retention_days,
          NUMERIC_BOUNDS.trash_retention_days
        ),
      };
      const updated: GlobalSettings = {
        ...draft,
        ...clampedNums,
        language: lang,
        ui_scale: uiScale,
        bandwidth_limit: draft.bandwidth_limit?.trim() || null,
        global_excludes: excludesText
          .split("\n")
          .map((s) => s.trim())
          .filter(Boolean),
      };
      await invoke("save_settings", { settings: updated });
      isDirtyRef.current = false;
      onDirtyChange?.(false);
      onPatchLocalSettings(updated);
      setNumText(makeNumericStrings(updated));
      showToast("success", t("settings.saved_toast"));
      onSaved();
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setSaving(false);
    }
  }, [draft, excludesText, lang, numText, onDirtyChange, onPatchLocalSettings, onSaved, showToast, t, uiScale]);

  const handleSaveRef = useRef(handleSave);
  handleSaveRef.current = handleSave;

  // Atajo Ctrl+S para guardar ajustes pendientes (sin re-registrar listener en cada tecla)
  useEffect(() => {
    if (!isDirty || saving) return;
    const onKey = (e: KeyboardEvent) => {
      if (document.querySelector('[role="dialog"]')) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        handleSaveRef.current();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isDirty, saving]);

  const handleInstallAppImage = async () => {
    setSetupBusy(true);
    try {
      const updated = await invoke<AppImageIntegrationStatus>("install_appimage_with_setup");
      setLiveIntegration(updated);
      showToast("success", t("settings.install_ok_toast"));
      onSaved();
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setSetupBusy(false);
    }
  };

  const handleOpenUninstallPrompt = async () => {
    setShowUninstallModal(true);
    setLoadingUninstallPreview(true);
    try {
      const list = await invoke<UninstallDataPathInfo[]>("preview_uninstall_app_data");
      setUninstallDataPaths(list);
    } catch {
      setUninstallDataPaths([]);
    } finally {
      setLoadingUninstallPreview(false);
    }
  };

  useEffect(() => {
    if (!showUninstallModal) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !setupBusy) setShowUninstallModal(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [showUninstallModal, setupBusy]);

  const handleUninstallAppImage = async (removeAppData: boolean) => {
    setSetupBusy(true);
    setUninstallMode(removeAppData ? "wipe" : "keep");
    try {
      const updated = await invoke<AppImageIntegrationStatus>("uninstall_appimage_with_setup", {
        removeAppData,
      });
      setLiveIntegration(updated);
      setShowUninstallModal(false);
      showToast(
        "info",
        removeAppData ? t("settings.uninstall_wipe_toast") : t("settings.uninstall_keep_toast")
      );
      onSaved();
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setSetupBusy(false);
      setUninstallMode(null);
    }
  };

  const handleDisconnect = async () => {
    setDisconnecting(true);
    try {
      await invoke("disconnect_account");
      setConfirmDisconnect(false);
      showToast("info", t("settings.disconnect_toast"));
      onDisconnected();
    } catch (e) {
      showToast("error", String(e));
    } finally {
      setDisconnecting(false);
    }
  };

  const safeOpenExternal = (url: string, label: string) => {
    openUrl(url).catch((e) =>
      showToast("error", t("settings.open_external_error", { label, error: String(e) }))
    );
  };

  return (
    <div className="h-full overflow-y-auto px-6 md:px-8 pb-8 space-y-5 max-w-4xl mx-auto">
      <div className="sticky top-0 z-20 -mx-6 md:-mx-8 px-6 md:px-8 py-4 bg-[#F5F5F7]/92 dark:bg-[#1C1C1E]/92 backdrop-blur-md border-b border-black/[0.05] dark:border-white/[0.06] flex flex-wrap items-center justify-between gap-3">
        <div>
          <div className="flex items-center gap-2">
            <h2 className="text-xl font-semibold tracking-tight">{t("settings.title")}</h2>
            {isDirty && (
              <span className="px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-amber-500/15 text-amber-800 dark:text-amber-300">
                {t("settings.unsaved_badge")}
              </span>
            )}
          </div>
          <p className="text-xs text-black/60 dark:text-white/60 mt-0.5">
            {t("settings.subtitle")}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {isDirty && (
            <button
              type="button"
              disabled={saving}
              onClick={handleDiscard}
              className="icloud-btn-secondary text-xs"
            >
              {t("common.discard")}
            </button>
          )}
          <button
            type="button"
            disabled={saving || !isDirty}
            onClick={handleSave}
            className="icloud-btn-primary"
          >
            <Save className="w-4 h-4" />
            {saving ? t("common.saving") : t("common.save_changes")}
          </button>
        </div>
      </div>

      {/* Cuenta & Credenciales OAuth */}
      <section className="icloud-card p-5 space-y-4">
        <div className="flex items-center gap-2 text-sm font-semibold">
          <KeyRound className="w-4 h-4 text-[#007AFF]" />
          {t("settings.section_account")}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 text-xs">
          <div className="space-y-1">
            <p className="font-medium text-sm">
              {account.email ?? t("settings.account_connected_fallback")}
            </p>
            <div className="flex flex-wrap items-center gap-2">
              {account.using_custom_oauth ? (
                <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 font-medium">
                  <Zap className="w-3 h-3" />
                  {t("settings.own_api_label", {
                    preview: account.client_id_preview ?? t("settings.own_api_configured"),
                  })}
                </span>
              ) : (
                <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-black/[0.06] dark:bg-white/[0.09] text-black/70 dark:text-white/75 font-medium">
                  {t("settings.standard_oauth_label")}
                </span>
              )}
              <span className="inline-flex items-center gap-1 text-black/60 dark:text-white/60">
                <ShieldCheck className="w-3.5 h-3.5 text-emerald-500" />
                {secretsInfo.encrypted_config_enabled
                  ? t("settings.keyring_encrypted")
                  : t("settings.perms_0600")}
              </span>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <button type="button" onClick={onOpenOAuthUpgrade} className="icloud-btn-secondary text-xs">
              {account.using_custom_oauth
                ? t("settings.change_credentials")
                : t("settings.enable_own_api")}
            </button>
            <button
              type="button"
              onClick={() => setConfirmDisconnect(true)}
              className="icloud-btn-secondary text-xs text-red-600 dark:text-red-400"
            >
              <LogOut className="w-3.5 h-3.5" />
              {t("settings.disconnect")}
            </button>
          </div>
        </div>

        {confirmDisconnect && (
          <div className="rounded-xl bg-red-500/10 border border-red-500/25 p-3 flex flex-wrap items-center justify-between gap-3 text-xs">
            <span className="text-red-800 dark:text-red-200">
              {t("settings.disconnect_confirm_1")}{" "}
              <strong>{account.email ?? t("settings.disconnect_confirm_fallback")}</strong>
              {t("settings.disconnect_confirm_2")}
            </span>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={disconnecting}
                onClick={() => setConfirmDisconnect(false)}
                className="icloud-btn-secondary text-xs py-1"
              >
                {t("common.cancel")}
              </button>
              <button
                type="button"
                disabled={disconnecting}
                onClick={handleDisconnect}
                className="inline-flex items-center gap-1.5 px-3 py-1 rounded-xl text-xs font-medium bg-red-600 hover:bg-red-700 text-white cursor-pointer disabled:opacity-50"
              >
                {disconnecting && <Loader2 className="w-3 h-3 animate-spin" />}
                {disconnecting ? t("settings.disconnecting") : t("settings.disconnect_yes")}
              </button>
            </div>
          </div>
        )}
      </section>

      {/* Sistema, Tema, Idioma y AppImage (cambios instantáneos) */}
      <section className="icloud-card p-5 space-y-4">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Laptop className="w-4 h-4 text-[#007AFF]" />
            {t("settings.section_desktop")}
          </div>
          <span className="text-[0.6875rem] text-black/55 dark:text-white/55">
            {t("settings.instant_apply")}
          </span>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 text-xs">
          <label className="flex items-start justify-between gap-3 p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] cursor-pointer sm:col-span-2">
            <div className="space-y-0.5">
              <div className="flex items-center gap-2">
                <p className="font-medium">{t("settings.autostart_title")}</p>
                <span
                  className={`px-1.5 py-0.5 rounded-full text-[0.625rem] font-medium ${
                    draft.autostart
                      ? "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                      : "bg-black/[0.06] dark:bg-white/[0.08] text-black/60 dark:text-white/60"
                  }`}
                >
                  {draft.autostart ? t("settings.status_active") : t("settings.status_inactive")}
                </span>
              </div>
              <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
                {t("settings.autostart_desc")}
              </p>
              {draft.autostart && !traySupported && (
                <p className="text-[0.6875rem] text-amber-800 dark:text-amber-300 pt-0.5">
                  {t("settings.autostart_no_tray_warn")}
                </p>
              )}
            </div>
            <input
              type="checkbox"
              disabled={autostartBusy}
              checked={draft.autostart}
              onChange={(e) => handleToggleAutostart(e.target.checked)}
              className="w-4 h-4 mt-0.5 accent-[#007AFF] shrink-0"
            />
          </label>

          <div className="p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] space-y-1.5">
            <p className="font-medium">{t("settings.theme_title")}</p>
            <div className="flex gap-1.5">
              {(
                [
                  ["system", t("settings.theme_system")],
                  ["light", t("settings.theme_light")],
                  ["dark", t("settings.theme_dark")],
                ] as [ThemeMode, string][]
              ).map(([m, label]) => (
                <button
                  type="button"
                  key={m}
                  onClick={() => handleSelectTheme(m)}
                  className={`flex-1 py-1 rounded-lg text-xs font-medium cursor-pointer transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF] ${
                    draft.theme === m
                      ? "bg-[#007AFF] text-white"
                      : "bg-black/[0.05] dark:bg-white/[0.08]"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] space-y-1.5">
            <p className="font-medium inline-flex items-center gap-1.5">
              <Globe className="w-3.5 h-3.5 text-[#007AFF]" />
              {t("settings.language_title")}
            </p>
            <div className="flex gap-1.5">
              {(
                [
                  ["es", t("settings.language_es")],
                  ["en", t("settings.language_en")],
                ] as [AppLanguage, string][]
              ).map(([code, label]) => (
                <button
                  type="button"
                  key={code}
                  onClick={() => handleSelectLanguage(code)}
                  className={`flex-1 py-1 rounded-lg text-xs font-medium cursor-pointer transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF] ${
                    lang === code
                      ? "bg-[#007AFF] text-white"
                      : "bg-black/[0.05] dark:bg-white/[0.08]"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] sm:col-span-2 flex flex-wrap items-center justify-between gap-3">
            <div>
              <p className="font-medium">{t("settings.font_size_title")}</p>
              <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
                {t("settings.font_size_shortcuts_1")}{" "}
                <kbd className="font-mono">Ctrl +</kbd> {t("settings.font_size_inc")} ·{" "}
                <kbd className="font-mono">Ctrl −</kbd> {t("settings.font_size_dec")} ·{" "}
                <kbd className="font-mono">Ctrl 0</kbd> {t("settings.font_size_reset")}
              </p>
            </div>
            <div className="inline-flex items-center gap-1.5">
              <button
                type="button"
                onClick={onZoomOut}
                disabled={uiScale <= UI_SCALE_MIN}
                aria-label={t("settings.font_size_dec_aria")}
                className="icloud-btn-secondary py-1 px-2.5 text-xs"
              >
                A−
              </button>
              <button
                type="button"
                onClick={onResetScale}
                title={t("settings.font_size_reset_title")}
                className="min-w-[3.75rem] py-1 px-2.5 rounded-xl text-xs font-mono font-medium bg-black/[0.05] hover:bg-black/[0.09] dark:bg-white/[0.08] dark:hover:bg-white/[0.13] transition cursor-pointer"
              >
                {uiScale}%
              </button>
              <button
                type="button"
                onClick={onZoomIn}
                disabled={uiScale >= UI_SCALE_MAX}
                aria-label={t("settings.font_size_inc_aria")}
                className="icloud-btn-secondary py-1 px-2.5 text-xs"
              >
                A+
              </button>
            </div>
          </div>
        </div>

        <div className="space-y-3 pt-1 text-xs">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="text-black/60 dark:text-white/60 min-w-0 flex-1">
              <div className="flex items-center gap-2">
                <p className="font-medium text-black/85 dark:text-white/90">
                  {t("settings.install_title")}
                </p>
                {liveIntegration.installed && (
                  <span className="px-2 py-0.5 rounded-full text-[0.6875rem] font-medium bg-emerald-500/12 text-emerald-700 dark:text-emerald-300">
                    {t("settings.installed_badge")}
                  </span>
                )}
              </div>
              <p className="text-[0.6875rem] font-mono truncate select-text mt-0.5">
                {liveIntegration.installed
                  ? liveIntegration.installed_appimage_path ??
                    liveIntegration.desktop_entry_path ??
                    t("settings.installed_fallback")
                  : !liveIntegration.appimage_setup_available
                  ? t("settings.setup_missing")
                  : !liveIntegration.running_as_appimage
                  ? t("settings.not_appimage_hint")
                  : t("settings.install_hint")}
              </p>
            </div>

            {liveIntegration.installed ? (
              <button
                type="button"
                disabled={setupBusy || !liveIntegration.appimage_setup_available}
                onClick={handleOpenUninstallPrompt}
                className="icloud-btn-secondary text-xs text-red-600 dark:text-red-400 shrink-0"
              >
                <Trash2 className="w-3.5 h-3.5" />
                {setupBusy ? t("settings.uninstalling") : t("settings.uninstall_btn")}
              </button>
            ) : (
              <button
                type="button"
                disabled={
                  setupBusy ||
                  !liveIntegration.appimage_setup_available ||
                  !liveIntegration.running_as_appimage
                }
                onClick={handleInstallAppImage}
                className="icloud-btn-primary text-xs shrink-0"
              >
                <Download className="w-3.5 h-3.5" />
                {setupBusy ? t("settings.installing") : t("settings.install_btn")}
              </button>
            )}
          </div>
        </div>
      </section>

      {/* Contexto Inteligente D-Bus */}
      <section className="icloud-card p-5 space-y-3">
        <div className="flex items-center gap-2 text-sm font-semibold">
          <Wifi className="w-4 h-4 text-[#007AFF]" />
          {t("settings.section_smart_pause")}
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
          <label className="flex items-center justify-between gap-3 p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] cursor-pointer">
            <div>
              <p className="font-medium">{t("settings.pause_metered_title")}</p>
              <p className="text-[0.6875rem] text-black/60 dark:text-white/60">
                {t("settings.pause_metered_desc")}
              </p>
            </div>
            <input
              type="checkbox"
              checked={draft.pause_on_metered}
              onChange={(e) => setDraft({ ...draft, pause_on_metered: e.target.checked })}
              className="w-4 h-4 accent-[#007AFF]"
            />
          </label>

          <div className="p-3 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] space-y-2">
            <label className="flex items-center justify-between gap-2 cursor-pointer">
              <span className="font-medium inline-flex items-center gap-1.5">
                <BatteryCharging className="w-3.5 h-3.5 text-emerald-500" />
                {t("settings.pause_battery_title")}
              </span>
              <input
                type="checkbox"
                checked={draft.pause_on_low_battery}
                onChange={(e) =>
                  setDraft({ ...draft, pause_on_low_battery: e.target.checked })
                }
                className="w-4 h-4 accent-[#007AFF]"
              />
            </label>
            <div className="flex items-center gap-2 text-[0.6875rem] text-black/65 dark:text-white/65">
              <span>{t("settings.battery_threshold")}</span>
              <input
                type="number"
                min={5}
                max={90}
                disabled={!draft.pause_on_low_battery}
                value={numText.low_battery_threshold}
                onChange={(e) => handleNumChange("low_battery_threshold", e.target.value)}
                onBlur={() => handleNumBlur("low_battery_threshold")}
                className="icloud-input w-20 py-1 text-xs disabled:opacity-45"
              />
              <span>%</span>
            </div>
          </div>
        </div>
      </section>

      {/* Rendimiento y Escudo Anti-Borrado */}
      <section className="icloud-card p-5 space-y-4">
        <div className="flex items-center gap-2 text-sm font-semibold">
          <Gauge className="w-4 h-4 text-[#007AFF]" />
          {t("settings.section_perf")}
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 items-end gap-3 text-xs">
          <div>
            <label className="block font-medium mb-1">{t("settings.chunk_size")}</label>
            <select
              value={draft.drive_chunk_size}
              onChange={(e) => setDraft({ ...draft, drive_chunk_size: e.target.value })}
              className="icloud-input text-xs"
            >
              <option value="16M">{t("settings.chunk_16")}</option>
              <option value="32M">{t("settings.chunk_32")}</option>
              <option value="64M">{t("settings.chunk_64")}</option>
              <option value="128M">{t("settings.chunk_128")}</option>
            </select>
          </div>
          <div>
            <label className="block font-medium mb-1">{t("settings.parallel_transfers")}</label>
            <input
              type="number"
              min={1}
              max={16}
              value={numText.transfers}
              onChange={(e) => handleNumChange("transfers", e.target.value)}
              onBlur={() => handleNumBlur("transfers")}
              className="icloud-input text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">{t("settings.bandwidth_limit")}</label>
            <input
              value={draft.bandwidth_limit ?? ""}
              onChange={(e) => setDraft({ ...draft, bandwidth_limit: e.target.value })}
              placeholder={t("settings.bandwidth_placeholder")}
              className="icloud-input text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">{t("settings.remote_poll")}</label>
            <input
              type="number"
              min={10}
              max={300}
              value={numText.remote_poll_secs}
              onChange={(e) => handleNumChange("remote_poll_secs", e.target.value)}
              onBlur={() => handleNumBlur("remote_poll_secs")}
              className="icloud-input text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">{t("settings.max_delete_count")}</label>
            <input
              type="number"
              min={1}
              max={5000}
              value={numText.max_delete_count}
              onChange={(e) => handleNumChange("max_delete_count", e.target.value)}
              onBlur={() => handleNumBlur("max_delete_count")}
              className="icloud-input text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">{t("settings.max_delete_percent")}</label>
            <input
              type="number"
              min={1}
              max={100}
              value={numText.max_delete_percent}
              onChange={(e) => handleNumChange("max_delete_percent", e.target.value)}
              onBlur={() => handleNumBlur("max_delete_percent")}
              className="icloud-input text-xs"
            />
          </div>
          <div>
            <label className="block font-medium mb-1">{t("settings.trash_retention")}</label>
            <input
              type="number"
              min={1}
              max={365}
              value={numText.trash_retention_days}
              onChange={(e) => handleNumChange("trash_retention_days", e.target.value)}
              onBlur={() => handleNumBlur("trash_retention_days")}
              className="icloud-input text-xs"
            />
          </div>
          <label className="flex items-center justify-between gap-3 p-2.5 rounded-xl bg-black/[0.03] dark:bg-white/[0.04] cursor-pointer sm:col-span-2">
            <span className="font-medium inline-flex items-center gap-1.5">
              <Bell className="w-3.5 h-3.5 text-[#007AFF]" />
              {t("settings.notify_conflicts")}
            </span>
            <input
              type="checkbox"
              checked={draft.notify_on_conflicts}
              onChange={(e) => setDraft({ ...draft, notify_on_conflicts: e.target.checked })}
              className="w-4 h-4 accent-[#007AFF]"
            />
          </label>
        </div>

        <div className="space-y-1.5 text-xs">
          <div className="flex items-center justify-between gap-2">
            <label className="block font-medium">
              {t("settings.global_excludes")}
            </label>
            <button
              type="button"
              onClick={() => setExcludesText(DEFAULT_GLOBAL_EXCLUDES.join("\n"))}
              className="inline-flex items-center gap-1 text-[0.6875rem] text-[#007AFF] hover:underline cursor-pointer shrink-0"
            >
              <RotateCcw className="w-3 h-3" />
              {t("settings.restore_defaults")}
            </button>
          </div>
          <textarea
            rows={5}
            value={excludesText}
            onChange={(e) => setExcludesText(e.target.value)}
            className="icloud-input font-mono text-xs"
          />
        </div>
      </section>

      {/* Acerca de y Actualizaciones */}
      <section className="icloud-card p-5 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-sm font-semibold">
            <Info className="w-4 h-4 text-[#007AFF]" />
            {t("settings.section_about")}
          </div>
          {updateInfo?.update_available ? (
            <button
              type="button"
              onClick={onOpenUpdateModal}
              className="icloud-btn-primary text-xs py-1.5"
            >
              <Sparkles className="w-3.5 h-3.5" />
              {t("sidebar.update_to", { version: updateInfo.latest_version })}
            </button>
          ) : (
            <button
              type="button"
              disabled={checkingUpdates}
              onClick={onCheckUpdates}
              className="icloud-btn-secondary text-xs py-1.5"
            >
              <RefreshCw className={`w-3.5 h-3.5 ${checkingUpdates ? "animate-spin" : ""}`} />
              {checkingUpdates ? t("settings.checking_updates") : t("settings.check_updates")}
            </button>
          )}
        </div>
        <div className="flex flex-wrap items-center justify-between gap-3 text-xs select-text">
          <div className="space-y-1">
            <p className="font-semibold text-sm">
              GNUSync{" "}
              <span className="text-xs font-normal text-black/60 dark:text-white/60">
                v{appVersion}
              </span>
            </p>
            <p className="text-black/75 dark:text-white/75">
              {t("settings.author_label")} <span className="font-medium">Avalos Lucas Serafín</span>
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <button
              type="button"
              onClick={() =>
                safeOpenExternal("https://github.com/avaloslucas/GNUSync", "GitHub")
              }
              className="inline-flex items-center gap-1 text-xs text-[#007AFF] hover:underline font-mono cursor-pointer"
            >
              github.com/avaloslucas/GNUSync
              <ExternalLink className="w-3 h-3" />
            </button>
            <button
              type="button"
              onClick={() =>
                safeOpenExternal("mailto:avaloslucas@gmail.com", t("settings.mail_client"))
              }
              className="inline-flex items-center gap-1.5 text-xs text-[#007AFF] hover:underline font-mono cursor-pointer"
            >
              <Mail className="w-3.5 h-3.5" />
              avaloslucas@gmail.com
            </button>
          </div>
        </div>
      </section>

      {/* Diálogo explícito de desinstalación (appimage-setup --uninstall) */}
      {showUninstallModal && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={t("settings.uninstall_modal_title")}
          className="fixed inset-0 z-50 bg-black/50 backdrop-blur-sm flex items-center justify-center p-4"
        >
          <div className="icloud-card w-full max-w-lg p-6 space-y-4 shadow-2xl max-h-[90vh] overflow-y-auto">
            <div className="flex items-start justify-between gap-3">
              <div className="flex items-start gap-3">
                <div className="w-10 h-10 rounded-xl bg-red-500/12 text-red-600 dark:text-red-300 flex items-center justify-center shrink-0">
                  <AlertTriangle className="w-5 h-5" />
                </div>
                <div>
                  <h3 className="text-base font-semibold">{t("settings.uninstall_modal_title")}</h3>
                  <p className="text-xs text-black/65 dark:text-white/65 mt-0.5">
                    {t("settings.uninstall_modal_desc_1")}{" "}
                    <code className="font-mono">appimage-setup --uninstall</code>{" "}
                    {t("settings.uninstall_modal_desc_2")} <code>~/AppImages</code>
                    {t("settings.uninstall_modal_desc_3")}
                  </p>
                </div>
              </div>
              <button
                type="button"
                disabled={setupBusy}
                onClick={() => setShowUninstallModal(false)}
                aria-label={t("common.close")}
                className="p-1.5 rounded-lg hover:bg-black/5 dark:hover:bg-white/10 cursor-pointer shrink-0 disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#007AFF]"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="rounded-xl bg-black/[0.03] dark:bg-white/[0.04] border border-black/[0.06] dark:border-white/[0.08] p-3.5 space-y-2 text-xs">
              <p className="font-semibold text-black/85 dark:text-white/90">
                {t("settings.uninstall_wipe_question")}
              </p>
              <p className="text-[0.6875rem] text-black/65 dark:text-white/65">
                {t("settings.uninstall_wipe_desc_1")}{" "}
                <strong>{t("settings.uninstall_wipe_desc_never")}</strong>{" "}
                {t("settings.uninstall_wipe_desc_2")}
              </p>

              {loadingUninstallPreview ? (
                <div className="flex items-center gap-2 text-[0.6875rem] text-black/60 dark:text-white/60 py-1">
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  {t("settings.uninstall_scanning")}
                </div>
              ) : uninstallDataPaths.length > 0 ? (
                <ul className="space-y-1 font-mono text-[0.6875rem] text-black/75 dark:text-white/75 max-h-36 overflow-y-auto pt-1 select-text">
                  {uninstallDataPaths.map((item) => (
                    <li
                      key={item.path}
                      className="flex items-center justify-between gap-2 px-2 py-1 rounded-lg bg-black/[0.03] dark:bg-black/25"
                    >
                      <span className="truncate" title={item.path}>
                        {item.path}
                      </span>
                      <span className="shrink-0 opacity-75">{formatBytes(item.size_bytes)}</span>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="text-[0.6875rem] text-black/60 dark:text-white/60 italic">
                  {t("settings.uninstall_no_data")}
                </p>
              )}
            </div>

            <div className="flex flex-col sm:flex-row flex-wrap justify-end gap-2 pt-1">
              <button
                type="button"
                disabled={setupBusy}
                onClick={() => setShowUninstallModal(false)}
                className="icloud-btn-secondary text-xs"
              >
                {t("common.cancel")}
              </button>
              <button
                type="button"
                disabled={setupBusy}
                onClick={() => handleUninstallAppImage(false)}
                className="icloud-btn-secondary text-xs"
              >
                {uninstallMode === "keep" ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : null}
                {t("settings.uninstall_keep_btn")}
              </button>
              <button
                type="button"
                disabled={setupBusy}
                onClick={() => handleUninstallAppImage(true)}
                className="inline-flex items-center justify-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-medium bg-red-600 hover:bg-red-700 text-white transition cursor-pointer disabled:opacity-50"
              >
                {uninstallMode === "wipe" ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <Trash2 className="w-3.5 h-3.5" />
                )}
                {t("settings.uninstall_wipe_btn")}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
