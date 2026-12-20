import { useEffect, useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type { UpdateStatus } from "../types";

/**
 * En qué va la actualización, para toda la app: lo sabe Rust (`Updater` en
 * `update.rs`) y lo avisa con `update-status`. Así la barra de progreso no se
 * pierde al cambiar de pantalla (José, 2026-12-20).
 */
let current: UpdateStatus | null = null;
const subscribers = new Set<() => void>();
let started = false;

function set(s: UpdateStatus) {
  current = s;
  subscribers.forEach((f) => f());
}

function ensureStarted() {
  if (started) return;
  started = true;
  let gotEvent = false;
  listen<UpdateStatus>("update-status", (e) => {
    gotEvent = true;
    set(e.payload);
  }).catch(() => {
    started = false;
  });
  api
    .updateStatus()
    .then((s) => !gotEvent && set(s))
    .catch(() => {});
}

function subscribe(f: () => void) {
  subscribers.add(f);
  return () => {
    subscribers.delete(f);
  };
}

export function useUpdateStatus(): UpdateStatus | null {
  useEffect(ensureStarted, []);
  return useSyncExternalStore(subscribe, () => current);
}

export const percentOf = (s: UpdateStatus | null): number | null =>
  s?.total ? Math.min(100, Math.round((s.downloaded / s.total) * 100)) : null;
