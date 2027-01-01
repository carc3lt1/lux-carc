const MAX_STDOUT_BYTES = 64 * 1024;
const ADDR_EMPTY_STR = 20;
const ADDR_ERR_FLAG = 80;
const ADDR_ERR_MSG = 84;
const CRONOS_MAX_UNIVERSOS = 256;
const CRONOS_MAX_RAMAS = 32;
const CRONOS_MAX_PROFUNDIDAD = 16;

const decoder = new TextDecoder();
const encoder = new TextEncoder();

const IMPORTS_POR_CAPACIDAD = {
  consola: ["wasi_snapshot_preview1.fd_write"],
  teclado: ["wasi_snapshot_preview1.fd_read"],
  archivos: [
    "lux.leer_archivo",
    "lux.escribir_archivo",
    "lux.agregar_archivo",
    "lux.existe_archivo",
    "lux.borrar_archivo",
    "lux.crear_carpeta",
    "lux.listar_carpeta",
    "lux.leer_bytes",
    "lux.escribir_bytes",
    "lux.info_archivo"
  ],
  tiempo: [
    "lux.ahora_ms",
    "lux.dormir",
    "lux.tarea_cada",
    "lux.tarea_detener"
  ],
  entorno: ["lux.var_entorno"],
  estado: [
    "lux.estado_guardar",
    "lux.estado_leer",
    "lux.estado_existe",
    "lux.estado_borrar",
    "lux.kv_poner",
    "lux.kv_obtener",
    "lux.kv_incrementar",
    "lux.kv_cas",
    "lux.kv_borrar",
    "lux.kv_estadisticas",
    "lux.cola_crear",
    "lux.cola_enviar",
    "lux.cola_consumir_con",
    "lux.cola_dlq_leer",
    "lux.cola_estadisticas",
    "lux.metricas_prometheus",
    "lux.recarga_pendiente"
  ],
  cronos: [
    "lux.cronos_elegir",
    "lux.cronos_exigir",
    "lux.cronos_puntuar",
    "lux.cronos_universo"
  ],
  cripto: [
    "lux.sha256",
    "lux.sha256_bytes",
    "lux.hmac_sha256",
    "lux.hmac_sha256_bytes",
    "lux.hex_codificar",
    "lux.hex_decodificar",
    "lux.base64_codificar",
    "lux.base64_decodificar",
    "lux.base64url_codificar",
    "lux.base64url_decodificar",
    "lux.aleatorio_bytes",
    "lux.uuid_v4",
    "lux.comparar_constante"
  ],
  sistema: ["lux.argumentos", "lux.ejecutar_comando", "lux.ejecutar_shell"]
};

let compiladorPromesa = null;

async function cargarCompilador() {
  if (!compiladorPromesa) {
    compiladorPromesa = (async () => {
      const resp = await fetch("./lux_playground.wasm?v=5.6.0-r4");
      if (!resp.ok) {
        throw new Error(`No se pudo descargar lux_playground.wasm (HTTP ${resp.status})`);
      }
      const bytes = await resp.arrayBuffer();
      const { instance } = await WebAssembly.instantiate(bytes, {});
      return instance.exports;
    })();
  }
  return compiladorPromesa;
}

function compilarEnWasm(ex, codigo) {
  const src = encoder.encode(codigo);
  const ptr = ex.lux_alloc(src.length);
  if (src.length > 0) {
    new Uint8Array(ex.memory.buffer, ptr, src.length).set(src);
  }
  const rc = ex.lux_compilar(ptr, src.length);
  ex.lux_free(ptr, src.length);

  const metaBytes = new Uint8Array(ex.memory.buffer, ex.lux_meta_ptr(), ex.lux_meta_len());
  const meta = JSON.parse(decoder.decode(metaBytes));
  const wasmOut = rc === 0
    ? new Uint8Array(ex.memory.buffer, ex.lux_wasm_ptr(), ex.lux_wasm_len()).slice()
    : null;

  return { rc, meta, wasmOut };
}

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
]);

function sha256Raw(bytes) {
  const len = bytes.length;
  const totalLen = Math.ceil((len + 9) / 64) * 64;
  const buf = new Uint8Array(totalLen);
  buf.set(bytes);
  buf[len] = 0x80;
  const dv = new DataView(buf.buffer);
  const bitLen = len * 8;
  dv.setUint32(totalLen - 8, Math.floor(bitLen / 0x100000000), false);
  dv.setUint32(totalLen - 4, bitLen >>> 0, false);

  let h0 = 0x6a09e667, h1 = 0xbb67ae85, h2 = 0x3c6ef372, h3 = 0xa54ff53a;
  let h4 = 0x510e527f, h5 = 0x9b05688c, h6 = 0x1f83d9ab, h7 = 0x5be0cd19;
  const w = new Uint32Array(64);

  for (let off = 0; off < totalLen; off += 64) {
    for (let i = 0; i < 16; i++) w[i] = dv.getUint32(off + i * 4, false);
    for (let i = 16; i < 64; i++) {
      const s0 = ((w[i - 15] >>> 7) | (w[i - 15] << 25)) ^ ((w[i - 15] >>> 18) | (w[i - 15] << 14)) ^ (w[i - 15] >>> 3);
      const s1 = ((w[i - 2] >>> 17) | (w[i - 2] << 15)) ^ ((w[i - 2] >>> 19) | (w[i - 2] << 13)) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }
    let a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
    for (let i = 0; i < 64; i++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
      const ch = (e & f) ^ (~e & g);
      const t1 = (h + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) >>> 0;
      h = g; g = f; f = e; e = (d + t1) >>> 0;
      d = c; c = b; b = a; a = (t1 + t2) >>> 0;
    }
    h0 = (h0 + a) >>> 0; h1 = (h1 + b) >>> 0; h2 = (h2 + c) >>> 0; h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0; h5 = (h5 + f) >>> 0; h6 = (h6 + g) >>> 0; h7 = (h7 + h) >>> 0;
  }

  const out = new Uint8Array(32);
  const ov = new DataView(out.buffer);
  ov.setUint32(0, h0, false); ov.setUint32(4, h1, false); ov.setUint32(8, h2, false); ov.setUint32(12, h3, false);
  ov.setUint32(16, h4, false); ov.setUint32(20, h5, false); ov.setUint32(24, h6, false); ov.setUint32(28, h7, false);
  return out;
}

