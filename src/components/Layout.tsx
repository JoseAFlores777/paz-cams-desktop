import { useEffect } from "react";
import { NavLink, Outlet, useLocation } from "react-router-dom";
import { api } from "../lib/api";
import logo from "../assets/logo.png";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import { SafeShot } from "./SafeShot";
import { StartupNotice } from "./StartupNotice";
import { RestartToUpdate } from "./RestartToUpdate";
import { percentOf, useUpdateStatus } from "../lib/updates";

/** Cada cuánto se vuelve a buscar una versión nueva con la app abierta. */
const CHECK_EVERY_MS = 3 * 60 * 60 * 1000;

/** Al abrir (con unos segundos de margen para no competir con el video) y
 *  cada `CHECK_EVERY_MS`, si hay una versión nueva; si se puede instalar
 *  desde la app, la baja sola en segundo plano (José, 2026-12-20: «que sea
 *  transparente … que solo me dé un cuadrito de refrescar»). Instalarla
 *  queda para cuando el operador toque «Reiniciar y actualizar». Sin
 *  internet o sin acceso, nada. */
function useBackgroundUpdate() {
  useEffect(() => {
    const run = () =>
      api
        .checkUpdate()
        .then((i) => {
          if (i.available && i.can_install) return api.downloadUpdate();
        })
        .catch(() => {});
    const first = window.setTimeout(run, 8000);
    const every = window.setInterval(run, CHECK_EVERY_MS);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(every);
    };
  }, []);
  return useUpdateStatus();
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
  const update = useBackgroundUpdate();
  const newVersion = update?.info?.available ? update.info.latest : null;
  const pct = percentOf(update);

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
        {update?.phase === "ready" && update.ready ? (
          <div className="new-version new-version--ready">
            <span className="new-version__text nav-label">Versión {update.ready} lista</span>
            <RestartToUpdate version={update.ready} className="btn btn--primary btn--small new-version__btn" />
          </div>
        ) : update?.phase === "downloading" || update?.phase === "installing" ? (
          <NavLink
            to="/settings#actualizaciones"
            className="new-version"
            title="Bajando la versión nueva en segundo plano: puedes seguir usando la app"
          >
            <Icon name="update" size={16} />
            <span className="nav-label">
              {update.phase === "installing" ? "Instalando…" : `Bajando ${newVersion ?? ""}${pct !== null ? ` · ${pct}%` : "…"}`}
            </span>
          </NavLink>
        ) : newVersion && (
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
