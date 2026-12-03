use crate::ast::Capacidades;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasmi::{Caller, Engine, Linker, Module, Store};

struct EstadoHost {
    args: Vec<String>,
    salida_capturada: Option<Vec<u8>>,
    entrada_simulada: Option<(Vec<u8>, usize)>,
}

pub fn ejecutar_wasm(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
) -> Result<(), String> {
    let estado = EstadoHost {
        args,
        salida_capturada: None,
        entrada_simulada: None,
    };
    let _ = ejecutar_interno(wasm_bytes, caps, estado)?;
    Ok(())
}

#[cfg(test)]
pub fn ejecutar_wasm_capturado(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
) -> Result<String, String> {
    let estado = EstadoHost {
        args,
        salida_capturada: Some(Vec::new()),
        entrada_simulada: Some((entrada.as_bytes().to_vec(), 0)),
    };
    let out = ejecutar_interno(wasm_bytes, caps, estado)?;
    Ok(String::from_utf8_lossy(&out).to_string())
}

fn ejecutar_interno(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    estado: EstadoHost,
) -> Result<Vec<u8>, String> {
    let engine = Engine::default();
    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| format!("Error al cargar módulo WASM: {}", e))?;
    let mut store = Store::new(&engine, estado);
    let mut linker = <Linker<EstadoHost>>::new(&engine);

    // ---- WASI: consola (fd_write) ----
    if caps.consola {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_write",
                |mut caller: Caller<'_, EstadoHost>,
                 _fd: i32,
                 iovs: i32,
                 iovs_len: i32,
                 nwritten: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let mut buf = Vec::new();
                    {
                        let data = mem.data(&caller);
                        for i in 0..iovs_len.max(0) as usize {
                            let base = iovs as usize + i * 8;
                            if base + 8 > data.len() {
                                break;
                            }
                            let ptr = u32::from_le_bytes([
                                data[base],
                                data[base + 1],
                                data[base + 2],
                                data[base + 3],
                            ]) as usize;
                            let len = u32::from_le_bytes([
                                data[base + 4],
                                data[base + 5],
                                data[base + 6],
                                data[base + 7],
                            ]) as usize;
                            if ptr + len <= data.len() {
                                buf.extend_from_slice(&data[ptr..ptr + len]);
                            }
                        }
                    }
                    let escrito = buf.len() as u32;
                    if let Some(ref mut cap) = caller.data_mut().salida_capturada {
                        cap.extend_from_slice(&buf);
                    } else {
                        let _ = io::stdout().write_all(&buf);
                        let _ = io::stdout().flush();
                    }
                    let _ = mem.write(&mut caller, nwritten as usize, &escrito.to_le_bytes());
                    0
                },
            )
            .map_err(|e| format!("Error enlazando consola: {}", e))?;
    }

    // ---- WASI: teclado (fd_read) ----
    if caps.teclado {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_read",
                |mut caller: Caller<'_, EstadoHost>,
                 _fd: i32,
                 iovs: i32,
                 iovs_len: i32,
                 nread: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let mut destinos = Vec::new();
                    {
                        let data = mem.data(&caller);
                        for i in 0..iovs_len.max(0) as usize {
                            let base = iovs as usize + i * 8;
                            if base + 8 > data.len() {
                                break;
                            }
                            let ptr = u32::from_le_bytes([
                                data[base],
                                data[base + 1],
                                data[base + 2],
                                data[base + 3],
                            ]) as usize;
                            let len = u32::from_le_bytes([
                                data[base + 4],
                                data[base + 5],
                                data[base + 6],
                                data[base + 7],
                            ]) as usize;
                            destinos.push((ptr, len));
                        }
                    }

                    let mut total = 0usize;
                    for (ptr, len) in destinos {
                        if len == 0 {
                            continue;
                        }
                        let mut temp = vec![0u8; len];
                        let leidos = if let Some((ref datos, ref mut pos)) =
                            caller.data_mut().entrada_simulada
                        {
                            let disp = datos.len().saturating_sub(*pos);
                            let n = disp.min(len);
                            temp[..n].copy_from_slice(&datos[*pos..*pos + n]);
                            *pos += n;
                            n
                        } else {
                            io::stdin().read(&mut temp).unwrap_or(0)
                        };
                        if leidos > 0 {
                            let _ = mem.write(&mut caller, ptr, &temp[..leidos]);
                            total += leidos;
                        }
                        if leidos < len {
                            break;
                        }
                    }

                    let _ = mem.write(&mut caller, nread as usize, &(total as u32).to_le_bytes());
                    0
                },
            )
            .map_err(|e| format!("Error enlazando teclado: {}", e))?;
    }

    // ---- LUX HOST: archivos ----
    if caps.archivos {
        linker
            .func_wrap(
                "lux",
                "leer_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let contenido = fs::read_to_string(&ruta).unwrap_or_default();
                    escribir_texto_wasm(&mut caller, &contenido)
                },
            )
            .map_err(|e| format!("Error enlazando leer_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_archivo",
                |caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
                    if fs::write(&ruta, cont).is_ok() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "agregar_archivo",
                |caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
                    let ok = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&ruta)
                        .and_then(|mut f| f.write_all(cont.as_bytes()))
                        .is_ok();
                    if ok {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando agregar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "existe_archivo",
                |caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    if Path::new(&ruta).exists() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando existe_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "borrar_archivo",
                |caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let p = Path::new(&ruta);
                    let ok = if p.is_dir() {
                        fs::remove_dir_all(p).is_ok()
                    } else {
                        fs::remove_file(p).is_ok()
                    };
                    if ok {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando borrar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "crear_carpeta",
                |caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    if fs::create_dir_all(&ruta).is_ok() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando crear_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "listar_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let mut nombres = Vec::new();
                    if let Ok(entradas) = fs::read_dir(&ruta) {
                        for e in entradas.flatten() {
                            nombres.push(e.file_name().to_string_lossy().to_string());
                        }
                    }
                    nombres.sort();
                    escribir_lista_textos_wasm(&mut caller, &nombres)
                },
            )
            .map_err(|e| format!("Error enlazando listar_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "leer_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let datos = fs::read(&ruta).unwrap_or_default();
                    escribir_bytes_wasm(&mut caller, &datos)
                },
            )
            .map_err(|e| format!("Error enlazando leer_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_bytes",
                |caller: Caller<'_, EstadoHost>, ruta_ptr: i32, datos_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    if fs::write(&ruta, datos).is_ok() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_bytes: {}", e))?;
    }

    // ---- LUX HOST: sistema ----
    if caps.sistema {
        linker
            .func_wrap(
                "lux",
                "ejecutar_comando",
                |mut caller: Caller<'_, EstadoHost>, prog_ptr: i32, args_ptr: i32| -> i32 {
                    let prog = leer_texto_wasm(&caller, prog_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let salida = match Command::new(&prog).args(&args).output() {
                        Ok(out) => {
                            if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            }
                        }
                        Err(_) => String::new(),
                    };
                    escribir_texto_wasm(&mut caller, &salida)
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_comando: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ejecutar_shell",
                |mut caller: Caller<'_, EstadoHost>, cmd_ptr: i32| -> i32 {
                    let cmd = leer_texto_wasm(&caller, cmd_ptr);
                    let res = if cfg!(target_os = "windows") {
                        Command::new("cmd").args(["/C", &cmd]).output()
                    } else {
                        Command::new("sh").args(["-c", &cmd]).output()
                    };
                    let salida = match res {
                        Ok(out) => {
                            if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            }
                        }
                        Err(_) => String::new(),
                    };
                    escribir_texto_wasm(&mut caller, &salida)
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_shell: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "var_entorno",
                |mut caller: Caller<'_, EstadoHost>, nombre_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let val = env::var(&nombre).unwrap_or_default();
                    escribir_texto_wasm(&mut caller, &val)
                },
            )
            .map_err(|e| format!("Error enlazando var_entorno: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "argumentos",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    let args = caller.data().args.clone();
                    escribir_lista_textos_wasm(&mut caller, &args)
                },
            )
            .map_err(|e| format!("Error enlazando argumentos: {}", e))?;
    }

    // ---- LUX HOST: tiempo ----
    if caps.tiempo {
        linker
            .func_wrap(
                "lux",
                "ahora_ms",
                |_caller: Caller<'_, EstadoHost>| -> i64 {
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0)
                },
            )
            .map_err(|e| format!("Error enlazando ahora_ms: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "dormir",
                |_caller: Caller<'_, EstadoHost>, ms: i64| {
                    if ms > 0 {
                        thread::sleep(Duration::from_millis(ms as u64));
                    }
                },
            )
            .map_err(|e| format!("Error enlazando dormir: {}", e))?;
    }

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| format!("Error al instanciar WASM (¿permiso faltante?): {}", e))?
        .start(&mut store)
        .map_err(|e| format!("Error al iniciar módulo WASM: {}", e))?;

    let start = instance
        .get_typed_func::<(), ()>(&store, "_start")
        .map_err(|e| format!("El módulo WASM no exporta '_start': {}", e))?;

    start
        .call(&mut store, ())
        .map_err(|e| format!("Error en tiempo de ejecución: {}", e))?;

    Ok(store.data().salida_capturada.clone().unwrap_or_default())
}