function hmacSha256Raw(claveBytes, msgBytes) {
  let k = claveBytes.length > 64 ? sha256Raw(claveBytes) : claveBytes;
  const bloque = new Uint8Array(64);
  bloque.set(k);
  const ipad = new Uint8Array(64 + msgBytes.length);
  const opad = new Uint8Array(64 + 32);
  for (let i = 0; i < 64; i++) {
    ipad[i] = bloque[i] ^ 0x36;
    opad[i] = bloque[i] ^ 0x5c;
  }
  ipad.set(msgBytes, 64);
  opad.set(sha256Raw(ipad), 64);
  return sha256Raw(opad);
}

function bytesAHex(bytes) {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

function hexABytes(txt) {
  const limpio = String(txt || "").trim();
  if (limpio.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(limpio)) {
    throw new Error("Cadena hexadecimal inválida");
  }
  const out = new Uint8Array(limpio.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(limpio.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function bytesABase64(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 8192) {
    bin += String.fromCharCode(...bytes.subarray(i, i + 8192));
  }
  return btoa(bin);
}

function base64ABytes(txt, esUrl) {
  let limpio = String(txt || "").replace(/\s+/g, "");
  if (esUrl) {
    limpio = limpio.replace(/-/g, "+").replace(/_/g, "/");
    limpio += "=".repeat((4 - (limpio.length % 4)) % 4);
  }
  const bin = atob(limpio);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function generarUuidV4() {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  const h = bytesAHex(b);
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}

function extraerPromptDeStdout(stdout) {
  const lineas = String(stdout || "")
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith("❯ "));
  return lineas.length > 0 ? lineas[lineas.length - 1] : "Ingresa un valor para leer():";
}

function normalizarRuta(ruta) {
  let r = String(ruta || "").trim().replace(/\\/g, "/");
  if (r.startsWith("./")) r = "/" + r.slice(2);
  if (!r.startsWith("/")) r = "/" + r;
  const partes = r.split("/").filter(Boolean);
  if (partes.some((p) => p === "..")) return null;
  return "/" + partes.join("/");
}

function crearEntornoEjecucion(ctx) {
  let exportsRef = null;
  let stdout = "";
  let totalBytes = 0;
  let truncado = false;
  let offsetRelojMs = 0;

  function memU8() {
    return new Uint8Array(exportsRef.memory.buffer);
  }

  function memView() {
    return new DataView(exportsRef.memory.buffer);
  }

  function leerBytes(ptr) {
    const u8 = memU8();
    const p = ptr >>> 0;
    if (p + 4 > u8.length) return new Uint8Array(0);
    const len = memView().getUint32(p, true);
    if (p + 4 + len > u8.length) return new Uint8Array(0);
    return u8.slice(p + 4, p + 4 + len);
  }

  function leerTexto(ptr) {
    return decoder.decode(leerBytes(ptr));
  }

  function escribirBytes(bytes) {
    if (!exportsRef || typeof exportsRef.__lux_alloc !== "function") {
      return ADDR_EMPTY_STR;
    }
    const ptr = exportsRef.__lux_alloc(4 + bytes.length) >>> 0;
    const view = memView();
    const u8 = memU8();
    if (ptr + 4 + bytes.length > u8.length) return ADDR_EMPTY_STR;
    view.setUint32(ptr, bytes.length, true);
    u8.set(bytes, ptr + 4);
    return ptr | 0;
  }

  function escribirTexto(str) {
    return escribirBytes(encoder.encode(String(str ?? "")));
  }

  function escribirListaTextos(items) {
    if (
      !exportsRef ||
      typeof exportsRef.__lux_list_new !== "function" ||
      typeof exportsRef.__lux_list_push !== "function"
    ) {
      return 0;
    }
    const lista = Array.isArray(items) ? items : [];
    const hdr = exportsRef.__lux_list_new(Math.max(4, lista.length)) | 0;
    for (const item of lista) {
      const sPtr = escribirTexto(String(item ?? "")) >>> 0;
      exportsRef.__lux_list_push(hdr, BigInt(sPtr));
    }
    return hdr;
  }

  function lanzarErrorHost(msg) {
    const msgPtr = escribirTexto(msg);
    const view = memView();
    if (ADDR_ERR_MSG + 4 <= view.byteLength) {
      view.setUint32(ADDR_ERR_MSG, msgPtr >>> 0, true);
      view.setUint32(ADDR_ERR_FLAG, 1, true);
    }
  }

  function leerErrorNoCapturado() {
    if (!exportsRef || !exportsRef.memory) return null;
    const view = memView();
    if (ADDR_ERR_MSG + 4 > view.byteLength) return null;
    if (view.getUint32(ADDR_ERR_FLAG, true) === 0) return null;
    const ptr = view.getUint32(ADDR_ERR_MSG, true);
    return leerTexto(ptr) || "Error del host no capturado";
  }

  const importObject = {};
  const wasiHost = {};

  const stdinModoLote = typeof ctx.stdinTexto === "string" && ctx.stdinTexto.length > 0;
  const stdinBytes = stdinModoLote
    ? encoder.encode(ctx.stdinTexto)
    : encoder.encode((ctx.stdinLineas || []).map((l) => `${l}\n`).join(""));
  let stdinPos = 0;
  let stdinEcoBuf = [];

  if (ctx.importsSet.has("wasi_snapshot_preview1.fd_write")) {
    wasiHost.fd_write = (_fd, iovsPtr, iovsLen, nwrittenPtr) => {
      const view = memView();
      const u8 = memU8();
      let written = 0;
      for (let i = 0; i < iovsLen; i++) {
        const ptr = view.getUint32(iovsPtr + i * 8, true);
        const len = view.getUint32(iovsPtr + i * 8 + 4, true);
        if (totalBytes < MAX_STDOUT_BYTES) {
          const restante = MAX_STDOUT_BYTES - totalBytes;
          const tomar = Math.min(len, restante);
          stdout += decoder.decode(u8.subarray(ptr, ptr + tomar), { stream: true });
          totalBytes += tomar;
          if (tomar < len) truncado = true;
        } else {
          truncado = true;
        }
        written += len;
      }
      view.setUint32(nwrittenPtr, written, true);
      return 0;
    };
  }

  if (ctx.importsSet.has("wasi_snapshot_preview1.fd_read")) {
    wasiHost.fd_read = (_fd, iovsPtr, iovsLen, nreadPtr) => {
      if (stdinPos >= stdinBytes.length) {
        if (!stdinModoLote && !ctx.stdinEof && !ctx.cronos) {
          const stdoutParcial = stdout + decoder.decode();
          throw {
            __necesitaEntrada: true,
            prompt: extraerPromptDeStdout(stdoutParcial),
            stdoutParcial
          };
        }
        memView().setUint32(nreadPtr, 0, true);
        return 0;
      }
      const view = memView();
      const u8 = memU8();
      let totalLeido = 0;
      let finLinea = false;
      for (let i = 0; i < iovsLen && stdinPos < stdinBytes.length && !finLinea; i++) {
        const ptr = view.getUint32(iovsPtr + i * 8, true);
        const len = view.getUint32(iovsPtr + i * 8 + 4, true);
        for (let k = 0; k < len && stdinPos < stdinBytes.length; k++) {
          const b = stdinBytes[stdinPos++];
          if (ptr + k < u8.length) u8[ptr + k] = b;
          totalLeido += 1;
          if (b === 0x0a) {
            if (!stdinModoLote) {
              stdout += decoder.decode();
              const ecoTxt = decoder.decode(new Uint8Array(stdinEcoBuf));
              stdinEcoBuf = [];
              const pref = stdout.length > 0 && !stdout.endsWith("\n") ? "\n" : "";
              const lineaEco = `${pref}❯ ${ecoTxt}\n`;
              if (totalBytes < MAX_STDOUT_BYTES) {
                stdout += lineaEco;
                totalBytes += encoder.encode(lineaEco).length;
              }
            }
            finLinea = true;
            break;
          } else if (!stdinModoLote && b !== 0x0d) {
            stdinEcoBuf.push(b);
          }
        }
      }
      view.setUint32(nreadPtr, totalLeido, true);
      return 0;
    };
  }

  if (Object.keys(wasiHost).length > 0) {
    importObject.wasi_snapshot_preview1 = wasiHost;
  }

  const luxHost = {};

  // ---- archivos (FS virtual en RAM) ----
  if (ctx.permisos.archivos) {
    luxHost.leer_archivo = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) {
        lanzarErrorHost("Ruta rechazada por sandbox virtual (path traversal)");
        return ADDR_EMPTY_STR;
      }
      if (!Object.prototype.hasOwnProperty.call(ctx.fsVirtual, ruta)) {
        lanzarErrorHost(`Archivo virtual no encontrado: ${ruta}`);
        return ADDR_EMPTY_STR;
      }
      return escribirTexto(ctx.fsVirtual[ruta]);
    };

    luxHost.escribir_archivo = (rutaPtr, contPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) {
        lanzarErrorHost("Ruta rechazada por sandbox virtual (path traversal)");
        return 0;
      }
      ctx.fsVirtual[ruta] = leerTexto(contPtr);
      return 1;
    };

    luxHost.agregar_archivo = (rutaPtr, contPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) {
        lanzarErrorHost("Ruta rechazada por sandbox virtual (path traversal)");
        return 0;
      }
      const previo = ctx.fsVirtual[ruta] || "";
      ctx.fsVirtual[ruta] = previo + leerTexto(contPtr);
      return 1;
    };

    luxHost.existe_archivo = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) return 0;
      return Object.prototype.hasOwnProperty.call(ctx.fsVirtual, ruta) ? 1 : 0;
    };

    luxHost.borrar_archivo = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta || !Object.prototype.hasOwnProperty.call(ctx.fsVirtual, ruta)) return 0;
      delete ctx.fsVirtual[ruta];
      return 1;
    };

    luxHost.crear_carpeta = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      return ruta ? 1 : 0;
    };

    luxHost.leer_bytes = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta || !Object.prototype.hasOwnProperty.call(ctx.fsVirtual, ruta)) {
        lanzarErrorHost(`Archivo virtual no encontrado: ${ruta || ""}`);
        return ADDR_EMPTY_STR;
      }
      return escribirBytes(encoder.encode(ctx.fsVirtual[ruta]));
    };

    luxHost.escribir_bytes = (rutaPtr, bytesPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) {
        lanzarErrorHost("Ruta rechazada por sandbox virtual");
        return 0;
      }
      ctx.fsVirtual[ruta] = decoder.decode(leerBytes(bytesPtr));
      return 1;
    };

    luxHost.listar_carpeta = () => {
      lanzarErrorHost("listar_carpeta no está emulada en el Playground web");
      return 0;
    };

    luxHost.info_archivo = () => {
      lanzarErrorHost("info_archivo no está emulada en el Playground web");
      return 0;
    };
  }

  // ---- entorno ----
  if (ctx.permisos.entorno) {
    luxHost.var_entorno = (clavePtr) => {
      const clave = leerTexto(clavePtr);
      return escribirTexto(ctx.envVirtual[clave] ?? "");
    };
  }

  // ---- tiempo ----
  if (ctx.permisos.tiempo) {
    luxHost.ahora_ms = () => BigInt(Date.now() + offsetRelojMs);
    luxHost.dormir = (msBig) => {
      const ms = Math.max(0, Math.min(Number(msBig), 60000));
      offsetRelojMs += ms;
    };
    luxHost.tarea_cada = () => {
      lanzarErrorHost("tarea_cada no está emulada en el Playground web");
      return 0n;
    };
    luxHost.tarea_detener = () => {};
  }

  // ---- estado / KV ----
  if (ctx.permisos.estado) {
    luxHost.estado_guardar = (kPtr, vPtr) => {
      ctx.kvVirtual[leerTexto(kPtr)] = leerTexto(vPtr);
    };
    luxHost.estado_leer = (kPtr) => {
      const k = leerTexto(kPtr);
      return escribirTexto(ctx.kvVirtual[k] ?? "");
    };
    luxHost.estado_existe = (kPtr) => {
      return Object.prototype.hasOwnProperty.call(ctx.kvVirtual, leerTexto(kPtr)) ? 1 : 0;
    };
    luxHost.estado_borrar = (kPtr) => {
      const k = leerTexto(kPtr);
      if (!Object.prototype.hasOwnProperty.call(ctx.kvVirtual, k)) return 0;
      delete ctx.kvVirtual[k];
      return 1;
    };
    luxHost.kv_poner = (kPtr, vPtr, _ttl) => {
      ctx.kvVirtual[leerTexto(kPtr)] = leerTexto(vPtr);
    };
    luxHost.kv_obtener = (kPtr) => {
      const k = leerTexto(kPtr);
      return escribirTexto(ctx.kvVirtual[k] ?? "");
    };
    luxHost.kv_incrementar = (kPtr, deltaBig, _ttl) => {
      const k = leerTexto(kPtr);
      let actual = 0n;
      try {
        if (Object.prototype.hasOwnProperty.call(ctx.kvVirtual, k) && ctx.kvVirtual[k] !== "") {
          actual = BigInt(ctx.kvVirtual[k]);
        }
      } catch {
        actual = 0n;
      }
      const nuevo = actual + deltaBig;
      ctx.kvVirtual[k] = nuevo.toString();
      return nuevo;
    };
    luxHost.kv_cas = (kPtr, espPtr, nuevoPtr, _ttl) => {
      const k = leerTexto(kPtr);
      const esp = leerTexto(espPtr);
      const actual = ctx.kvVirtual[k] ?? "";
      if (actual !== esp) return 0;
      ctx.kvVirtual[k] = leerTexto(nuevoPtr);
      return 1;
    };
    luxHost.kv_borrar = (kPtr) => {
      const k = leerTexto(kPtr);
      if (!Object.prototype.hasOwnProperty.call(ctx.kvVirtual, k)) return 0;
      delete ctx.kvVirtual[k];
      return 1;
    };
    luxHost.kv_estadisticas = () => {
      lanzarErrorHost("kv_estadisticas no está emulada en el Playground web");
      return 0;
    };
    luxHost.cola_crear = () => {};
    luxHost.cola_enviar = () => 0;
    luxHost.cola_consumir_con = () => {};
    luxHost.cola_dlq_leer = () => ADDR_EMPTY_STR;
    luxHost.cola_estadisticas = () => {
      lanzarErrorHost("cola_estadisticas no está emulada en el Playground web");
      return 0;
    };
    luxHost.metricas_prometheus = () => {
      const claves = Object.keys(ctx.kvVirtual).length;
      return escribirTexto(`# Lux Playground Web\nlux_kv_claves ${claves}\n`);
    };
    luxHost.recarga_pendiente = () => 0;
  }

  // ---- cronos ----
  if (ctx.cronos) {
    luxHost.cronos_elegir = (minBig, maxBig) => {
      if (minBig > maxBig) {
        throw { __cronosColapso: "dominio vacío" };
      }
      const ancho = maxBig - minBig + 1n;
      if (ancho > BigInt(CRONOS_MAX_RAMAS)) {
        throw { __cronosColapso: `rango excede ${CRONOS_MAX_RAMAS} ramas` };
      }
      if (ctx.cronos.paso < ctx.cronos.cinta.length) {
        return ctx.cronos.cinta[ctx.cronos.paso++];
      }
      if (ctx.cronos.paso >= CRONOS_MAX_PROFUNDIDAD) {
        throw { __cronosColapso: `profundidad máxima (${CRONOS_MAX_PROFUNDIDAD}) excedida` };
      }
      for (let v = maxBig; v > minBig; v--) {
        ctx.cronos.pila.push([...ctx.cronos.cinta, v]);
      }
      ctx.cronos.cinta.push(minBig);
      ctx.cronos.paso += 1;
      return minBig;
    };

    luxHost.cronos_exigir = (cond) => {
      if (cond === 0) {
        throw { __cronosColapso: "exigencia no cumplida" };
      }
    };

    luxHost.cronos_puntuar = (ptsBig) => {
      ctx.cronos.puntaje = ptsBig;
    };

    luxHost.cronos_universo = () => BigInt(ctx.cronos.universoId);
  }

  // ---- cripto (síncrono en navegador) ----
  if (ctx.permisos.cripto) {
    luxHost.sha256 = (datosPtr) => escribirTexto(bytesAHex(sha256Raw(leerBytes(datosPtr))));
    luxHost.sha256_bytes = (datosPtr) => escribirTexto(bytesAHex(sha256Raw(leerBytes(datosPtr))));
    luxHost.hmac_sha256 = (clavePtr, msgPtr) =>
      escribirTexto(bytesAHex(hmacSha256Raw(leerBytes(clavePtr), leerBytes(msgPtr))));
    luxHost.hmac_sha256_bytes = (clavePtr, msgPtr) =>
      escribirBytes(hmacSha256Raw(leerBytes(clavePtr), leerBytes(msgPtr)));
    luxHost.hex_codificar = (datosPtr) => escribirTexto(bytesAHex(leerBytes(datosPtr)));
    luxHost.hex_decodificar = (txtPtr) => {
      try {
        return escribirBytes(hexABytes(leerTexto(txtPtr)));
      } catch (e) {
        lanzarErrorHost(e instanceof Error ? e.message : String(e));
        return 0;
      }
    };
    luxHost.base64_codificar = (datosPtr) => escribirTexto(bytesABase64(leerBytes(datosPtr)));
    luxHost.base64_decodificar = (txtPtr) => {
      try {
        return escribirBytes(base64ABytes(leerTexto(txtPtr), false));
      } catch (_e) {
        lanzarErrorHost("Base64 inválido");
        return 0;
      }
    };
    luxHost.base64url_codificar = (datosPtr) =>
      escribirTexto(bytesABase64(leerBytes(datosPtr)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, ""));
    luxHost.base64url_decodificar = (txtPtr) => {
      try {
        return escribirBytes(base64ABytes(leerTexto(txtPtr), true));
      } catch (_e) {
        lanzarErrorHost("Base64URL inválido");
        return 0;
      }
    };
    luxHost.aleatorio_bytes = (nBig) => {
      const n = Number(nBig);
      if (!Number.isSafeInteger(n) || n < 0 || n > 1048576) {
        lanzarErrorHost("aleatorio_bytes: cantidad fuera de rango (0..1048576)");
        return 0;
      }
      const out = new Uint8Array(n);
      for (let off = 0; off < n; off += 65536) {
        crypto.getRandomValues(out.subarray(off, Math.min(n, off + 65536)));
      }
      return escribirBytes(out);
    };
    luxHost.uuid_v4 = () => escribirTexto(generarUuidV4());
    luxHost.comparar_constante = (aPtr, bPtr) => {
      const a = leerBytes(aPtr);
      const b = leerBytes(bPtr);
      if (a.length !== b.length) return 0;
      let diff = 0;
      for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
      return diff === 0 ? 1 : 0;
    };
  }

  // ---- sistema (argumentos CLI virtuales; comandos/shell bloqueados en navegador) ----
  if (ctx.permisos.sistema) {
    luxHost.argumentos = () => escribirListaTextos(ctx.argsVirtual || []);
    luxHost.ejecutar_comando = () => {
      lanzarErrorHost("ejecutar_comando no está permitido en el navegador; ejecuta en local con 'lux ejecutar'");
      return ADDR_EMPTY_STR;
    };
    luxHost.ejecutar_shell = () => {
      lanzarErrorHost("ejecutar_shell no está permitido en el navegador; ejecuta en local con 'lux ejecutar'");
      return ADDR_EMPTY_STR;
    };
  }

  if (Object.keys(luxHost).length > 0) {
    importObject.lux = luxHost;
  }

  return {
    importObject,
    vincularExports(ex) {
      exportsRef = ex;
    },
    obtenerResultado() {
      stdout += decoder.decode();
      return {
        stdout,
        truncado,
        hostError: leerErrorNoCapturado()
      };
    }
  };
}

