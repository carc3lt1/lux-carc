use crate::ast::{Capacidades, Parametro, Programa, Sentencia, Tipo};
use std::collections::HashSet;
use std::fmt::Write as _;

const PALABRAS_RESERVADAS_JS: &[&str] = &[
    "arguments",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

fn es_identificador_js_seguro(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(primero) = chars.next() else {
        return false;
    };
    if !(primero.is_ascii_alphabetic() || primero == '_' || primero == '$') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') {
        return false;
    }
    !PALABRAS_RESERVADAS_JS.contains(&s)
}

fn sanitizar_comentario(s: &str) -> String {
    s.replace("*/", "* /").replace(['\r', '\n'], " ")
}

fn escapar_cadena_js(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn jsdoc_tipo_param(t: &Tipo) -> &'static str {
    match t {
        Tipo::Entero => "number | bigint",
        Tipo::Decimal => "number",
        Tipo::Booleano => "boolean",
        Tipo::Texto => "string",
        Tipo::Bytes => "Uint8Array | ArrayBuffer",
        Tipo::Vacio => "void",
        Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => "number",
    }
}

fn jsdoc_tipo_retorno(t: &Tipo) -> &'static str {
    match t {
        Tipo::Entero => "bigint",
        Tipo::Decimal => "number",
        Tipo::Booleano => "boolean",
        Tipo::Texto => "string",
        Tipo::Bytes => "Uint8Array",
        Tipo::Vacio => "void",
        Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => "number",
    }
}

fn sanitizar_param_js(nombre: &str, idx: usize, usados: &mut HashSet<String>) -> String {
    let base = if es_identificador_js_seguro(nombre) {
        nombre.to_string()
    } else {
        format!("p_{}", idx)
    };
    let mut candidato = base.clone();
    let mut sufijo = 1usize;
    while !usados.insert(candidato.clone()) {
        candidato = format!("{}_{}", base, sufijo);
        sufijo += 1;
    }
    candidato
}