// ======================== PUENTE DE MEMORIA LUX <-> RUST ========================

fn leer_texto_wasm(caller: &Caller<'_, EstadoHost>, ptr: i32) -> String {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return String::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return String::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return String::new();
    }
    String::from_utf8_lossy(&data[p + 4..p + 4 + len]).to_string()
}

fn escribir_texto_wasm(caller: &mut Caller<'_, EstadoHost>, s: &str) -> i32 {
    escribir_bytes_wasm(caller, s.as_bytes())
}

fn leer_bytes_wasm(caller: &Caller<'_, EstadoHost>, ptr: i32) -> Vec<u8> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return Vec::new();
    }
    data[p + 4..p + 4 + len].to_vec()
}

fn escribir_bytes_wasm(caller: &mut Caller<'_, EstadoHost>, bytes: &[u8]) -> i32 {
    let total = 4 + bytes.len() as i32;
    let Ok(alloc) = caller
        .get_export("__lux_alloc")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 20;
    };
    let Ok(ptr) = alloc.call(&mut *caller, total) else {
        return 20;
    };
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = mem.write(
            &mut *caller,
            ptr as usize,
            &(bytes.len() as u32).to_le_bytes(),
        );
        let _ = mem.write(&mut *caller, (ptr + 4) as usize, bytes);
    }
    ptr
}

