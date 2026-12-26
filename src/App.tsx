import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Loader2, RefreshCw, X } from "lucide-react";
import { useGNUSync, type ToastItem } from "./hooks/useSyncEvents";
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

  const hasAccount = Boolean(bootstrap?.config.account);
  const anyModalOpen =
    showAddFolder || showOAuthModal || showConflictsModal || activeApprovalPairId !== null;

  // Atajos de teclado de escritorio: Ctrl+1/2/3 (pestañas) y Ctrl+N (agregar carpeta)
  useEffect(() => {
    if (!hasAccount) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || anyModalOpen) return;
      if (e.key === "1") {
        e.preventDefault();
        setActiveTab("folders");
      } else if (e.key === "2") {
        e.preventDefault();
        setActiveTab("activity");
      } else if (e.key === "3") {
        e.preventDefault();
        setActiveTab("settings");
      } else if (e.key.toLowerCase() === "n") {
        e.preventDefault();
        setShowAddFolder(true);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [hasAccount, anyModalOpen]);

  if (loading) {
    return (
      <>
        <div className="h-screen flex items-center justify-center gap-2.5 text-sm text-black/60 dark:text-white/60">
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
            <button onClick={() => refreshBootstrap(true)} className="icloud-btn-primary">
              <RefreshCw className="w-4 h-4" />
              Reintentar
            </button>
          </div>
        </div>
        <ToastStack toasts={toasts} onDismiss={dismissToast} />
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
          onConnected={() => refreshBootstrap(true)}
          showToast={showToast}
        />
        <ToastStack toasts={toasts} onDismiss={dismissToast} />
        <ScaleHud visible={scaleHudVisible} scale={uiScale} />
      </>
    );
  }

  const isPaused = snapshot.global_paused || Boolean(snapshot.context_paused_reason);
  const activePairsCount = config.pairs.filter((p) => p.enabled && !p.paused).length;

  const handlePauseGlobal = async (duration: PauseDurationOption) => {
    try {
      await invoke("pause_all_sync", { duration });
    } catch (e) {
      showToast("error", `No se pudo pausar la sincronización: ${String(e)}`);
    }
  };

  const handleResumeGlobal = async () => {
    try {
      // Si la pausa es contextual (red medida / batería baja), activar override explícito
      if (snapshot.context_paused_reason) {
        await invoke("override_context_pause_now");
        showToast("info", "Sincronización forzada activada para esta sesión.");
      } else {
        await invoke("resume_all_sync");
      }
    } catch (e) {
      showToast("error", `No se pudo reanudar la sincronización: ${String(e)}`);
    }
  };

  const handleSyncAll = async () => {
    if (isPaused) {
      showToast("warn", "La sincronización está en pausa. Reanudala primero para sincronizar.");
      return;
    }
    if (activePairsCount === 0) {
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

  const handleStatusClick = () => {
    if (snapshot.auth_expired) {
      setShowOAuthModal(true);
    } else if (snapshot.unresolved_conflicts > 0) {
      setShowConflictsModal(true);
    } else {
      setActiveTab("folders");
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
        hasActivePairs={activePairsCount > 0}
        onPauseGlobal={handlePauseGlobal}
        onResumeGlobal={handleResumeGlobal}
        onSyncAll={handleSyncAll}
        onOpenOAuthUpgrade={() => setShowOAuthModal(true)}
        onStatusClick={handleStatusClick}
      />

      <main className="flex-1 min-w-0 h-screen overflow-hidden">
        {activeTab === "folders" && (
          <FoldersView
            pairs={config.pairs}
            snapshot={snapshot}
            onAddFolder={() => setShowAddFolder(true)}
            onOpenSafetyApproval={(pairId) => setActiveApprovalPairId(pairId)}
            onOpenConflicts={() => setShowConflictsModal(true)}
            onOpenOAuthUpgrade={() => setShowOAuthModal(true)}
            onRefresh={() => refreshBootstrap(false)}
            showToast={showToast}
          />
        )}

        {activeTab === "activity" && (
          <ActivityView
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
            onSaved={() => refreshBootstrap(false)}
            onPatchLocalSettings={patchLocalSettings}
            onOpenOAuthUpgrade={() => setShowOAuthModal(true)}
            onDisconnected={() => refreshBootstrap(true)}
            showToast={showToast}
          />
        )}
      </main>

      {showAddFolder && (
        <AddFolderModal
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
          canReconnectShared={!config.account.using_custom_oauth}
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

      <ToastStack toasts={toasts} onDismiss={dismissToast} />
      <ScaleHud visible={scaleHudVisible} scale={uiScale} />
    </div>
  );
}

function ScaleHud({ visible, scale }: { visible: boolean; scale: number }) {
  if (!visible) return null;
  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed top-4 left-1/2 -translate-x-1/2 z-[70] px-3.5 py-2 rounded-2xl text-xs font-medium bg-[#1D1D1F]/92 dark:bg-[#F5F5F7]/95 text-white dark:text-[#1D1D1F] shadow-xl backdrop-blur-md flex items-center gap-2"
    >
      <span>Tamaño de texto: {scale}%</span>
      {scale !== 100 && (
        <span className="opacity-70 text-[0.6875rem]">· Ctrl+0 para restablecer</span>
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
              aria-label="Cerrar notificación"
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
