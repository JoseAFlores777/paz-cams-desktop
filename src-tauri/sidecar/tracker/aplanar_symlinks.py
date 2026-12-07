"""Quita los symlinks de la carpeta que arma PyInstaller, sin duplicar nada.

Uso (lo llama build.sh, solo en Mac):
  python aplanar_symlinks.py ../tracker-dist

Por qué: Tauri copia la carpeta del detector dentro de la app
(bundle.resources) y al hacerlo convierte cada symlink de archivo en un
archivo real y se salta los symlinks de carpeta. PyInstaller deja ~100
symlinks: por cada biblioteca que viene dentro de un paquete
(torch/lib/libtorch_cpu.dylib, cv2/.dylibs/...) pone un symlink con el mismo
nombre en _internal/, porque las bibliotecas se buscan como @rpath/<nombre> y
el @rpath de todas apunta a _internal/. En la app eso eran ~570 MB copiados
dos veces (libtorch_cpu sola pesa 420 MB).

Qué hace: por cada symlink de archivo deja el archivo real donde estaba el
symlink de _internal/ (el lugar donde lo busca dyld) y borra el original de
dentro del paquete. Como el archivo cambia de carpeta, reescribe sus
LC_RPATH relativos (@loader_path/...) para que sigan apuntando a la misma
carpeta, y lo vuelve a firmar ad hoc: install_name_tool rompe la firma y en
Apple Silicon una biblioteca con la firma rota no carga. Los symlinks de
carpeta (los de Python.framework) los borra: Tauri tampoco los copia, y así
tracker-dist queda igual a lo que termina dentro de la app, de modo que
probar tracker-dist/tracker prueba lo mismo que corre en la app.

Al final revisa cada binario Mach-O de la carpeta: cada dependencia
@rpath/... tiene que encontrarse por los LC_RPATH del propio binario. Si una
no se encuentra, sale con error y build.sh falla, en vez de dejar un detector
que se cae al arrancar.

Nadie carga estas bibliotecas por ruta desde Python (torch, cv2, numpy y PIL
las cargan como dependencias de sus módulos nativos), por eso se pueden mover
fuera de su paquete. Si un paquete nuevo lo hiciera, el detector fallaría al
importarlo: prueba siempre el ejecutable empaquetado.
"""

from __future__ import annotations

import os
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

MAGIAS_MACHO = (
    b"\xcf\xfa\xed\xfe",  # 64 bits
    b"\xce\xfa\xed\xfe",  # 32 bits
    b"\xca\xfe\xba\xbe",  # universal
    b"\xca\xfe\xba\xbf",  # universal 64
)
COMANDOS_DE_DEPENDENCIA = {
    "LC_LOAD_DYLIB",
    "LC_LOAD_WEAK_DYLIB",
    "LC_REEXPORT_DYLIB",
    "LC_LAZY_LOAD_DYLIB",
    "LC_LOAD_UPWARD_DYLIB",
}
PREFIJOS_DEL_SISTEMA = ("/usr/lib/", "/System/")


def es_macho(ruta: Path) -> bool:
    if ruta.is_symlink() or not ruta.is_file():
        return False
    with open(ruta, "rb") as f:
        return f.read(4) in MAGIAS_MACHO


def comandos_de_carga(ruta: Path) -> tuple[list[str], list[str]]:
    """Devuelve (dependencias, rpaths) leyendo `otool -l`."""
    salida = subprocess.run(
        ["otool", "-l", str(ruta)], check=True, capture_output=True, text=True
    ).stdout
    deps: list[str] = []
    rpaths: list[str] = []
    cmd = None
    for linea in salida.splitlines():
        linea = linea.strip()
        if linea.startswith("cmd "):
            cmd = linea.split(None, 1)[1]
        elif linea.startswith(("name ", "path ")):
            valor = linea.split(None, 1)[1].rsplit(" (offset", 1)[0]
            if cmd == "LC_RPATH":
                rpaths.append(valor)
            elif cmd in COMANDOS_DE_DEPENDENCIA:
                deps.append(valor)
    return deps, rpaths


def resolver_rpath(rpath: str, binario: Path, raiz: Path) -> Path | None:
    """Carpeta a la que apunta un LC_RPATH, o None si queda fuera de `raiz`."""
    if rpath.startswith("@loader_path"):
        carpeta = binario.parent / rpath[len("@loader_path"):].lstrip("/")
    elif rpath.startswith("@executable_path"):
        # El ejecutable es el bootloader de PyInstaller, en la raíz.
        carpeta = raiz / rpath[len("@executable_path"):].lstrip("/")
    else:
        carpeta = Path(rpath)
    carpeta = Path(os.path.normpath(carpeta))
    # Un rpath absoluto de la máquina donde se compiló (lo trae el gfortran de
    # scipy) no cuenta: en otra Mac esa carpeta no existe.
    if carpeta != raiz and raiz not in carpeta.parents:
        return None
    return carpeta