fn leer_lista_textos_wasm(caller: &Caller<'_, EstadoHost>, hdr: i32) -> Vec<String> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(caller);
    let h = hdr as usize;
    if h + 12 > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[h], data[h + 1], data[h + 2], data[h + 3]]) as usize;
    let data_ptr =
        u32::from_le_bytes([data[h + 8], data[h + 9], data[h + 10], data[h + 11]]) as usize;
    let mut ptrs = Vec::with_capacity(len);
    for i in 0..len {
        let off = data_ptr + i * 8;
        if off + 8 > data.len() {
            break;
        }
        let val = u64::from_le_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]);
        ptrs.push(val as i32);
    }
    ptrs.into_iter()
        .map(|p| leer_texto_wasm(caller, p))
        .collect()
}

fn escribir_lista_textos_wasm(caller: &mut Caller<'_, EstadoHost>, items: &[String]) -> i32 {
    let init_cap = std::cmp::max(4, items.len() as i32);
    let Ok(list_new) = caller
        .get_export("__lux_list_new")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(list_push) = caller
        .get_export("__lux_list_push")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<(i32, i64), ()>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(hdr) = list_new.call(&mut *caller, init_cap) else {
        return 0;
    };
    for item in items {
        let s_ptr = escribir_texto_wasm(caller, item);
        let _ = list_push.call(&mut *caller, (hdr, (s_ptr as u32) as i64));
    }
    hdr
}
