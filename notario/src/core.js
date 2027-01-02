const MAX_SOURCE_BYTES = 128 * 1024;
const MAGIC_SELLO = new Uint8Array([0x4c, 0x55, 0x58, 0x53, 0x01]); // "LUXS\x01"
const ALG_ED25519_SHA256 = 0x01;
const DOMINIO_NOTARIO = new TextEncoder().encode("LUX-NOTARIO-V1\0");
const SECCION_NOTARIO = "lux.notario";
const PKCS8_V1_ED25519_PREFIX = new Uint8Array([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06,
  0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
]);

const encoder = new TextEncoder();
const decoder = new TextDecoder();

let cacheLlave = null;

function bytesAHex(u8) {
  let s = "";
  for (let i = 0; i < u8.length; i++) s += u8[i].toString(16).padStart(2, "0");
  return s;
}

function base64ABytes(b64) {
  const limpio = b64.trim().replace(/\s+/g, "");
  const bin = atob(limpio);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function base64UrlABytes(b64url) {
  let s = b64url.replace(/-/g, "+").replace(/_/g, "/");
  while (s.length % 4 !== 0) s += "=";
  return base64ABytes(s);
}

function concatenarU8(partes) {
  let total = 0;
  for (const p of partes) total += p.length;
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of partes) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

function codificarU32Leb(valor) {
  const out = [];
  let v = valor >>> 0;
  do {
    let b = v & 0x7f;
    v >>>= 7;
    if (v !== 0) b |= 0x80;
    out.push(b);
  } while (v !== 0);
  return new Uint8Array(out);
}

function extraerSemillaEd25519(pkcs8Bytes) {
  if (pkcs8Bytes.length === 32) return pkcs8Bytes;
  for (let i = 0; i + 36 <= pkcs8Bytes.length; i++) {
    if (
      pkcs8Bytes[i] === 0x04 &&
      pkcs8Bytes[i + 1] === 0x22 &&
      pkcs8Bytes[i + 2] === 0x04 &&
      pkcs8Bytes[i + 3] === 0x20
    ) {
      return pkcs8Bytes.subarray(i + 4, i + 36);
    }
  }
  throw new Error("Formato PKCS#8 Ed25519 no reconocido en NOTARIO_PKCS8_B64");
}

async function cargarIdentidadNotario(env) {
  const b64 = (env.NOTARIO_PKCS8_B64 || "").trim();
  if (!b64) {
    throw new Error("Secreto NOTARIO_PKCS8_B64 no configurado en el Worker");
  }
  const pubEsperada = (env.NOTARIO_PUB_HEX || "").trim().replace(/^@/, "").toLowerCase();
  if (cacheLlave && cacheLlave.b64 === b64 && cacheLlave.pubEsperada === pubEsperada) {
    return cacheLlave;
  }

  const raw = base64ABytes(b64);
  const seed32 = extraerSemillaEd25519(raw);
  const pkcs8v1 = concatenarU8([PKCS8_V1_ED25519_PREFIX, seed32]);

  const privateKey = await crypto.subtle.importKey(
    "pkcs8",
    pkcs8v1,
    { name: "Ed25519" },
    true,
    ["sign"]
  );
  const jwk = await crypto.subtle.exportKey("jwk", privateKey);
  if (!jwk || !jwk.x) {
    throw new Error("No se pudo derivar la clave pública Ed25519 desde PKCS#8");
  }
  const pubBytes = base64UrlABytes(jwk.x);
  const pubHex = bytesAHex(pubBytes);
  if (pubEsperada && pubHex !== pubEsperada) {
    throw new Error(
      `La clave privada cargada (@${pubHex}) no coincide con NOTARIO_PUB_HEX (@${pubEsperada})`
    );
  }

  cacheLlave = { b64, pubEsperada, privateKey, pubBytes, pubHex };
  return cacheLlave;
}

function agregarSeccionCustomWasm(wasmBytes, nombre, datos) {
  const nombreBytes = encoder.encode(nombre);
  const payload = concatenarU8([codificarU32Leb(nombreBytes.length), nombreBytes, datos]);
  const seccion = concatenarU8([
    new Uint8Array([0x00]),
    codificarU32Leb(payload.length),
    payload,
  ]);
  return concatenarU8([wasmBytes, seccion]);
}

async function notariarWasmBase(wasmBase, identidad, etiqueta) {
  const etiquetaBytes = encoder.encode(etiqueta);
  if (etiquetaBytes.length === 0 || etiquetaBytes.length > 128) {
    throw new Error("NOTARIO_ETIQUETA inválida (1..128 bytes UTF-8)");
  }

  const sha256 = new Uint8Array(await crypto.subtle.digest("SHA-256", wasmBase));
  const timestampUnix = Math.floor(Date.now() / 1000);
  const tsBytes = new Uint8Array(8);
  new DataView(tsBytes.buffer).setBigUint64(0, BigInt(timestampUnix), true);
  const etLenBytes = new Uint8Array(2);
  new DataView(etLenBytes.buffer).setUint16(0, etiquetaBytes.length, true);

  const msg = concatenarU8([
    DOMINIO_NOTARIO,
    new Uint8Array([ALG_ED25519_SHA256]),
    tsBytes,
    identidad.pubBytes,
    etLenBytes,
    etiquetaBytes,
    sha256,
  ]);

  const firma = new Uint8Array(
    await crypto.subtle.sign({ name: "Ed25519" }, identidad.privateKey, msg)
  );
  const payloadSello = concatenarU8([
    MAGIC_SELLO,
    new Uint8Array([ALG_ED25519_SHA256]),
    tsBytes,
    identidad.pubBytes,
    etLenBytes,
    etiquetaBytes,
    firma,
  ]);

  const wasmCertificado = agregarSeccionCustomWasm(wasmBase, SECCION_NOTARIO, payloadSello);
  return { wasmCertificado, sha256Hex: bytesAHex(sha256), timestampUnix };
}

async function compilarFuenteConWasm(wasmModule, codigoFuente) {
  const res = await WebAssembly.instantiate(wasmModule, {});
  const inst = res && res.instance ? res.instance : res;
  const ex = inst.exports;

  const src = encoder.encode(codigoFuente);
  const ptr = ex.lux_alloc(src.length);
  if (src.length > 0) {
    new Uint8Array(ex.memory.buffer, ptr, src.length).set(src);
  }
  const rc = ex.lux_compilar(ptr, src.length);
  ex.lux_free(ptr, src.length);

  const metaBytes = new Uint8Array(ex.memory.buffer, ex.lux_meta_ptr(), ex.lux_meta_len());
  const meta = JSON.parse(decoder.decode(metaBytes));
  if (rc !== 0 || !meta.ok) {
    return { ok: false, meta, wasm: null };
  }
  const wasm = new Uint8Array(ex.memory.buffer, ex.lux_wasm_ptr(), ex.lux_wasm_len()).slice();
  return { ok: true, meta, wasm };
}

function construirCorsHeaders(request, env) {
  const origin = request.headers.get("Origin") || "";
  const permitidos = (env.ALLOWED_ORIGINS || "https://lux.carc3lt.com")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  const headers = {
    "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
    "Access-Control-Allow-Headers": "Content-Type",
    "Access-Control-Expose-Headers":
      "X-Lux-Notario-ID, X-Lux-Notario-Compilador, X-Lux-Notario-SHA256, X-Lux-Notario-Timestamp",
    Vary: "Origin",
  };
  if (permitidos.includes("*")) {
    headers["Access-Control-Allow-Origin"] = "*";
  } else if (origin && permitidos.includes(origin)) {
    headers["Access-Control-Allow-Origin"] = origin;
  } else if (permitidos.length > 0) {
    headers["Access-Control-Allow-Origin"] = permitidos[0];
  }
  return headers;
}

export function crearManejadorNotario(wasmModule) {
  return {
    async fetch(request, env) {
      const cors = construirCorsHeaders(request, env);
      const url = new URL(request.url);

      if (request.method === "OPTIONS") {
        return new Response(null, { status: 204, headers: cors });
      }

      const etiqueta = (env.NOTARIO_ETIQUETA || "Lux-Oficial/5.7.0").trim();
      const pubHexCfg = (env.NOTARIO_PUB_HEX || "").trim().replace(/^@/, "").toLowerCase();

      if (
        request.method === "GET" &&
        (url.pathname === "/" || url.pathname === "/salud" || url.pathname === "/clave")
      ) {
        return new Response(
          JSON.stringify(
            {
              ok: true,
              servicio: "Lux Notario Oficial",
              compilador: etiqueta,
              seccion: SECCION_NOTARIO,
              dominio: "LUX-NOTARIO-V1",
              id_notario: pubHexCfg ? `@${pubHexCfg}` : null,
              endpoint_compilar: "POST /compilar",
            },
            null,
            2
          ),
          {
            status: 200,
            headers: {
              ...cors,
              "Content-Type": "application/json; charset=utf-8",
              "Cache-Control": "public, max-age=300",
            },
          }
        );
      }

      if (request.method === "POST" && url.pathname === "/compilar") {
        try {
          const ct = (request.headers.get("Content-Type") || "").toLowerCase();
          let codigo = "";
          if (ct.includes("application/json")) {
            const body = await request.json();
            if (!body || typeof body.codigo !== "string") {
              return new Response(JSON.stringify({ ok: false, error: "Falta campo 'codigo'" }), {
                status: 400,
                headers: { ...cors, "Content-Type": "application/json; charset=utf-8" },
              });
            }
            codigo = body.codigo;
          } else {
            codigo = await request.text();
          }

          if (!codigo.trim()) {
            return new Response(JSON.stringify({ ok: false, error: "Código fuente vacío" }), {
              status: 400,
              headers: { ...cors, "Content-Type": "application/json; charset=utf-8" },
            });
          }
          if (encoder.encode(codigo).length > MAX_SOURCE_BYTES) {
            return new Response(
              JSON.stringify({
                ok: false,
                error: `El código excede el límite de ${MAX_SOURCE_BYTES} bytes`,
              }),
              {
                status: 413,
                headers: { ...cors, "Content-Type": "application/json; charset=utf-8" },
              }
            );
          }

          const compilado = await compilarFuenteConWasm(wasmModule, codigo);
          if (!compilado.ok) {
            return new Response(
              JSON.stringify({
                ok: false,
                error: compilado.meta.error || "Error compilando código Lux",
              }),
              {
                status: 422,
                headers: { ...cors, "Content-Type": "application/json; charset=utf-8" },
              }
            );
          }

          const identidad = await cargarIdentidadNotario(env);
          const { wasmCertificado, sha256Hex, timestampUnix } = await notariarWasmBase(
            compilado.wasm,
            identidad,
            etiqueta
          );

          return new Response(wasmCertificado, {
            status: 200,
            headers: {
              ...cors,
              "Content-Type": "application/wasm",
              "Content-Disposition": 'attachment; filename="programa_certificado.wasm"',
              "Cache-Control": "no-store",
              "X-Lux-Notario-ID": `@${identidad.pubHex}`,
              "X-Lux-Notario-Compilador": etiqueta,
              "X-Lux-Notario-SHA256": sha256Hex,
              "X-Lux-Notario-Timestamp": String(timestampUnix),
            },
          });
        } catch (err) {
          return new Response(
            JSON.stringify({
              ok: false,
              error: err && err.message ? err.message : "Error interno en el notario",
            }),
            {
              status: 500,
              headers: { ...cors, "Content-Type": "application/json; charset=utf-8" },
            }
          );
        }
      }

      return new Response(JSON.stringify({ ok: false, error: "Ruta no encontrada" }), {
        status: 404,
        headers: { ...cors, "Content-Type": "application/json; charset=utf-8" },
      });
    },
  };
}
