#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:?Uso: empaquetar_deb.sh <version> <arch_deb> <binario> <salida_deb>}"
ARCH_DEB="${2:?Falta arquitectura Debian (amd64|arm64)}"
BINARIO="${3:?Falta ruta al binario lux}"
SALIDA_DEB="${4:?Falta ruta del .deb de salida}"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p "$STAGE/DEBIAN" "$STAGE/usr/bin"
install -m 0755 "$BINARIO" "$STAGE/usr/bin/lux"

TAM_KB=$(du -sk "$STAGE/usr" | awk '{print $1}')

cat << CONTROL > "$STAGE/DEBIAN/control"
Package: lux
Version: ${VERSION}
Section: devel
Priority: optional
Architecture: ${ARCH_DEB}
Installed-Size: ${TAM_KB}
Maintainer: carc3lt1 <carc3lt1@users.noreply.github.com>
Homepage: https://github.com/carc3lt1/lux-carc
Description: Lenguaje en español compilado a WebAssembly con capacidades explícitas
 Lux compila directamente a WebAssembly (WASM) nativo con seguridad basada en
 capacidades explícitas (pide), runtime embebido, servidor LSP y bóveda .luxb.
CONTROL

chmod 0644 "$STAGE/DEBIAN/control"
dpkg-deb --build --root-owner-group "$STAGE" "$SALIDA_DEB"
echo "Generado: $SALIDA_DEB"