def firmar(ruta: Path) -> None:
    subprocess.run(
        ["codesign", "--force", "--sign", "-", str(ruta)],
        check=True, capture_output=True,
    )


def mover_y_reubicar(original: Path, destino: Path, raiz: Path) -> None:
    """Mueve `original` a `destino` y corrige sus LC_RPATH relativos."""
    os.replace(original, destino)
    if not es_macho(destino):
        return
    _, rpaths = comandos_de_carga(destino)
    cambios = []
    for rpath in rpaths:
        if not rpath.startswith("@loader_path"):
            continue
        apuntaba = Path(os.path.normpath(
            original.parent / rpath[len("@loader_path"):].lstrip("/")
        ))
        relativo = os.path.relpath(apuntaba, destino.parent)
        nuevo = "@loader_path" if relativo == "." else f"@loader_path/{relativo}"
        if nuevo != rpath:
            cambios.append((rpath, nuevo))
    if not cambios:
        return
    for viejo, nuevo in cambios:
        if nuevo in rpaths:
            args = ["-delete_rpath", viejo]
        else:
            args = ["-rpath", viejo, nuevo]
        subprocess.run(
            ["install_name_tool", *args, str(destino)],
            check=True, capture_output=True,
        )
    firmar(destino)


def aplanar(raiz: Path) -> tuple[int, int, int]:
    """Devuelve (symlinks de archivo, bytes que Tauri habría duplicado, symlinks de carpeta)."""
    symlinks: list[Path] = []
    for carpeta, subcarpetas, archivos in os.walk(raiz, followlinks=False):
        for nombre in subcarpetas + archivos:
            ruta = Path(carpeta) / nombre
            if ruta.is_symlink():
                symlinks.append(ruta)

    # Primero agrupa por archivo real: dos symlinks pueden apuntar al mismo
    # (Python y Python.framework/Python).
    por_destino: dict[Path, list[Path]] = defaultdict(list)
    de_carpeta: list[Path] = []
    for link in symlinks:
        real = link.resolve(strict=True)
        if real != raiz and raiz not in real.parents:
            raise SystemExit(f"{link} apunta fuera de la carpeta del detector: {real}")
        if real.is_dir():
            de_carpeta.append(link)
        else:
            por_destino[real].append(link)

    duplicados = 0
    for real, links in sorted(por_destino.items()):
        # Se queda el symlink menos profundo: el de _internal/, que es la
        # carpeta a la que apuntan los @rpath.
        links.sort(key=lambda p: (len(p.relative_to(raiz).parts), str(p)))
        elegido, sobrantes = links[0], links[1:]
        duplicados += real.stat().st_size * len(links)
        for link in sobrantes:
            link.unlink()
        elegido.unlink()
        mover_y_reubicar(real, elegido, raiz)

    for link in de_carpeta:
        link.unlink()
    return sum(len(v) for v in por_destino.values()), duplicados, len(de_carpeta)


def verificar(raiz: Path) -> list[str]:
    """Cada @rpath/... de cada Mach-O debe encontrarse por sus propios LC_RPATH."""
    problemas = []
    for carpeta, _, archivos in os.walk(raiz):
        for nombre in archivos:
            binario = Path(carpeta) / nombre
            if not es_macho(binario):
                continue
            deps, rpaths = comandos_de_carga(binario)
            carpetas = [c for r in rpaths if (c := resolver_rpath(r, binario, raiz))]
            for dep in deps:
                if dep.startswith(PREFIJOS_DEL_SISTEMA):
                    continue
                if dep.startswith("@rpath/"):
                    resto = dep[len("@rpath/"):]
                    ok = any((c / resto).is_file() for c in carpetas)
                elif dep.startswith("@loader_path/"):
                    ok = (binario.parent / dep[len("@loader_path/"):]).is_file()
                elif dep.startswith("@executable_path/"):
                    ok = (raiz / dep[len("@executable_path/"):]).is_file()
                else:
                    ok = False  # ruta absoluta fuera del sistema
                if not ok:
                    problemas.append(f"{binario.relative_to(raiz)}: no encuentra {dep}")
    return problemas


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("Uso: python aplanar_symlinks.py <carpeta de PyInstaller>")
    raiz = Path(sys.argv[1]).resolve()
    archivos, duplicados, carpetas = aplanar(raiz)
    print(
        f"Symlinks quitados: {archivos} de archivo "
        f"({duplicados / 2**20:.0f} MB que Tauri habría copiado de más) "
        f"y {carpetas} de carpeta."
    )
    problemas = verificar(raiz)
    if problemas:
        print("Bibliotecas que no se encontrarían al cargar:", file=sys.stderr)
        for p in problemas:
            print("  " + p, file=sys.stderr)
        raise SystemExit(1)
    print("Todas las dependencias @rpath de los binarios se encuentran.")


if __name__ == "__main__":
    main()
