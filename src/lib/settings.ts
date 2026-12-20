/** Ajustes de la interfaz que se guardan en este equipo (localStorage), no
 *  en la base. Los de una cámara llevan su identificador al final. */
export const PREFIX = "paz-cams:";

/** Plano seguro de la cámara: adónde va con Inicio, con «Toma segura» y si
 *  pierde de vista a quien sigue. La clave conserva su nombre viejo para no
 *  perder lo que ya estaba elegido. */
export const safePresetKey = (cameraId: string) => `${PREFIX}lost-preset:${cameraId}`;
/** Cuántos segundos sin ver a quien sigue antes de ir al plano seguro. */
export const lostAfterKey = (cameraId: string) => `${PREFIX}lost-after:${cameraId}`;
/** Modo Suave: todo se mueve despacio, para cuando la cámara está al aire. */
export const gentleKey = (cameraId: string) => `${PREFIX}gentle:${cameraId}`;
/** Cómo enfoca la cámara: "auto" (como viene), "stable" (automático que
 *  busca foco menos) o "fixed" (manual, enfoca al terminar el zoom). */
export type FocusMode = "auto" | "stable" | "fixed";
export const focusKey = (cameraId: string) => `${PREFIX}focus:${cameraId}`;
export function readFocus(cameraId: string): FocusMode {
  const v = localStorage.getItem(focusKey(cameraId));
  return v === "stable" || v === "fixed" ? v : "auto";
}
/** Cuadro guía del seguimiento. */
export const guideKey = (cameraId: string) => `${PREFIX}follow-guide:${cameraId}`;

/** Las claves que van por cámara: `paz-cams:<nombre>:<id de la cámara>`. */
const PER_CAMERA = /^paz-cams:(lost-preset|lost-after|gentle|follow-guide|focus):(.+)$/;

/** Lo que se puede elegir en «Esperar antes del plano seguro» (en el
 *  seguimiento, `LOST_AFTER_RANGE` va de 1 a 60). */
export const LOST_AFTER_CHOICES = [2, 3, 4, 5, 6, 8, 10, 15, 20, 30, 45, 60];
export const LOST_AFTER_DEFAULT = 4;

export function readLostAfter(cameraId: string): number {
  const v = Number(localStorage.getItem(lostAfterKey(cameraId)));
  return Number.isInteger(v) && v >= 1 && v <= 60 ? v : LOST_AFTER_DEFAULT;
}

export function readSafePreset(cameraId: string): number | null {
  const v = Number(localStorage.getItem(safePresetKey(cameraId)));
  return Number.isInteger(v) && v > 0 ? v : null;
}

export function readGentle(cameraId: string): boolean {
  return localStorage.getItem(gentleKey(cameraId)) === "1";
}

/** Todos los ajustes de este equipo, para la copia de seguridad. */
export function collectSettings(): Record<string, string> {
  const out: Record<string, string> = {};
  for (let i = 0; i < localStorage.length; i++) {
    const k = localStorage.key(i);
    if (k?.startsWith(PREFIX)) out[k] = localStorage.getItem(k) ?? "";
  }
  return out;
}

/** Pone los ajustes de una copia. Los de una cámara pasan a su identificador
 *  de aquí (`ids`: el de la copia → el de aquí); los de cámaras que no
 *  venían en la copia se descartan. Devuelve cuántos se pusieron. */
export function restoreSettings(
  settings: Record<string, unknown> | null | undefined,
  ids: Record<string, string>,
): number {
  if (!settings || typeof settings !== "object") return 0;
  let n = 0;
  for (const [key, value] of Object.entries(settings)) {
    if (!key.startsWith(PREFIX) || typeof value !== "string") continue;
    const m = key.match(PER_CAMERA);
    if (m) {
      const here = ids[m[2]];
      if (!here) continue;
      localStorage.setItem(`${PREFIX}${m[1]}:${here}`, value);
    } else {
      localStorage.setItem(key, value);
    }
    n++;
  }
  return n;
}

/** ⌘ en Mac, Ctrl en Windows: para mostrar los atajos. */
export const MOD_KEY = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl";
