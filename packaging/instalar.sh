#!/usr/bin/env bash
set -euo pipefail

BASE_URL="https://carc3lt1.github.io/lux-carc"
TMP_KEY="$(mktemp)"
trap 'rm -f "$TMP_KEY"' EXIT

echo "==> Instalador oficial de Lux"

if [ -n "${TERMUX_VERSION:-}" ] || [ "${PREFIX:-}" = "/data/data/com.termux/files/usr" ]; then
  ARCH="$(dpkg --print-architecture)"
  if [ "$ARCH" != "aarch64" ]; then
    echo "Error: el repositorio Termux actual solo publica paquetes para aarch64 (detectado: $ARCH)." >&2
    echo "Alternativa: cargo install lux-compiler" >&2
    exit 1
  fi

  echo "==> Entorno detectado: Termux ($ARCH)"
  mkdir -p "$PREFIX/share/keyrings" "$PREFIX/etc/apt/sources.list.d"
  curl -fsSL "${BASE_URL}/termux/lux-archive-keyring.gpg" -o "$TMP_KEY"
  install -m 0644 "$TMP_KEY" "$PREFIX/share/keyrings/lux-archive-keyring.gpg"
  echo "deb [arch=${ARCH} signed-by=${PREFIX}/share/keyrings/lux-archive-keyring.gpg] ${BASE_URL}/termux stable main" \
    > "$PREFIX/etc/apt/sources.list.d/lux.list"

  pkg update
  pkg install -y lux-carc
  echo "==> Verificación:"
  "$PREFIX/bin/lux" --version
  exit 0
fi

if command -v apt-get >/dev/null 2>&1 && command -v dpkg >/dev/null 2>&1; then
  ARCH="$(dpkg --print-architecture)"
  case "$ARCH" in
    amd64|arm64) ;;
    *)
      echo "Error: el repositorio APT solo publica amd64 y arm64 (detectado: $ARCH)." >&2
      echo "Alternativa: cargo install lux-compiler" >&2
      exit 1
      ;;
  esac

  SUDO=""
  if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
      SUDO="sudo"
    else
      echo "Error: ejecuta este instalador como root o instala sudo." >&2
      exit 1
    fi
  fi

  echo "==> Entorno detectado: Linux APT ($ARCH)"
  $SUDO mkdir -p /usr/share/keyrings /etc/apt/sources.list.d
  curl -fsSL "${BASE_URL}/apt/lux-archive-keyring.gpg" -o "$TMP_KEY"
  $SUDO install -m 0644 "$TMP_KEY" /usr/share/keyrings/lux-archive-keyring.gpg
  echo "deb [arch=${ARCH} signed-by=/usr/share/keyrings/lux-archive-keyring.gpg] ${BASE_URL}/apt stable main" \
    | $SUDO tee /etc/apt/sources.list.d/lux.list >/dev/null

  $SUDO apt-get update
  $SUDO apt-get install -y lux
  echo "==> Verificación:"
  lux --version
  exit 0
fi

echo "Error: sistema no compatible con apt/pkg." >&2
echo "Instala con 'cargo install lux-compiler' o descarga un binario desde:" >&2
echo "https://github.com/carc3lt1/lux-carc/releases" >&2
exit 1
