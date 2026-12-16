#!/usr/bin/env python3
"""Genera y firma un repositorio APT estándar (stable/main) a partir de archivos .deb."""

import email.utils
import gzip
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def hashes_bytes(data: bytes) -> tuple[str, str, str]:
    return (
        hashlib.md5(data).hexdigest(),
        hashlib.sha1(data).hexdigest(),
        hashlib.sha256(data).hexdigest(),
    )


def main() -> int:
    if len(sys.argv) != 4:
        print(f"Uso: {sys.argv[0]} <dir_debs> <dir_salida_apt> <keyring_pub_gpg>", file=sys.stderr)
        return 2

    dir_debs = Path(sys.argv[1]).resolve()
    dir_out = Path(sys.argv[2]).resolve()
    keyring_pub = Path(sys.argv[3]).resolve()
    llave_priv = os.environ.get("APT_GPG_PRIVATE_KEY", "").strip()

    if not llave_priv:
        print("Falta la variable de entorno APT_GPG_PRIVATE_KEY", file=sys.stderr)
        return 1
    if not keyring_pub.is_file():
        print(f"No existe la llave pública: {keyring_pub}", file=sys.stderr)
        return 1

    debs = sorted(dir_debs.glob("*.deb"))
    if not debs:
        print(f"No se encontraron archivos .deb en {dir_debs}", file=sys.stderr)
        return 1

    if dir_out.exists():
        shutil.rmtree(dir_out)

    pool_dir = dir_out / "pool/main"
    dists_stable = dir_out / "dists/stable"
    pool_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(keyring_pub, dir_out / "lux-archive-keyring.gpg")

    por_arch: dict[str, list[str]] = {}

    for deb in debs:
        destino = pool_dir / deb.name
        shutil.copy2(deb, destino)
        raw = destino.read_bytes()
        md5, sha1, sha256 = hashes_bytes(raw)

        control = subprocess.check_output(["dpkg-deb", "-f", str(destino)], text=True).strip()
        arch = ""
        for linea in control.splitlines():
            if linea.lower().startswith("architecture:"):
                arch = linea.split(":", 1)[1].strip()
                break
        if not arch:
            raise RuntimeError(f"El paquete {deb.name} no declara Architecture")

        stanza = (
            f"{control}\n"
            f"Filename: pool/main/{deb.name}\n"
            f"Size: {len(raw)}\n"
            f"MD5sum: {md5}\n"
            f"SHA1: {sha1}\n"
            f"SHA256: {sha256}\n"
        )
        por_arch.setdefault(arch, []).append(stanza)

    arqs = sorted(por_arch.keys())
    indices: list[tuple[str, int, str, str, str]] = []

    for arch in arqs:
        bdir = dists_stable / f"main/binary-{arch}"
        bdir.mkdir(parents=True, exist_ok=True)
        contenido = ("\n".join(por_arch[arch]) + "\n").encode("utf-8")

        pkg_path = bdir / "Packages"
        pkg_path.write_bytes(contenido)
        m, s1, s2 = hashes_bytes(contenido)
        indices.append((f"main/binary-{arch}/Packages", len(contenido), m, s1, s2))

        gz_bytes = gzip.compress(contenido, compresslevel=9, mtime=0)
        gz_path = bdir / "Packages.gz"
        gz_path.write_bytes(gz_bytes)
        m, s1, s2 = hashes_bytes(gz_bytes)
        indices.append((f"main/binary-{arch}/Packages.gz", len(gz_bytes), m, s1, s2))

    fecha_utc = email.utils.formatdate(usegmt=True).replace(" GMT", " UTC")
    lineas_rel = [
        "Origin: Lux",
        "Label: Lux",
        "Suite: stable",
        "Codename: stable",
        f"Date: {fecha_utc}",
        f"Architectures: {' '.join(arqs)}",
        "Components: main",
        "Description: Repositorio APT oficial de Lux",
        "MD5Sum:",
    ]
    for rel, sz, m, _, _ in indices:
        lineas_rel.append(f" {m} {sz:16d} {rel}")
    lineas_rel.append("SHA1:")
    for rel, sz, _, s1, _ in indices:
        lineas_rel.append(f" {s1} {sz:16d} {rel}")
    lineas_rel.append("SHA256:")
    for rel, sz, _, _, s2 in indices:
        lineas_rel.append(f" {s2} {sz:16d} {rel}")

    release_path = dists_stable / "Release"
    release_path.write_text("\n".join(lineas_rel) + "\n", encoding="utf-8")

    with tempfile.TemporaryDirectory(prefix="lux-gpg-") as gpghome:
        os.chmod(gpghome, 0o700)
        env = os.environ.copy()
        env["GNUPGHOME"] = gpghome

        subprocess.run(
            ["gpg", "--batch", "--import"],
            input=llave_priv.encode("utf-8"),
            env=env,
            check=True,
        )
        subprocess.run(
            [
                "gpg", "--batch", "--yes", "--pinentry-mode", "loopback",
                "--digest-algo", "SHA256", "--clearsign",
                "-o", str(dists_stable / "InRelease"),
                str(release_path),
            ],
            env=env,
            check=True,
        )
        subprocess.run(
            [
                "gpg", "--batch", "--yes", "--pinentry-mode", "loopback",
                "--digest-algo", "SHA256", "-abs",
                "-o", str(dists_stable / "Release.gpg"),
                str(release_path),
            ],
            env=env,
            check=True,
        )
        subprocess.run(
            ["gpg", "--batch", "--verify", str(dists_stable / "InRelease")],
            env=env,
            check=True,
        )

    print(f"Repositorio APT firmado generado en {dir_out} (arquitecturas: {', '.join(arqs)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
