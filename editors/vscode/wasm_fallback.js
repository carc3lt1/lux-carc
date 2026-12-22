"use strict";

const fs = require("fs");
const path = require("path");
const { performance } = require("perf_hooks");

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
  ]
};

const PERMISOS_DEFAULT = {
  consola: true,
  archivos: true,
  tiempo: true,
  entorno: true,
  estado: true,
  cronos: true
};

const cacheMotores = new Map();

function rutaWasmIntegrado() {
  const candidatos = [
    path.join(__dirname, "lux_playground.wasm"),
    path.resolve(__dirname, "../../playground/wasm/target/wasm32-unknown-unknown/release/lux_playground.wasm"),
    path.resolve(__dirname, "../../target/wasm32-unknown-unknown/release/lux_playground.wasm")
  ];
  for (const c of candidatos) {
    if (fs.existsSync(c)) return c;
  }
  return candidatos[0];
}

function wasmDisponible(rutaCustom = null) {
  const ruta = rutaCustom || rutaWasmIntegrado();
  return Boolean(ruta && fs.existsSync(ruta));
}

async function cargarMotorWasm(rutaCustom = null) {
  const ruta = rutaCustom || rutaWasmIntegrado();
  if (!fs.existsSync(ruta)) {
    throw new Error(`No se encontró lux_playground.wasm en ${ruta}`);
  }
  if (!cacheMotores.has(ruta)) {
    const promesa = (async () => {
      const bytes = fs.readFileSync(ruta);
      const { instance } = await WebAssembly.instantiate(bytes, {});
      return instance.exports;
    })();
    cacheMotores.set(ruta, promesa);
  }
  return cacheMotores.get(ruta);
}

