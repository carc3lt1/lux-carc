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

let compiladorPromesa = null;

async function cargarCompilador() {
  if (!compiladorPromesa) {
    compiladorPromesa = (async () => {
      const resp = await fetch("./lux_playground.wasm?v=5.3.5");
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

  const { id, codigo, permisos, estadoHost } = ev.data;
  try {
    const ex = await cargarCompilador();

    const t0 = performance.now();
    const { rc, meta, wasmOut } = compilarEnWasm(ex, codigo);
    const tCompilaMs = +(performance.now() - t0).toFixed(2);

    if (rc !== 0 || !wasmOut) {
      self.postMessage({ id, ok: false, meta, tCompilaMs });
      return;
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
          wasmBytes: wasmOut,
          tCompilaMs,
          tEjecutaMs: 0,
          stdout: "",
          truncado: false,
          runtimeError: null,
          estadoHost: null
        },
        [wasmOut.buffer]
      );
      return;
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
      const resCronos = await ejecutarCronos(wasmOut, {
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
        const res = ent.obtenerResultado();
        stdout = res.stdout;
        truncado = res.truncado;
        runtimeError = err instanceof Error ? err.message : String(err);
      }
    }

    const tEjecutaMs = +(performance.now() - t1).toFixed(2);

    self.postMessage(
      {
        id,
        ok: true,
        ejecutado: true,
        bloqueadoPorHost: false,
        importsBloqueados: [],
        meta,
        wasmBytes: wasmOut,
        tCompilaMs,
        tEjecutaMs,
        stdout,
        truncado,
        runtimeError,
        cronosResumen,
        estadoHost: { archivos: fsVirtual, entorno: envVirtual, kv: kvVirtual }
      },
      [wasmOut.buffer]
    );
  } catch (err) {
    self.postMessage({
      id,
      ok: false,
      fatal: err instanceof Error ? err.message : String(err)
    });
  }
};
