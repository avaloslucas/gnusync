import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

export const UI_SCALE_MIN = 80;
export const UI_SCALE_MAX = 130;
export const UI_SCALE_STEP = 10;
export const UI_SCALE_DEFAULT = 100;

const STORAGE_KEY = "gnusync:ui-scale";

export function clampUiScale(value: number): number {
  if (!Number.isFinite(value)) return UI_SCALE_DEFAULT;
  const snapped = Math.round(value / UI_SCALE_STEP) * UI_SCALE_STEP;
  return Math.max(UI_SCALE_MIN, Math.min(UI_SCALE_MAX, snapped));
}

function readStoredScale(): number {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return UI_SCALE_DEFAULT;
    return clampUiScale(Number(raw));
  } catch {
    return UI_SCALE_DEFAULT;
  }
}

function applyScaleToDom(scale: number) {
  document.documentElement.style.fontSize = `${scale}%`;
  try {
    window.localStorage.setItem(STORAGE_KEY, String(scale));
  } catch {
    // Ignorar si localStorage no está disponible
  }
}

/**
 * Aplica la escala persistida de forma síncrona antes de montar React
 * para evitar parpadeos (FOUC) al abrir la ventana.
 */
export function applyInitialUiScale(): number {
  const initial = readStoredScale();
  applyScaleToDom(initial);
  return initial;
}

export function useUiScale(persistedScale?: number) {
  const [scale, setScaleState] = useState<number>(() => readStoredScale());
  const [hudVisible, setHudVisible] = useState(false);

  const hudTimerRef = useRef<number | null>(null);
  const saveTimerRef = useRef<number | null>(null);
  const syncedFromBackendRef = useRef(false);

  const showHud = useCallback(() => {
    setHudVisible(true);
    if (hudTimerRef.current !== null) {
      window.clearTimeout(hudTimerRef.current);
    }
    hudTimerRef.current = window.setTimeout(() => {
      setHudVisible(false);
    }, 1400);
  }, []);

  const persistScaleToBackend = useCallback((next: number) => {
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
    }
    saveTimerRef.current = window.setTimeout(() => {
      invoke("set_ui_scale", { scale: next }).catch(() => {});
    }, 250);
  }, []);

  const updateScale = useCallback(
    (updater: number | ((prev: number) => number), announce = true) => {
      setScaleState((prev) => {
        const rawNext = typeof updater === "function" ? updater(prev) : updater;
        const next = clampUiScale(rawNext);
        applyScaleToDom(next);
        if (next !== prev) {
          persistScaleToBackend(next);
        }
        if (announce) {
          showHud();
        }
        return next;
      });
    },
    [persistScaleToBackend, showHud]
  );

  const zoomIn = useCallback(() => {
    updateScale((prev) => prev + UI_SCALE_STEP, true);
  }, [updateScale]);

  const zoomOut = useCallback(() => {
    updateScale((prev) => prev - UI_SCALE_STEP, true);
  }, [updateScale]);

  const resetScale = useCallback(() => {
    updateScale(UI_SCALE_DEFAULT, true);
  }, [updateScale]);

  // Reconciliar una vez con el valor guardado en config.json al completar bootstrap
  useEffect(() => {
    if (typeof persistedScale !== "number") return;
    const clamped = clampUiScale(persistedScale);
    if (!syncedFromBackendRef.current) {
      syncedFromBackendRef.current = true;
      setScaleState(clamped);
      applyScaleToDom(clamped);
    }
  }, [persistedScale]);

  // Atajos globales: Ctrl+ / Ctrl= / Numpad+, Ctrl- / Numpad-, Ctrl+0 / Numpad0
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;

      const isZoomIn =
        e.key === "+" ||
        e.key === "=" ||
        e.code === "Equal" ||
        e.code === "NumpadAdd";
      const isZoomOut =
        e.key === "-" ||
        e.key === "_" ||
        e.code === "Minus" ||
        e.code === "NumpadSubtract";
      const isReset =
        e.key === "0" || e.code === "Digit0" || e.code === "Numpad0";

      if (isZoomIn) {
        e.preventDefault();
        zoomIn();
      } else if (isZoomOut) {
        e.preventDefault();
        zoomOut();
      } else if (isReset) {
        e.preventDefault();
        resetScale();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [zoomIn, zoomOut, resetScale]);

  useEffect(() => {
    return () => {
      if (hudTimerRef.current !== null) window.clearTimeout(hudTimerRef.current);
      if (saveTimerRef.current !== null) window.clearTimeout(saveTimerRef.current);
    };
  }, []);

  return {
    scale,
    hudVisible,
    zoomIn,
    zoomOut,
    resetScale,
    setScale: (value: number) => updateScale(value, true),
  };
}
