import { useCallback, useState } from "react";
import { PREFIX } from "../lib/settings";

/** Tamaños de la pantalla de una cámara que el operador ajusta arrastrando
 *  las barritas (José, 2026-12-20: «ajustar los menús con slider para
 *  ajustar los tamaños a gusto de cada cosa»). Son de este equipo, no de
 *  cada cámara: así todas se ven igual. */
export const layoutKey = `${PREFIX}layout`;

export interface PanelSizes {
  /** Ancho del panel de la derecha (Seguir, Personas, Ajustes), en px. */
  side: number;
  /** Alto de los controles de abajo (Controles, Posiciones, Cámara fija), en px. */
  dock: number;
  /** Ancho de cada foto en la pestaña Posiciones, en px. */
  thumb: number;
}

export const SIZE_LIMITS = {
  side: { min: 240, max: 560 },
  dock: { min: 150, max: 640 },
  thumb: { min: 110, max: 320 },
} as const;

export const DEFAULT_SIZES: PanelSizes = { side: 320, dock: 230, thumb: 180 };

const clamp = (v: number, min: number, max: number) => Math.round(Math.min(max, Math.max(min, v)));

export function cleanSizes(raw: unknown): PanelSizes {
  const o = (raw && typeof raw === "object" ? raw : {}) as Partial<Record<keyof PanelSizes, unknown>>;
  const pick = (k: keyof PanelSizes) => {
    const v = Number(o[k]);
    return Number.isFinite(v) && v > 0 ? clamp(v, SIZE_LIMITS[k].min, SIZE_LIMITS[k].max) : DEFAULT_SIZES[k];
  };
  return { side: pick("side"), dock: pick("dock"), thumb: pick("thumb") };
}

export function readSizes(): PanelSizes {
  try {
    return cleanSizes(JSON.parse(localStorage.getItem(layoutKey) ?? "null"));
  } catch {
    return DEFAULT_SIZES;
  }
}

export function usePanelSizes() {
  const [sizes, setSizes] = useState<PanelSizes>(readSizes);
  const change = useCallback((k: keyof PanelSizes, v: number) => {
    setSizes((s) => {
      const next = { ...s, [k]: clamp(v, SIZE_LIMITS[k].min, SIZE_LIMITS[k].max) };
      localStorage.setItem(layoutKey, JSON.stringify(next));
      return next;
    });
  }, []);
  const reset = useCallback(() => {
    localStorage.removeItem(layoutKey);
    setSizes(DEFAULT_SIZES);
  }, []);
  const changed = (Object.keys(DEFAULT_SIZES) as (keyof PanelSizes)[]).some((k) => sizes[k] !== DEFAULT_SIZES[k]);
  return { sizes, change, reset, changed };
}