async function ejecutarCronos(wasmOut, baseCtx) {
  const modulo = await WebAssembly.compile(wasmOut);
  const pila = [[]];
  let universos = 0;
  let colapsos = 0;
  let truncadoUniversos = false;
  const soluciones = [];

  while (pila.length > 0) {
    if (universos >= CRONOS_MAX_UNIVERSOS) {
      truncadoUniversos = true;
      break;
    }
    const cinta = pila.pop();
    universos += 1;

    const cronosEstado = {
      cinta,
      paso: 0,
      pila,
      universoId: universos,
      puntaje: null
    };

    const ent = crearEntornoEjecucion({
      ...baseCtx,
      fsVirtual: { ...baseCtx.fsVirtual },
      kvVirtual: { ...baseCtx.kvVirtual },
      cronos: cronosEstado
    });

    try {
      const inst = await WebAssembly.instantiate(modulo, ent.importObject);
      ent.vincularExports(inst.exports);
      if (typeof inst.exports._start === "function") {
        inst.exports._start();
      }
      const res = ent.obtenerResultado();
      if (res.hostError) {
        return {
          stdout: res.stdout,
          truncado: res.truncado,
          runtimeError: res.hostError,
          cronosResumen: null
        };
      }
      soluciones.push({
        universo: universos,
        decisiones: cinta.map((v) => v.toString()),
        puntaje: cronosEstado.puntaje,
        stdout: res.stdout,
        truncado: res.truncado
      });
    } catch (err) {
      if (err && err.__cronosColapso) {
        colapsos += 1;
        continue;
      }
      return {
        stdout: "",
        truncado: false,
        runtimeError: err instanceof Error ? err.message : String(err),
        cronosResumen: null
      };
    }
  }

  if (soluciones.length === 0) {
    return {
      stdout: `[Cronos Web] ${universos} universos explorados · 0 soluciones válidas (${colapsos} colapsos).`,
      truncado: false,
      runtimeError: null,
      cronosResumen: { universos, soluciones: 0, colapsos, mejorPuntaje: null, truncadoUniversos }
    };
  }

  let ganadora = soluciones[0];
  for (const sol of soluciones) {
    if (sol.puntaje !== null && (ganadora.puntaje === null || sol.puntaje > ganadora.puntaje)) {
      ganadora = sol;
    }
  }

  const notaLimite = truncadoUniversos ? ` (límite web: ${CRONOS_MAX_UNIVERSOS})` : "";
  const notaPuntaje = ganadora.puntaje !== null ? ` · Mejor puntaje: ${ganadora.puntaje}` : "";
  const cabecera = `[Cronos Web] ${universos} universos explorados${notaLimite} · ${soluciones.length} solución${soluciones.length === 1 ? "" : "es"} válida${soluciones.length === 1 ? "" : "s"}${notaPuntaje}\n`;

  return {
    stdout: cabecera + (ganadora.stdout || "(Sin salida por consola en la línea temporal ganadora)"),
    truncado: ganadora.truncado,
    runtimeError: null,
    cronosResumen: {
      universos,
      soluciones: soluciones.length,
      colapsos,
      mejorPuntaje: ganadora.puntaje !== null ? ganadora.puntaje.toString() : null,
      truncadoUniversos
    }
  };
}


