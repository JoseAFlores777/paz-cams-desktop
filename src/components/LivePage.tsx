import { useEffect, useState } from "react";
import type { CSSProperties } from "react";
import { useNavigate } from "react-router-dom";
import { api } from "../lib/api";
import type { Camera } from "../types";
import { CameraTile } from "./CameraTile";
import { Icon } from "./Icon";

type Layout = 1 | 4 | 9;
const LAYOUT_KEY = "paz-cams:live-layout";

export function LivePage() {
  const navigate = useNavigate();
  const [cameras, setCameras] = useState<Camera[]>([]);
  const [layout, setLayoutState] = useState<Layout>(() => {
    const saved = Number(localStorage.getItem(LAYOUT_KEY));
    return saved === 1 || saved === 9 ? saved : 4;
  });
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    api
      .listCameras()
      .then((cams) => setCameras(cams))
      .finally(() => setLoading(false));
  }, []);

  const setLayout = (n: Layout) => {
    setLayoutState(n);
    localStorage.setItem(LAYOUT_KEY, String(n));
  };

  if (loading) return <div className="page__empty">Cargando…</div>;

  if (cameras.length === 0) {
    return (
      <div className="page__empty">
        <Icon name="camera" size={40} />
        <p>Todavía no hay cámaras.</p>
        <button className="btn btn--primary" onClick={() => navigate("/settings")}>
          Agregar cámaras
        </button>
      </div>
    );
  }

  const visible = cameras.slice(0, layout);
  // Columnas según las cámaras que de verdad se ven: con una sola, ocupa todo.
  const cols = visible.length <= 1 ? 1 : visible.length <= 4 ? 2 : 3;
  const rows = Math.ceil(visible.length / cols);

  return (
    <div className="page">
      <div className="page__header">
        <h2>En vivo</h2>
        {cameras.length > 1 && (
          <div className="segmented" role="group" aria-label="Cámaras a la vez">
            {([1, 4, 9] as const).map((n) => (
              <button
                key={n}
                aria-pressed={layout === n}
                title={n === 1 ? "Ver 1 cámara" : `Ver ${n} cámaras`}
                onClick={() => setLayout(n)}
              >
                {n}
              </button>
            ))}
          </div>
        )}
      </div>
      <div className="grid-area">
        <div className="grid" style={{ "--cols": cols, "--rows": rows } as CSSProperties}>
          {visible.map((cam) => (
            <CameraTile key={cam.id} camera={cam} />
          ))}
        </div>
      </div>
    </div>
  );
}
