#!/usr/bin/env bash
set -euo pipefail

# Construye GNUSync_<version>_amd64.AppImage autocontenido con:
# - Sidecar oficial de rclone embebido
# - Runtime estático AppImage/type2-runtime compilado contra libfuse3 (sin dependencia de libfuse2)
# - Modo incremental rápido por defecto (reutiliza GNUSync.AppDir si ya existe;
#   pasar --fast para compresión zstd nivel 3 o --full para regenerarlo con linuxdeploy)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
CACHE_DIR="$ROOT_DIR/.cache"
OUT_DIR="$ROOT_DIR/dist-appimage"
ZSTD_LEVEL="${APPIMAGE_ZSTD_LEVEL:-6}"
FULL_BUNDLE=false

for arg in "$@"; do
  case "$arg" in
    --full) FULL_BUNDLE=true ;;
    --fast) ZSTD_LEVEL=3 ;;
    *)
      echo "[build-appimage] Opción desconocida: $arg (uso: $0 [--fast] [--full])" >&2
      exit 1
      ;;
  esac
done

# Asegurar que ~/.local/bin (mold / sccache) esté en PATH
if [[ -d "$HOME/.local/bin" && ":$PATH:" != *":$HOME/.local/bin:"* ]]; then
  export PATH="$HOME/.local/bin:$PATH"
fi

cd "$ROOT_DIR"
mkdir -p "$CACHE_DIR" "$OUT_DIR"

START_TS="$(date +%s)"
VERSION="$(node -p "require('./package.json').version")"
APPIMAGE_OUT="$OUT_DIR/GNUSync_${VERSION}_amd64.AppImage"
APPDIR_BASE="$ROOT_DIR/src-tauri/target/release/bundle/appimage"
APPDIR="$APPDIR_BASE/GNUSync.AppDir"

echo "[build-appimage] 1/4 Asegurando sidecar de rclone..."
bash "$SCRIPT_DIR/fetch-rclone.sh"

# Remapear rutas locales del compilador ($HOME, cargo registry, repo) para que el binario
# release no exponga el nombre de usuario ni rutas privadas de la máquina de compilación.
REMAP_FLAGS="--remap-path-prefix=${HOME}/.cargo/registry/src=/cargo-registry --remap-path-prefix=${HOME}/.cargo=/cargo --remap-path-prefix=${ROOT_DIR}=/src --remap-path-prefix=${HOME}=/home/user"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold ${REMAP_FLAGS}"

if [[ "$FULL_BUNDLE" == false && -d "$APPDIR/usr/lib" && -x "$APPDIR/AppRun" ]]; then
  echo "[build-appimage] 2/4 Compilando frontend + backend Tauri v2 (modo rápido, reutilizando AppDir)..."
  npm run tauri build -- --no-bundle
  install -m 0755 "$ROOT_DIR/src-tauri/target/release/gnusync" "$APPDIR/usr/bin/gnusync"
  if command -v patchelf >/dev/null 2>&1; then
    patchelf --set-rpath '$ORIGIN/../lib' "$APPDIR/usr/bin/gnusync"
  fi
else
  echo "[build-appimage] 2/4 Compilando frontend + backend Tauri v2 (bundle completo AppDir)..."
  export NO_STRIP=true
  export APPIMAGE_EXTRACT_AND_RUN=1
  npm run tauri build -- --bundles appimage
  APPDIR="$(find "$APPDIR_BASE" -maxdepth 1 -type d -name "*.AppDir" | head -n 1)"
  if [[ -z "$APPDIR" || ! -d "$APPDIR" ]]; then
    echo "[build-appimage] ERROR: No se encontró el directorio .AppDir generado por Tauri." >&2
    exit 1
  fi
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

echo "[build-appimage] 3/4 Verificando AppImage type2-runtime (libfuse3)..."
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

echo "[build-appimage] 4/4 Empaquetando ${APPIMAGE_OUT} (zstd nivel ${ZSTD_LEVEL})..."
TMP_SQFS="$(mktemp "$CACHE_DIR/gnusync.XXXXXX.sqfs")"
TMP_OUT="$(mktemp "$OUT_DIR/.gnusync.XXXXXX.AppImage")"
trap 'rm -f "$TMP_SQFS" "$TMP_OUT"' EXIT

mksquashfs "$APPDIR" "$TMP_SQFS" -root-owned -noappend -comp zstd -Xcompression-level "$ZSTD_LEVEL" -b 1M -processors "$(nproc)" -quiet

cat "$RUNTIME_BIN" "$TMP_SQFS" > "$TMP_OUT"
chmod 0755 "$TMP_OUT"

# Limpiar versiones anteriores solo cuando el nuevo artefacto ya está listo
rm -f "$OUT_DIR"/GNUSync_*.AppImage "$OUT_DIR"/GNUSync_*.AppImage.sha256
mv "$TMP_OUT" "$APPIMAGE_OUT"

(cd "$OUT_DIR" && sha256sum "$(basename "$APPIMAGE_OUT")" > "${APPIMAGE_OUT}.sha256")

ELAPSED=$(( $(date +%s) - START_TS ))
echo "[build-appimage] ✅ Generado en ${ELAPSED}s: $APPIMAGE_OUT"
ls -lh "$APPIMAGE_OUT" "${APPIMAGE_OUT}.sha256"