function decodificarEspectroPcm(ex, pcmF32, sampleRate, perfilId) {
  const bytes = new Uint8Array(pcmF32.buffer, pcmF32.byteOffset, pcmF32.byteLength);
  const ptr = ex.lux_alloc(bytes.length);
  new Uint8Array(ex.memory.buffer, ptr, bytes.length).set(bytes);
  const rc = ex.lux_espectro_decodificar_pcm(ptr, pcmF32.length, sampleRate, perfilId);
  ex.lux_free(ptr, bytes.length);

  const jsonBytes = new Uint8Array(ex.memory.buffer, ex.lux_espectro_json_ptr(), ex.lux_espectro_json_len());
  const info = JSON.parse(decoder.decode(jsonBytes));
  const datos = rc === 0
    ? new Uint8Array(ex.memory.buffer, ex.lux_espectro_datos_ptr(), ex.lux_espectro_datos_len()).slice()
    : null;
  return { rc, info, datos };
}

function decodificarEspectroWav(ex, wavBytes, perfilId) {
  const ptr = ex.lux_alloc(wavBytes.length);
  new Uint8Array(ex.memory.buffer, ptr, wavBytes.length).set(wavBytes);
  const rc = ex.lux_espectro_decodificar_wav(ptr, wavBytes.length, perfilId);
  ex.lux_free(ptr, wavBytes.length);

  const jsonBytes = new Uint8Array(ex.memory.buffer, ex.lux_espectro_json_ptr(), ex.lux_espectro_json_len());
  const info = JSON.parse(decoder.decode(jsonBytes));
  const datos = rc === 0
    ? new Uint8Array(ex.memory.buffer, ex.lux_espectro_datos_ptr(), ex.lux_espectro_datos_len()).slice()
    : null;
  return { rc, info, datos };
}

