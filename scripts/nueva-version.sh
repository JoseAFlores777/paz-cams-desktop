#!/usr/bin/env bash
# Prepara una versión nueva: la pone en los archivos que la llevan, hace el
# commit y la etiqueta vX.Y.Z. No empuja nada: al final dice cómo.
#
#   ./scripts/nueva-version.sh 0.2.0
#
# Versionado semántico (X.Y.Z): X cambia si algo deja de funcionar como
# antes, Y con funciones nuevas, Z con arreglos. Tiene que ser mayor que la
# actual: las apps instaladas solo se actualizan a una versión más nueva.
set -euo pipefail
cd "$(dirname "$0")/.."

nueva="${1:-}"
if [[ ! "$nueva" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "Uso: $0 X.Y.Z   (por ejemplo 0.2.0)" >&2
  exit 1
fi
actual="$(node -p "require('./src-tauri/tauri.conf.json').version")"
mayor="$(node -e "
  const a = process.argv[1].split('.').map(Number), b = process.argv[2].split('.').map(Number);
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) { console.log(a[i] > b[i] ? 'si' : 'no'); process.exit(); }
  console.log('no');
" "$nueva" "$actual")"
if [[ "$mayor" != "si" ]]; then
  echo "La versión $nueva no es mayor que la actual ($actual)." >&2
  exit 1
fi
if [[ -n "$(git status --porcelain)" ]]; then
  echo "Hay cambios sin commit: guárdalos antes de sacar una versión." >&2
  exit 1
fi
if git rev-parse -q --verify "refs/tags/v$nueva" >/dev/null; then
  echo "La etiqueta v$nueva ya existe." >&2
  exit 1
fi

# package.json, tauri.conf.json y package-lock.json (su versión y la del
# paquete raíz: las dos primeras). Solo esas líneas: el resto queda igual.
node -e "
  const fs = require('fs'), v = process.argv[1];
  for (const [f, n] of [['package.json', 1], ['src-tauri/tauri.conf.json', 1], ['package-lock.json', 2]]) {
    let left = n;
    const text = fs.readFileSync(f, 'utf8').replace(/\"version\": \"[^\"]*\"/g, (m) => (left-- > 0 ? '\"version\": \"' + v + '\"' : m));
    if (left > 0) throw new Error('No encontré la versión en ' + f);
    fs.writeFileSync(f, text);
  }
" "$nueva"
# Cargo.toml (la primera línea version = …, la del paquete) y Cargo.lock.
node -e "
  const fs = require('fs'), v = process.argv[1];
  const toml = 'src-tauri/Cargo.toml';
  fs.writeFileSync(toml, fs.readFileSync(toml, 'utf8').replace(/^version = \".*\"$/m, 'version = \"' + v + '\"'));
  const lock = 'src-tauri/Cargo.lock';
  fs.writeFileSync(lock, fs.readFileSync(lock, 'utf8').replace(
    /(name = \"paz-cams-desktop\"\nversion = )\".*\"/, '\$1\"' + v + '\"'));
" "$nueva"

git add package.json package-lock.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -q -m "Versión $nueva"
git tag -a "v$nueva" -m "El Calvario Studio $nueva"
echo "Listo: versión $nueva (antes $actual), commit y etiqueta v$nueva."
echo "Para publicarla:  git push origin HEAD v$nueva"
echo "(la etiqueta lanza el workflow de Windows, que sube el instalador y latest.json al release)"
