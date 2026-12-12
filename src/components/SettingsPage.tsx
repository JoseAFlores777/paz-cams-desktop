import { useEffect, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import logo from "../assets/logo.png";
import { api } from "../lib/api";
import { slugify, uniqueSlug } from "../lib/labels";
import { collectSettings, restoreSettings } from "../lib/settings";
import { useCameraHealth } from "../hooks/useCameraHealth";
import type { Camera } from "../types";
import { DiscoveryModal } from "./DiscoveryModal";
import { Icon } from "./Icon";
import { Modal } from "./Modal";
import { OverviewSection } from "./OverviewSection";
import { UpdateSection } from "./UpdateSection";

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

/** «No contesta» junto al nombre, solo cuando la cámara no responde. */
function HealthBadge({ camera }: { camera: Camera }) {
  const health = useCameraHealth(camera);
  if (health !== "no_reply") return null;
  return (
    <span
      className="badge badge--danger"
      title="No contesta a las órdenes de mover. Revisa que esté encendida y conectada a la red."
    >
      No contesta
    </span>
  );
}

const count = (n: number, one: string, many: string) => (n === 1 ? `1 ${one}` : `${n} ${many}`);

/** Guardar y cargar cámaras, posiciones y ajustes de este equipo en un
 *  archivo: para pasarlos a otra computadora o recuperarlos. */
/** Qué app es, su versión y de quién es: al final de Cámaras. */
function AboutSection() {
  const [version, setVersion] = useState<string | null>(null);
  useEffect(() => {
    getVersion()
      .then(setVersion)
      .catch(() => setVersion(null));
  }, []);
  return (
    <section className="settings-section about">
      <img className="about__logo" src={logo} alt="" />
      <div>
        <h3>
          El Calvario Studio
          {version && <span className="about__version"> · versión {version}</span>}
        </h3>
        <p className="hint">
          © 2026 Iglesia Bautista El Calvario · Tegucigalpa, Honduras. Todos los derechos reservados.
        </p>
      </div>
    </section>
  );
}

function BackupSection({ onImported }: { onImported: () => void }) {
  const [withPasswords, setWithPasswords] = useState(false);
  const [confirmImport, setConfirmImport] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ tone: "ok" | "error"; text: string } | null>(null);

  const save = async () => {
    setBusy(true);
    setNote(null);
    try {
      const path = await api.exportBackup(withPasswords, collectSettings());
      if (path) setNote({ tone: "ok", text: `Copia guardada en ${path}` });
    } catch (e) {
      console.error(e);
      setNote({ tone: "error", text: `No se pudo guardar la copia. ${String(e)}` });
    } finally {
      setBusy(false);
    }
  };

  const load = async () => {
    setConfirmImport(false);
    setBusy(true);
    setNote(null);
    try {
      const result = await api.importBackup();
      if (!result) return;
      restoreSettings(result.settings, result.summary.camera_ids);
      const { cameras_added: added, cameras_updated: updated, presets } = result.summary;
      const parts = [
        added ? count(added, "cámara nueva", "cámaras nuevas") : "",
        updated ? count(updated, "cámara actualizada", "cámaras actualizadas") : "",
        presets ? count(presets, "posición guardada", "posiciones guardadas") : "",
        result.summary.overview_points
          ? count(result.summary.overview_points, "punto de calibración", "puntos de calibración")
          : "",
      ].filter(Boolean);
      setNote({
        tone: "ok",
        text: parts.length ? `Copia cargada: ${parts.join(", ")}.` : "La copia no traía cámaras.",
      });
      onImported();
    } catch (e) {
      console.error(e);
      setNote({ tone: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="settings-section">
      <h3>Copia de seguridad</h3>
      <p className="hint">
        Guarda las cámaras, sus posiciones, la cámara fija y su calibración, y los ajustes de este
        equipo (plano seguro, modo Suave, cuadro guía) en un archivo, para pasarlos a otra computadora o recuperarlos.
      </p>
      <label className="check">
        <input type="checkbox" checked={withPasswords} onChange={(e) => setWithPasswords(e.target.checked)} />
        <span>Incluir las contraseñas de las cámaras</span>
      </label>
      {withPasswords && (
        <p className="hint">Quien tenga el archivo podrá leerlas: guárdalo en un lugar seguro.</p>
      )}
      <div className="settings-section__actions">
        <button className="btn" onClick={save} disabled={busy}>
          <Icon name="save" /> Guardar copia…
        </button>
        <button className="btn" onClick={() => setConfirmImport(true)} disabled={busy}>
          <Icon name="upload" /> Cargar copia…
        </button>
      </div>
      {note && (
        <p className={note.tone === "error" ? "form-error" : "hint"} role="status">
          {note.text}
        </p>
      )}

      {confirmImport && (
        <Modal
          title="¿Cargar una copia de seguridad?"
          onClose={() => setConfirmImport(false)}
          actions={
            <>
              <button className="btn" onClick={() => setConfirmImport(false)}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={load}>
                Elegir archivo…
              </button>
            </>
          }
        >
          <p>
            Las cámaras que ya están aquí se actualizan con lo de la copia, y sus posiciones con el mismo
            número se reemplazan. Las demás cámaras y posiciones no se tocan.
          </p>
        </Modal>
      )}
    </section>
  );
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
                <td>
                  <span className="cell-with-badge">
                    {cam.name}
                    <HealthBadge camera={cam} />
                  </span>
                </td>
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

      <OverviewSection />
      {cameras !== null && <BackupSection onImported={reload} />}
      <UpdateSection />
      <AboutSection />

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
