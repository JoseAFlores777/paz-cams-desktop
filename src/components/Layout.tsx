import { NavLink, Outlet } from "react-router-dom";

export function Layout() {
  return (
    <div className="layout">
      <aside className="sidebar">
        <div className="brand">
          <span className="brand__icon">👁</span>
          <span>Paz Ópticas</span>
        </div>
        <nav>
          <NavLink to="/live" className={({ isActive }) => (isActive ? "active" : "")}>
            <span>▦</span> En vivo
          </NavLink>
          <NavLink to="/events" className={({ isActive }) => (isActive ? "active" : "")}>
            <span>⏱</span> Eventos
          </NavLink>
          <NavLink to="/settings" className={({ isActive }) => (isActive ? "active" : "")}>
            <span>⚙</span> Configuración
          </NavLink>
        </nav>
      </aside>
      <main className="main">
        <Outlet />
      </main>
    </div>
  );
}
