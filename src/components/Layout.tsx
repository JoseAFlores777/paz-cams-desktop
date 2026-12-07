import { NavLink, Outlet, useLocation } from "react-router-dom";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";

const LINKS: { to: string; label: string; icon: IconName }[] = [
  { to: "/live", label: "En vivo", icon: "live" },
  { to: "/events", label: "Historial", icon: "history" },
  { to: "/settings", label: "Cámaras", icon: "camera" },
];

export function Layout() {
  const { pathname } = useLocation();
  // La página de una cámara se abre desde En vivo: queda marcado.
  const inLive = pathname.startsWith("/cameras/");

  return (
    <div className="layout">
      <aside className="sidebar">
        <div className="brand">
          <Icon name="camera" size={22} />
          <span>Paz Cams</span>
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
      </aside>
      <main className="main">
        <Outlet />
      </main>
    </div>
  );
}