fn escribir_wrapper_funcion(
    out: &mut String,
    nombre: &str,
    parametros: &[Parametro],
    tipo_retorno: Option<&Tipo>,
) {
    let ret = tipo_retorno.cloned().unwrap_or(Tipo::Vacio);
    let mut usados = HashSet::new();
    let mut params_js = Vec::with_capacity(parametros.len());
    for (i, p) in parametros.iter().enumerate() {
        params_js.push((
            sanitizar_param_js(&p.nombre, i, &mut usados),
            &p.tipo,
            &p.nombre,
        ));
    }

    let firma_lux_params = parametros
        .iter()
        .map(|p| format!("{}: {}", sanitizar_comentario(&p.nombre), p.tipo))
        .collect::<Vec<_>>()
        .join(", ");

    writeln!(out, "    /**").unwrap();
    writeln!(
        out,
        "     * Wrapper Lux para `{}({}) -> {}`.",
        sanitizar_comentario(nombre),
        firma_lux_params,
        ret
    )
    .unwrap();
    for (js_nom, tipo, orig_nom) in &params_js {
        writeln!(
            out,
            "     * @param {{{}}} {} Parámetro Lux `{}` (`{}`).",
            jsdoc_tipo_param(tipo),
            js_nom,
            sanitizar_comentario(orig_nom),
            tipo
        )
        .unwrap();
    }
    writeln!(out, "     * @returns {{{}}}", jsdoc_tipo_retorno(&ret)).unwrap();
    writeln!(out, "     */").unwrap();

    let lista_args_firma = params_js
        .iter()
        .map(|(js_nom, _, _)| js_nom.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if es_identificador_js_seguro(nombre) {
        writeln!(out, "    {}({}) {{", nombre, lista_args_firma).unwrap();
    } else {
        writeln!(
            out,
            "    [\"{}\"]({}) {{",
            escapar_cadena_js(nombre),
            lista_args_firma
        )
        .unwrap();
    }

    let nombre_esc = escapar_cadena_js(nombre);
    writeln!(
        out,
        "      const instancia = _asegurarInstanciaFunciones();"
    )
    .unwrap();
    writeln!(
        out,
        "      const fn = instancia.exports[\"{}\"];",
        nombre_esc
    )
    .unwrap();
    writeln!(out, "      if (typeof fn !== \"function\") {{").unwrap();
    writeln!(
        out,
        "        throw new Error(\"El módulo WASM no exporta la función '{}'\");",
        nombre_esc
    )
    .unwrap();
    writeln!(out, "      }}").unwrap();

    let mut args_wasm = Vec::with_capacity(params_js.len());
    for (i, (js_nom, tipo, orig_nom)) in params_js.iter().enumerate() {
        let var_wasm = format!("arg_{}", i);
        let orig_esc = escapar_cadena_js(orig_nom);
        match tipo {
            Tipo::Entero => {
                writeln!(
                    out,
                    "      const {} = _aEnteroI64({}, \"{}\");",
                    var_wasm, js_nom, orig_esc
                )
                .unwrap();
            }
            Tipo::Decimal => {
                writeln!(
                    out,
                    "      const {} = _aDecimalF64({}, \"{}\");",
                    var_wasm, js_nom, orig_esc
                )
                .unwrap();
            }
            Tipo::Booleano => {
                writeln!(out, "      const {} = {} ? 1 : 0;", var_wasm, js_nom).unwrap();
            }
            Tipo::Texto => {
                writeln!(
                    out,
                    "      const {} = _escribirTexto(instancia, {});",
                    var_wasm, js_nom
                )
                .unwrap();
            }
            Tipo::Bytes => {
                writeln!(
                    out,
                    "      const {} = _escribirBytes(instancia, {});",
                    var_wasm, js_nom
                )
                .unwrap();
            }
            Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) | Tipo::Vacio => {
                writeln!(out, "      const {} = Number({}) | 0;", var_wasm, js_nom).unwrap();
            }
        }
        args_wasm.push(var_wasm);
    }

    writeln!(out, "      _limpiarErrorLux(instancia);").unwrap();
    let call_args = args_wasm.join(", ");
    if ret == Tipo::Vacio {
        writeln!(out, "      fn({});", call_args).unwrap();
        writeln!(out, "      _verificarErrorLux(instancia);").unwrap();
    } else {
        writeln!(out, "      const _res = fn({});", call_args).unwrap();
        writeln!(out, "      _verificarErrorLux(instancia);").unwrap();
        match ret {
            Tipo::Entero => {
                writeln!(
                    out,
                    "      return typeof _res === \"bigint\" ? _res : BigInt(_res);"
                )
                .unwrap();
            }
            Tipo::Decimal => {
                writeln!(out, "      return Number(_res);").unwrap();
            }
            Tipo::Booleano => {
                writeln!(out, "      return _res !== 0;").unwrap();
            }
            Tipo::Texto => {
                writeln!(
                    out,
                    "      return _leerTexto(instancia.exports.memory, _res);"
                )
                .unwrap();
            }
            Tipo::Bytes => {
                writeln!(
                    out,
                    "      return _leerBytes(instancia.exports.memory, _res);"
                )
                .unwrap();
            }
            Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {
                writeln!(out, "      return _res | 0;").unwrap();
            }
            Tipo::Vacio => {}
        }
    }
    writeln!(out, "    }},").unwrap();
}

