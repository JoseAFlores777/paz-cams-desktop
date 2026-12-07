import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { slugify, uniqueSlug } from "../lib/labels";
import type { Camera } from "../types";
import { DiscoveryModal } from "./DiscoveryModal";
import { Icon } from "./Icon";
import { Modal } from "./Modal";

/** Lo de fábrica en las PTZOptics: casi nunca hay que tocarlo. */
const blankCamera = (): Camera => ({
  id: "",
  slug: "",
  name: "",
  location: "",
  ip_address: "",
  rtsp_port: 554,
  visca_port: 1259,
  rtsp_path: "/1",
  rtsp_user: null,
  rtsp_password: null,
  ptz_enabled: true,
  tracking_enabled: false,
  active: true,
  created_at: new Date().toISOString(),
});

type Errors = Partial<Record<"name" | "ip_address" | "rtsp_port" | "visca_port", string>>;

const IPV4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;

function validate(c: Camera): Errors {
  const errors: Errors = {};
  if (!c.name.trim()) errors.name = "Ponle un nombre.";
  const ip = c.ip_address.trim();
  const m = ip.match(IPV4);
  if (!ip) errors.ip_address = "Escribe la dirección IP de la cámara.";
  else if (/\s/.test(ip) || (/^[\d.]+$/.test(ip) && (!m || m.slice(1).some((n) => Number(n) > 255))))
    errors.ip_address = "No parece una dirección IP. Ej.: 192.168.0.19";
  const port = (n: number) => Number.isInteger(n) && n >= 1 && n <= 65535;
  if (!port(c.rtsp_port)) errors.rtsp_port = "Entre 1 y 65535.";
  if (!port(c.visca_port)) errors.visca_port = "Entre 1 y 65535.";
  return errors;
}

/** Si la base rechazó el identificador por repetido (una cámara borrada lo
 *  conserva para su historial). */
const isDuplicateSlug = (e: unknown) => /UNIQUE/i.test(String(e)) && /slug/i.test(String(e));

