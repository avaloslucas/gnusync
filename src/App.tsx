import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Loader2, RefreshCw, X } from "lucide-react";
import { useGNUSync } from "./hooks/useSyncEvents";
import { useUiScale } from "./hooks/useUiScale";
import { Sidebar, type NavTab } from "./components/Sidebar";
import { OnboardingView } from "./components/OnboardingView";
import { FoldersView } from "./components/FoldersView";
import { AddFolderModal } from "./components/AddFolderModal";
import { OAuthCredentialsModal } from "./components/OAuthCredentialsModal";
import { SafetyApprovalModal } from "./components/SafetyApprovalModal";
import { ConflictResolverModal } from "./components/ConflictResolverModal";
import { ActivityView } from "./components/ActivityView";
import { SettingsView } from "./components/SettingsView";
import type { PauseDurationOption } from "./types/gnusync";

export default function App() {
  const {
    bootstrap,
    bootstrapError,
    profile,
    profileError,
    retryProfile,
    liveStats,
    detectedOAuthJson,
    clearDetectedOAuthJson,
    toast,
    showToast,
    dismissToast,
    loading,
    refreshBootstrap,
  } = useGNUSync();

  const [activeTab, setActiveTab] = useState<NavTab>("folders");
  const [showAddFolder, setShowAddFolder] = useState(false);
  const [showOAuthModal, setShowOAuthModal] = useState(false);
  const [showConflictsModal, setShowConflictsModal] = useState(false);
  const [activeApprovalPairId, setActiveApprovalPairId] = useState<string | null>(null);

  const {
    scale: uiScale,
    hudVisible: scaleHudVisible,
    zoomIn,
    zoomOut,
    resetScale,
  } = useUiScale(bootstrap?.config.settings.ui_scale);

  if (loading) {
    return (
      <>
        <div className="h-screen flex items-center justify-center gap-2.5 text-sm text-black/55 dark:text-white/55">
          <Loader2 className="w-5 h-5 animate-spin text-[#007AFF]" />
          Iniciando GNUSync…
        </div>
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </>
    );
  }

  if (!bootstrap) {
    return (
      <>
        <div className="h-screen flex items-center justify-center p-6">
          <div className="icloud-card max-w-md w-full p-6 text-center space-y-4">
            <div className="w-12 h-12 mx-auto rounded-2xl bg-red-500/12 text-red-600 dark:text-red-300 flex items-center justify-center">
              <AlertTriangle className="w-6 h-6" />
            </div>
            <div className="space-y-1.5">
              <h2 className="text-base font-semibold">No se pudo iniciar GNUSync</h2>
              <p className="text-xs text-black/65 dark:text-white/65 select-text break-words">
                {bootstrapError ?? "Error desconocido al cargar el estado inicial."}
              </p>
            </div>
            <button onClick={refreshBootstrap} className="icloud-btn-primary">
              <RefreshCw className="w-4 h-4" />
              Reintentar
            </button>
          </div>
        </div>
        <ToastBanner toast={toast} onDismiss={dismissToast} />
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </>
    );
  }

  const { config, snapshot, secrets_info, integration, existing_rclone_remotes, gcloud } =
    bootstrap;

  // Derivado en vivo desde snapshot para reflejar actualizaciones anti-TOCTOU al instante
  const activeApproval = activeApprovalPairId
    ? snapshot.pair_states[activeApprovalPairId]?.pending_approval ?? null
    : null;

  // Pantalla de Onboarding si no hay cuenta Google Drive conectada
  if (!config.account) {
    return (
      <>
        <OnboardingView
          existingRemotes={existing_rclone_remotes}
          gcloud={gcloud}
          secretsInfo={secrets_info}
          detectedJson={detectedOAuthJson}
          onClearDetectedJson={clearDetectedOAuthJson}
          onConnected={refreshBootstrap}
          showToast={showToast}
        />
        <ToastBanner toast={toast} onDismiss={dismissToast} />
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </>
    );
  }

  const handlePauseGlobal = async (duration: PauseDurationOption) => {
    try {
      await invoke("pause_all_sync", { duration });
    } catch (e) {
      showToast("error", `No se pudo pausar la sincronización: ${String(e)}`);
    }
  };

  const handleResumeGlobal = async () => {
    try {
      await invoke("resume_all_sync");
    } catch (e) {
      showToast("error", `No se pudo reanudar la sincronización: ${String(e)}`);
    }
  };

  const handleSyncAll = async () => {
    const activeCount = config.pairs.filter((p) => p.enabled && !p.paused).length;
    if (activeCount === 0) {
      showToast("info", "No hay carpetas activas para sincronizar.");
      return;
    }
    try {
      await invoke("sync_all_now");
      showToast("info", "Sincronización iniciada en todas las carpetas activas.");
    } catch (e) {
      showToast("error", `No se pudo iniciar la sincronización: ${String(e)}`);
    }
  };

  return (
    <div className="flex h-screen w-screen overflow-hidden">
      <Sidebar
        activeTab={activeTab}
        onSelectTab={setActiveTab}
        account={config.account}
        profile={profile}
        profileError={profileError}
        onRetryProfile={retryProfile}
        snapshot={snapshot}
        onPauseGlobal={handlePauseGlobal}
        onResumeGlobal={handleResumeGlobal}
        onSyncAll={handleSyncAll}
        onOpenOAuthUpgrade={() => setShowOAuthModal(true)}
      />

      <main className="flex-1 min-w-0 h-screen overflow-hidden">
        {activeTab === "folders" && (
          <FoldersView
            pairs={config.pairs}
            snapshot={snapshot}
            liveStats={liveStats}
            onAddFolder={() => setShowAddFolder(true)}
            onOpenSafetyApproval={(pairId) => setActiveApprovalPairId(pairId)}
            onOpenConflicts={() => setShowConflictsModal(true)}
            onOpenOAuthUpgrade={() => setShowOAuthModal(true)}
            onRefresh={refreshBootstrap}
            showToast={showToast}
          />
        )}

        {activeTab === "activity" && (
          <ActivityView
            liveStats={liveStats}
            refreshKey={`${snapshot.recent_activity[0]?.id ?? ""}:${snapshot.recent_activity.length}`}
            showToast={showToast}
          />
        )}

        {activeTab === "settings" && (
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
            onSaved={refreshBootstrap}
            onOpenOAuthUpgrade={() => setShowOAuthModal(true)}
            onDisconnected={refreshBootstrap}
            showToast={showToast}
          />
        )}
      </main>

      {showAddFolder && (
        <AddFolderModal
          onClose={() => setShowAddFolder(false)}
          onAdded={refreshBootstrap}
          showToast={showToast}
        />
      )}

      {showOAuthModal && (
        <OAuthCredentialsModal
          detectedJson={detectedOAuthJson}
          onClearDetectedJson={clearDetectedOAuthJson}
          canReconnectShared={!config.account.using_custom_oauth}
          onClose={() => setShowOAuthModal(false)}
          onSuccess={refreshBootstrap}
          showToast={showToast}
        />
      )}

      {activeApproval && (
        <SafetyApprovalModal
          approval={activeApproval}
          onClose={() => setActiveApprovalPairId(null)}
          onResolved={refreshBootstrap}
          showToast={showToast}
        />
      )}

      {showConflictsModal && (
        <ConflictResolverModal
          onClose={() => setShowConflictsModal(false)}
          onResolvedAll={refreshBootstrap}
          showToast={showToast}
        />
      )}

      <ToastBanner toast={toast} onDismiss={dismissToast} />
      <ScaleHud visible={scaleHudVisible} scale={uiScale} />
    </div>
  );
}

