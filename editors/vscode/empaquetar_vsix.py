#!/usr/bin/env python3
"""Empaquetador reproducible de extensión .vsix para Lux sin dependencias externas."""

import json
import struct
import sys
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape, quoteattr

ROOT_EXT = Path(__file__).resolve().parent
ROOT_REPO = ROOT_EXT.parent.parent

ARCHIVOS_EXTENSION = [
    "package.json",
    "extension.js",
    "lsp_client.js",
    "binario_manager.js",
    "wasm_fallback.js",
    "lux_playground.wasm",
    "language-configuration.json",
    "syntaxes/lux.tmLanguage.json",
    "snippets/lux.json",
    "README.md",
    "CHANGELOG.md",
    "icon.png",
]

CONTENT_TYPES_XML = """<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension=".json" ContentType="application/json"/>
  <Default Extension=".js" ContentType="application/javascript"/>
  <Default Extension=".md" ContentType="text/markdown"/>
  <Default Extension=".txt" ContentType="text/plain"/>
  <Default Extension=".png" ContentType="image/png"/>
  <Default Extension=".vsixmanifest" ContentType="text/xml"/>
</Types>
"""


def construir_manifest(pkg: dict) -> str:
    publisher = quoteattr(pkg["publisher"])
    ext_id = quoteattr(pkg["name"])
    version = quoteattr(pkg["version"])
    display_name = escape(pkg["displayName"])
    description = escape(pkg["description"])
    tags = escape(",".join(pkg.get("keywords", [])))
    categories = escape(",".join(pkg.get("categories", [])))
    engine = quoteattr(pkg["engines"]["vscode"])
    repo_url = quoteattr(pkg.get("repository", {}).get("url", ""))
    homepage = quoteattr(pkg.get("homepage", ""))
    bugs_url = quoteattr(pkg.get("bugs", {}).get("url", pkg.get("repository", {}).get("url", "")))
    banner = pkg.get("galleryBanner", {})
    banner_color = quoteattr(banner.get("color", "#0B132B"))
    banner_theme = quoteattr(banner.get("theme", "dark"))

    return f"""<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011" xmlns:d="http://schemas.microsoft.com/developer/vsx-schema-design/2011">
  <Metadata>
    <Identity Language="en-US" Id={ext_id} Version={version} Publisher={publisher}/>
    <DisplayName>{display_name}</DisplayName>
    <Description xml:space="preserve">{description}</Description>
    <Tags>{tags}</Tags>
    <Categories>{categories}</Categories>
    <GalleryFlags>Public</GalleryFlags>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value={engine}/>
      <Property Id="Microsoft.VisualStudio.Code.ExtensionDependencies" Value=""/>
      <Property Id="Microsoft.VisualStudio.Code.ExtensionPack" Value=""/>
      <Property Id="Microsoft.VisualStudio.Code.ExtensionKind" Value="workspace"/>
      <Property Id="Microsoft.VisualStudio.Services.Links.Source" Value={repo_url}/>
      <Property Id="Microsoft.VisualStudio.Services.Links.Getstarted" Value={homepage}/>
      <Property Id="Microsoft.VisualStudio.Services.Links.Git" Value={repo_url}/>
      <Property Id="Microsoft.VisualStudio.Services.Links.Support" Value={bugs_url}/>
      <Property Id="Microsoft.VisualStudio.Services.Links.Learn" Value={homepage}/>
      <Property Id="Microsoft.VisualStudio.Services.Branding.Color" Value={banner_color}/>
      <Property Id="Microsoft.VisualStudio.Services.Branding.Theme" Value={banner_theme}/>
      <Property Id="Microsoft.VisualStudio.Services.GitHubFlavoredMarkdown" Value="true"/>
      <Property Id="Microsoft.VisualStudio.Services.Content.Pricing" Value="Free"/>
    </Properties>
    <License>extension/LICENSE.txt</License>
    <Icon>extension/icon.png</Icon>
  </Metadata>
  <Installation>
    <InstallationTarget Id="Microsoft.VisualStudio.Code"/>
  </Installation>
  <Dependencies/>
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/README.md" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Content.Changelog" Path="extension/CHANGELOG.md" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Content.License" Path="extension/LICENSE.txt" Addressable="true"/>
    <Asset Type="Microsoft.VisualStudio.Services.Icons.Default" Path="extension/icon.png" Addressable="true"/>
  </Assets>
</PackageManifest>
"""