export function SettingsPage() {
  const [cameras, setCameras] = useState<Camera[] | null>(null);
  const [editing, setEditing] = useState<Camera | null>(null);
  const [showErrors, setShowErrors] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState<Camera | null>(null);
  const [discovering, setDiscovering] = useState(false);

  const reload = () => api.listCameras().then(setCameras).catch(console.error);
  useEffect(() => {
    reload();
  }, []);

  const open = (cam: Camera) => {
    setEditing(cam);
    setShowErrors(false);
    setSaveError(null);
  };

  const errors = editing ? validate(editing) : {};

  const save = async () => {
    if (!editing || saving) return;
    if (Object.keys(errors).length > 0) {
      setShowErrors(true);
      return;
    }
    setSaving(true);
    setSaveError(null);
    const cam: Camera = {
      ...editing,
      name: editing.name.trim(),
      location: editing.location.trim(),
      ip_address: editing.ip_address.trim(),
    };
    try {
      if (cam.id) {
        await api.updateCamera(cam);
      } else {
        // El identificador interno sale del nombre y no cambia después: lo
        // usan el historial y el video.
        const taken = (cameras ?? []).map((c) => c.slug);
        const base = slugify(cam.name) || "camara";
        let slug = uniqueSlug(base, taken);
        for (let attempt = 0; ; attempt++) {
          try {
            await api.createCamera({ ...cam, slug });
            break;
          } catch (e) {
            if (!isDuplicateSlug(e) || attempt >= 20) throw e;
            taken.push(slug);
            slug = uniqueSlug(base, taken);
          }
        }
      }
      setEditing(null);
      await api.reloadStreams().catch(console.error);
      reload();
    } catch (e) {
      console.error(e);
      setSaveError(`No se pudo guardar. ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const remove = async (cam: Camera) => {
    // Si estaba siguiendo a alguien, que deje de mover la cámara.
    await api.stopTracker(cam.id).catch(() => undefined);
    try {
      await api.deleteCamera(cam.id);
    } catch (e) {
      console.error(e);
    }
    setDeleting(null);
    await api.reloadStreams().catch(console.error);
    reload();
  };

  const field = (key: keyof Errors) => (showErrors && errors[key] ? " field--invalid" : "");
  const fieldError = (key: keyof Errors) =>
    showErrors && errors[key] ? <span className="field__error">{errors[key]}</span> : null;

  return (
    <div className="page">
      <div className="page__header">
        <h2>Cámaras</h2>
        <div className="page__actions">
          <button className="btn" onClick={() => setDiscovering(true)}>
            <Icon name="search" /> Buscar en la red
          </button>
          <button className="btn btn--primary" onClick={() => open(blankCamera())}>
            <Icon name="plus" /> Agregar cámara
          </button>
        </div>
      </div>

      {cameras === null ? (
        <div className="page__empty">Cargando…</div>
      ) : cameras.length === 0 ? (
        <div className="page__empty">
          <Icon name="camera" size={40} />
          <p>Todavía no hay cámaras.</p>
          <p className="hint">Búscalas en la red o agrégalas con su dirección IP.</p>
        </div>
      ) : (
        <table className="table">
          <thead>
            <tr>
              <th>Nombre</th>
              <th>Ubicación</th>
              <th>Dirección IP</th>
              <th>Se mueve</th>
              <th>
                <span className="sr-only">Acciones</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {cameras.map((cam) => (
              <tr key={cam.id}>
                <td>{cam.name}</td>
                <td>{cam.location || <span className="muted">—</span>}</td>
                <td>{cam.ip_address}</td>
                <td>{cam.ptz_enabled ? "Sí" : "No"}</td>
                <td className="actions">
                  <button
                    className="btn btn--ghost btn--icon btn--small"
                    title="Editar"
                    aria-label={`Editar ${cam.name}`}
                    onClick={() => open({ ...cam })}
                  >
                    <Icon name="edit" />
                  </button>
                  <button
                    className="btn btn--ghost btn--icon btn--small btn--danger-hover"
                    title="Eliminar"
                    aria-label={`Eliminar ${cam.name}`}
                    onClick={() => setDeleting(cam)}
                  >
                    <Icon name="trash" />
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      {discovering && (
        <DiscoveryModal
          existing={cameras ?? []}
          onClose={() => setDiscovering(false)}
          onImported={reload}
        />
      )}

      {deleting && (
        <Modal
          title={`¿Eliminar «${deleting.name}»?`}
          onClose={() => setDeleting(null)}
          actions={
            <>
              <button className="btn" onClick={() => setDeleting(null)}>
                Cancelar
              </button>
              <button className="btn btn--danger" onClick={() => remove(deleting)}>
                Eliminar
              </button>
            </>
          }
        >
          <p>Deja de verse en En vivo. El historial se conserva.</p>
        </Modal>
      )}

      {editing && (
        <Modal
          wide
          title={editing.id ? `Editar «${editing.name || "cámara"}»` : "Agregar cámara"}
          onClose={() => setEditing(null)}
          actions={
            <>
              <button className="btn" onClick={() => setEditing(null)}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={save} disabled={saving}>
                {saving ? "Guardando…" : "Guardar"}
              </button>
            </>
          }
        >
          <form
            className="form-grid"
            onSubmit={(e) => {
              e.preventDefault();
              save();
            }}
          >
            <label className={`field${field("name")}`}>
              Nombre
              <input
                value={editing.name}
                onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                placeholder="Ej.: Púlpito"
                aria-invalid={!!(showErrors && errors.name)}
              />
              {fieldError("name")}
            </label>
            <label className="field">
              Ubicación
              <input
                value={editing.location}
                onChange={(e) => setEditing({ ...editing, location: e.target.value })}
                placeholder="Ej.: Auditorio principal"
              />
            </label>
            <label className={`field${field("ip_address")}`}>
              Dirección IP
              <input
                value={editing.ip_address}
                onChange={(e) => setEditing({ ...editing, ip_address: e.target.value })}
                placeholder="Ej.: 192.168.0.19"
                inputMode="decimal"
                aria-invalid={!!(showErrors && errors.ip_address)}
              />
              {fieldError("ip_address")}
            </label>
            <label className="check" style={{ alignSelf: "start", marginTop: 22, minHeight: 34 }}>
              <input
                type="checkbox"
                checked={editing.ptz_enabled}
                onChange={(e) => setEditing({ ...editing, ptz_enabled: e.target.checked })}
              />
              <span>Se puede mover desde la app</span>
            </label>

            <details
              className="advanced field--full"
              open={showErrors && !!(errors.rtsp_port || errors.visca_port)}
            >
              <summary>Avanzado (normalmente no se cambia)</summary>
              <div className="form-grid">
                <label className={`field${field("rtsp_port")}`}>
                  Puerto del video
                  <input
                    type="number"
                    value={editing.rtsp_port}
                    onChange={(e) => setEditing({ ...editing, rtsp_port: Number(e.target.value) })}
                  />
                  {fieldError("rtsp_port")}
                </label>
                <label className={`field${field("visca_port")}`}>
                  Puerto de control
                  <input
                    type="number"
                    value={editing.visca_port}
                    onChange={(e) => setEditing({ ...editing, visca_port: Number(e.target.value) })}
                  />
                  {fieldError("visca_port")}
                </label>
                <label className="field field--full">
                  Ruta del video
                  <input
                    value={editing.rtsp_path}
                    onChange={(e) => setEditing({ ...editing, rtsp_path: e.target.value })}
                    placeholder="/1"
                  />
                </label>
                <label className="field">
                  Usuario de la cámara
                  <input
                    value={editing.rtsp_user ?? ""}
                    onChange={(e) => setEditing({ ...editing, rtsp_user: e.target.value || null })}
                    autoComplete="off"
                  />
                </label>
                <label className="field">
                  Contraseña de la cámara
                  <input
                    type="password"
                    value={editing.rtsp_password ?? ""}
                    onChange={(e) => setEditing({ ...editing, rtsp_password: e.target.value || null })}
                    autoComplete="new-password"
                  />
                </label>
              </div>
            </details>
            {/* Enter en cualquier campo guarda. */}
            <button type="submit" hidden />
          </form>
          {saveError && <p className="form-error">{saveError}</p>}
        </Modal>
      )}
    </div>
  );
}
