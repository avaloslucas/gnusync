import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Download, Loader2, RefreshCw, Sparkles, X } from "lucide-react";
import { useGNUSync, type ToastItem } from "./hooks/useSyncEvents";
import { useUiScale } from "./hooks/useUiScale";
import { useI18n } from "./i18n";
import { Sidebar, type NavTab } from "./components/Sidebar";
import { FoldersView } from "./components/FoldersView";
import type { AppLanguage, PauseDurationOption, UpdateInfo } from "./types/gnusync";

// Carga diferida de vistas secundarias y modales para mantener bajo el uso de RAM en WebKitGTK
const OnboardingView = lazy(() =>
  import("./components/OnboardingView").then((m) => ({ default: m.OnboardingView }))
);
const ActivityView = lazy(() =>
  import("./components/ActivityView").then((m) => ({ default: m.ActivityView }))
);
const SettingsView = lazy(() =>
  import("./components/SettingsView").then((m) => ({ default: m.SettingsView }))
);
const AddFolderModal = lazy(() =>
  import("./components/AddFolderModal").then((m) => ({ default: m.AddFolderModal }))
);
const OAuthCredentialsModal = lazy(() =>
  import("./components/OAuthCredentialsModal").then((m) => ({
    default: m.OAuthCredentialsModal,
  }))
);
const SafetyApprovalModal = lazy(() =>
  import("./components/SafetyApprovalModal").then((m) => ({ default: m.SafetyApprovalModal }))
);
const ConflictResolverModal = lazy(() =>
  import("./components/ConflictResolverModal").then((m) => ({
    default: m.ConflictResolverModal,
  }))
);
const UpdateModal = lazy(() =>
  import("./components/UpdateModal").then((m) => ({ default: m.UpdateModal }))
);

function ViewFallback() {
  const { t } = useI18n();
  return (
    <div className="h-full flex items-center justify-center gap-2 text-xs text-black/55 dark:text-white/55">
      <Loader2 className="w-4 h-4 animate-spin text-[#007AFF]" />
      {t("common.loading")}
    </div>
  );
}