def escribir_entrada_fija(zf: zipfile.ZipFile, nombre: str, datos: bytes) -> None:
    info = zipfile.ZipInfo(nombre, date_time=(2026, 1, 1, 0, 0, 0))
    info.compress_type = zipfile.ZIP_DEFLATED
    info.external_attr = 0o644 << 16
    zf.writestr(info, datos)


def validar_vsix(ruta_vsix: Path) -> None:
    with zipfile.ZipFile(ruta_vsix, "r") as zf:
        bad = zf.testzip()
        if bad is not None:
            raise RuntimeError(f"Entrada corrupta en VSIX: {bad}")

        nombres = set(zf.namelist())
        for req in (
            "[Content_Types].xml",
            "extension.vsixmanifest",
            "extension/package.json",
            "extension/icon.png",
            "extension/CHANGELOG.md",
            "extension/LICENSE.txt",
            "extension/binario_manager.js",
            "extension/wasm_fallback.js",
            "extension/lux_playground.wasm",
        ):
            if req not in nombres:
                raise RuntimeError(f"Falta archivo obligatorio en VSIX: {req}")

        for n in nombres:
            if "test_" in n or n.endswith(".py") or n.endswith(".vsix"):
                raise RuntimeError(f"Archivo de desarrollo filtrado dentro del VSIX: {n}")

        wasm = zf.read("extension/lux_playground.wasm")
        if wasm[:8] != b"\x00asm\x01\x00\x00\x00":
            raise RuntimeError("extension/lux_playground.wasm no tiene cabecera WASM v1 válida")

        png = zf.read("extension/icon.png")
        if png[:8] != b"\x89PNG\r\n\x1a\n":
            raise RuntimeError("extension/icon.png no es un PNG válido")
        w, h = struct.unpack(">II", png[16:24])
        if w < 128 or h < 128:
            raise RuntimeError(f"El ícono debe medir al menos 128x128 px (actual: {w}x{h})")

        ET.fromstring(zf.read("[Content_Types].xml"))
        manifest = ET.fromstring(zf.read("extension.vsixmanifest"))
        ns = {"vsx": "http://schemas.microsoft.com/developer/vsx-schema/2011"}
        for asset in manifest.findall(".//vsx:Asset", ns):
            path_asset = asset.attrib["Path"]
            if path_asset not in nombres:
                raise RuntimeError(f"Asset declarado no existe en VSIX: {path_asset}")


def main() -> int:
    pkg = json.loads((ROOT_EXT / "package.json").read_text(encoding="utf-8"))
    salida = (
        Path(sys.argv[1]).resolve()
        if len(sys.argv) > 1
        else ROOT_EXT / f"{pkg['name']}-{pkg['version']}.vsix"
    )
    licencia = ROOT_REPO / "LICENSE"
    if not licencia.is_file():
        raise FileNotFoundError(f"No se encontró LICENSE en {licencia}")

    manifest_xml = construir_manifest(pkg)
    ET.fromstring(CONTENT_TYPES_XML)
    ET.fromstring(manifest_xml)

    salida.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(salida, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        escribir_entrada_fija(zf, "[Content_Types].xml", CONTENT_TYPES_XML.encode("utf-8"))
        escribir_entrada_fija(zf, "extension.vsixmanifest", manifest_xml.encode("utf-8"))
        for rel in ARCHIVOS_EXTENSION:
            src = ROOT_EXT / rel
            if not src.is_file():
                raise FileNotFoundError(f"Falta archivo de extensión: {src}")
            escribir_entrada_fija(zf, f"extension/{rel}", src.read_bytes())
        escribir_entrada_fija(zf, "extension/LICENSE.txt", licencia.read_bytes())

    validar_vsix(salida)
    print(f"VSIX generado y verificado: {salida} ({salida.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