function iniciarStreamEspectro(ex, sampleRate, perfilId) {
  return ex.lux_espectro_stream_iniciar(sampleRate || 48000, perfilId || 0);
}

function alimentarStreamEspectro(ex, pcmF32) {
  const bytes = new Uint8Array(pcmF32.buffer, pcmF32.byteOffset, pcmF32.byteLength);
  const ptr = ex.lux_alloc(bytes.length);
  new Uint8Array(ex.memory.buffer, ptr, bytes.length).set(bytes);
  const rc = ex.lux_espectro_stream_alimentar(ptr, pcmF32.length);
  ex.lux_free(ptr, bytes.length);

  const jsonBytes = new Uint8Array(ex.memory.buffer, ex.lux_espectro_json_ptr(), ex.lux_espectro_json_len());
  const info = JSON.parse(decoder.decode(jsonBytes));
  const datos = rc === 0
    ? new Uint8Array(ex.memory.buffer, ex.lux_espectro_datos_ptr(), ex.lux_espectro_datos_len()).slice()
    : null;
  return { rc, info, datos };
}

function emitirEspectroPcm(ex, payloadBytes, tipoId, perfilId) {
  const ptr = ex.lux_alloc(payloadBytes.length);
  new Uint8Array(ex.memory.buffer, ptr, payloadBytes.length).set(payloadBytes);
  const rc = ex.lux_espectro_emitir_pcm(ptr, payloadBytes.length, tipoId, perfilId);
  ex.lux_free(ptr, payloadBytes.length);
  if (rc !== 0) return null;
  const pcmPtr = ex.lux_espectro_pcm_ptr();
  const pcmLen = ex.lux_espectro_pcm_len();
  return new Float32Array(ex.memory.buffer, pcmPtr, pcmLen).slice();
}

