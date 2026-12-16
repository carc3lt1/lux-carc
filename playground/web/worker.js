const MAX_STDOUT_BYTES = 64 * 1024;
const decoder = new TextDecoder();
const encoder = new TextEncoder();

let compiladorPromesa = null;

async function cargarCompilador() {
  if (!compiladorPromesa) {
    compiladorPromesa = (async () => {
      const resp = await fetch("./lux_playground.wasm");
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

self.onmessage = async (ev) => {
  const { id, codigo, permitirConsola } = ev.data;
  try {
    const ex = await cargarCompilador();

    const t0 = performance.now();
    const { rc, meta, wasmOut } = compilarEnWasm(ex, codigo);
    const tCompilaMs = +(performance.now() - t0).toFixed(2);

    if (rc !== 0 || !wasmOut) {
      self.postMessage({ id, ok: false, meta, tCompilaMs });
      return;
    }

    const importsPermitidos = new Set();
    if (permitirConsola) {
      importsPermitidos.add("wasi_snapshot_preview1.fd_write");
    }

    const bloqueados = (meta.imports || []).filter((imp) => !importsPermitidos.has(imp));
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
          runtimeError: null
        },
        [wasmOut.buffer]
      );
      return;
    }

    let stdout = "";
    let totalBytes = 0;
    let truncado = false;
    let memRef = null;

    const importObject = {};
    if ((meta.imports || []).includes("wasi_snapshot_preview1.fd_write")) {
      importObject.wasi_snapshot_preview1 = {
        fd_write(_fd, iovsPtr, iovsLen, nwrittenPtr) {
          const view = new DataView(memRef.buffer);
          const memU8 = new Uint8Array(memRef.buffer);
          let written = 0;
          for (let i = 0; i < iovsLen; i++) {
            const ptr = view.getUint32(iovsPtr + i * 8, true);
            const len = view.getUint32(iovsPtr + i * 8 + 4, true);
            if (totalBytes < MAX_STDOUT_BYTES) {
              const restante = MAX_STDOUT_BYTES - totalBytes;
              const tomar = Math.min(len, restante);
              stdout += decoder.decode(memU8.subarray(ptr, ptr + tomar), { stream: true });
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

    const t1 = performance.now();
    let runtimeError = null;
    try {
      const prog = await WebAssembly.instantiate(wasmOut, importObject);
      memRef = prog.instance.exports.memory;
      if (typeof prog.instance.exports._start === "function") {
        prog.instance.exports._start();
      }
      stdout += decoder.decode();
    } catch (err) {
      runtimeError = err instanceof Error ? err.message : String(err);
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
        runtimeError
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
