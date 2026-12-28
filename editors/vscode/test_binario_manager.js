"use strict";

const assert = require("assert");
const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const {
  resolverNombreAsset,
  parsearSha256Sums,
  esBloqueoAntivirus,
  registrarFalloDescarga,
  evaluarAutoDescarga,
  limpiarEstadoDescarga,
  leerEstadoDescarga,
  resolverBinarioLocal,
  descargarBinarioOficial
} = require("./binario_manager");

function sha256Hex(buf) {
  return crypto.createHash("sha256").update(buf).digest("hex");
}

async function run() {
  // 1. Mapeo de plataformas y arquitecturas
  assert.strictEqual(resolverNombreAsset("linux", "x64"), "lux-linux-x86_64");
  assert.strictEqual(resolverNombreAsset("linux", "arm64"), "lux-linux-aarch64");
  assert.strictEqual(resolverNombreAsset("darwin", "x64"), "lux-macos-x86_64");
  assert.strictEqual(resolverNombreAsset("darwin", "arm64"), "lux-macos-aarch64");
  assert.strictEqual(resolverNombreAsset("win32", "x64"), "lux-windows-x86_64.exe");
  assert.strictEqual(resolverNombreAsset("win32", "arm64"), "lux-windows-x86_64.exe");
  assert.strictEqual(resolverNombreAsset("android", "arm64"), "lux-android-aarch64");
  assert.strictEqual(resolverNombreAsset("freebsd", "x64"), null);

  // 2. Parseo de SHA256SUMS.txt (dos espacios, asterisco y CRLF)
  const h1 = "a".repeat(64);
  const h2 = "b".repeat(64);
  const mapa = parsearSha256Sums(`${h1}  lux-linux-x86_64\r\n${h2} *lux-windows-x86_64.exe\n`);
  assert.strictEqual(mapa.get("lux-linux-x86_64"), h1);
  assert.strictEqual(mapa.get("lux-windows-x86_64.exe"), h2);

  // 3. Servidor HTTP local simulando GitHub Releases (404 en v9.9.9, 302 -> descarga real en latest)
  const assetActual = resolverNombreAsset(process.platform, process.arch);
  assert.ok(assetActual, `Plataforma de prueba no soportada: ${process.platform}/${process.arch}`);

  const binarioMock = Buffer.from(`#!${process.execPath}\nconsole.log("lux 5.3.0-mock");\n`, "utf8");
  const hashValido = sha256Hex(binarioMock);
  const hashCorrupto = "0".repeat(64);

  const server = http.createServer((req, res) => {
    if (req.url === "/v9.9.9/SHA256SUMS.txt") {
      res.writeHead(404);
      res.end("Not Found");
      return;
    }
    if (req.url === "/latest/SHA256SUMS.txt") {
      res.writeHead(200, { "Content-Type": "text/plain" });
      res.end(`${hashValido}  ${assetActual}\n`);
      return;
    }
    if (req.url === `/latest/${assetActual}`) {
      res.writeHead(302, { Location: "/cdn/binario" });
      res.end();
      return;
    }
    if (req.url === "/cdn/binario") {
      res.writeHead(200, {
        "Content-Type": "application/octet-stream",
        "Content-Length": binarioMock.length
      });
      res.end(binarioMock);
      return;
    }
    if (req.url === "/corrupto/SHA256SUMS.txt") {
      res.writeHead(200, { "Content-Type": "text/plain" });
      res.end(`${hashCorrupto}  ${assetActual}\n`);
      return;
    }
    if (req.url === `/corrupto/${assetActual}`) {
      res.writeHead(200, { "Content-Length": binarioMock.length });
      res.end(binarioMock);
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "lux-binmgr-"));

  try {
    let progresoRecibido = false;
    const res = await descargarBinarioOficial({
      storageDir: tmpDir,
      platform: process.platform,
      arch: process.arch,
      baseUrls: [
        `http://127.0.0.1:${port}/v9.9.9`,
        `http://127.0.0.1:${port}/latest`
      ],
      onProgreso: (p) => {
        if (p.porcentaje === 100) progresoRecibido = true;
      },
      verificarEjecucion: process.platform !== "win32"
    });

    assert.strictEqual(res.origen, "descargado");
    assert.strictEqual(res.sha256, hashValido);
    assert.strictEqual(progresoRecibido, true);
    assert.ok(fs.existsSync(res.ruta));
    if (process.platform !== "win32") {
      assert.strictEqual(res.version, "lux 5.3.0-mock");
      const resuelto = await resolverBinarioLocal({
        rutaConfigurada: res.ruta,
        storageDir: tmpDir
      });
      assert.ok(resuelto && resuelto.origen === "config");
    }

    // 4. Rechazo estricto ante SHA-256 corrupto y limpieza de .tmp
    const tmpBad = fs.mkdtempSync(path.join(os.tmpdir(), "lux-binmgr-bad-"));
    try {
      let fallo = false;
      try {
        await descargarBinarioOficial({
          storageDir: tmpBad,
          platform: process.platform,
          arch: process.arch,
          baseUrls: [`http://127.0.0.1:${port}/corrupto`],
          verificarEjecucion: false
        });
      } catch (err) {
        fallo = /SHA-256 inválido/.test(err.message);
      }
      assert.strictEqual(fallo, true, "Debe rechazar binario con SHA-256 distinto");
      const restos = fs.readdirSync(path.join(tmpBad, "bin"));
      assert.strictEqual(restos.length, 0, `No deben quedar residuos tras checksum fallido: ${restos}`);
    } finally {
      fs.rmSync(tmpBad, { recursive: true, force: true });
    }

    // 5. Clasificacion de bloqueos de Windows Defender / antivirus
    assert.strictEqual(esBloqueoAntivirus({ code: "EACCES", message: "spawn EACCES" }, { platform: "win32" }), true);
    assert.strictEqual(esBloqueoAntivirus({ code: "ENOENT", message: "ENOENT" }, { archivoExistiaAntes: true, platform: "win32" }), true);
    assert.strictEqual(esBloqueoAntivirus({ code: "ENOENT", message: "ENOENT" }, { archivoExistiaAntes: false, platform: "win32" }), false);
    assert.strictEqual(esBloqueoAntivirus({ message: "Operation did not complete (0x800700e1)" }, { platform: "win32" }), true);
    assert.strictEqual(esBloqueoAntivirus({ code: "EACCES", message: "EACCES" }, { platform: "linux" }), false);

    // 6. Circuit-breaker: pausa por version (antivirus), cooldown de red y limpieza al descargar bien
    const tmpCb = fs.mkdtempSync(path.join(os.tmpdir(), "lux-binmgr-cb-"));
    try {
      assert.strictEqual(evaluarAutoDescarga(tmpCb, "5.3.1", 1000).permitir, true);

      registrarFalloDescarga(tmpCb, { version: "5.3.1", motivo: "bloqueo_antivirus", detalle: "EACCES", ahoraMs: 1000 });
      const pMisma = evaluarAutoDescarga(tmpCb, "5.3.1", 999999999);
      assert.strictEqual(pMisma.permitir, false);
      assert.strictEqual(pMisma.motivo, "bloqueo_antivirus");

      // Al subir la extension a v5.3.2 se levanta la pausa automaticamente
      assert.strictEqual(evaluarAutoDescarga(tmpCb, "5.3.2", 2000).permitir, true);

      // Cooldown de red temporal
      limpiarEstadoDescarga(tmpCb);
      registrarFalloDescarga(tmpCb, { version: "5.3.1", motivo: "red", detalle: "timeout", ahoraMs: 1000, cooldownMs: 5000 });
      assert.strictEqual(evaluarAutoDescarga(tmpCb, "5.3.1", 3000).permitir, false);
      assert.strictEqual(evaluarAutoDescarga(tmpCb, "5.3.1", 6000).permitir, true);

      // Una descarga exitosa limpia el estado de fallo previo
      registrarFalloDescarga(tmpCb, { version: "5.3.1", motivo: "bloqueo_antivirus", detalle: "EACCES", ahoraMs: 1000 });
      await descargarBinarioOficial({
        storageDir: tmpCb,
        platform: process.platform,
        arch: process.arch,
        baseUrls: [`http://127.0.0.1:${port}/latest`],
        verificarEjecucion: false
      });
      assert.strictEqual(leerEstadoDescarga(tmpCb), null);
    } finally {
      fs.rmSync(tmpCb, { recursive: true, force: true });
    }
  } finally {
    server.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  console.log("OK: test_binario_manager (mapeo, SHA256SUMS, fallback 404, 302, checksum corrupto, circuit-breaker AV/red)");
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
