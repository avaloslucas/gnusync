import { useSyncExternalStore } from "react";
import type { PairRuntimeState, SyncStats } from "../types/gnusync";

type Listener = () => void;

let statsMap: Record<string, SyncStats> = {};
const listeners = new Set<Listener>();

function emit() {
  for (const l of listeners) {
    l();
  }
}

function subscribe(listener: Listener) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function setPairLiveStats(pairId: string, stats: SyncStats) {
  statsMap = { ...statsMap, [pairId]: stats };
  emit();
}

export function pruneInactiveLiveStats(pairStates: Record<string, PairRuntimeState>) {
  let changed = false;
  for (const pid of Object.keys(statsMap)) {
    const st = pairStates[pid];
    if (!st || st.status !== "syncing") {
      changed = true;
      break;
    }
  }
  if (!changed) return;
  const next: Record<string, SyncStats> = {};
  for (const [pid, val] of Object.entries(statsMap)) {
    if (pairStates[pid]?.status === "syncing") {
      next[pid] = val;
    }
  }
  statsMap = next;
  emit();
}

export function usePairLiveStats(pairId: string): SyncStats | null {
  return useSyncExternalStore(
    subscribe,
    () => statsMap[pairId] ?? null,
    () => null
  );
}

export function useAllLiveStats(): Record<string, SyncStats> {
  return useSyncExternalStore(
    subscribe,
    () => statsMap,
    () => statsMap
  );
}