function compilarConExports(ex, codigo) {
  const src = encoder.encode(String(codigo ?? ""));
  const ptr = ex.lux_alloc(src.length);
  if (src.length > 0) {
    new Uint8Array(ex.memory.buffer, ptr, src.length).set(src);
  }
  const rc = ex.lux_compilar(ptr, src.length);
  ex.lux_free(ptr, src.length);

  const metaBytes = new Uint8Array(ex.memory.buffer, ex.lux_meta_ptr(), ex.lux_meta_len());
  const meta = JSON.parse(decoder.decode(metaBytes));
  const wasmBytes = rc === 0
    ? new Uint8Array(ex.memory.buffer, ex.lux_wasm_ptr(), ex.lux_wasm_len()).slice()
    : null;

  return { rc, meta, wasmBytes };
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

  if (ctx.importsSet.has("wasi_snapshot_preview1.fd_write")) {
    importObject.wasi_snapshot_preview1 = {
      fd_write(_fd, iovsPtr, iovsLen, nwrittenPtr) {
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
      }
    };
  }

  const luxHost = {};

  if (ctx.permisos.archivos) {
    luxHost.leer_archivo = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) {
        lanzarErrorHost("Ruta rechazada por sandbox WASM (path traversal)");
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
        lanzarErrorHost("Ruta rechazada por sandbox WASM");
        return 0;
      }
      ctx.fsVirtual[ruta] = leerTexto(contPtr);
      return 1;
    };
    luxHost.agregar_archivo = (rutaPtr, contPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta) {
        lanzarErrorHost("Ruta rechazada por sandbox WASM");
        return 0;
      }
      ctx.fsVirtual[ruta] = (ctx.fsVirtual[ruta] || "") + leerTexto(contPtr);
      return 1;
    };
    luxHost.existe_archivo = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      return ruta && Object.prototype.hasOwnProperty.call(ctx.fsVirtual, ruta) ? 1 : 0;
    };
    luxHost.borrar_archivo = (rutaPtr) => {
      const ruta = normalizarRuta(leerTexto(rutaPtr));
      if (!ruta || !Object.prototype.hasOwnProperty.call(ctx.fsVirtual, ruta)) return 0;
      delete ctx.fsVirtual[ruta];
      return 1;
    };
    luxHost.crear_carpeta = (rutaPtr) => (normalizarRuta(leerTexto(rutaPtr)) ? 1 : 0);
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
        lanzarErrorHost("Ruta rechazada por sandbox WASM");
        return 0;
      }
      ctx.fsVirtual[ruta] = decoder.decode(leerBytes(bytesPtr));
      return 1;
    };
    luxHost.listar_carpeta = () => {
      lanzarErrorHost("listar_carpeta requiere el binario nativo 'lux'");
      return 0;
    };
    luxHost.info_archivo = () => {
      lanzarErrorHost("info_archivo requiere el binario nativo 'lux'");
      return 0;
    };
  }

  if (ctx.permisos.entorno) {
    luxHost.var_entorno = (clavePtr) => {
      const clave = leerTexto(clavePtr);
      return escribirTexto(ctx.envVirtual[clave] ?? "");
    };
  }

  if (ctx.permisos.tiempo) {
    luxHost.ahora_ms = () => BigInt(Date.now() + offsetRelojMs);
    luxHost.dormir = (msBig) => {
      const ms = Math.max(0, Math.min(Number(msBig), 60000));
      offsetRelojMs += ms;
    };
    luxHost.tarea_cada = () => {
      lanzarErrorHost("tarea_cada requiere el binario nativo 'lux'");
      return 0n;
    };
    luxHost.tarea_detener = () => {};
  }

  if (ctx.permisos.estado) {
    luxHost.estado_guardar = (kPtr, vPtr) => {
      ctx.kvVirtual[leerTexto(kPtr)] = leerTexto(vPtr);
    };
    luxHost.estado_leer = (kPtr) => escribirTexto(ctx.kvVirtual[leerTexto(kPtr)] ?? "");
    luxHost.estado_existe = (kPtr) => (Object.prototype.hasOwnProperty.call(ctx.kvVirtual, leerTexto(kPtr)) ? 1 : 0);
    luxHost.estado_borrar = (kPtr) => {
      const k = leerTexto(kPtr);
      if (!Object.prototype.hasOwnProperty.call(ctx.kvVirtual, k)) return 0;
      delete ctx.kvVirtual[k];
      return 1;
    };
    luxHost.kv_poner = (kPtr, vPtr) => {
      ctx.kvVirtual[leerTexto(kPtr)] = leerTexto(vPtr);
    };
    luxHost.kv_obtener = (kPtr) => escribirTexto(ctx.kvVirtual[leerTexto(kPtr)] ?? "");
    luxHost.kv_incrementar = (kPtr, deltaBig) => {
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
    luxHost.kv_cas = (kPtr, espPtr, nuevoPtr) => {
      const k = leerTexto(kPtr);
      const actual = ctx.kvVirtual[k] ?? "";
      if (actual !== leerTexto(espPtr)) return 0;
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
      lanzarErrorHost("kv_estadisticas requiere el binario nativo 'lux'");
      return 0;
    };
    luxHost.cola_crear = () => {};
    luxHost.cola_enviar = () => 0;
    luxHost.cola_consumir_con = () => {};
    luxHost.cola_dlq_leer = () => ADDR_EMPTY_STR;
    luxHost.cola_estadisticas = () => {
      lanzarErrorHost("cola_estadisticas requiere el binario nativo 'lux'");
      return 0;
    };
    luxHost.metricas_prometheus = () => {
      const claves = Object.keys(ctx.kvVirtual).length;
      return escribirTexto(`# Lux WASM Sandbox\nlux_kv_claves ${claves}\n`);
    };
    luxHost.recarga_pendiente = () => 0;
  }

  if (ctx.cronos) {
    luxHost.cronos_elegir = (minBig, maxBig) => {
      if (minBig > maxBig) throw { __cronosColapso: "dominio vacío" };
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
      if (cond === 0) throw { __cronosColapso: "exigencia no cumplida" };
    };
    luxHost.cronos_puntuar = (ptsBig) => {
      ctx.cronos.puntaje = ptsBig;
    };
    luxHost.cronos_universo = () => BigInt(ctx.cronos.universoId);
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

async function ejecutarCronos(wasmBytes, baseCtx) {
  const modulo = await WebAssembly.compile(wasmBytes);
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

    const cronosEstado = { cinta, paso: 0, pila, universoId: universos, puntaje: null };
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
        return { stdout: res.stdout, truncado: res.truncado, runtimeError: res.hostError, cronosResumen: null };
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
      stdout: `[Cronos WASM] ${universos} universos explorados · 0 soluciones válidas (${colapsos} colapsos).\n`,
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

  const notaLimite = truncadoUniversos ? ` (límite sandbox: ${CRONOS_MAX_UNIVERSOS})` : "";
  const notaPuntaje = ganadora.puntaje !== null ? ` · Mejor puntaje: ${ganadora.puntaje}` : "";
  const cabecera = `[Cronos WASM] ${universos} universos explorados${notaLimite} · ${soluciones.length} solución${soluciones.length === 1 ? "" : "es"} válida${soluciones.length === 1 ? "" : "s"}${notaPuntaje}\n`;

  return {
    stdout: cabecera + (ganadora.stdout || "(Sin salida por consola en la línea temporal ganadora)\n"),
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

function formatearErrorCompilacion(meta) {
  if (!meta) return "Error desconocido al compilar en WASM.";
  if (typeof meta.error === "string" && meta.error) return meta.error;
  if (Array.isArray(meta.errores) && meta.errores.length > 0) {
    return meta.errores
      .map((e) => (typeof e === "string" ? e : e.mensaje || e.message || JSON.stringify(e)))
      .join("\n");
  }
  return JSON.stringify(meta, null, 2);
}

async function compilarCodigo(codigo, { rutaWasm = null } = {}) {
  const ex = await cargarMotorWasm(rutaWasm);
  const t0 = performance.now();
  const { rc, meta, wasmBytes } = compilarConExports(ex, codigo);
  const tCompilaMs = +(performance.now() - t0).toFixed(2);
  return {
    ok: rc === 0 && Boolean(wasmBytes),
    rc,
    meta,
    wasmBytes,
    tCompilaMs,
    errorTexto: rc === 0 ? null : formatearErrorCompilacion(meta)
  };
}

async function compilarArchivo(rutaArchivo, { rutaWasm = null, rutaSalida = null } = {}) {
  const codigo = fs.readFileSync(rutaArchivo, "utf8");
  const comp = await compilarCodigo(codigo, { rutaWasm });
  if (!comp.ok) {
    return { ...comp, rutaSalida: null, tamano: 0 };
  }
  const destino = rutaSalida || rutaArchivo.replace(/\.lux$/i, "") + ".wasm";
  fs.writeFileSync(destino, comp.wasmBytes);
  return {
    ...comp,
    rutaSalida: destino,
    tamano: comp.wasmBytes.length
  };
}

function formatearPermisosLux(raw) {
  if (raw == null) return "(ninguno)";
  if (Array.isArray(raw)) {
    const items = raw.map((x) => (typeof x === "string" ? x.trim() : JSON.stringify(x))).filter(Boolean);
    return items.length ? items.join(", ") : "(ninguno)";
  }
  if (typeof raw === "string") {
    const items = raw.split(/[\r\n,]+/).map((s) => s.trim()).filter(Boolean);
    return items.length ? items.join(", ") : "(ninguno)";
  }
  if (typeof raw === "object") {
    return JSON.stringify(raw);
  }
  return String(raw);
}

function formatearFirmaLux(raw) {
  if (raw == null || raw === "") return "(sin firma)";
  return typeof raw === "string" ? (raw.trim() || "(sin firma)") : JSON.stringify(raw);
}

async function auditarCodigo(codigo, { rutaWasm = null, nombreArchivo = "programa.lux" } = {}) {
  const comp = await compilarCodigo(codigo, { rutaWasm });
  if (!comp.ok) {
    return {
      ...comp,
      informe: `Auditoría WASM (${nombreArchivo}) — Error de compilación:\n${comp.errorTexto}`
    };
  }
  const permsTxt = formatearPermisosLux(comp.meta.permisos_lux ?? comp.meta.permisos ?? comp.meta.capacidades);
  const firmaTxt = formatearFirmaLux(comp.meta.firma_lux);
  const version = comp.meta.version || "?";
  const imports = Array.isArray(comp.meta.imports) ? comp.meta.imports : [];
  const exportsList = Array.isArray(comp.meta.exports) ? comp.meta.exports : [];
  const lineas = [
    `=== Auditoría WASM (motor integrado) ===`,
    `Archivo : ${nombreArchivo}`,
    `Versión : Lux ${version}`,
    `Tamaño  : ${comp.wasmBytes.length} bytes (compilado en ${comp.tCompilaMs} ms)`,
    `Permisos (lux.permisos): ${permsTxt}`,
    `Firma (lux.firma): ${firmaTxt}`,
    `Exports (${exportsList.length}): ${exportsList.length ? exportsList.join(", ") : "(ninguno)"}`,
    `Imports reales (${imports.length}):`
  ];
  if (imports.length === 0) {
    lineas.push("  (ninguno — módulo 100 % puro)");
  } else {
    for (const imp of imports) {
      lineas.push(`  - ${imp}`);
    }
  }
  return {
    ...comp,
    informe: lineas.join("\n")
  };
}

async function ejecutarCodigo(codigo, {
  rutaWasm = null,
  permisos = PERMISOS_DEFAULT,
  estadoHost = null
} = {}) {
  const comp = await compilarCodigo(codigo, { rutaWasm });
  if (!comp.ok) {
    return {
      ...comp,
      ejecutado: false,
      bloqueadoPorHost: false,
      importsBloqueados: [],
      stdout: "",
      truncado: false,
      runtimeError: comp.errorTexto,
      tEjecutaMs: 0,
      cronosResumen: null
    };
  }

  const perms = { ...PERMISOS_DEFAULT, ...(permisos || {}) };
  const importsPermitidos = new Set();
  for (const [cap, lista] of Object.entries(IMPORTS_POR_CAPACIDAD)) {
    if (perms[cap]) {
      for (const imp of lista) importsPermitidos.add(imp);
    }
  }

  const importsModulo = comp.meta.imports || [];
  const bloqueados = importsModulo.filter((imp) => !importsPermitidos.has(imp));
  if (bloqueados.length > 0) {
    return {
      ...comp,
      ejecutado: false,
      bloqueadoPorHost: true,
      importsBloqueados: bloqueados,
      stdout: "",
      truncado: false,
      runtimeError: `Imports no disponibles en el motor WASM integrado (${bloqueados.join(", ")}). Instala o descarga el binario nativo 'lux' para usar estas capacidades.`,
      tEjecutaMs: 0,
      cronosResumen: null
    };
  }

  const fsVirtual = { ...((estadoHost && estadoHost.archivos) || {}) };
  const envVirtual = { ...((estadoHost && estadoHost.entorno) || {}) };
  const kvVirtual = { ...((estadoHost && estadoHost.kv) || {}) };
  const importsSet = new Set(importsModulo);
  const usaCronos = importsModulo.some((imp) => imp.startsWith("lux.cronos_"));

  const t1 = performance.now();
  let stdout = "";
  let truncado = false;
  let runtimeError = null;
  let cronosResumen = null;

  if (usaCronos) {
    const resCronos = await ejecutarCronos(comp.wasmBytes, {
      permisos: perms,
      importsSet,
      fsVirtual,
      envVirtual,
      kvVirtual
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
      cronos: null
    });
    try {
      const prog = await WebAssembly.instantiate(comp.wasmBytes, ent.importObject);
      ent.vincularExports(prog.instance.exports);
      if (typeof prog.instance.exports._start === "function") {
        prog.instance.exports._start();
      }
      const res = ent.obtenerResultado();
      stdout = res.stdout;
      truncado = res.truncado;
      runtimeError = res.hostError;
    } catch (err) {
      const res = ent.obtenerResultado();
      stdout = res.stdout;
      truncado = res.truncado;
      runtimeError = err instanceof Error ? err.message : String(err);
    }
  }

  const tEjecutaMs = +(performance.now() - t1).toFixed(2);
  return {
    ...comp,
    ejecutado: true,
    bloqueadoPorHost: false,
    importsBloqueados: [],
    stdout,
    truncado,
    runtimeError,
    tEjecutaMs,
    cronosResumen,
    estadoHost: { archivos: fsVirtual, entorno: envVirtual, kv: kvVirtual }
  };
}

module.exports = {
  rutaWasmIntegrado,
  wasmDisponible,
  cargarMotorWasm,
  compilarCodigo,
  compilarArchivo,
  formatearPermisosLux,
  formatearFirmaLux,
  auditarCodigo,
  ejecutarCodigo
};
