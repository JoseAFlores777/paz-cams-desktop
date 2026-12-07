"""Dibuja las imágenes de los instaladores con el logo y los colores de la app.

Uso (necesita Pillow; el venv del detector la trae):
    src-tauri/sidecar/tracker/.venv/bin/python scripts/imagenes-instaladores.py

Salida, versionada (solo hay que volver a correrlo si cambia el logo):
    src-tauri/installer/windows-sidebar.bmp   164×314: Bienvenida y final del .exe
    src-tauri/installer/windows-header.bmp    150×57: arriba de los demás pasos
    scripts/mac-pkg/resources/fondo.png       el logo abajo a la izquierda del .pkg

Los colores son los de src/styles/global.css (tema Yami de OBS). El logo es
src-tauri/icons/icon.png. Las letras son Helvetica Neue, de macOS.
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
LOGO = ROOT / "src-tauri/icons/icon.png"
WIN = ROOT / "src-tauri/installer"
MAC = ROOT / "scripts/mac-pkg/resources"

BG = (0x1D, 0x1F, 0x26)  # --bg
SURFACE = (0x27, 0x2A, 0x33)  # --surface
TEXT = (0xF2, 0xF3, 0xF5)  # --text
TEXT_3 = (0xA9, 0xAE, 0xBA)  # --text-3
BRAND = (0x95, 0xAF, 0xF5)  # --brand
ACCENT = (0x28, 0x4C, 0xB8)  # --accent

FONT = "/System/Library/Fonts/HelveticaNeue.ttc"
# Índices dentro de HelveticaNeue.ttc.
REGULAR, BOLD = 0, 1

# Se dibuja al triple y se achica: así las letras salen suaves en un BMP.
K = 3


def font(size: float, index: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(FONT, round(size * K), index=index)


def logo(size: int) -> Image.Image:
    return Image.open(LOGO).convert("RGBA").resize((size, size), Image.LANCZOS)


def centered(draw: ImageDraw.ImageDraw, width: int, y: float, text: str, f, fill) -> None:
    w = draw.textlength(text, font=f)
    draw.text(((width * K - w) / 2, y * K), text, font=f, fill=fill)


def sidebar() -> Image.Image:
    w, h = 164, 314
    img = Image.new("RGB", (w * K, h * K), BG)
    draw = ImageDraw.Draw(img)
    # Abajo un poco más claro, como la barra lateral de la app.
    for y in range(h * K):
        t = y / (h * K)
        color = tuple(round(a + (b - a) * t) for a, b in zip(BG, SURFACE))
        draw.line([(0, y), (w * K, y)], fill=color)
    size = 112
    img.paste(logo(size * K), ((w - size) * K // 2, 34 * K), logo(size * K))
    centered(draw, w, 160, "El Calvario", font(19, BOLD), TEXT)
    centered(draw, w, 184, "STUDIO", font(11, BOLD), BRAND)
    centered(draw, w, 268, "Iglesia Bautista El Calvario", font(9, REGULAR), TEXT_3)
    centered(draw, w, 282, "Tegucigalpa, Honduras", font(9, REGULAR), TEXT_3)
    draw.rectangle([0, (h - 4) * K, w * K, h * K], fill=ACCENT)
    return img.resize((w, h), Image.LANCZOS)


def header() -> Image.Image:
    # Va sobre el fondo blanco de la cabecera, a la izquierda del título.
    w, h = 150, 57
    img = Image.new("RGB", (w * K, h * K), (255, 255, 255))
    draw = ImageDraw.Draw(img)
    size = 45
    img.paste(logo(size * K), (8 * K, 6 * K), logo(size * K))
    draw.text((60 * K, 13 * K), "El Calvario", font=font(14, BOLD), fill=BG)
    draw.text((60 * K, 31 * K), "STUDIO", font=font(9, BOLD), fill=ACCENT)
    return img.resize((w, h), Image.LANCZOS)


def mac_background() -> Image.Image:
    # Del tamaño de la ventana del Instalador (620×420 puntos) al doble, para
    # pantallas Retina; distribution.xml la escala a la ventana. El logo cae
    # abajo a la izquierda, debajo de la lista de pasos; lo demás es
    # transparente.
    w, h = 1240, 840
    img = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    size = 230
    img.paste(logo(size), (60, h - size - 90), logo(size))
    return img


def main() -> None:
    WIN.mkdir(parents=True, exist_ok=True)
    sidebar().save(WIN / "windows-sidebar.bmp")
    header().save(WIN / "windows-header.bmp")
    mac_background().save(MAC / "fondo.png", optimize=True)
    for p in (WIN / "windows-sidebar.bmp", WIN / "windows-header.bmp", MAC / "fondo.png"):
        print(p.relative_to(ROOT), Image.open(p).size)


if __name__ == "__main__":
    main()
