"use strict";

const crypto = require("crypto");
const { execFile } = require("child_process");
const fs = require("fs");
const http = require("http");
const https = require("https");
const path = require("path");

const REPO_OFICIAL = "carc3lt1/lux-carc";
const MAX_REDIRECCIONES = 8;
const TIMEOUT_MS = 30000;

/**
 * Mapea (process.platform, process.arch) al nombre exacto del asset publicado en GitHub Releases.
 */
function resolverNombreAsset(platform = process.platform, arch = process.arch) {
  if (platform === "linux" && arch === "x64") return "lux-linux-x86_64";
  if (platform === "linux" && arch === "arm64") return "lux-linux-aarch64";
  if (platform === "darwin" && arch === "x64") return "lux-macos-x86_64";
  if (platform === "darwin" && arch === "arm64") return "lux-macos-aarch64";
  if (platform === "win32" && (arch === "x64" || arch === "arm64")) return "lux-windows-x86_64.exe";
  if (platform === "android" && arch === "arm64") return "lux-android-aarch64";
  return null;
}

function nombreEjecutableLocal(platform = process.platform) {
  return platform === "win32" ? "lux.exe" : "lux";
}

function rutaBinarioAdministrado(storageDir, platform = process.platform) {
  return path.join(storageDir, "bin", nombreEjecutableLocal(platform));
}

function construirUrlsBase(version, repo = REPO_OFICIAL) {
  const urls = [];
  if (version) {
    const tag = String(version).startsWith("v") ? String(version) : `v${version}`;
    urls.push(`https://github.com/${repo}/releases/download/${tag}`);
  }
  urls.push(`https://github.com/${repo}/releases/latest/download`);
  return urls;
}

function parsearSha256Sums(texto) {
  const mapa = new Map();
  for (const lineaCruda of String(texto || "").split(/\r?\n/)) {
    const linea = lineaCruda.trim();
    if (!linea || linea.startsWith("#")) continue;
    const m = linea.match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (m) {
      mapa.set(m[2].trim(), m[1].toLowerCase());
    }
  }
  return mapa;
}

function probarBinario(ruta, timeoutMs = 5000) {
  return new Promise((resolve) => {
    execFile(ruta, ["--version"], { timeout: timeoutMs }, (err, stdout, stderr) => {
      if (err) {
        resolve({ ok: false, error: err.message });
        return;
      }
      const salida = `${stdout || ""}${stderr || ""}`.trim();
      resolve({ ok: true, salida });
    });
  });
}

async function resolverBinarioLocal({
  rutaConfigurada = "lux",
  storageDir = null,
  platform = process.platform
} = {}) {
  const cfg = String(rutaConfigurada || "").trim();
  const esPersonalizada = cfg !== "" && cfg !== "lux" && cfg !== "lux.exe";

  if (esPersonalizada) {
    const res = await probarBinario(cfg);
    if (res.ok) {
      return { origen: "config", ruta: cfg, version: res.salida };
    }
    return null;
  }

  const enPath = await probarBinario(nombreEjecutableLocal(platform));
  if (enPath.ok) {
    return { origen: "path", ruta: nombreEjecutableLocal(platform), version: enPath.salida };
  }

  if (storageDir) {
    const administrado = rutaBinarioAdministrado(storageDir, platform);
    if (fs.existsSync(administrado)) {
      const res = await probarBinario(administrado);
      if (res.ok) {
        return { origen: "descargado", ruta: administrado, version: res.salida };
      }
    }
  }

  return null;
}

function abrirPeticionHttp(urlStr, redirecciones = 0) {
  return new Promise((resolve, reject) => {
    if (redirecciones > MAX_REDIRECCIONES) {
      reject(new Error("Demasiadas redirecciones HTTP al descargar Lux"));
      return;
    }
    let parsed;
    try {
      parsed = new URL(urlStr);
    } catch (err) {
      reject(new Error(`URL inválida: ${urlStr}`));
      return;
    }
    const modulo = parsed.protocol === "http:" ? http : https;
    const req = modulo.get(
      parsed,
      {
        headers: {
          "User-Agent": "CARC3LT-lux-vscode",
          Accept: "*/*"
        }
      },
      (res) => {
        const status = res.statusCode || 0;
        if ([301, 302, 303, 307, 308].includes(status) && res.headers.location) {
          res.resume();
          const siguiente = new URL(res.headers.location, parsed).toString();
          abrirPeticionHttp(siguiente, redirecciones + 1).then(resolve, reject);
          return;
        }
        resolve({ status, res, urlFinal: parsed.toString() });
      }
    );
    req.setTimeout(TIMEOUT_MS, () => {
      req.destroy(new Error(`Tiempo de espera agotado al conectar con ${parsed.hostname}`));
    });
    req.on("error", reject);
  });
}