/// Genera el puente ESM cero-dependencias (`.mjs`) para ejecutar un módulo WASM Lux en
/// Cloudflare Workers, Deno y Node.js.
pub fn generar_puente_esm(programa: &Programa, caps: &Capacidades, nombre_wasm: &str) -> String {
    let mut out = String::with_capacity(6144);
    let permisos = caps.serializar_permisos();

    writeln!(
        out,
        "// Puente ESM cero-dependencias generado por Lux (--target edge)"
    )
    .unwrap();
    writeln!(
        out,
        "// WASM asociado: {}",
        sanitizar_comentario(nombre_wasm)
    )
    .unwrap();
    writeln!(out, "// Capacidades: {}", sanitizar_comentario(&permisos)).unwrap();
    writeln!(out).unwrap();
    out.push_str(
        r#"const _encoder = new TextEncoder();
const _decoder = new TextDecoder("utf-8");

const _WASI_EBADF = 8;
const _WASI_EFAULT = 21;
const _ADDR_ERR_FLAG = 80;
const _ADDR_ERR_MSG = 84;

let _moduloPorDefecto = null;

function _esFuenteWasm(valor) {
  return (
    valor instanceof WebAssembly.Module ||
    valor instanceof ArrayBuffer ||
    ArrayBuffer.isView(valor)
  );
}

function _asegurarModulo(fuente) {
  if (fuente instanceof WebAssembly.Module) {
    return fuente;
  }
  if (fuente instanceof ArrayBuffer || ArrayBuffer.isView(fuente)) {
    return new WebAssembly.Module(fuente);
  }
  throw new TypeError(
    "Se esperaba WebAssembly.Module, Uint8Array o ArrayBuffer para cargar el módulo Lux"
  );
}

function _unirChunks(chunks) {
  if (chunks.length === 0) return "";
  let total = 0;
  for (const c of chunks) total += c.byteLength;
  const unido = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    unido.set(c, offset);
    offset += c.byteLength;
  }
  return _decoder.decode(unido);
}

function _crearWasi(stdin = "") {
  const stdinBytes =
    typeof stdin === "string"
      ? _encoder.encode(stdin)
      : stdin instanceof Uint8Array
        ? stdin
        : ArrayBuffer.isView(stdin)
          ? new Uint8Array(stdin.buffer, stdin.byteOffset, stdin.byteLength)
          : stdin instanceof ArrayBuffer
            ? new Uint8Array(stdin)
            : _encoder.encode(String(stdin ?? ""));
  let stdinPos = 0;
  const stdoutChunks = [];
  const stderrChunks = [];
  let memoriaRef = null;

  function enlazarMemoria(mem) {
    memoriaRef = mem;
  }

  const imports = {
    wasi_snapshot_preview1: {
      fd_write(fd, iovsPtr, iovsLen, nwrittenPtr) {
        if (fd !== 1 && fd !== 2) return _WASI_EBADF;
        if (!memoriaRef) return _WASI_EFAULT;
        const buf = memoriaRef.buffer;
        const byteLen = buf.byteLength;
        const ptrIovs = iovsPtr >>> 0;
        const lenIovs = iovsLen >>> 0;
        const ptrNwritten = nwrittenPtr >>> 0;
        if (lenIovs > 0x0fffffff || ptrIovs + lenIovs * 8 > byteLen || ptrNwritten + 4 > byteLen) {
          return _WASI_EFAULT;
        }
        const view = new DataView(buf);
        const locales = [];
        let total = 0;
        for (let i = 0; i < lenIovs; i++) {
          const base = ptrIovs + i * 8;
          const ptr = view.getUint32(base, true);
          const len = view.getUint32(base + 4, true);
          if (ptr + len > byteLen) {
            return _WASI_EFAULT;
          }
          if (len > 0) {
            locales.push(new Uint8Array(buf.slice(ptr, ptr + len)));
            total += len;
          }
        }
        const destino = fd === 1 ? stdoutChunks : stderrChunks;
        for (const chunk of locales) destino.push(chunk);
        view.setUint32(ptrNwritten, total >>> 0, true);
        return 0;
      },
      fd_read(fd, iovsPtr, iovsLen, nreadPtr) {
        if (fd !== 0) return _WASI_EBADF;
        if (!memoriaRef) return _WASI_EFAULT;
        const buf = memoriaRef.buffer;
        const byteLen = buf.byteLength;
        const ptrIovs = iovsPtr >>> 0;
        const lenIovs = iovsLen >>> 0;
        const ptrNread = nreadPtr >>> 0;
        if (lenIovs > 0x0fffffff || ptrIovs + lenIovs * 8 > byteLen || ptrNread + 4 > byteLen) {
          return _WASI_EFAULT;
        }
        const view = new DataView(buf);
        for (let i = 0; i < lenIovs; i++) {
          const base = ptrIovs + i * 8;
          const ptr = view.getUint32(base, true);
          const len = view.getUint32(base + 4, true);
          if (ptr + len > byteLen) {
            return _WASI_EFAULT;
          }
        }
        let total = 0;
        for (let i = 0; i < lenIovs; i++) {
          const restante = stdinBytes.length - stdinPos;
          if (restante <= 0) break;
          const base = ptrIovs + i * 8;
          const ptr = view.getUint32(base, true);
          const len = view.getUint32(base + 4, true);
          if (len === 0) continue;
          const copiar = Math.min(len, restante);
          new Uint8Array(buf, ptr, copiar).set(stdinBytes.subarray(stdinPos, stdinPos + copiar));
          stdinPos += copiar;
          total += copiar;
        }
        view.setUint32(ptrNread, total >>> 0, true);
        return 0;
      },
    },
  };

  return {
    imports,
    enlazarMemoria,
    resultado() {
      return {
        stdout: _unirChunks(stdoutChunks),
        stderr: _unirChunks(stderrChunks),
      };
    },
  };
}

function _aEnteroI64(valor, campo) {
  if (typeof valor === "bigint") {
    return BigInt.asIntN(64, valor);
  }
  if (typeof valor === "number") {
    if (!Number.isFinite(valor) || !Number.isInteger(valor)) {
      throw new TypeError(`Parámetro '${campo}' debe ser entero o BigInt válido`);
    }
    return BigInt(valor);
  }
  if (typeof valor === "boolean") {
    return valor ? 1n : 0n;
  }
  throw new TypeError(`Parámetro '${campo}' debe ser de tipo entero (number | bigint)`);
}

function _aDecimalF64(valor, campo) {
  if (typeof valor === "number") {
    return valor;
  }
  if (typeof valor === "bigint") {
    return Number(valor);
  }
  throw new TypeError(`Parámetro '${campo}' debe ser de tipo decimal (number)`);
}

function _leerTexto(memory, ptr) {
  const uptr = ptr >>> 0;
  if (uptr === 0) return "";
  const buf = memory.buffer;
  if (uptr + 4 > buf.byteLength) {
    throw new RangeError("Puntero de texto Lux fuera de límites de memoria");
  }
  const len = new DataView(buf).getUint32(uptr, true);
  if (uptr + 4 + len > buf.byteLength) {
    throw new RangeError("Longitud de texto Lux fuera de límites de memoria");
  }
  return _decoder.decode(new Uint8Array(buf, uptr + 4, len));
}

function _leerBytes(memory, ptr) {
  const uptr = ptr >>> 0;
  if (uptr === 0) return new Uint8Array(0);
  const buf = memory.buffer;
  if (uptr + 4 > buf.byteLength) {
    throw new RangeError("Puntero de bytes Lux fuera de límites de memoria");
  }
  const len = new DataView(buf).getUint32(uptr, true);
  if (uptr + 4 + len > buf.byteLength) {
    throw new RangeError("Longitud de bytes Lux fuera de límites de memoria");
  }
  return new Uint8Array(buf.slice(uptr + 4, uptr + 4 + len));
}

function _escribirTexto(instance, valor) {
  const alloc = instance.exports.__lux_alloc;
  if (typeof alloc !== "function") {
    throw new Error("El módulo WASM no exporta '__lux_alloc'");
  }
  const str = typeof valor === "string" ? valor : String(valor ?? "");
  const bytes = _encoder.encode(str);
  const ptr = alloc(4 + bytes.length) >>> 0;
  const buf = instance.exports.memory.buffer;
  if (ptr === 0 || ptr + 4 + bytes.length > buf.byteLength) {
    throw new RangeError("Asignación __lux_alloc fuera de límites de memoria");
  }
  new DataView(buf).setUint32(ptr, bytes.length, true);
  new Uint8Array(buf, ptr + 4, bytes.length).set(bytes);
  return ptr | 0;
}

function _escribirBytes(instance, valor) {
  const alloc = instance.exports.__lux_alloc;
  if (typeof alloc !== "function") {
    throw new Error("El módulo WASM no exporta '__lux_alloc'");
  }
  let bytes;
  if (valor instanceof Uint8Array) {
    bytes = valor;
  } else if (valor instanceof ArrayBuffer) {
    bytes = new Uint8Array(valor);
  } else if (ArrayBuffer.isView(valor)) {
    bytes = new Uint8Array(valor.buffer, valor.byteOffset, valor.byteLength);
  } else {
    throw new TypeError("Se esperaba Uint8Array o ArrayBuffer para parámetro 'bytes'");
  }
  const ptr = alloc(4 + bytes.length) >>> 0;
  const buf = instance.exports.memory.buffer;
  if (ptr === 0 || ptr + 4 + bytes.length > buf.byteLength) {
    throw new RangeError("Asignación __lux_alloc fuera de límites de memoria");
  }
  new DataView(buf).setUint32(ptr, bytes.length, true);
  new Uint8Array(buf, ptr + 4, bytes.length).set(bytes);
  return ptr | 0;
}

function _limpiarErrorLux(instance) {
  const memory = instance.exports.memory;
  if (!memory || memory.buffer.byteLength < _ADDR_ERR_MSG + 4) return;
  const view = new DataView(memory.buffer);
  view.setInt32(_ADDR_ERR_FLAG, 0, true);
  view.setUint32(_ADDR_ERR_MSG, 0, true);
}

function _verificarErrorLux(instance) {
  const memory = instance.exports.memory;
  if (!memory || memory.buffer.byteLength < _ADDR_ERR_MSG + 4) return;
  const view = new DataView(memory.buffer);
  const flag = view.getInt32(_ADDR_ERR_FLAG, true);
  if (flag !== 0) {
    const msgPtr = view.getUint32(_ADDR_ERR_MSG, true);
    view.setInt32(_ADDR_ERR_FLAG, 0, true);
    view.setUint32(_ADDR_ERR_MSG, 0, true);
    const msg = _leerTexto(memory, msgPtr);
    throw new Error(msg || "Error en tiempo de ejecución Lux");
  }
}

function _instanciarWasm(modulo, stdin = "", extraImports = undefined) {
  const wasi = _crearWasi(stdin);
  const imports = extraImports ? { ...extraImports, ...wasi.imports } : wasi.imports;
  const instance = new WebAssembly.Instance(modulo, imports);
  wasi.enlazarMemoria(instance.exports.memory);
  return { instance, wasi };
}

function _ejecutarModulo(modulo, stdin = "", extraImports = undefined) {
  const { instance, wasi } = _instanciarWasm(modulo, stdin, extraImports);
  if (typeof instance.exports._start !== "function") {
    throw new Error("El módulo WASM no exporta '_start'");
  }
  instance.exports._start();
  _verificarErrorLux(instance);
  return wasi.resultado();
}

/**
 * Carga e instancia un módulo WASM Lux para Cloudflare Workers, Deno o Node.js.
 * Acepta tanto un `WebAssembly.Module` precompilado como `Uint8Array` o `ArrayBuffer`.
 * @param {WebAssembly.Module | Uint8Array | ArrayBuffer} fuenteWasm Módulo compilado o bytes WASM.
 * @param {{ imports?: WebAssembly.Imports, stdin?: string }} [opciones] Opciones opcionales de instanciación.
 */
export function instanciar(fuenteWasm, opciones = {}) {
  const modulo = _asegurarModulo(fuenteWasm);
  _moduloPorDefecto = modulo;
  let _instanciaFunciones = null;

  function _asegurarInstanciaFunciones() {
    if (_instanciaFunciones !== null) {
      return _instanciaFunciones;
    }
    const { instance } = _instanciarWasm(
      modulo,
      opciones?.stdin ?? "",
      opciones?.imports
    );
    if (typeof instance.exports._start === "function") {
      instance.exports._start();
      _verificarErrorLux(instance);
    }
    _instanciaFunciones = instance;
    return instance;
  }

  return {
    modulo,
    /**
     * Instancia el módulo WASM y ejecuta `_start` capturando `stdout`/`stderr` e inyectando `stdin` UTF-8.
     * @param {string} [stdin=""] Entrada estándar UTF-8.
     * @returns {{ stdout: string, stderr: string }}
     */
    ejecutar(stdin = "") {
      return _ejecutarModulo(modulo, stdin, opciones?.imports);
    },
"#,
    );

    for s in &programa.sentencias {
        if let Sentencia::Funcion {
            nombre,
            parametros,
            tipo_retorno,
            ..
        } = s
        {
            if nombre == "modulo" || nombre == "ejecutar" {
                writeln!(
                    out,
                    "    // Nota: la función '{}' no sobrescribe el helper '{}' del puente; accede vía instancia.",
                    sanitizar_comentario(nombre),
                    sanitizar_comentario(nombre)
                )
                .unwrap();
                continue;
            }
            escribir_wrapper_funcion(&mut out, nombre, parametros, tipo_retorno.as_ref());
        }
    }

    out.push_str(
        r#"  };
}

export default instanciar;

/**
 * Ejecuta `_start` capturando `stdout`/`stderr` e inyectando `stdin` UTF-8.
 * Puede llamarse como `ejecutar(moduloWasm, stdin)` o `ejecutar(stdin)` tras llamar a `instanciar(moduloWasm)`.
 * @param {WebAssembly.Module | Uint8Array | ArrayBuffer | string} [fuenteOStdin=""] Módulo/bytes WASM o `stdin`.
 * @param {string} [stdin=""] Entrada estándar UTF-8 cuando el primer argumento es el módulo WASM.
 * @returns {{ stdout: string, stderr: string }}
 */
export function ejecutar(fuenteOStdin = "", stdin = "") {
  if (_esFuenteWasm(fuenteOStdin)) {
    return _ejecutarModulo(_asegurarModulo(fuenteOStdin), stdin);
  }
  if (_moduloPorDefecto !== null) {
    const entrada = typeof fuenteOStdin === "string" ? fuenteOStdin : String(fuenteOStdin ?? "");
    return _ejecutarModulo(_moduloPorDefecto, entrada);
  }
  throw new Error(
    "No hay módulo WASM enlazado: llama primero a instanciar(wasm) o pasa ejecutar(wasm, stdin)"
  );
}
"#,
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cargador, codegen, verificador};
    use wasmi::{Engine, Module};

    #[test]
    fn test_v500_generar_puente_esm_y_wasm_alloc_condicional() {
        let codigo = r#"
pide consola
pide teclado

funcion saludar(nombre: texto, veces: entero, activo: booleano, tasa: decimal) -> texto {
    si activo {
        retorna nombre + ":" + a_texto(veces) + ":" + a_texto(tasa)
    }
    retorna "inactivo"
}

funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}

sea entrada = leer_todo()
si longitud(entrada) > 0 {
    muestra "eco:" + entrada
}
"#;
        let programa = cargador::cargar_desde_codigo(codigo, None).expect("debe parsear");
        let caps = verificador::verificar(&programa).expect("debe verificar");
        let wasm_edge =
            codegen::compilar_con_target(&programa, &caps, codegen::TargetCompilacion::Edge)
                .expect("debe compilar con target edge");

        let engine = Engine::default();
        let modulo = Module::new(&engine, &wasm_edge).expect("WASM válido en wasmi");
        let exports: HashSet<&str> = modulo.exports().map(|e| e.name()).collect();
        assert!(exports.contains("memory"));
        assert!(exports.contains("_start"));
        assert!(exports.contains("__lux_alloc"));
        assert!(exports.contains("saludar"));
        assert!(exports.contains("sumar"));

        let mjs = generar_puente_esm(&programa, &caps, "app.wasm");
        assert!(mjs.contains("export function instanciar(fuenteWasm"));
        assert!(mjs.contains("export function ejecutar(fuenteOStdin = \"\", stdin = \"\")"));
        assert!(mjs.contains("wasi_snapshot_preview1"));
        assert!(mjs.contains("fd_write"));
        assert!(mjs.contains("fd_read"));
        assert!(mjs.contains("saludar(nombre, veces, activo, tasa)"));
        assert!(mjs.contains("@param {string} nombre"));
        assert!(mjs.contains("@param {number | bigint} veces"));
        assert!(mjs.contains("@param {boolean} activo"));
        assert!(mjs.contains("@param {number} tasa"));
        assert!(mjs.contains("@returns {string}"));
        assert!(mjs.contains("sumar(a, b)"));
        assert!(mjs.contains("@returns {bigint}"));
        assert!(!mjs.contains("node:fs"));
    }

    #[test]
    fn test_v500_edge_sin_params_texto_no_fuerza_alloc_y_minimo_intacto() {
        let prog_num = cargador::cargar_desde_codigo(
            "funcion doble(x: entero) -> entero { retorna x * 2 }\n",
            None,
        )
        .unwrap();
        let caps_num = verificador::verificar(&prog_num).unwrap();
        let wasm_num =
            codegen::compilar_con_target(&prog_num, &caps_num, codegen::TargetCompilacion::Edge)
                .unwrap();
        let engine = Engine::default();
        let modulo = Module::new(&engine, &wasm_num).unwrap();
        let exports: HashSet<&str> = modulo.exports().map(|e| e.name()).collect();
        assert!(!exports.contains("__lux_alloc"));
        assert!(exports.contains("doble"));

        let prog_min = cargador::cargar_desde_codigo("sea x = 42\n", None).unwrap();
        let caps_min = verificador::verificar(&prog_min).unwrap();
        let wasm_min = codegen::compilar(&prog_min, &caps_min).unwrap();
        assert!(
            wasm_min.len() < 512,
            "target por defecto debe mantener binario mínimo compacto ({} bytes)",
            wasm_min.len()
        );
        assert_eq!(wasm_min.len(), 159);
    }

    #[test]
    fn test_v500_audit_edge_utf8_multibyte_errores_y_limites_wasi_node() {
        let Ok(node_check) = std::process::Command::new("node").arg("--version").output() else {
            return;
        };
        if !node_check.status.success() {
            return;
        }

        let codigo = r#"
pide consola
pide teclado

funcion validar(msg: texto) -> texto {
    si msg == "bomba" {
        lanzar "error_lux:" + msg
    }
    retorna "eco:" + msg + ":" + a_texto(longitud(msg))
}

sea e = leer_todo()
si longitud(e) > 0 {
    muestra e
}
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).unwrap();
        let caps = verificador::verificar(&prog).unwrap();
        let wasm =
            codegen::compilar_con_target(&prog, &caps, codegen::TargetCompilacion::Edge).unwrap();
        let mjs = generar_puente_esm(&prog, &caps, "edge_audit.wasm");
        assert!(mjs.contains("_limpiarErrorLux"));

        let tmp = std::env::temp_dir().join(format!(
            "lux_v500_audit_edge_node_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("edge_audit.wasm"), &wasm).unwrap();
        std::fs::write(tmp.join("edge_audit.mjs"), &mjs).unwrap();
        std::fs::write(
            tmp.join("run.mjs"),
            r#"
import { readFileSync } from "node:fs";
import { strict as assert } from "node:assert";
import { instanciar } from "./edge_audit.mjs";

const wasmBytes = readFileSync(new URL("./edge_audit.wasm", import.meta.url));
const app = instanciar(wasmBytes);

// 1. Texto multi-byte UTF-8 (emojis + acentos): validar que longitud en bytes no trunque ni corrompa
const saludo = app.validar("hola 🚀ñáéíóú 🌍");
assert.ok(saludo.startsWith("eco:hola 🚀ñáéíóú 🌍:"), saludo);

// 2. Error lanzado en Lux y recuperación limpia en llamada posterior sobre la MISMA instancia
assert.throws(() => app.validar("bomba"), /error_lux:bomba/);
const trasError = app.validar("recuperado ✅");
assert.ok(trasError.startsWith("eco:recuperado ✅:"), trasError);

// 3. Validar recuperación tras error en el mismo puente y shim WASI fail-closed ante punteros negativos/fuera de rango
const res = app.ejecutar("ping-ok");
assert.equal(res.stdout, "ping-ok\n");
console.log("EDGE_AUDIT_OK");
"#,
        )
        .unwrap();

        let out = std::process::Command::new("node")
            .current_dir(&tmp)
            .arg("run.mjs")
            .output()
            .expect("ejecutar node");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "falló verificación Node edge:\nstdout:\n{}\nstderr:\n{}",
            stdout,
            stderr
        );
        assert!(stdout.contains("EDGE_AUDIT_OK"), "{}", stdout);

        // Construir módulo WASM dedicado con wasm_encoder para probar fd_write/fd_read con punteros negativos y OOB
        use wasm_encoder::{
            CodeSection, ExportKind, ExportSection, Function, FunctionSection, ImportSection,
            Instruction as WInstr, MemorySection, MemoryType, Module as WModule, TypeSection,
            ValType as WVal,
        };
        let mut wmod = WModule::new();
        let mut types = TypeSection::new();
        types
            .ty()
            .function([WVal::I32, WVal::I32, WVal::I32, WVal::I32], [WVal::I32]); // 0: fd_write/fd_read
        types.ty().function([], []); // 1: _start
        types.ty().function([], [WVal::I32]); // 2: probar_wasi_limites
        wmod.section(&types);

        let mut imports = ImportSection::new();
        imports.import(
            "wasi_snapshot_preview1",
            "fd_write",
            wasm_encoder::EntityType::Function(0),
        );
        imports.import(
            "wasi_snapshot_preview1",
            "fd_read",
            wasm_encoder::EntityType::Function(0),
        );
        wmod.section(&imports);

        let mut funcs = FunctionSection::new();
        funcs.function(1);
        funcs.function(2);
        wmod.section(&funcs);

        let mut mems = MemorySection::new();
        mems.memory(MemoryType {
            minimum: 1,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        wmod.section(&mems);

        let mut exps = ExportSection::new();
        exps.export("memory", ExportKind::Memory, 0);
        exps.export("_start", ExportKind::Func, 2);
        exps.export("probar_wasi_limites", ExportKind::Func, 3);
        wmod.section(&exps);

        let mut codes = CodeSection::new();
        let mut f_start = Function::new([]);
        f_start.instruction(&WInstr::End);
        codes.function(&f_start);

        let mut f_probe = Function::new([]);
        // Suma 4 resultados de llamadas inválidas (cada una debe devolver _WASI_EFAULT = 21 => total 84):
        // 1) fd_write con iovs_ptr = -4
        f_probe.instruction(&WInstr::I32Const(1));
        f_probe.instruction(&WInstr::I32Const(-4));
        f_probe.instruction(&WInstr::I32Const(1));
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::Call(0));
        // 2) fd_write con iovs_len = 0x10000001 (overflow)
        f_probe.instruction(&WInstr::I32Const(1));
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::I32Const(0x1000_0001u32 as i32));
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::Call(0));
        f_probe.instruction(&WInstr::I32Add);
        // 3) fd_read con iovs_ptr = -1
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::I32Const(-1));
        f_probe.instruction(&WInstr::I32Const(1));
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::Call(1));
        f_probe.instruction(&WInstr::I32Add);
        // 4) fd_read con nread_ptr = 0x7fffffff (OOB)
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::I32Const(0));
        f_probe.instruction(&WInstr::I32Const(1));
        f_probe.instruction(&WInstr::I32Const(0x7fff_ffff));
        f_probe.instruction(&WInstr::Call(1));
        f_probe.instruction(&WInstr::I32Add);
        f_probe.instruction(&WInstr::End);
        codes.function(&f_probe);
        wmod.section(&codes);

        let probe_prog = Programa {
            sentencias: vec![Sentencia::Funcion {
                nombre: "probar_wasi_limites".to_string(),
                parametros: vec![],
                tipo_retorno: Some(Tipo::Entero),
                cuerpo: vec![],
                linea: 1,
            }],
        };
        let probe_mjs = generar_puente_esm(&probe_prog, &Capacidades::default(), "probe_wasi.wasm");
        std::fs::write(tmp.join("probe_wasi.wasm"), wmod.finish()).unwrap();
        std::fs::write(tmp.join("probe_wasi.mjs"), probe_mjs).unwrap();
        std::fs::write(
            tmp.join("run_wasi_probe.mjs"),
            r#"
import { readFileSync } from "node:fs";
import { strict as assert } from "node:assert";
import { instanciar } from "./probe_wasi.mjs";

const app = instanciar(readFileSync(new URL("./probe_wasi.wasm", import.meta.url)));
assert.equal(app.probar_wasi_limites(), 84n);
console.log("WASI_BOUNDS_OK");
"#,
        )
        .unwrap();

        let out_w = std::process::Command::new("node")
            .current_dir(&tmp)
            .arg("run_wasi_probe.mjs")
            .output()
            .expect("ejecutar node probe wasi");
        assert!(
            out_w.status.success(),
            "probe WASI falló:\n{}",
            String::from_utf8_lossy(&out_w.stderr)
        );
        assert!(String::from_utf8_lossy(&out_w.stdout).contains("WASI_BOUNDS_OK"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
