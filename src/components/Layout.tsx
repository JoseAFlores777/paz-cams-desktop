import { useEffect, useState } from "react";
import { NavLink, Outlet, useLocation } from "react-router-dom";
import { api } from "../lib/api";
import logo from "../assets/logo.png";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import { SafeShot } from "./SafeShot";
import { StartupNotice } from "./StartupNotice";

/** Al abrir (con unos segundos de margen para no competir con el video),
 *  si hay una versión nueva. Sin internet o sin acceso, nada. */
function useNewVersion(): string | null {
  const [latest, setLatest] = useState<string | null>(null);
  useEffect(() => {
    const t = window.setTimeout(() => {
      api
        .checkUpdate()
        .then((i) => setLatest(i.available ? i.latest : null))
        .catch(() => setLatest(null));
    }, 8000);
    return () => window.clearTimeout(t);
  }, []);
  return latest;
}

const LINKS: { to: string; label: string; icon: IconName }[] = [
  { to: "/live", label: "En vivo", icon: "live" },
  { to: "/events", label: "Historial", icon: "history" },
  { to: "/settings", label: "Cámaras", icon: "camera" },
];

export function Layout() {
  const { pathname } = useLocation();
  // La página de una cámara se abre desde En vivo: queda marcado.
  const inLive = pathname.startsWith("/cameras/");
  const newVersion = useNewVersion();

  return (
    <div className="layout">
      <aside className="sidebar">
        <div className="brand" title="El Calvario Studio">
          <img className="brand__logo" src={logo} alt="Iglesia Bautista El Calvario" />
          <div className="brand__name">
            <strong>El Calvario</strong>
            <small>Studio</small>
          </div>
        </div>
        <nav aria-label="Secciones">
          {LINKS.map((l) => (
            <NavLink
              key={l.to}
              to={l.to}
              title={l.label}
              className={({ isActive }) =>
                isActive || (inLive && l.to === "/live") ? "active" : ""
              }
            >
              <Icon name={l.icon} size={18} />
              <span className="nav-label">{l.label}</span>
            </NavLink>
          ))}
        </nav>
        {newVersion && (
          <NavLink
            to="/settings#actualizaciones"
            className="new-version"
            title={`Hay una versión nueva: ${newVersion}`}
          >
            <Icon name="update" size={16} />
            <span className="nav-label">Versión {newVersion}</span>
          </NavLink>
        )}
        <SafeShot />
      </aside>
      <main className="main">
        <Outlet />
      </main>
      <StartupNotice />
    </div>
  );
}
