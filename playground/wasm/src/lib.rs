//! Puente `cdylib` puro para compilar y auditar código Lux en el navegador
//! sin dependencias externas (`wasm-bindgen`, Node ni bundlers).

use std::fmt::Write as _;
use std::sync::Mutex;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Estado {
    wasm: Vec<u8>,
    meta: Vec<u8>,
}

impl Estado {
    const fn vacio() -> Self {
        Self {
            wasm: Vec::new(),
            meta: Vec::new(),
        }
    }
}

static ESTADO: Mutex<Estado> = Mutex::new(Estado::vacio());

fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_opcion(v: Option<&str>) -> String {
    match v {
        Some(s) => escapar_json(s),
        None => "null".to_string(),
    }
}

fn json_lista(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escapar_json(item));
    }
    out.push(']');
    out
}

fn guardar_error(msg: &str) {
    let meta = format!(
        "{{\"ok\":false,\"version\":{},\"tamano\":0,\"permisos_lux\":null,\"firma_lux\":null,\"imports\":[],\"exports\":[],\"error\":{}}}",
        escapar_json(VERSION),
        escapar_json(msg)
    );
    if let Ok(mut estado) = ESTADO.lock() {
        estado.wasm.clear();
        estado.meta = meta.into_bytes();
    }
}

pub fn compilar_a_estado(codigo: &str) -> i32 {
    match lux_compiler::compilar_puro(codigo) {
        Ok(res) => {
            let aud = &res.auditoria;
            let meta = format!(
                "{{\"ok\":true,\"version\":{},\"tamano\":{},\"permisos_lux\":{},\"firma_lux\":{},\"imports\":{},\"exports\":{},\"error\":null}}",
                escapar_json(VERSION),
                aud.tamano,
                json_opcion(aud.permisos_lux.as_deref()),
                json_opcion(aud.firma_lux.as_deref()),
                json_lista(&aud.imports),
                json_lista(&aud.exports)
            );
            if let Ok(mut estado) = ESTADO.lock() {
                estado.wasm = res.wasm;
                estado.meta = meta.into_bytes();
            }
            0
        }
        Err(err) => {
            guardar_error(&err);
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn lux_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::dangling().as_ptr();
    }
    let buf = vec![0u8; len].into_boxed_slice();
    Box::into_raw(buf) as *mut u8
}

/// # Safety
/// `ptr` debe haber sido devuelto por `lux_alloc` con exactamente el mismo `len`
/// y no haber sido liberado previamente.
#[no_mangle]
pub unsafe extern "C" fn lux_free(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    let slice = std::ptr::slice_from_raw_parts_mut(ptr, len);
    drop(Box::from_raw(slice));
}

/// Compila código fuente `.lux` UTF-8 y almacena el binario WASM + metadatos JSON.
/// Devuelve `0` si compiló, `1` si hubo error de sintaxis/capacidades, `2` si la entrada es inválida.
///
/// # Safety
/// Si `src_len > 0`, `src_ptr` debe apuntar a `src_len` bytes válidos y legibles en memoria.
#[no_mangle]
pub unsafe extern "C" fn lux_compilar(src_ptr: *const u8, src_len: usize) -> i32 {
    let bytes = if src_len == 0 {
        &[]
    } else if src_ptr.is_null() {
        guardar_error("Puntero de código fuente nulo");
        return 2;
    } else {
        std::slice::from_raw_parts(src_ptr, src_len)
    };

    match std::str::from_utf8(bytes) {
        Ok(codigo) => compilar_a_estado(codigo),
        Err(_) => {
            guardar_error("El código fuente no es UTF-8 válido");
            2
        }
    }
}

#[no_mangle]
pub extern "C" fn lux_wasm_ptr() -> *const u8 {
    ESTADO
        .lock()
        .map(|e| e.wasm.as_ptr())
        .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_wasm_len() -> usize {
    ESTADO.lock().map(|e| e.wasm.len()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn lux_meta_ptr() -> *const u8 {
    ESTADO
        .lock()
        .map(|e| e.meta.as_ptr())
        .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_meta_len() -> usize {
    ESTADO.lock().map(|e| e.meta.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compila_y_serializa_auditoria_json() {
        let rc = compilar_a_estado("pide consola\nmuestra \"hola playground\"\n");
        assert_eq!(rc, 0);
        let estado = ESTADO.lock().unwrap();
        assert!(estado.wasm.starts_with(b"\0asm"));
        let json = std::str::from_utf8(&estado.meta).unwrap();
        assert!(json.contains("\"ok\":true"));
        assert!(json.contains("wasi_snapshot_preview1.fd_write"));
        assert!(json.contains("\"firma_lux\":\"CARC3LT\""));
    }

    #[test]
    fn reporta_error_de_sandbox_en_json() {
        let rc = compilar_a_estado("muestra \"sin permiso\"\n");
        assert_eq!(rc, 1);
        let estado = ESTADO.lock().unwrap();
        assert!(estado.wasm.is_empty());
        let json = std::str::from_utf8(&estado.meta).unwrap();
        assert!(json.contains("\"ok\":false"));
        assert!(json.contains("pide consola"));
    }
}
