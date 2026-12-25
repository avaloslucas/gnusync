#!/usr/bin/env bash
set -euo pipefail

# Descarga y verifica por SHA256 el binario oficial estático de rclone para Linux amd64
# y lo ubica como sidecar de Tauri en src-tauri/binaries/rclone-x86_64-unknown-linux-gnu

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
TARGET_TRIPLE="${TARGET_TRIPLE:-x86_64-unknown-linux-gnu}"
RCLONE_VERSION="${RCLONE_VERSION:-v1.69.1}"
DEST_DIR="$ROOT_DIR/src-tauri/binaries"
DEST_BIN="$DEST_DIR/rclone-${TARGET_TRIPLE}"

mkdir -p "$DEST_DIR"

if [[ -x "$DEST_BIN" ]]; then
  CURRENT_VER="$("$DEST_BIN" version 2>/dev/null | head -n 1 || true)"
  if [[ "$CURRENT_VER" == *"$RCLONE_VERSION"* ]]; then
    echo "[fetch-rclone] Sidecar ya presente y actualizado: $CURRENT_VER"
    exit 0
  fi
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

ZIP_NAME="rclone-${RCLONE_VERSION}-linux-amd64.zip"
BASE_URL="https://downloads.rclone.org/${RCLONE_VERSION}"

echo "[fetch-rclone] Descargando ${ZIP_NAME} y SHA256SUMS desde downloads.rclone.org..."
curl -fL --retry 3 -o "$TMP_DIR/$ZIP_NAME" "${BASE_URL}/${ZIP_NAME}"
curl -fL --retry 3 -o "$TMP_DIR/SHA256SUMS" "${BASE_URL}/SHA256SUMS"

echo "[fetch-rclone] Verificando integridad SHA256..."
(
  cd "$TMP_DIR"
  grep "  ${ZIP_NAME}$" SHA256SUMS | sha256sum -c -
)

echo "[fetch-rclone] Extrayendo binario rclone..."
unzip -q "$TMP_DIR/$ZIP_NAME" -d "$TMP_DIR/extracted"
RCLONE_SRC="$TMP_DIR/extracted/rclone-${RCLONE_VERSION}-linux-amd64/rclone"

install -m 0755 "$RCLONE_SRC" "$DEST_BIN"
echo "[fetch-rclone] Listo: $DEST_BIN"
"$DEST_BIN" version | head -n 3
