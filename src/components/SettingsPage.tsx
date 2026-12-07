import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { Camera } from "../types";
import { DiscoveryModal } from "./DiscoveryModal";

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

export function SettingsPage() {
  const [cameras, setCameras] = useState<Camera[]>([]);
  const [editing, setEditing] = useState<Camera | null>(null);
  const [discovering, setDiscovering] = useState(false);

  const reload = () => api.listCameras().then(setCameras);
  useEffect(() => {
    reload();
  }, []);

  const save = async () => {
    if (!editing) return;
    if (editing.id) {
      await api.updateCamera(editing);
    } else {
      await api.createCamera(editing);
    }
    setEditing(null);
    await api.reloadStreams();
    reload();
  };

  const remove = async (cam: Camera) => {
    if (!confirm(`¿Eliminar cámara "${cam.name}"?`)) return;
    await api.deleteCamera(cam.id);
    await api.reloadStreams();
    reload();
  };

  return (
    <div className="page">
      <div className="page__header">
        <h2>Cámaras</h2>
        <div className="page__actions">
          <button className="btn" onClick={() => setDiscovering(true)}>
            🔍 Buscar en la red
          </button>
          <button className="btn btn--primary" onClick={() => setEditing(blankCamera())}>
            + Nueva cámara
          </button>
        </div>
      </div>

      <table className="table">
        <thead>
          <tr>
            <th>Nombre</th>
            <th>Slug</th>
            <th>Ubicación</th>
            <th>IP</th>
            <th>PTZ</th>
            <th>IA</th>
            <th></th>
          </tr>
        </thead>
        <tbody>
          {cameras.map((cam) => (
            <tr key={cam.id}>
              <td>{cam.name}</td>
              <td><code>{cam.slug}</code></td>
              <td>{cam.location}</td>
              <td>{cam.ip_address}</td>
              <td>{cam.ptz_enabled ? "✓" : "—"}</td>
              <td>{cam.tracking_enabled ? "✓" : "—"}</td>
              <td className="actions">
                <button className="btn btn--small" onClick={() => setEditing({ ...cam })}>✎</button>
                <button className="btn btn--small btn--danger" onClick={() => remove(cam)}>🗑</button>
              </td>
            </tr>
          ))}
          {cameras.length === 0 && (
            <tr>
              <td colSpan={7} className="page__empty">
                No hay cámaras. Agrega la primera o búscalas en la red.
              </td>
            </tr>
          )}
        </tbody>
      </table>

      {discovering && (
        <DiscoveryModal
          existing={cameras}
          onClose={() => setDiscovering(false)}
          onImported={reload}
        />
      )}

      {editing && (
        <div className="modal-bg" onClick={() => setEditing(null)}>
          <div className="modal modal--wide" onClick={(e) => e.stopPropagation()}>
            <h3>{editing.id ? "Editar cámara" : "Nueva cámara"}</h3>
            <div className="form-grid">
              <label>
                Slug (interno)
                <input
                  value={editing.slug}
                  onChange={(e) => setEditing({ ...editing, slug: e.target.value })}
                  placeholder="optica_entrada"
                />
              </label>
              <label>
                Nombre
                <input
                  value={editing.name}
                  onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                />
              </label>
              <label>
                Ubicación
                <input
                  value={editing.location}
                  onChange={(e) => setEditing({ ...editing, location: e.target.value })}
                />
              </label>
              <label>
                IP
                <input
                  value={editing.ip_address}
                  onChange={(e) => setEditing({ ...editing, ip_address: e.target.value })}
                  placeholder="192.168.1.100"
                />
              </label>
              <label>
                Puerto RTSP
                <input
                  type="number"
                  value={editing.rtsp_port}
                  onChange={(e) => setEditing({ ...editing, rtsp_port: Number(e.target.value) })}
                />
              </label>
              <label>
                Puerto VISCA
                <input
                  type="number"
                  value={editing.visca_port}
                  onChange={(e) => setEditing({ ...editing, visca_port: Number(e.target.value) })}
                />
              </label>
              <label>
                Path RTSP
                <input
                  value={editing.rtsp_path}
                  onChange={(e) => setEditing({ ...editing, rtsp_path: e.target.value })}
                  placeholder="/1"
                />
              </label>
              <label>
                Usuario RTSP (opcional)
                <input
                  value={editing.rtsp_user ?? ""}
                  onChange={(e) =>
                    setEditing({ ...editing, rtsp_user: e.target.value || null })
                  }
                />
              </label>
              <label>
                Password RTSP (opcional)
                <input
                  type="password"
                  value={editing.rtsp_password ?? ""}
                  onChange={(e) =>
                    setEditing({ ...editing, rtsp_password: e.target.value || null })
                  }
                />
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={editing.ptz_enabled}
                  onChange={(e) => setEditing({ ...editing, ptz_enabled: e.target.checked })}
                />
                <span>PTZ habilitado</span>
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={editing.tracking_enabled}
                  onChange={(e) =>
                    setEditing({ ...editing, tracking_enabled: e.target.checked })
                  }
                />
                <span>Auto-tracking IA</span>
              </label>
            </div>
            <div className="modal__actions">
              <button className="btn" onClick={() => setEditing(null)}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={save}>
                Guardar
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
