import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { CameraPreset, PresetVersion } from "../types";
import { Icon } from "./Icon";
import { Modal } from "./Modal";

interface Props {
  preset: CameraPreset;
  isSafe: boolean;
  onClose: () => void;
  /** Cambió la posición (nombre, adónde apunta): recargar la lista. */
  onChanged: () => void;
  /** Ir a la posición y ajustarla con los controles de la página. */
  onAdjust: (p: CameraPreset) => void;
  onDelete: (p: CameraPreset) => void;
}

const when = (iso: string) =>
  new Date(iso).toLocaleString("es-HN", { day: "numeric", month: "short", hour: "numeric", minute: "2-digit" });

/**
 * Editar una posición guardada (José, 2026-12-20: «que las posiciones
 * puedan ser editadas su posición y guardar historial las 5 últimas»):
 * cambiarle el nombre, ajustar adónde apunta (`onAdjust`: la cámara va ahí
 * y la página muestra «Guardar aquí») y volver a una de sus 5 versiones
 * anteriores.
 */
export function PresetEditor({ preset, isSafe, onClose, onChanged, onAdjust, onDelete }: Props) {
  const [name, setName] = useState(preset.name);
  const [versions, setVersions] = useState<PresetVersion[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const load = () =>
    api
      .listPresetVersions(preset.camera_id, preset.preset_number)
      .then(setVersions)
      .catch(() => setVersions([]));
  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [preset.camera_id, preset.preset_number]);

  const saveName = async () => {
    const n = name.trim();
    if (!n || n === preset.name) return;
    setError(null);
    try {
      await api.renamePreset(preset.id, n);
      onChanged();
    } catch (e) {
      setError(String(e));
    }
  };

  const restore = async (v: PresetVersion) => {
    setBusy(v.id);
    setError(null);
    try {
      await api.restorePresetVersion(v.id);
      onChanged();
      await load();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(null);
    }
  };

  // La primera es la de ahora; las demás, el historial.
  const history = (versions ?? []).slice(1);

  return (
    <Modal
      title={`Editar «${preset.name}»`}
      onClose={() => !busy && onClose()}
      wide
      actions={
        <>
          {confirmDelete ? (
            <button
              className="btn btn--danger"
              style={{ marginRight: "auto" }}
              onClick={() => onDelete(preset)}
            >
              <Icon name="trash" size={14} /> Sí, borrar «{preset.name}»
            </button>
          ) : (
            <button
              className="btn btn--ghost btn--danger-hover"
              style={{ marginRight: "auto" }}
              onClick={() => setConfirmDelete(true)}
            >
              <Icon name="trash" size={14} /> Borrar
            </button>
          )}
          <button className="btn" onClick={onClose} disabled={!!busy}>
            Listo
          </button>
        </>
      }
    >
      <div className="preset-editor">
        <div className="preset-editor__now">
          <span className="preset-editor__shot">
            {preset.thumbnail ? <img src={preset.thumbnail} alt="" /> : <span>Sin foto</span>}
          </span>
          <div className="preset-editor__fields">
            <label className="field">
              Nombre
              <input
                value={name}
                maxLength={40}
                onChange={(e) => setName(e.target.value)}
                onBlur={saveName}
                onKeyDown={(e) => e.key === "Enter" && saveName()}
              />
            </label>
            {isSafe && <p className="hint">Es el plano seguro de esta cámara.</p>}
            <button className="btn btn--primary" onClick={() => onAdjust(preset)}>
              <Icon name="edit" size={14} /> Ajustar adónde apunta
            </button>
            <p className="hint">
              La cámara va a esta posición; muévela con el joystick, las flechas o el zoom y toca «Guardar aquí».
              Lo de antes queda en el historial.
            </p>
          </div>
        </div>

        <h4 className="preset-editor__title">Historial (las 5 anteriores)</h4>
        {versions === null ? (
          <p className="hint">Cargando…</p>
        ) : history.length === 0 ? (
          <p className="hint">Todavía no hay versiones anteriores. Cada vez que la ajustes, la de antes queda aquí.</p>
        ) : (
          <ul className="preset-history">
            {history.map((v) => {
              const canGo = v.pan !== null && v.tilt !== null && v.zoom !== null;
              return (
                <li key={v.id} className="preset-history__item">
                  <span className="preset-history__shot">
                    {v.thumbnail ? <img src={v.thumbnail} alt="" /> : <span>Sin foto</span>}
                  </span>
                  <span className="preset-history__text">
                    <strong>{v.name}</strong>
                    <span className="hint">{when(v.saved_at)}</span>
                  </span>
                  <button
                    className="btn btn--small"
                    onClick={() => restore(v)}
                    disabled={!canGo || !!busy}
                    title={
                      canGo
                        ? "La cámara va adonde apuntaba esta versión y la guarda ahí (la de ahora pasa al historial)"
                        : "Se guardó antes de que la app anotara adónde apuntaba: no se puede volver a ella"
                    }
                  >
                    {busy === v.id ? "Volviendo…" : "Volver a esta"}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
        {error && <p className="form-error">{error}</p>}
      </div>
    </Modal>
  );
}