self.onmessage = async (ev) => {
  const msg = ev.data || {};
  if (msg.accion === "espectro-stream-iniciar") {
    try {
      const ex = await cargarCompilador();
      const rc = iniciarStreamEspectro(ex, msg.sampleRate || 48000, msg.perfilId || 0);
      self.postMessage({ accion: "espectro-stream-listo", id: msg.id, ok: rc === 0 });
    } catch (err) {
      self.postMessage({ accion: "espectro-res", id: msg.id, rc: 2, streaming: true, error: err instanceof Error ? err.message : String(err) });
    }
    return;
  }

  if (msg.accion === "espectro-stream-alimentar") {
    try {
      const ex = await cargarCompilador();
      const { rc, info, datos } = alimentarStreamEspectro(ex, msg.pcm);
      const transfer = datos ? [datos.buffer] : [];
      self.postMessage({ accion: "espectro-res", id: msg.id, rc, info, datos, streaming: true }, transfer);
    } catch (err) {
      self.postMessage({ accion: "espectro-res", id: msg.id, rc: 2, streaming: true, error: err instanceof Error ? err.message : String(err) });
    }
    return;
  }

  if (msg.accion === "espectro-pcm") {
    try {
      const ex = await cargarCompilador();
      const { rc, info, datos } = decodificarEspectroPcm(ex, msg.pcm, msg.sampleRate || 48000, msg.perfilId || 0);
      const transfer = datos ? [datos.buffer] : [];
      self.postMessage({ accion: "espectro-res", id: msg.id, rc, info, datos }, transfer);
    } catch (err) {
      self.postMessage({ accion: "espectro-res", id: msg.id, rc: 2, error: err instanceof Error ? err.message : String(err) });
    }
    return;
  }

  if (msg.accion === "espectro-wav") {
    try {
      const ex = await cargarCompilador();
      const wavU8 = new Uint8Array(msg.wavBytes);
      const { rc, info, datos } = decodificarEspectroWav(ex, wavU8, msg.perfilId || 0);
      const transfer = datos ? [datos.buffer] : [];
      self.postMessage({ accion: "espectro-res", id: msg.id, rc, info, datos }, transfer);
    } catch (err) {
      self.postMessage({ accion: "espectro-res", id: msg.id, rc: 2, error: err instanceof Error ? err.message : String(err) });
    }
    return;
  }

  if (msg.accion === "espectro-emitir") {
    try {
      const ex = await cargarCompilador();
      const bytes = msg.bytes
        ? new Uint8Array(msg.bytes)
        : encoder.encode(msg.texto || "");
      const pcm = emitirEspectroPcm(ex, bytes, msg.tipoId || 3, msg.perfilId || 1);
      if (!pcm) {
        self.postMessage({ accion: "espectro-emitido", id: msg.id, ok: false, error: "No se pudo modular el audio" });
        return;
      }
      self.postMessage(
        {
          accion: "espectro-emitido",
          id: msg.id,
          ok: true,
          pcm,
          descargar: Boolean(msg.descargar),
          nombreArchivo: msg.nombreArchivo || "programa_lux.wav",
          etiqueta: msg.etiqueta || "audio"
        },
        [pcm.buffer]
      );
    } catch (err) {
      self.postMessage({ accion: "espectro-emitido", id: msg.id, ok: false, error: err instanceof Error ? err.message : String(err) });
    }
    return;
  }

  const { id, codigo, permisos, estadoHost, stdinLineas, stdinEof, reusarWasm } = ev.data;
  try {
    let meta;
    let wasmOut;
    let tCompilaMs;

    if (reusarWasm && self.__luxUltimoCompilado && self.__luxUltimoCompilado.codigo === codigo) {
      meta = self.__luxUltimoCompilado.meta;
      wasmOut = self.__luxUltimoCompilado.wasmBytes;
      tCompilaMs = self.__luxUltimoCompilado.tCompilaMs;
    } else {
      const ex = await cargarCompilador();
      const t0 = performance.now();
      const comp = compilarEnWasm(ex, codigo);
      tCompilaMs = +(performance.now() - t0).toFixed(2);
      if (comp.rc !== 0 || !comp.wasmOut) {
        self.__luxUltimoCompilado = null;
        self.postMessage({ id, ok: false, meta: comp.meta, tCompilaMs });
        return;
      }
      meta = comp.meta;
      wasmOut = comp.wasmOut;
      self.__luxUltimoCompilado = { codigo, meta, wasmBytes: wasmOut, tCompilaMs };
    }

    const perms = permisos || { consola: true };
    const importsPermitidos = new Set();
    for (const [cap, lista] of Object.entries(IMPORTS_POR_CAPACIDAD)) {
      if (perms[cap]) {
        for (const imp of lista) importsPermitidos.add(imp);
      }
    }

    const importsModulo = meta.imports || [];
    const bloqueados = importsModulo.filter((imp) => !importsPermitidos.has(imp));
    if (bloqueados.length > 0) {
      self.postMessage(
        {
          id,
          ok: true,
          ejecutado: false,
          bloqueadoPorHost: true,
          importsBloqueados: bloqueados,
          meta,
          wasmBytes: wasmOut.slice(),
          tCompilaMs,
          tEjecutaMs: 0,
          stdout: "",
          truncado: false,
          runtimeError: null,
          estadoHost: null
        }
      );
      return;
    }

    const fsVirtual = { ...((estadoHost && estadoHost.archivos) || {}) };
    const envVirtual = { ...((estadoHost && estadoHost.entorno) || {}) };
    const kvVirtual = { ...((estadoHost && estadoHost.kv) || {}) };
    const argsVirtual = Array.isArray(estadoHost && estadoHost.args) ? [...estadoHost.args] : [];
    const stdinTexto = typeof (estadoHost && estadoHost.stdin) === "string" ? estadoHost.stdin : "";
    const importsSet = new Set(importsModulo);
    const usaCronos = importsModulo.some((imp) => imp.startsWith("lux.cronos_"));

    const t1 = performance.now();
    let stdout = "";
    let truncado = false;
    let runtimeError = null;
    let cronosResumen = null;

    if (usaCronos) {
      const resCronos = await ejecutarCronos(wasmOut, {
        permisos: perms,
        importsSet,
        fsVirtual,
        envVirtual,
        kvVirtual,
        argsVirtual,
        stdinTexto,
        stdinLineas: stdinLineas || [],
        stdinEof: true
      });
      stdout = resCronos.stdout;
      truncado = resCronos.truncado;
      runtimeError = resCronos.runtimeError;
      cronosResumen = resCronos.cronosResumen;
    } else {
      const ent = crearEntornoEjecucion({
        permisos: perms,
        importsSet,
        fsVirtual,
        envVirtual,
        kvVirtual,
        argsVirtual,
        stdinTexto,
        stdinLineas: stdinLineas || [],
        stdinEof: Boolean(stdinEof),
        cronos: null
      });
      try {
        const prog = await WebAssembly.instantiate(wasmOut, ent.importObject);
        ent.vincularExports(prog.instance.exports);
        if (typeof prog.instance.exports._start === "function") {
          prog.instance.exports._start();
        }
        const res = ent.obtenerResultado();
        stdout = res.stdout;
        truncado = res.truncado;
        runtimeError = res.hostError;
      } catch (err) {
        if (err && err.__necesitaEntrada) {
          self.postMessage({
            id,
            ok: true,
            necesitaEntrada: true,
            prompt: err.prompt,
            stdoutParcial: err.stdoutParcial,
            meta,
            wasmBytes: wasmOut.slice(),
            tCompilaMs
          });
          return;
        }
        const res = ent.obtenerResultado();
        stdout = res.stdout;
        truncado = res.truncado;
        runtimeError = res.hostError || (err instanceof Error ? err.message : String(err));
      }
    }

    const tEjecutaMs = +(performance.now() - t1).toFixed(2);
    const copiaWasm = wasmOut.slice();

    self.postMessage(
      {
        id,
        ok: true,
        ejecutado: true,
        bloqueadoPorHost: false,
        importsBloqueados: [],
        meta,
        wasmBytes: copiaWasm,
        tCompilaMs,
        tEjecutaMs,
        stdout,
        truncado,
        runtimeError,
        cronosResumen,
        estadoHost: { archivos: fsVirtual, entorno: envVirtual, kv: kvVirtual }
      },
      [copiaWasm.buffer]
    );
  } catch (err) {
    self.postMessage({
      id,
      ok: false,
      fatal: err instanceof Error ? err.message : String(err)
    });
  }
};
