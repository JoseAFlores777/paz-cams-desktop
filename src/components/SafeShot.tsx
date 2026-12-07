import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { readGentle, readSafePreset } from "../lib/settings";
import { Icon } from "./Icon";

const plural = (n: number, one: string, many: string) => (n === 1 ? `1 ${one}` : `${n} ${many}`);

/**
 * «Toma segura»: para cuando algo sale mal al aire. Todas las cámaras dejan
 * de seguir a quien seguían y van a su plano seguro (en modo Suave, despacio).
 * Las que no tienen plano seguro se quedan quietas donde están.
 */
export function SafeShot() {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    if (!note) return;
    const t = setTimeout(() => setNote(null), 7000);
    return () => clearTimeout(t);
  }, [note]);

  const run = async () => {
    if (busy) return;
    setBusy(true);
    setNote(null);
    let moved = 0;
    let still = 0;
    let failed = 0;
    try {
      const cams = (await api.listCameras()).filter((c) => c.ptz_enabled);
      await Promise.all(
        cams.map(async (c) => {
          // Ir a una posición ya suelta a quien se seguía; sin plano seguro,
          // hay que soltarlo aparte.
          const preset = readSafePreset(c.id);
          if (preset === null) {
            await api.releaseTarget(c.id).catch(console.error);
            still++;
            return;
          }
          try {
            await api.recallPreset(c.id, preset, readGentle(c.id));
            moved++;
          } catch (e) {
            console.error(`Toma segura, ${c.name}:`, e);
            await api.releaseTarget(c.id).catch(console.error);
            failed++;
          }
        }),
      );
      const parts: string[] = [];
      if (moved) parts.push(`${plural(moved, "cámara fue", "cámaras fueron")} a su plano seguro.`);
      if (still) parts.push(still === 1 ? "1 sin plano seguro: se quedó quieta." : `${still} sin plano seguro: se quedaron quietas.`);
      if (failed) parts.push(`${plural(failed, "no contestó", "no contestaron")}.`);
      setNote(parts.join(" ") || "No hay cámaras que se muevan.");
    } catch (e) {
      console.error(e);
      setNote("No se pudo. Vuelve a intentar.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="safe-shot">
      <button
        className="btn btn--block safe-shot__btn"
        onClick={run}
        disabled={busy}
        title="Toma segura: todas las cámaras dejan de seguir y van a su plano seguro"
      >
        <Icon name="shield" size={18} />
        <span className="nav-label">{busy ? "Moviendo…" : "Toma segura"}</span>
      </button>
      {note && (
        <p className="safe-shot__note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}
