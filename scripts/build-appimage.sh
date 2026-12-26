#!/usr/bin/env bash
set -euo pipefail

# Construye GNUSync_<version>_amd64.AppImage autocontenido con:
# - Sidecar oficial de rclone embebido
# - Runtime estático AppImage/type2-runtime compilado contra libfuse3 (sin dependencia de libfuse2)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
CACHE_DIR="$ROOT_DIR/.cache"
OUT_DIR="$ROOT_DIR/dist-appimage"

cd "$ROOT_DIR"

VERSION="$(node -p "require('./package.json').version")"
APPIMAGE_OUT="$OUT_DIR/GNUSync_${VERSION}_amd64.AppImage"

echo "[build-appimage] 1/4 Asegurando sidecar de rclone..."
bash "$SCRIPT_DIR/fetch-rclone.sh"

echo "[build-appimage] 2/4 Compilando frontend + backend Tauri v2 (AppDir)..."
export NO_STRIP=true
export APPIMAGE_EXTRACT_AND_RUN=1
npm run tauri build -- --bundles appimage

APPDIR="$(find "$ROOT_DIR/src-tauri/target/release/bundle/appimage" -maxdepth 1 -type d -name "*.AppDir" | head -n 1)"
if [[ -z "$APPDIR" || ! -d "$APPDIR" ]]; then
  echo "[build-appimage] ERROR: No se encontró el directorio .AppDir generado por Tauri." >&2
  exit 1
fi

# Verificar que el sidecar rclone está dentro del AppDir
if [[ ! -x "$APPDIR/usr/bin/rclone" ]]; then
  echo "[build-appimage] Copiando sidecar rclone en AppDir/usr/bin/rclone..."
  install -m 0755 "$ROOT_DIR/src-tauri/binaries/rclone-x86_64-unknown-linux-gnu" "$APPDIR/usr/bin/rclone"
fi

# Embeber appimage-setup dentro del AppDir para instalar/desinstalar desde Ajustes
if [[ -f "$SCRIPT_DIR/appimage-setup" ]]; then
  install -m 0755 "$SCRIPT_DIR/appimage-setup" "$APPDIR/usr/bin/appimage-setup"
fi

# Alinear StartupWMClass con enableGTKAppId (org.gnusync.app) e íconos 256x256 en hicolor
DESKTOP_IN_APPDIR="$APPDIR/usr/share/applications/GNUSync.desktop"
if [[ -f "$DESKTOP_IN_APPDIR" ]]; then
  if grep -q '^StartupWMClass=' "$DESKTOP_IN_APPDIR"; then
    sed -i 's/^StartupWMClass=.*/StartupWMClass=org.gnusync.app/' "$DESKTOP_IN_APPDIR"
  else
    printf 'StartupWMClass=org.gnusync.app\n' >> "$DESKTOP_IN_APPDIR"
  fi
fi
if [[ -f "$ROOT_DIR/src-tauri/icons/128x128@2x.png" ]]; then
  install -Dm 0644 "$ROOT_DIR/src-tauri/icons/128x128@2x.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/gnusync.png"
  install -Dm 0644 "$ROOT_DIR/src-tauri/icons/128x128@2x.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.gnusync.app.png"
fi

echo "[build-appimage] 3/4 Descargando/verificando AppImage type2-runtime (libfuse3)..."
mkdir -p "$CACHE_DIR" "$OUT_DIR"
RUNTIME_BIN="$CACHE_DIR/type2-runtime-x86_64"
if [[ ! -s "$RUNTIME_BIN" ]]; then
  TMP_RT="$(mktemp "$CACHE_DIR/runtime.XXXXXX")"
  curl -fL --retry 3 -o "$TMP_RT" \
    "https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64"
  if ! file "$TMP_RT" | grep -q "ELF 64-bit"; then
    echo "[build-appimage] ERROR: type2-runtime descargado no es un binario ELF 64-bit válido." >&2
    rm -f "$TMP_RT"
    exit 1
  fi
  chmod +x "$TMP_RT"
  mv "$TMP_RT" "$RUNTIME_BIN"
fi

if ! file "$RUNTIME_BIN" | grep -q "ELF 64-bit"; then
  echo "[build-appimage] ERROR: type2-runtime en caché no es un binario ELF 64-bit válido." >&2
  rm -f "$RUNTIME_BIN"
  exit 1
fi

echo "[build-appimage] 4/4 Empaquetando ${APPIMAGE_OUT} con SquashFS + runtime libfuse3..."
TMP_SQFS="$(mktemp "$CACHE_DIR/gnusync.XXXXXX.sqfs")"
TMP_OUT="$(mktemp "$OUT_DIR/.gnusync.XXXXXX.AppImage")"
trap 'rm -f "$TMP_SQFS" "$TMP_OUT"' EXIT

mksquashfs "$APPDIR" "$TMP_SQFS" -root-owned -noappend -comp zstd -Xcompression-level 12 -b 1M -quiet

cat "$RUNTIME_BIN" "$TMP_SQFS" > "$TMP_OUT"
chmod 0755 "$TMP_OUT"
mv "$TMP_OUT" "$APPIMAGE_OUT"

(cd "$OUT_DIR" && sha256sum "$(basename "$APPIMAGE_OUT")" > "${APPIMAGE_OUT}.sha256")

echo "[build-appimage] ✅ Generado correctamente: $APPIMAGE_OUT"
ls -lh "$APPIMAGE_OUT" "${APPIMAGE_OUT}.sha256"