export default function App() {
  const { t, setLangLocal } = useI18n();
  const tRef = useRef(t);
  tRef.current = t;
  const {
    bootstrap,
    bootstrapError,
    profile,
    profileError,
    retryProfile,
    detectedOAuthJson,
    clearDetectedOAuthJson,
    toasts,
    showToast,
    dismissToast,
    loading,
    refreshBootstrap,
    patchLocalSettings,
  } = useGNUSync();

  const [activeTab, setActiveTab] = useState<NavTab>("folders");
  const activeTabRef = useRef<NavTab>(activeTab);
  activeTabRef.current = activeTab;
  const [showAddFolder, setShowAddFolder] = useState(false);
  const [showOAuthModal, setShowOAuthModal] = useState(false);
  const [showConflictsModal, setShowConflictsModal] = useState(false);
  const [activeApprovalPairId, setActiveApprovalPairId] = useState<string | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [showUpdateModal, setShowUpdateModal] = useState(false);
  const [autoStartUpdate, setAutoStartUpdate] = useState(false);
  const [updateBannerDismissed, setUpdateBannerDismissed] = useState(false);
  const autoPromptedVersionRef = useRef<string | null>(null);
  const settingsDirtyRef = useRef(false);

  const handleSettingsDirtyChange = useCallback((dirty: boolean) => {
    settingsDirtyRef.current = dirty;
  }, []);

  const handleSelectTab = useCallback((nextTab: NavTab) => {
    const prev = activeTabRef.current;
    if (prev === nextTab) return;
    if (
      prev === "settings" &&
      settingsDirtyRef.current &&
      !window.confirm(tRef.current("app.unsaved_settings_confirm"))
    ) {
      return;
    }
    if (prev === "settings") {
      settingsDirtyRef.current = false;
    }
    setActiveTab(nextTab);
  }, []);

  const handleChangeLanguage = useCallback(
    async (nextLang: AppLanguage) => {
      const prevLang = bootstrap?.config.settings.language ?? "es";
      setLangLocal(nextLang);
      patchLocalSettings({ language: nextLang });
      try {
        await invoke<AppLanguage>("set_language", { language: nextLang });
      } catch (e) {
        setLangLocal(prevLang);
        patchLocalSettings({ language: prevLang });
        showToast("error", tRef.current("settings.language_error", { error: String(e) }));
      }
    },
    [bootstrap?.config.settings.language, patchLocalSettings, setLangLocal, showToast]
  );

  const checkForUpdates = useCallback(
    async (silent = true): Promise<boolean> => {
      if (!silent) {
        setCheckingUpdates(true);
      }
      try {
        const info = await invoke<UpdateInfo>("check_for_updates");
        setUpdateInfo(info);
        if (info.update_available) {
          setUpdateBannerDismissed(false);
          if (!silent || autoPromptedVersionRef.current !== info.latest_version) {
            autoPromptedVersionRef.current = info.latest_version;
            setAutoStartUpdate(false);
            setShowUpdateModal(true);
          }
        } else if (!silent) {
          showToast(
            "success",
            tRef.current("app.update_latest_installed", { version: info.current_version })
          );
        }
        return true;
      } catch (e) {
        if (!silent) {
          showToast("error", tRef.current("app.update_check_error", { error: String(e) }));
        }
        return false;
      } finally {
        if (!silent) {
          setCheckingUpdates(false);
        }
      }
    },
    [showToast]
  );

  // Chequeo automático silencioso al iniciar (1.5 s, con 1 reintento a los 45 s si aún no había red)
  // y cada 6 horas si sigue abierto en tray. Si no hay actualización disponible, no muestra nada.
  useEffect(() => {
    let retryTimer: number | null = null;
    const initialTimer = window.setTimeout(() => {
      checkForUpdates(true).then((ok) => {
        if (!ok) {
          retryTimer = window.setTimeout(() => {
            checkForUpdates(true);
          }, 45 * 1000);
        }
      });
    }, 1500);
    const periodicTimer = window.setInterval(() => {
      checkForUpdates(true);
    }, 6 * 60 * 60 * 1000);
    return () => {
      window.clearTimeout(initialTimer);
      if (retryTimer !== null) window.clearTimeout(retryTimer);
      window.clearInterval(periodicTimer);
    };
  }, [checkForUpdates]);

  const {
    scale: uiScale,
    hudVisible: scaleHudVisible,
    zoomIn,
    zoomOut,
    resetScale,
  } = useUiScale(bootstrap?.config.settings.ui_scale);

  const hasAccount = Boolean(bootstrap?.config.account);

  // Atajos de teclado de escritorio: Ctrl+1/2/3 (pestañas) y Ctrl+N (agregar carpeta)
  useEffect(() => {
    if (!hasAccount) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (document.querySelector('[role="dialog"]')) return;
      if (e.key === "1") {
        e.preventDefault();
        handleSelectTab("folders");
      } else if (e.key === "2") {
        e.preventDefault();
        handleSelectTab("activity");
      } else if (e.key === "3") {
        e.preventDefault();
        handleSelectTab("settings");
      } else if (e.key.toLowerCase() === "n") {
        e.preventDefault();
        setShowAddFolder(true);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [hasAccount, handleSelectTab]);

  const snapshot = bootstrap?.snapshot;
  const config = bootstrap?.config;
  const isPaused = Boolean(snapshot?.global_paused || snapshot?.context_paused_reason);
  const activePairsCount = config
    ? config.pairs.filter((p) => p.enabled && !p.paused).length
    : 0;

  const handlePauseGlobal = useCallback(
    async (duration: PauseDurationOption) => {
      try {
        await invoke("pause_all_sync", { duration });
      } catch (e) {
        showToast("error", t("app.pause_error", { error: String(e) }));
      }
    },
    [showToast, t]
  );

  const hasContextPause = Boolean(snapshot?.context_paused_reason);
  const handleResumeGlobal = useCallback(async () => {
    try {
      if (hasContextPause) {
        await invoke("override_context_pause_now");
        showToast("info", t("app.resume_forced_toast"));
      } else {
        await invoke("resume_all_sync");
      }
    } catch (e) {
      showToast("error", t("app.resume_error", { error: String(e) }));
    }
  }, [hasContextPause, showToast, t]);

  const handleSyncAll = useCallback(async () => {
    if (isPaused) {
      showToast("warn", t("app.sync_paused_warn"));
      return;
    }
    if (activePairsCount === 0) {
      showToast("info", t("app.no_active_folders_info"));
      return;
    }
    try {
      await invoke("sync_all_now");
      showToast("info", t("app.sync_all_started"));
    } catch (e) {
      showToast("error", t("app.sync_start_error", { error: String(e) }));
    }
  }, [isPaused, activePairsCount, showToast, t]);

  const handleOpenUpdate = useCallback(() => {
    setAutoStartUpdate(false);
    setShowUpdateModal(true);
  }, []);

  const handleOpenOAuthModal = useCallback(() => {
    setShowOAuthModal(true);
  }, []);

  const handleStatusClick = useCallback(() => {
    if (!snapshot) return;
    if (snapshot.auth_expired) {
      setShowOAuthModal(true);
      return;
    }
    let hasErrorOrApproval = false;
    for (const s of Object.values(snapshot.pair_states)) {
      if (
        s.status === "error" ||
        s.status === "needs_resync" ||
        s.status === "awaiting_approval"
      ) {
        hasErrorOrApproval = true;
        break;
      }
    }
    if (hasErrorOrApproval) {
      handleSelectTab("folders");
    } else if (snapshot.unresolved_conflicts > 0) {
      setShowConflictsModal(true);
    } else {
      handleSelectTab("folders");
    }
  }, [snapshot, handleSelectTab]);

  const activeApproval = activeApprovalPairId
    ? snapshot?.pair_states[activeApprovalPairId]?.pending_approval ?? null
    : null;

  // Limpiar ID retenido si el bloqueo de seguridad se resolvió externamente (tray / D-Bus)
  useEffect(() => {
    if (activeApprovalPairId && !activeApproval) {
      setActiveApprovalPairId(null);
    }
  }, [activeApprovalPairId, activeApproval]);

  const handleDisconnected = useCallback(() => {
    settingsDirtyRef.current = false;
    setActiveTab("folders");
    setShowAddFolder(false);
    setShowOAuthModal(false);
    setShowConflictsModal(false);
    setActiveApprovalPairId(null);
    refreshBootstrap(true);
  }, [refreshBootstrap]);

  const handleAutoStartUpdate = useCallback(() => {
    setAutoStartUpdate(true);
    setShowUpdateModal(true);
  }, []);

  const handleCloseUpdateModal = useCallback(() => {
    setShowUpdateModal(false);
    setAutoStartUpdate(false);
  }, []);

  const handleDismissUpdateBanner = useCallback(() => {
    setUpdateBannerDismissed(true);
  }, []);

  if (loading) {
    return (
      <>
        <div className="h-screen flex items-center justify-center gap-2.5 text-sm text-black/60 dark:text-white/60">
          <Loader2 className="w-5 h-5 animate-spin text-[#007AFF]" />
          {t("app.starting")}
        </div>
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </>
    );
  }

  if (!bootstrap || !config || !snapshot) {
    return (
      <>
        <div className="h-screen flex items-center justify-center p-6">
          <div className="icloud-card max-w-md w-full p-6 text-center space-y-4">
            <div className="w-12 h-12 mx-auto rounded-2xl bg-red-500/12 text-red-600 dark:text-red-300 flex items-center justify-center">
              <AlertTriangle className="w-6 h-6" />
            </div>
            <div className="space-y-1.5">
              <h2 className="text-base font-semibold">{t("app.start_error_title")}</h2>
              <p className="text-xs text-black/65 dark:text-white/65 select-text break-words">
                {bootstrapError ?? t("app.start_error_unknown")}
              </p>
            </div>
            <button type="button" onClick={() => refreshBootstrap(true)} className="icloud-btn-primary">
              <RefreshCw className="w-4 h-4" />
              {t("common.retry")}
            </button>
          </div>
        </div>
        <ToastStack toasts={toasts} onDismiss={dismissToast} />
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </>
    );
  }

  const { secrets_info, integration, existing_rclone_remotes, gcloud } = bootstrap;

  const showTopUpdateBanner = Boolean(updateInfo?.update_available && !updateBannerDismissed);

  // Pantalla de Onboarding si no hay cuenta Google Drive conectada
  if (!config.account) {
    return (
      <div className="h-screen w-screen flex flex-col overflow-hidden">
        {showTopUpdateBanner && updateInfo && (
          <UpdateBanner
            updateInfo={updateInfo}
            onAutoStartUpdate={handleAutoStartUpdate}
            onOpenUpdate={handleOpenUpdate}
            onDismiss={handleDismissUpdateBanner}
          />
        )}
        <div className="flex-1 min-h-0 overflow-hidden">
          <Suspense fallback={<ViewFallback />}>
            <OnboardingView
              existingRemotes={existing_rclone_remotes}
              gcloud={gcloud}
              secretsInfo={secrets_info}
              detectedJson={detectedOAuthJson}
              onClearDetectedJson={clearDetectedOAuthJson}
              onConnected={() => refreshBootstrap(true)}
              onChangeLanguage={handleChangeLanguage}
              showToast={showToast}
            />
          </Suspense>
        </div>
        <Suspense fallback={null}>
          {showUpdateModal && updateInfo?.update_available && (
            <UpdateModal
              updateInfo={updateInfo}
              autoStart={autoStartUpdate}
              onClose={handleCloseUpdateModal}
              showToast={showToast}
            />
          )}
        </Suspense>
        <ToastStack toasts={toasts} onDismiss={dismissToast} />
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </div>
    );
  }

  return (
    <div className="flex h-screen w-screen overflow-hidden">
      <Sidebar
        activeTab={activeTab}
        onSelectTab={handleSelectTab}
        account={config.account}
        profile={profile}
        profileError={profileError}
        onRetryProfile={retryProfile}
        snapshot={snapshot}
        hasActivePairs={activePairsCount > 0}
        updateAvailableVersion={
          updateInfo?.update_available && updateBannerDismissed ? updateInfo.latest_version : null
        }
        onOpenUpdate={handleOpenUpdate}
        onPauseGlobal={handlePauseGlobal}
        onResumeGlobal={handleResumeGlobal}
        onSyncAll={handleSyncAll}
        onOpenOAuthUpgrade={handleOpenOAuthModal}
        onStatusClick={handleStatusClick}
      />

      <main className="flex-1 min-w-0 h-screen flex flex-col overflow-hidden">
        {showTopUpdateBanner && updateInfo && (
          <UpdateBanner
            updateInfo={updateInfo}
            onAutoStartUpdate={handleAutoStartUpdate}
            onOpenUpdate={handleOpenUpdate}
            onDismiss={handleDismissUpdateBanner}
          />
        )}

        <div className="flex-1 min-h-0 overflow-hidden">
          {activeTab === "folders" && (
            <FoldersView
              pairs={config.pairs}
              snapshot={snapshot}
              driveQuotaTotal={profile?.quota.total ?? null}
              onAddFolder={() => setShowAddFolder(true)}
              onOpenSafetyApproval={(pairId) => setActiveApprovalPairId(pairId)}
              onOpenConflicts={() => setShowConflictsModal(true)}
              onOpenOAuthUpgrade={handleOpenOAuthModal}
              onRefresh={() => refreshBootstrap(false)}
              showToast={showToast}
            />
          )}

          {activeTab === "activity" && (
            <Suspense fallback={<ViewFallback />}>
              <ActivityView
                refreshKey={`${snapshot.recent_activity[0]?.id ?? ""}:${snapshot.recent_activity.length}`}
                showToast={showToast}
              />
            </Suspense>
          )}

          {activeTab === "settings" && (
            <Suspense fallback={<ViewFallback />}>
              <SettingsView
                account={config.account}
                settings={config.settings}
                secretsInfo={secrets_info}
                integration={integration}
                traySupported={snapshot.context.tray_supported}
                uiScale={uiScale}
                onZoomIn={zoomIn}
                onZoomOut={zoomOut}
                onResetScale={resetScale}
                onDirtyChange={handleSettingsDirtyChange}
                onSaved={() => refreshBootstrap(false)}
                onPatchLocalSettings={patchLocalSettings}
                onChangeLanguage={handleChangeLanguage}
                onOpenOAuthUpgrade={handleOpenOAuthModal}
                onDisconnected={handleDisconnected}
                updateInfo={updateInfo}
                checkingUpdates={checkingUpdates}
                onCheckUpdates={() => checkForUpdates(false)}
                onOpenUpdateModal={handleOpenUpdate}
                showToast={showToast}
              />
            </Suspense>
          )}
        </div>
      </main>

      <Suspense fallback={null}>
        {showAddFolder && (
          <AddFolderModal
            driveQuotaTotal={profile?.quota.total ?? null}
            onClose={() => setShowAddFolder(false)}
            onAdded={() => refreshBootstrap(false)}
            showToast={showToast}
          />
        )}

        {showOAuthModal && (
          <OAuthCredentialsModal
            detectedJson={detectedOAuthJson}
            onClearDetectedJson={clearDetectedOAuthJson}
            usingCustomOAuth={config.account.using_custom_oauth}
            clientIdPreview={config.account.client_id_preview}
            onClose={() => setShowOAuthModal(false)}
            onSuccess={() => refreshBootstrap(true)}
            showToast={showToast}
          />
        )}

        {activeApproval && (
          <SafetyApprovalModal
            approval={activeApproval}
            onClose={() => setActiveApprovalPairId(null)}
            onResolved={() => refreshBootstrap(false)}
            showToast={showToast}
          />
        )}

        {showConflictsModal && (
          <ConflictResolverModal
            onClose={() => setShowConflictsModal(false)}
            onResolvedAll={() => refreshBootstrap(false)}
            showToast={showToast}
          />
        )}

        {showUpdateModal && updateInfo?.update_available && (
          <UpdateModal
            updateInfo={updateInfo}
            autoStart={autoStartUpdate}
            onClose={handleCloseUpdateModal}
            showToast={showToast}
          />
        )}
      </Suspense>

      <ToastStack toasts={toasts} onDismiss={dismissToast} />
      <ScaleHud visible={scaleHudVisible} scale={uiScale} />
    </div>
  );
}

function UpdateBanner({
  updateInfo,
  onAutoStartUpdate,
  onOpenUpdate,
  onDismiss,
}: {
  updateInfo: UpdateInfo;
  onAutoStartUpdate: () => void;
  onOpenUpdate: () => void;
  onDismiss: () => void;
}) {
  const { t } = useI18n();
  return (
    <div className="shrink-0 px-5 py-2.5 bg-[#007AFF]/12 border-b border-[#007AFF]/20 flex flex-wrap items-center justify-between gap-2.5 text-xs">
      <div className="flex items-center gap-2 min-w-0">
        <Sparkles className="w-4 h-4 text-[#007AFF] shrink-0" />
        <span className="truncate">
          {t("app.update_banner_prefix")}{" "}
          <strong className="font-semibold">GNUSync v{updateInfo.latest_version}</strong>{" "}
          <span className="text-black/60 dark:text-white/60">
            {t("app.update_banner_current", { version: updateInfo.current_version })}
          </span>
        </span>
      </div>
      <div className="flex items-center gap-1.5 shrink-0">
        {updateInfo.can_auto_update ? (
          <>
            <button
              type="button"
              onClick={onAutoStartUpdate}
              className="icloud-btn-primary text-xs py-1 px-3"
            >
              <Download className="w-3.5 h-3.5" />
              {t("app.update_now")}
            </button>
            <button
              type="button"
              onClick={onOpenUpdate}
              className="icloud-btn-secondary text-xs py-1 px-2.5"
            >
              {t("app.view_notes")}
            </button>
          </>
        ) : (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="icloud-btn-primary text-xs py-1 px-3"
          >
            <Download className="w-3.5 h-3.5" />
            {t("app.view_details")}
          </button>
        )}
        <button
          type="button"
          aria-label={t("app.dismiss_update_aria")}
          onClick={onDismiss}
          className="p-1 rounded-lg hover:bg-black/10 dark:hover:bg-white/10 cursor-pointer"
        >
          <X className="w-3.5 h-3.5" />
        </button>
      </div>
    </div>
  );
}

function ScaleHud({ visible, scale }: { visible: boolean; scale: number }) {
  const { t } = useI18n();
  if (!visible) return null;
  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed top-4 left-1/2 -translate-x-1/2 z-[70] px-3.5 py-2 rounded-2xl text-xs font-medium bg-[#1D1D1F]/92 dark:bg-[#F5F5F7]/95 text-white dark:text-[#1D1D1F] shadow-xl backdrop-blur-md flex items-center gap-2"
    >
      <span>{t("app.scale_hud", { scale })}</span>
      {scale !== 100 && (
        <span className="opacity-70 text-[0.6875rem]">{t("app.scale_hud_reset")}</span>
      )}
    </div>
  );
}

function ToastStack({
  toasts,
  onDismiss,
}: {
  toasts: ToastItem[];
  onDismiss: (id: number) => void;
}) {
  const { t } = useI18n();
  if (toasts.length === 0) return null;
  return (
    <div className="fixed bottom-5 right-5 z-[60] flex flex-col items-end gap-2 max-w-md pointer-events-none">
      {toasts.map((toast) => {
        const styles =
          toast.kind === "error"
            ? "bg-red-600 text-white"
            : toast.kind === "warn"
            ? "bg-amber-600 text-white"
            : toast.kind === "success"
            ? "bg-emerald-600 text-white"
            : "bg-[#1D1D1F] dark:bg-[#F5F5F7] text-white dark:text-[#1D1D1F]";
        return (
          <div
            key={toast.id}
            role={toast.kind === "error" ? "alert" : "status"}
            className={`pointer-events-auto w-full px-4 py-2.5 rounded-2xl text-xs font-medium shadow-xl flex items-start gap-2.5 select-text ${styles}`}
          >
            <span className="flex-1 break-words">{toast.text}</span>
            <button
              type="button"
              onClick={() => onDismiss(toast.id)}
              aria-label={t("app.dismiss_toast_aria")}
              className="opacity-80 hover:opacity-100 p-0.5 rounded cursor-pointer shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/80"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