function ScaleHud({ visible, scale }: { visible: boolean; scale: number }) {
  if (!visible) return null;
  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed bottom-5 left-1/2 -translate-x-1/2 z-[70] px-3.5 py-2 rounded-2xl text-xs font-medium bg-[#1D1D1F]/90 dark:bg-[#F5F5F7]/95 text-white dark:text-[#1D1D1F] shadow-xl backdrop-blur-md flex items-center gap-2"
    >
      <span>Tamaño de texto: {scale}%</span>
      {scale !== 100 && (
        <span className="opacity-65 text-[0.6875rem]">· Ctrl+0 para restablecer</span>
      )}
    </div>
  );
}

function ToastBanner({
  toast,
  onDismiss,
}: {
  toast: { kind: "info" | "success" | "warn" | "error"; text: string } | null;
  onDismiss: () => void;
}) {
  if (!toast) return null;
  const styles =
    toast.kind === "error"
      ? "bg-red-600 text-white"
      : toast.kind === "warn"
      ? "bg-amber-500 text-white"
      : toast.kind === "success"
      ? "bg-emerald-600 text-white"
      : "bg-[#1D1D1F] dark:bg-[#F5F5F7] text-white dark:text-[#1D1D1F]";
  return (
    <div
      role={toast.kind === "error" ? "alert" : "status"}
      className={`fixed bottom-5 right-5 z-[60] max-w-md px-4 py-2.5 rounded-2xl text-xs font-medium shadow-xl flex items-start gap-2.5 select-text ${styles}`}
    >
      <span className="flex-1 break-words">{toast.text}</span>
      <button
        type="button"
        onClick={onDismiss}
        aria-label="Cerrar notificación"
        className="opacity-75 hover:opacity-100 p-0.5 rounded cursor-pointer shrink-0"
      >
        <X className="w-3.5 h-3.5" />
      </button>
    </div>
  );
}