async function descargarTexto(urlStr) {
  const { status, res } = await abrirPeticionHttp(urlStr);
  if (status !== 200) {
    res.resume();
    const err = new Error(`HTTP ${status} al obtener ${urlStr}`);
    err.statusCode = status;
    throw err;
  }
  return new Promise((resolve, reject) => {
    const trozos = [];
    res.on("data", (chunk) => trozos.push(chunk));
    res.on("end", () => resolve(Buffer.concat(trozos).toString("utf8")));
    res.on("error", reject);
  });
}

async function descargarArchivoConSha256(urlStr, rutaTmp, onProgreso) {
  const { status, res } = await abrirPeticionHttp(urlStr);
  if (status !== 200) {
    res.resume();
    const err = new Error(`HTTP ${status} al descargar ${urlStr}`);
    err.statusCode = status;
    throw err;
  }

  const total = Number(res.headers["content-length"] || 0) || 0;
  let descargado = 0;
  const hash = crypto.createHash("sha256");
  const salida = fs.createWriteStream(rutaTmp);

  return new Promise((resolve, reject) => {
    let terminado = false;
    const fallar = (err) => {
      if (terminado) return;
      terminado = true;
      res.destroy();
      salida.destroy();
      try { fs.unlinkSync(rutaTmp); } catch {}
      reject(err);
    };

    res.on("data", (chunk) => {
      descargado += chunk.length;
      hash.update(chunk);
      if (typeof onProgreso === "function") {
        onProgreso({
          descargado,
          total,
          porcentaje: total > 0 ? Math.min(100, Math.round((descargado * 100) / total)) : null
        });
      }
    });
    res.on("error", fallar);
    salida.on("error", fallar);
    salida.on("finish", () => {
      if (terminado) return;
      terminado = true;
      resolve({ sha256: hash.digest("hex"), bytes: descargado });
    });

    res.pipe(salida);
  });
}

async function descargarBinarioOficial({
  storageDir,
  version = null,
  platform = process.platform,
  arch = process.arch,
  baseUrls = null,
  onProgreso = null,
  verificarEjecucion = true
}) {
  if (!storageDir) {
    throw new Error("Se requiere storageDir para almacenar el binario de Lux");
  }
  const asset = resolverNombreAsset(platform, arch);
  if (!asset) {
    throw new Error(`No hay binario precompilado de Lux para ${platform}/${arch}`);
  }

  const binDir = path.join(storageDir, "bin");
  fs.mkdirSync(binDir, { recursive: true });
  const destino = rutaBinarioAdministrado(storageDir, platform);
  const rutaTmp = `${destino}.tmp.${process.pid}.${Date.now()}`;

  const candidatos = Array.isArray(baseUrls) && baseUrls.length > 0
    ? baseUrls
    : construirUrlsBase(version);

  let ultimoError = null;

  for (const base of candidatos) {
    const baseLimpia = base.replace(/\/+$/, "");
    try {
      const sumsTxt = await descargarTexto(`${baseLimpia}/SHA256SUMS.txt`);
      const mapa = parsearSha256Sums(sumsTxt);
      const esperado = mapa.get(asset);
      if (!esperado) {
        throw new Error(`SHA256SUMS.txt no contiene entrada para '${asset}'`);
      }

      const { sha256, bytes } = await descargarArchivoConSha256(
        `${baseLimpia}/${asset}`,
        rutaTmp,
        onProgreso
      );
      if (sha256 !== esperado) {
        try { fs.unlinkSync(rutaTmp); } catch {}
        throw new Error(
          `Checksum SHA-256 inválido para '${asset}' (esperado ${esperado.slice(0, 12)}..., obtenido ${sha256.slice(0, 12)}...)`
        );
      }

      if (platform !== "win32") {
        fs.chmodSync(rutaTmp, 0o755);
      }
      fs.renameSync(rutaTmp, destino);

      let salidaVersion = "";
      if (verificarEjecucion) {
        const prueba = await probarBinario(destino);
        if (!prueba.ok) {
          try { fs.unlinkSync(destino); } catch {}
          throw new Error(`El binario descargado no pudo ejecutarse: ${prueba.error}`);
        }
        salidaVersion = prueba.salida;
      }

      const meta = {
        asset,
        sha256,
        bytes,
        origenUrl: `${baseLimpia}/${asset}`,
        versionReportada: salidaVersion,
        instaladoEn: new Date().toISOString()
      };
      fs.writeFileSync(path.join(binDir, "version.json"), JSON.stringify(meta, null, 2));

      return {
        origen: "descargado",
        ruta: destino,
        version: salidaVersion,
        asset,
        sha256,
        bytes
      };
    } catch (err) {
      try { fs.unlinkSync(rutaTmp); } catch {}
      ultimoError = err;
      // Solo pasar al siguiente URL base si el tag no existe (404)
      if (err && err.statusCode === 404) {
        continue;
      }
      throw err;
    }
  }

  throw ultimoError || new Error("No se pudo descargar el binario de Lux");
}

module.exports = {
  REPO_OFICIAL,
  resolverNombreAsset,
  nombreEjecutableLocal,
  rutaBinarioAdministrado,
  construirUrlsBase,
  parsearSha256Sums,
  probarBinario,
  resolverBinarioLocal,
  descargarBinarioOficial
};
