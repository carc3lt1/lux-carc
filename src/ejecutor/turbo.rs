use crate::ast::Capacidades;
use crate::compresion::{
    comprimir_lxz1, descomprimir_lxz1, descomprimir_wasm_si_lxz1, desenvolver_lxa1, envolver_lxa1,
    es_lxz1, inspeccionar_aot_lxz1 as inspeccionar_metadatos_aot_lxz1, leer_cabecera_lxz1,
    EstadisticasCompresion, TipoPayloadLxz,
};
use crate::ejecutor::{ConfigEjecucion, LimitesEjecucion};
use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG};
use std::collections::BTreeMap;
use std::env;
use std::io::{self, Read, Write};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasmtime::{
    Caller, Config, Engine, Instance, Linker, Module, OptLevel, Store, StoreLimits,
    StoreLimitsBuilder, Trap,
};

pub(super) struct EstadoTurbo {
    limites: StoreLimits,
    salida_capturada: Option<Vec<u8>>,
    entrada_simulada: Option<(Vec<u8>, usize)>,
    pub(super) caps: Capacidades,
    pub(super) args: Vec<String>,
    pub(super) entorno_proyecto: BTreeMap<String, String>,
    pub(super) rutas_archivos: Vec<String>,
    vars_entorno: Vec<String>,
    comandos_sistema: Vec<String>,
    rutas_base_datos: Vec<String>,
    base_datos_libre: bool,
    bd: crate::bd::GestorBd,
    pub(super) destinos_red: Vec<String>,
    pub(super) red: crate::red::GestorRed,
    pub(super) mqtt: crate::mqtt::GestorMqtt,
    pub(super) wasm_actual: Option<Vec<u8>>,
    pub(super) estado_persistente:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    pub(super) pools_workers: super::PoolsWorkers,
    pub(super) enrutadores: super::EnrutadoresRed,
    pub(super) kv: super::KvCompartido,
    pub(super) caches_http: super::CachesHttp,
    pub(super) colas: super::ColasMapa,
    pub(super) tareas_cron: super::TareasCronMapa,
    pub(super) fondo_activos: Vec<crate::colas::ManejadorSegundoPlano>,
    pub(super) nucleo: std::sync::Arc<crate::kernel::NucleoLux>,
    pub(super) kernel_pid: u64,
    pub(super) hotswap_arranque: Option<std::sync::Arc<super::SenalArranqueHotswap>>,
    pub(super) luxnet: std::sync::Arc<crate::lxp::GestorLuxNet>,
    pub(super) puente: std::sync::Arc<crate::puente::GestorPuente>,
    pub(super) cronos: Option<crate::cronos::EstadoCintaCronos>,
    pub(super) max_memoria_bytes: usize,
    pub(super) max_combustible: u64,
}

fn construir_engine_cranelift_con_fuel(consume_fuel: bool) -> Result<Engine, String> {
    let mut cfg = Config::new();
    cfg.cranelift_opt_level(OptLevel::Speed);
    cfg.consume_fuel(consume_fuel);
    Engine::new(&cfg).map_err(|e| format!("Error inicializando motor Cranelift: {}", e))
}

fn construir_limites_turbo(max_memoria_bytes: usize) -> StoreLimits {
    StoreLimitsBuilder::new()
        .memory_size(max_memoria_bytes)
        .instances(4)
        .tables(8)
        .memories(2)
        .build()
}

// ======================== VALIDACIÓN DE PERMISOS PIDE ========================

pub(super) fn exigir_permiso_archivos(
    caller: &Caller<'_, EstadoTurbo>,
) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.archivos {
        return Err("permiso denegado: operación de archivos requiere 'pide archivos'".to_string());
    }
    Ok(d.rutas_archivos.clone())
}

fn exigir_permiso_sistema(caller: &Caller<'_, EstadoTurbo>) -> Result<(bool, Vec<String>), String> {
    let d = caller.data();
    if !d.caps.sistema {
        return Err("permiso denegado: operación de sistema requiere 'pide sistema'".to_string());
    }
    Ok((d.caps.sistema_libre, d.comandos_sistema.clone()))
}

fn exigir_permiso_entorno(caller: &Caller<'_, EstadoTurbo>) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.entorno {
        return Err("permiso denegado: lectura de entorno requiere 'pide entorno'".to_string());
    }
    Ok(d.vars_entorno.clone())
}

// ======================== PUENTE DE MEMORIA LUX <-> RUST ========================

pub(super) fn exigir_permiso_red(caller: &Caller<'_, EstadoTurbo>) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.red {
        return Err("permiso denegado: operación de red requiere 'pide red'".to_string());
    }
    Ok(d.destinos_red.clone())
}

pub(super) fn leer_texto_wasm(caller: &mut Caller<'_, EstadoTurbo>, ptr: i32) -> String {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return String::new();
    };
    let data = mem.data(&*caller);
    let Ok(p) = usize::try_from(ptr) else {
        return String::new();
    };
    if p.saturating_add(4) > data.len() {
        return String::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p.saturating_add(4).saturating_add(len) > data.len() {
        return String::new();
    }
    String::from_utf8_lossy(&data[p + 4..p + 4 + len]).to_string()
}

pub(super) fn escribir_texto_wasm(caller: &mut Caller<'_, EstadoTurbo>, s: &str) -> i32 {
    escribir_bytes_wasm(caller, s.as_bytes())
}

pub(super) fn leer_bytes_wasm(caller: &mut Caller<'_, EstadoTurbo>, ptr: i32) -> Vec<u8> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(&*caller);
    let Ok(p) = usize::try_from(ptr) else {
        return Vec::new();
    };
    if p.saturating_add(4) > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p.saturating_add(4).saturating_add(len) > data.len() {
        return Vec::new();
    }
    data[p + 4..p + 4 + len].to_vec()
}

pub(super) fn escribir_bytes_wasm(caller: &mut Caller<'_, EstadoTurbo>, bytes: &[u8]) -> i32 {
    let Ok(total) = i32::try_from(4usize.saturating_add(bytes.len())) else {
        return ADDR_EMPTY_STR;
    };
    let Ok(alloc) = caller
        .get_export("__lux_alloc")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return ADDR_EMPTY_STR;
    };
    let Ok(ptr) = alloc.call(&mut *caller, total) else {
        return ADDR_EMPTY_STR;
    };
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        if let Ok(off) = usize::try_from(ptr) {
            let _ = mem.write(&mut *caller, off, &(bytes.len() as u32).to_le_bytes());
            let _ = mem.write(&mut *caller, off + 4, bytes);
        }
    }
    ptr
}

pub(super) fn leer_lista_textos_wasm(
    caller: &mut Caller<'_, EstadoTurbo>,
    hdr: i32,
) -> Vec<String> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let ptrs = {
        let data = mem.data(&*caller);
        let Ok(h) = usize::try_from(hdr) else {
            return Vec::new();
        };
        if h.saturating_add(12) > data.len() {
            return Vec::new();
        }
        let len = u32::from_le_bytes([data[h], data[h + 1], data[h + 2], data[h + 3]]) as usize;
        let data_ptr =
            u32::from_le_bytes([data[h + 8], data[h + 9], data[h + 10], data[h + 11]]) as usize;
        let max_items = data.len().saturating_sub(data_ptr) / 8;
        let total = len.min(max_items);
        let mut out = Vec::with_capacity(total);
        for i in 0..total {
            let off = data_ptr + i * 8;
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
            out.push(val as i32);
        }
        out
    };
    ptrs.into_iter()
        .map(|p| leer_texto_wasm(caller, p))
        .collect()
}

fn escribir_lista_textos_wasm(caller: &mut Caller<'_, EstadoTurbo>, items: &[String]) -> i32 {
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

pub(super) fn leer_mapa_textos_wasm(
    caller: &mut Caller<'_, EstadoTurbo>,
    hdr_ptr: i32,
) -> Vec<(String, String)> {
    let mut pares = Vec::new();
    if hdr_ptr <= 0 {
        return pares;
    }
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return pares;
    };
    let ptrs = {
        let data = mem.data(&*caller);
        let p = hdr_ptr as usize;
        if p + 20 > data.len() {
            return pares;
        }
        let cap = u32::from_le_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]]) as usize;
        let keys_ptr =
            u32::from_le_bytes([data[p + 8], data[p + 9], data[p + 10], data[p + 11]]) as usize;
        let vals_ptr =
            u32::from_le_bytes([data[p + 12], data[p + 13], data[p + 14], data[p + 15]]) as usize;

        if cap == 0 || cap > 65_536 {
            return pares;
        }
        if keys_ptr.saturating_add(cap * 4) > data.len()
            || vals_ptr.saturating_add(cap * 8) > data.len()
        {
            return pares;
        }

        let mut ptrs = Vec::new();
        for i in 0..cap {
            let kp = keys_ptr + i * 4;
            let k_ptr = i32::from_le_bytes([data[kp], data[kp + 1], data[kp + 2], data[kp + 3]]);
            if k_ptr != 0 && k_ptr != 1 {
                let vp = vals_ptr + i * 8;
                let v_raw = i64::from_le_bytes([
                    data[vp],
                    data[vp + 1],
                    data[vp + 2],
                    data[vp + 3],
                    data[vp + 4],
                    data[vp + 5],
                    data[vp + 6],
                    data[vp + 7],
                ]);
                ptrs.push((k_ptr, (v_raw as u32) as i32));
            }
        }
        ptrs
    };

    for (k_ptr, v_ptr) in ptrs {
        let k = leer_texto_wasm(caller, k_ptr);
        let v = leer_texto_wasm(caller, v_ptr);
        pares.push((k, v));
    }
    pares
}

pub(super) fn escribir_mapa_textos_wasm(
    caller: &mut Caller<'_, EstadoTurbo>,
    pares: &[(&str, &str)],
) -> i32 {
    let init_cap = std::cmp::max(8, (pares.len() * 2) as i32);
    let Ok(map_new) = caller
        .get_export("__lux_map_new")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(map_set) = caller
        .get_export("__lux_map_set")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<(i32, i32, i64), ()>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(hdr) = map_new.call(&mut *caller, init_cap) else {
        return 0;
    };
    for (k, v) in pares {
        let k_ptr = escribir_texto_wasm(caller, k);
        let v_ptr = escribir_texto_wasm(caller, v);
        let _ = map_set.call(&mut *caller, (hdr, k_ptr, (v_ptr as u32) as i64));
    }
    hdr
}

pub(super) fn recargar_combustible_espera(caller: &mut Caller<'_, EstadoTurbo>) {
    let fuel = caller.data().max_combustible;
    if fuel > 0 {
        let _ = caller.set_fuel(fuel);
    }
}

pub(super) fn lanzar_error_host(caller: &mut Caller<'_, EstadoTurbo>, msg: &str) {
    let msg_ptr = escribir_texto_wasm(caller, msg);
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = mem.write(
            &mut *caller,
            ADDR_ERR_MSG as usize,
            &(msg_ptr as u32).to_le_bytes(),
        );
        let _ = mem.write(&mut *caller, ADDR_ERR_FLAG as usize, &1u32.to_le_bytes());
    }
}

fn leer_error_no_capturado(store: &mut Store<EstadoTurbo>, instance: &Instance) -> Option<String> {
    let mem = instance.get_memory(&mut *store, "memory")?;
    let data = mem.data(&*store);
    let f = ADDR_ERR_FLAG as usize;
    let m = ADDR_ERR_MSG as usize;
    if m + 4 > data.len() {
        return None;
    }
    let flag = u32::from_le_bytes([data[f], data[f + 1], data[f + 2], data[f + 3]]);
    if flag == 0 {
        return None;
    }
    let ptr = u32::from_le_bytes([data[m], data[m + 1], data[m + 2], data[m + 3]]) as usize;
    if ptr + 4 > data.len() {
        return None;
    }
    let len = u32::from_le_bytes([data[ptr], data[ptr + 1], data[ptr + 2], data[ptr + 3]]) as usize;
    if ptr + 4 + len > data.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&data[ptr + 4..ptr + 4 + len]).to_string())
}

// ======================== REGISTRO DE HOSTCALLS ========================

fn registrar_hostcalls_turbo(
    linker: &mut Linker<EstadoTurbo>,
    caps: &Capacidades,
) -> Result<(), String> {
    if caps.consola {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_write",
                |mut caller: Caller<'_, EstadoTurbo>,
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
                        let count = iovs_len.max(0) as usize;
                        let Ok(iovs_base) = usize::try_from(iovs) else {
                            return 1;
                        };
                        for i in 0..count {
                            let Some(base) = iovs_base.checked_add(i.saturating_mul(8)) else {
                                break;
                            };
                            if base.saturating_add(8) > data.len() {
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
                            if ptr.checked_add(len).is_some_and(|fin| fin <= data.len()) {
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
                    if let Ok(off) = usize::try_from(nwritten) {
                        let _ = mem.write(&mut caller, off, &escrito.to_le_bytes());
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando consola en Cranelift: {}", e))?;
    }

    if caps.teclado {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_read",
                |mut caller: Caller<'_, EstadoTurbo>,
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
                        let count = iovs_len.max(0) as usize;
                        let Ok(iovs_base) = usize::try_from(iovs) else {
                            return 1;
                        };
                        for i in 0..count {
                            let Some(base) = iovs_base.checked_add(i.saturating_mul(8)) else {
                                break;
                            };
                            if base.saturating_add(8) > data.len() {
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

                    if let Ok(off) = usize::try_from(nread) {
                        let _ = mem.write(&mut caller, off, &(total as u32).to_le_bytes());
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando teclado en Cranelift: {}", e))?;
    }

    if caps.tiempo {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "clock_time_get",
                |mut caller: Caller<'_, EstadoTurbo>,
                 _clock_id: i32,
                 _precision: i64,
                 retptr: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                    if let Ok(off) = usize::try_from(retptr) {
                        let _ = mem.write(&mut caller, off, &nanos.to_le_bytes());
                        0
                    } else {
                        1
                    }
                },
            )
            .map_err(|e| format!("Error enlazando reloj en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ahora_ms",
                |_caller: Caller<'_, EstadoTurbo>| -> i64 {
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0)
                },
            )
            .map_err(|e| format!("Error enlazando ahora_ms en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "dormir",
                |mut caller: Caller<'_, EstadoTurbo>, ms: i64| {
                    if ms > 0 {
                        thread::sleep(Duration::from_millis(ms as u64));
                        let max_fuel = caller.data().max_combustible;
                        if max_fuel > 0 {
                            if let Ok(actual) = caller.get_fuel() {
                                if actual < max_fuel {
                                    let _ = caller.set_fuel(max_fuel);
                                }
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando dormir en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tarea_cada",
                |mut caller: Caller<'_, EstadoTurbo>,
                 _nombre_ptr: i32,
                 _intervalo_ms: i64,
                 _fn_ptr: i32|
                 -> i64 {
                    lanzar_error_host(
                        &mut caller,
                        "tarea_cada aún no está soportada en motor Cranelift turbo (usa wasmi por defecto)",
                    );
                    0
                },
            )
            .map_err(|e| format!("Error enlazando tarea_cada en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tarea_detener",
                |mut caller: Caller<'_, EstadoTurbo>, _id: i64| {
                    lanzar_error_host(
                        &mut caller,
                        "tarea_detener aún no está soportada en motor Cranelift turbo (usa wasmi por defecto)",
                    );
                },
            )
            .map_err(|e| format!("Error enlazando tarea_detener en Cranelift: {}", e))?;
    }

    if caps.sistema {
        linker
            .func_wrap(
                "lux",
                "ejecutar_comando",
                |mut caller: Caller<'_, EstadoTurbo>, prog_ptr: i32, args_ptr: i32| -> i32 {
                    let prog = leer_texto_wasm(&mut caller, prog_ptr);
                    let (libre, permitidos) = match exigir_permiso_sistema(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !libre && !permitidos.iter().any(|c| c == &prog) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: comando '{}' no autorizado por 'pide sistema'",
                                prog
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let args = leer_lista_textos_wasm(&mut caller, args_ptr);
                    match Command::new(&prog).args(&args).output() {
                        Ok(out) => {
                            let salida = if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            };
                            escribir_texto_wasm(&mut caller, &salida)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al ejecutar comando '{}': {}", prog, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_comando en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ejecutar_shell",
                |mut caller: Caller<'_, EstadoTurbo>, cmd_ptr: i32| -> i32 {
                    let (libre, _) = match exigir_permiso_sistema(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !libre {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'ejecutar_shell' no está permitido con 'pide sistema' restringido",
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let cmd = leer_texto_wasm(&mut caller, cmd_ptr);
                    let res = if cfg!(target_os = "windows") {
                        Command::new("cmd").args(["/C", &cmd]).output()
                    } else {
                        Command::new("sh").args(["-c", &cmd]).output()
                    };
                    match res {
                        Ok(out) => {
                            let salida = if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            };
                            escribir_texto_wasm(&mut caller, &salida)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al ejecutar shell: {}", e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_shell en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "argumentos",
                |mut caller: Caller<'_, EstadoTurbo>| -> i32 {
                    if let Err(e) = exigir_permiso_sistema(&caller) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let args = caller.data().args.clone();
                    escribir_lista_textos_wasm(&mut caller, &args)
                },
            )
            .map_err(|e| format!("Error enlazando argumentos en Cranelift: {}", e))?;
    }

    if caps.entorno {
        linker
            .func_wrap(
                "lux",
                "var_entorno",
                |mut caller: Caller<'_, EstadoTurbo>, nombre_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&mut caller, nombre_ptr);
                    let permitidas = match exigir_permiso_entorno(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !permitidas.is_empty() && !permitidas.iter().any(|v| v == &nombre) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: variable de entorno '{}' no autorizada por 'pide entorno'",
                                nombre
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let val = caller
                        .data()
                        .entorno_proyecto
                        .get(&nombre)
                        .cloned()
                        .or_else(|| env::var(&nombre).ok())
                        .unwrap_or_default();
                    escribir_texto_wasm(&mut caller, &val)
                },
            )
            .map_err(|e| format!("Error enlazando var_entorno en Cranelift: {}", e))?;
    }

    if caps.archivos {
        linker
            .func_wrap(
                "lux",
                "leer_archivo",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    match crate::sandbox_fs::leer_texto(&ruta, &permitidas) {
                        Ok(contenido) => escribir_texto_wasm(&mut caller, &contenido),
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al leer archivo '{}': {}", ruta, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando leer_archivo en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_archivo",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let cont = leer_texto_wasm(&mut caller, cont_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::escribir_bytes(&ruta, cont.as_bytes(), &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_archivo en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "agregar_archivo",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let cont = leer_texto_wasm(&mut caller, cont_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::agregar_bytes(&ruta, cont.as_bytes(), &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando agregar_archivo en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "existe_archivo",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::existe(&ruta, &permitidas) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando existe_archivo en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "borrar_archivo",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::borrar(&ruta, &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando borrar_archivo en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "crear_carpeta",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::crear_carpeta(&ruta, &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando crear_carpeta en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "listar_carpeta",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::listar_carpeta(&ruta, &permitidas) {
                        Ok(nombres) => escribir_lista_textos_wasm(&mut caller, &nombres),
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al listar carpeta '{}': {}", ruta, e),
                            );
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando listar_carpeta en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "leer_bytes",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    match crate::sandbox_fs::leer_bytes(&ruta, &permitidas) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al leer bytes de '{}': {}", ruta, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando leer_bytes en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_bytes",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32, datos_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::escribir_bytes(&ruta, &datos, &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_bytes en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "info_archivo",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return escribir_mapa_textos_wasm(&mut caller, &[]);
                        }
                    };
                    match crate::sandbox_fs::info_archivo(&ruta, &permitidas) {
                        Ok(info) => {
                            let existe_s = if info.existe { "verdadero" } else { "falso" };
                            let tamano_s = info.tamano.to_string();
                            let mod_s = info.modificado_ms.to_string();
                            let solo_lectura_s = if info.solo_lectura {
                                "verdadero"
                            } else {
                                "falso"
                            };
                            let pares = [
                                ("existe", existe_s),
                                ("tipo", info.tipo),
                                ("tamano", tamano_s.as_str()),
                                ("modificado_ms", mod_s.as_str()),
                                ("solo_lectura", solo_lectura_s),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al inspeccionar '{}': {}", ruta, e),
                            );
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando info_archivo en Cranelift: {}", e))?;
    }

    if caps.cripto {
        linker
            .func_wrap(
                "lux",
                "sha256",
                |mut caller: Caller<'_, EstadoTurbo>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256 en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "sha256_bytes",
                |mut caller: Caller<'_, EstadoTurbo>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256_bytes en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256",
                |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&mut caller, clave_ptr);
                    let msg = leer_bytes_wasm(&mut caller, msg_ptr);
                    let hex = crate::cripto::hmac_sha256_hex(&clave, &msg);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256 en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256_bytes",
                |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&mut caller, clave_ptr);
                    let msg = leer_bytes_wasm(&mut caller, msg_ptr);
                    let mac = crate::cripto::hmac_sha256_bytes(&clave, &msg);
                    escribir_bytes_wasm(&mut caller, &mac)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256_bytes en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_codificar",
                |mut caller: Caller<'_, EstadoTurbo>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                    let hex = crate::cripto::hex_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hex_codificar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_decodificar",
                |mut caller: Caller<'_, EstadoTurbo>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&mut caller, txt_ptr);
                    match crate::cripto::hex_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando hex_decodificar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_codificar",
                |mut caller: Caller<'_, EstadoTurbo>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                    let b64 = crate::cripto::base64_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64_codificar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_decodificar",
                |mut caller: Caller<'_, EstadoTurbo>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&mut caller, txt_ptr);
                    match crate::cripto::base64_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64_decodificar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_codificar",
                |mut caller: Caller<'_, EstadoTurbo>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                    let b64 = crate::cripto::base64url_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64url_codificar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_decodificar",
                |mut caller: Caller<'_, EstadoTurbo>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&mut caller, txt_ptr);
                    match crate::cripto::base64url_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64url_decodificar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "aleatorio_bytes",
                |mut caller: Caller<'_, EstadoTurbo>, n: i64| -> i32 {
                    match crate::cripto::aleatorio_bytes(n) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando aleatorio_bytes en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "uuid_v4",
                |mut caller: Caller<'_, EstadoTurbo>| -> i32 {
                    match crate::cripto::uuid_v4() {
                        Ok(u) => escribir_texto_wasm(&mut caller, &u),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando uuid_v4 en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "comparar_constante",
                |mut caller: Caller<'_, EstadoTurbo>, a_ptr: i32, b_ptr: i32| -> i32 {
                    let a = leer_bytes_wasm(&mut caller, a_ptr);
                    let b = leer_bytes_wasm(&mut caller, b_ptr);
                    if crate::cripto::comparar_constante(&a, &b) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando comparar_constante en Cranelift: {}", e))?;
    }

    if caps.base_datos {
        linker
            .func_wrap(
                "lux",
                "db_abrir",
                |mut caller: Caller<'_, EstadoTurbo>, ruta_ptr: i32| -> i64 {
                    let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_abrir' requiere 'pide base_datos'",
                        );
                        return -1;
                    }
                    let permitidas = caller.data().rutas_base_datos.clone();
                    let libre = caller.data().base_datos_libre;
                    match caller.data_mut().bd.abrir(&ruta, &permitidas, libre) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_abrir en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ejecutar",
                |mut caller: Caller<'_, EstadoTurbo>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i64 {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_ejecutar' requiere 'pide base_datos'",
                        );
                        return -1;
                    }
                    let sql = leer_texto_wasm(&mut caller, sql_ptr);
                    let params = leer_lista_textos_wasm(&mut caller, params_ptr);
                    match caller.data_mut().bd.ejecutar(db_id, &sql, &params) {
                        Ok(n) => n,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ejecutar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar",
                |mut caller: Caller<'_, EstadoTurbo>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_consultar' requiere 'pide base_datos'",
                        );
                        return 0;
                    }
                    let sql = leer_texto_wasm(&mut caller, sql_ptr);
                    let params = leer_lista_textos_wasm(&mut caller, params_ptr);
                    match caller.data_mut().bd.consultar(db_id, &sql, &params) {
                        Ok(json) => escribir_texto_wasm(&mut caller, &json),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar_uno",
                |mut caller: Caller<'_, EstadoTurbo>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_consultar_uno' requiere 'pide base_datos'",
                        );
                        return 0;
                    }
                    let sql = leer_texto_wasm(&mut caller, sql_ptr);
                    let params = leer_lista_textos_wasm(&mut caller, params_ptr);
                    match caller.data_mut().bd.consultar_uno(db_id, &sql, &params) {
                        Ok(fila) => {
                            let pares: Vec<(&str, &str)> =
                                fila.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar_uno en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ultimo_id",
                |mut caller: Caller<'_, EstadoTurbo>, db_id: i64| -> i64 {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_ultimo_id' requiere 'pide base_datos'",
                        );
                        return -1;
                    }
                    match caller.data().bd.ultimo_id(db_id) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ultimo_id en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_iniciar",
                |mut caller: Caller<'_, EstadoTurbo>, db_id: i64| {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_iniciar' requiere 'pide base_datos'",
                        );
                        return;
                    }
                    if let Err(e) = caller.data_mut().bd.iniciar(db_id) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_iniciar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_confirmar",
                |mut caller: Caller<'_, EstadoTurbo>, db_id: i64| {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_confirmar' requiere 'pide base_datos'",
                        );
                        return;
                    }
                    if let Err(e) = caller.data_mut().bd.confirmar(db_id) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_confirmar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_revertir",
                |mut caller: Caller<'_, EstadoTurbo>, db_id: i64| {
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_revertir' requiere 'pide base_datos'",
                        );
                        return;
                    }
                    if let Err(e) = caller.data_mut().bd.revertir(db_id) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_revertir en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_cerrar",
                |mut caller: Caller<'_, EstadoTurbo>, db_id: i64| {
                    if !caller.data().caps.base_datos {
                        return;
                    }
                    caller.data_mut().bd.cerrar(db_id);
                },
            )
            .map_err(|e| format!("Error enlazando db_cerrar en Cranelift: {}", e))?;
    }

    super::turbo_red::registrar_hostcalls_red_turbo(linker, caps)?;
    super::turbo_estado::registrar_hostcalls_estado_turbo(linker, caps)?;
    super::turbo_kernel::registrar_hostcalls_kernel_turbo(linker, caps)?;
    super::turbo_luxnet::registrar_hostcalls_luxnet_turbo(linker, caps)?;
    super::turbo_integracion::registrar_hostcalls_integracion_turbo(linker, caps)?;

    Ok(())
}

fn verificar_imports_soportados(module: &Module, caps: &Capacidades) -> Result<(), String> {
    for imp in module.imports() {
        let soportado = match (imp.module(), imp.name()) {
            ("wasi_snapshot_preview1", "fd_write") => caps.consola,
            ("wasi_snapshot_preview1", "fd_read") => caps.teclado,
            ("wasi_snapshot_preview1", "clock_time_get") => caps.tiempo,
            ("lux", "ahora_ms" | "dormir" | "tarea_cada" | "tarea_detener") => caps.tiempo,
            ("lux", "argumentos" | "ejecutar_comando" | "ejecutar_shell") => caps.sistema,
            ("lux", "var_entorno") => caps.entorno,
            (
                "lux",
                "leer_archivo" | "escribir_archivo" | "agregar_archivo" | "existe_archivo"
                | "borrar_archivo" | "crear_carpeta" | "listar_carpeta" | "leer_bytes"
                | "escribir_bytes" | "info_archivo",
            ) => caps.archivos,
            (
                "lux",
                "sha256"
                | "sha256_bytes"
                | "hmac_sha256"
                | "hmac_sha256_bytes"
                | "hex_codificar"
                | "hex_decodificar"
                | "base64_codificar"
                | "base64_decodificar"
                | "base64url_codificar"
                | "base64url_decodificar"
                | "aleatorio_bytes"
                | "uuid_v4"
                | "comparar_constante",
            ) => caps.cripto,
            (
                "lux",
                "db_abrir" | "db_ejecutar" | "db_consultar" | "db_consultar_uno" | "db_ultimo_id"
                | "db_iniciar" | "db_confirmar" | "db_revertir" | "db_cerrar",
            ) => caps.base_datos,
            (
                "lux",
                "ws_conectar"
                | "ws_escuchar"
                | "ws_puerto"
                | "ws_aceptar"
                | "ws_enviar"
                | "ws_recibir"
                | "ws_enviar_bytes"
                | "ws_recibir_bytes"
                | "ws_cerrar"
                | "tcp_escuchar"
                | "tcp_puerto"
                | "tcp_aceptar"
                | "tcp_conectar"
                | "tcp_leer"
                | "tcp_escribir"
                | "tcp_timeout"
                | "tcp_cerrar"
                | "tcp_puente"
                | "ws_puente_tcp"
                | "tls_conectar"
                | "tls_aceptar"
                | "http_obtener"
                | "http_enviar"
                | "http_enviar_timeout"
                | "http_peticion"
                | "http_peticion_timeout"
                | "http_peticion_bytes"
                | "http_peticion_bytes_timeout"
                | "http_escuchar"
                | "http_puerto"
                | "http_aceptar"
                | "http_responder"
                | "http_cerrar"
                | "red_filtrar_con"
                | "red_filtro_estadisticas"
                | "firewall_contar"
                | "firewall_banear"
                | "http_servir_con"
                | "http_servir_detener"
                | "http_workers_estadisticas"
                | "red_enrutar_con"
                | "red_enrutador_estadisticas"
                | "enrutador_balancear"
                | "enrutador_sni"
                | "enrutador_sano"
                | "enrutador_detener"
                | "http_cache_activar"
                | "http_responder_cache"
                | "cache_invalidar"
                | "cache_invalidar_prefijo"
                | "http_cache_estadisticas"
                | "traza_otlp_enviar"
                | "mqtt_conectar"
                | "mqtt_publicar"
                | "mqtt_publicar_opciones"
                | "mqtt_suscribir"
                | "mqtt_desuscribir"
                | "mqtt_recibir"
                | "mqtt_ping"
                | "mqtt_cerrar"
                | "mqtt_conectar_opciones"
                | "mqtt_reconectar",
            ) => caps.red,
            ("lux", "https_escuchar" | "tls_escuchar") => caps.red && caps.archivos,

            (
                "lux",
                "estado_guardar"
                | "estado_leer"
                | "estado_existe"
                | "estado_borrar"
                | "kv_poner"
                | "kv_obtener"
                | "kv_incrementar"
                | "kv_cas"
                | "kv_borrar"
                | "kv_estadisticas"
                | "cola_crear"
                | "cola_enviar"
                | "cola_consumir_con"
                | "cola_dlq_leer"
                | "cola_estadisticas"
                | "metricas_prometheus"
                | "recarga_pendiente",
            ) => caps.estado,
            ("lux", "enjambre_migrar") => caps.estado && caps.red,
            (
                "lux",
                "kernel_mi_pid"
                | "kernel_lanzar"
                | "kernel_detener"
                | "kernel_recargar"
                | "kernel_montar"
                | "kernel_desmontar"
                | "kernel_enviar"
                | "kernel_recibir"
                | "kernel_llamar"
                | "kernel_abrir"
                | "kernel_cerrar"
                | "kernel_enviar_id"
                | "kernel_llamar_id"
                | "kernel_responder"
                | "kernel_mem_crear"
                | "kernel_mem_otorgar"
                | "kernel_mem_escribir"
                | "kernel_mem_leer"
                | "kernel_mem_liberar"
                | "kernel_mem_otorgar_modo"
                | "kernel_mem_presentar"
                | "kernel_mem_esperar"
                | "kernel_mem_delta"
                | "kernel_inspeccionar",
            ) => caps.kernel,
            (
                "lux",
                "luxnet_mi_id"
                | "luxnet_escuchar"
                | "luxnet_puerto"
                | "luxnet_aceptar"
                | "luxnet_conectar"
                | "luxnet_enviar"
                | "luxnet_recibir"
                | "luxnet_responder"
                | "luxnet_emitir"
                | "luxnet_recibir_respuesta"
                | "luxnet_cuerpo_bytes"
                | "luxnet_cerrar"
                | "luxnet_sala_unir"
                | "luxnet_sala_salir"
                | "luxnet_sala_difundir"
                | "luxnet_sala_recibir"
                | "luxnet_sala_contar",
            ) => caps.luxnet,
            (
                "lux",
                "puente_disponible"
                | "puente_ejecutar"
                | "puente_lanzar"
                | "puente_lanzar_politica"
                | "puente_llamar"
                | "puente_detener"
                | "puente_estado",
            ) => caps.puente,
            (
                "lux",
                "docker_ping" | "docker_listar" | "docker_ejecutar" | "docker_logs"
                | "docker_detener",
            ) => caps.docker,
            ("lux", "cronos_elegir" | "cronos_exigir" | "cronos_puntuar" | "cronos_universo") => {
                caps.cronos
            }
            _ => false,
        };
        if !soportado {
            return Err(format!(
                "Import '{}.{}' no soportado o no autorizado por 'pide' en motor Cranelift turbo",
                imp.module(),
                imp.name()
            ));
        }
    }
    Ok(())
}

/// Compila un módulo WASM (crudo o `LXZ1`) a código máquina nativo Cranelift AOT,
/// enlaza sus capacidades `pide` en un sobre `LXA1` y lo comprime en `LXZ1` con Zstd + SHA-256.
pub fn precompilar_aot_lxz1_con_caps(
    wasm_o_lxz1: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
    nivel_zstd: i32,
) -> Result<(Vec<u8>, EstadisticasCompresion), String> {
    let wasm = descomprimir_wasm_si_lxz1(wasm_o_lxz1)?;
    let consume_fuel = limites.max_combustible > 0;
    let engine = construir_engine_cranelift_con_fuel(consume_fuel)?;
    let aot_bytes = engine
        .precompile_module(&wasm)
        .map_err(|e| format!("Error precompilando módulo con Cranelift AOT: {}", e))?;
    let envuelto = envolver_lxa1(&aot_bytes, caps, consume_fuel)?;
    let contenedor = comprimir_lxz1(&envuelto, TipoPayloadLxz::AotCranelift, nivel_zstd)?;
    let stats = EstadisticasCompresion::calcular(aot_bytes.len(), contenedor.len());
    Ok((contenedor, stats))
}

/// Versión simplificada que precompila sin metadatos extra de capacidades (usa capacidades vacías).
pub fn precompilar_aot_lxz1(
    wasm_o_lxz1: &[u8],
    limites: LimitesEjecucion,
    nivel_zstd: i32,
) -> Result<(Vec<u8>, EstadisticasCompresion), String> {
    precompilar_aot_lxz1_con_caps(wasm_o_lxz1, &Capacidades::default(), limites, nivel_zstd)
}

/// Valida integridad SHA-256 de un artefacto `LXZ1` AOT y extrae sus capacidades `pide`.
pub fn inspeccionar_aot_lxz1(contenedor: &[u8]) -> Result<Capacidades, String> {
    inspeccionar_metadatos_aot_lxz1(contenedor).map(|m| m.caps)
}

struct ModuloCargado {
    engine: Engine,
    module: Module,
    consume_fuel: bool,
    wasm_bytes: Option<Vec<u8>>,
}

fn cargar_engine_y_modulo(
    payload: &[u8],
    limites: LimitesEjecucion,
) -> Result<ModuloCargado, String> {
    if es_lxz1(payload) {
        let cab = leer_cabecera_lxz1(payload)?;
        match cab.tipo {
            TipoPayloadLxz::Wasm => {
                let (_, wasm) = descomprimir_lxz1(payload)?;
                let consume_fuel = limites.max_combustible > 0;
                let engine = construir_engine_cranelift_con_fuel(consume_fuel)?;
                let module = Module::from_binary(&engine, &wasm)
                    .map_err(|e| format!("Error compilando WASM con Cranelift JIT: {}", e))?;
                Ok(ModuloCargado {
                    engine,
                    module,
                    consume_fuel,
                    wasm_bytes: Some(wasm),
                })
            }
            TipoPayloadLxz::AotCranelift => {
                let (_, datos) = descomprimir_lxz1(payload)?;
                let (consume_fuel_aot, aot_bytes) = match desenvolver_lxa1(&datos)? {
                    Some(sobre) => (sobre.consume_fuel, sobre.aot_bytes),
                    None => (limites.max_combustible > 0, datos.as_slice()),
                };
                if limites.max_combustible > 0 && !consume_fuel_aot {
                    return Err(
                        "El artefacto AOT fue compilado sin soporte de combustible y no puede ejecutar con --max-pasos activo"
                            .to_string(),
                    );
                }
                let engine = construir_engine_cranelift_con_fuel(consume_fuel_aot)?;
                // SAFETY: `descomprimir_lxz1` ya validó el mágico `LXZ1`, el tipo `AotCranelift`,
                // el tamaño exacto descomprimido y la firma SHA-256 en tiempo constante. Esta ruta
                // solo debe cargar artefactos AOT confiables generados por la misma versión de
                // `wasmtime` y arquitectura del host.
                let module = unsafe { Module::deserialize(&engine, aot_bytes) }
                    .map_err(|e| format!("Error deserializando artefacto Cranelift AOT: {}", e))?;
                Ok(ModuloCargado {
                    engine,
                    module,
                    consume_fuel: consume_fuel_aot,
                    wasm_bytes: None,
                })
            }
            TipoPayloadLxz::Generico => Err(
                "El contenedor LXZ1 es de tipo Generico y no es ejecutable en Cranelift"
                    .to_string(),
            ),
        }
    } else {
        let consume_fuel = limites.max_combustible > 0;
        let engine = construir_engine_cranelift_con_fuel(consume_fuel)?;
        let module = Module::from_binary(&engine, payload)
            .map_err(|e| format!("Error compilando módulo WASM con Cranelift JIT: {}", e))?;
        Ok(ModuloCargado {
            engine,
            module,
            consume_fuel,
            wasm_bytes: Some(payload.to_vec()),
        })
    }
}

fn ejecutar_modulo_interno(
    payload: &[u8],
    caps: &Capacidades,
    prog_args: Vec<String>,
    entrada_simulada: Option<Vec<u8>>,
    cfg_exec: ConfigEjecucion,
    capturar: bool,
) -> Result<Option<String>, String> {
    let limites = cfg_exec.limites;
    let ModuloCargado {
        engine,
        module,
        consume_fuel,
        wasm_bytes,
    } = cargar_engine_y_modulo(payload, limites)?;
    verificar_imports_soportados(&module, caps)?;

    let mut linker = Linker::new(&engine);
    registrar_hostcalls_turbo(&mut linker, caps)?;

    let rutas_archivos = if caps.archivos_libre {
        Vec::new()
    } else {
        caps.rutas_archivos.clone()
    };
    let vars_entorno = if caps.entorno_libre {
        Vec::new()
    } else {
        caps.vars_entorno.clone()
    };
    let comandos_sistema = if caps.sistema_libre {
        Vec::new()
    } else {
        caps.comandos_sistema.clone()
    };

    let mut estado = EstadoTurbo {
        limites: construir_limites_turbo(limites.max_memoria_bytes),
        salida_capturada: capturar.then(Vec::new),
        entrada_simulada: entrada_simulada.map(|d| (d, 0)),
        caps: caps.clone(),
        args: prog_args,
        entorno_proyecto: cfg_exec.entorno,
        rutas_archivos,
        vars_entorno,
        comandos_sistema,
        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        destinos_red: caps.destinos_red.clone(),
        red: crate::red::GestorRed::default(),
        mqtt: crate::mqtt::GestorMqtt::default(),
        wasm_actual: wasm_bytes,
        estado_persistente: std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
        pools_workers: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        enrutadores: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        kv: std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
        caches_http: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        colas: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        tareas_cron: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        fondo_activos: Vec::new(),
        nucleo: crate::kernel::NucleoLux::por_defecto(),
        kernel_pid: 0,
        hotswap_arranque: None,
        luxnet: crate::lxp::GestorLuxNet::por_defecto(),
        puente: crate::puente::GestorPuente::nuevo(),
        cronos: None,
        max_memoria_bytes: limites.max_memoria_bytes,
        max_combustible: limites.max_combustible,
    };
    let es_raiz_kernel = caps.kernel && estado.kernel_pid == 0;
    if es_raiz_kernel {
        if let Ok(pid) = estado.nucleo.registrar_proceso(
            None,
            "lux://proc/init",
            caps.clone(),
            limites.max_combustible,
            crate::kernel::PoliticaReinicio::Nunca,
        ) {
            let _ = estado
                .nucleo
                .actualizar_estado(pid, crate::kernel::EstadoProceso::Ejecutando);
            estado.kernel_pid = pid;
        }
    }

    let mut store = Store::new(&engine, estado);
    store.limiter(|e| &mut e.limites);
    if consume_fuel {
        let fuel = if limites.max_combustible > 0 {
            limites.max_combustible
        } else {
            u64::MAX
        };
        store
            .set_fuel(fuel)
            .map_err(|e| format!("Error configurando combustible en Cranelift: {}", e))?;
    }

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| format!("Error instanciando módulo en Cranelift: {}", e))?;

    let entrada = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .or_else(|_| instance.get_typed_func::<(), ()>(&mut store, "main"))
        .map_err(|e| format!("El módulo no exporta '_start' ni 'main': {}", e))?;

    let mut error_final: Option<String> = None;
    if let Err(err) = entrada.call(&mut store, ()) {
        if let Some(msg) = leer_error_no_capturado(&mut store, &instance) {
            error_final = Some(format!("Error no capturado: {}", msg));
        } else if matches!(err.downcast_ref::<Trap>(), Some(Trap::OutOfFuel)) {
            error_final = Some(format!(
                "Límite de pasos agotado en motor Cranelift ({} pasos)",
                limites.max_combustible
            ));
        } else {
            error_final = Some(format!("Error ejecutando módulo en Cranelift: {}", err));
        }
    } else if let Some(msg) = leer_error_no_capturado(&mut store, &instance) {
        error_final = Some(format!("Error no capturado: {}", msg));
    }

    let pid_actual = store.data().kernel_pid;
    if pid_actual > 0 && limites.max_combustible > 0 {
        if let Ok(restante) = store.get_fuel() {
            store
                .data()
                .nucleo
                .registrar_fuel(pid_actual, limites.max_combustible.saturating_sub(restante));
        }
    }
    let mut estado_final = store.into_data();
    estado_final.mqtt.cerrar_todos();
    if es_raiz_kernel && estado_final.kernel_pid > 0 {
        estado_final
            .nucleo
            .detener_todos_activos_excepto(estado_final.kernel_pid);
        let estado_cierre = match error_final {
            Some(ref e) => crate::kernel::EstadoProceso::Fallido(e.clone()),
            None => crate::kernel::EstadoProceso::Terminado,
        };
        let _ = estado_final
            .nucleo
            .finalizar_proceso(estado_final.kernel_pid, estado_cierre);
    }

    if let Some(err_msg) = error_final {
        return Err(err_msg);
    }

    if capturar {
        let bytes = estado_final.salida_capturada.take().unwrap_or_default();
        let texto = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Some(texto))
    } else {
        Ok(None)
    }
}

pub fn ejecutar_turbo_con_config(
    payload: &[u8],
    caps: &Capacidades,
    prog_args: Vec<String>,
    cfg_exec: ConfigEjecucion,
) -> Result<(), String> {
    ejecutar_modulo_interno(payload, caps, prog_args, None, cfg_exec, false)?;
    Ok(())
}

pub fn ejecutar_turbo_capturado_con_config(
    payload: &[u8],
    caps: &Capacidades,
    prog_args: Vec<String>,
    cfg_exec: ConfigEjecucion,
) -> Result<String, String> {
    Ok(
        ejecutar_modulo_interno(payload, caps, prog_args, None, cfg_exec, true)?
            .unwrap_or_default(),
    )
}

#[allow(dead_code)]
pub fn ejecutar_turbo_capturado_con_entrada(
    payload: &[u8],
    caps: &Capacidades,
    prog_args: Vec<String>,
    entrada: &str,
    cfg_exec: ConfigEjecucion,
) -> Result<String, String> {
    Ok(ejecutar_modulo_interno(
        payload,
        caps,
        prog_args,
        Some(entrada.as_bytes().to_vec()),
        cfg_exec,
        true,
    )?
    .unwrap_or_default())
}

#[allow(dead_code)]
pub fn ejecutar_turbo(
    payload: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
) -> Result<(), String> {
    ejecutar_turbo_con_config(
        payload,
        caps,
        Vec::new(),
        ConfigEjecucion {
            limites,
            entorno: BTreeMap::new(),
        },
    )
}

#[allow(dead_code)]
pub fn ejecutar_turbo_capturado(
    payload: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
) -> Result<String, String> {
    ejecutar_turbo_capturado_con_config(
        payload,
        caps,
        Vec::new(),
        ConfigEjecucion {
            limites,
            entorno: BTreeMap::new(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compilar_fuente;
    use crate::compresion::NIVEL_ZSTD_DEFECTO;
    use crate::ejecutor::{
        ejecutar_wasm_capturado_con_config, ejecutar_wasm_capturado_con_limites,
    };
    use std::fs;
    use std::time::Instant;

    #[test]
    fn test_turbo_cranelift_vs_wasmi_y_aot_zstd() {
        let codigo = r#"
pide consola
funcion suma_pesada(n: entero) -> entero {
    sea acc = 0
    sea i = 1
    mientras i <= n {
        acc = (acc + (i * 31) ^ (i * 17)) % 1000000007
        i += 1
    }
    retorna acc
}
muestra suma_pesada(400000)
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar programa Lux");
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        let t_wasmi = Instant::now();
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm, &caps, vec![], "", limites)
            .expect("wasmi debe ejecutar");
        let dt_wasmi = t_wasmi.elapsed();

        let t_jit = Instant::now();
        let out_jit =
            ejecutar_turbo_capturado(&wasm, &caps, limites).expect("Cranelift JIT debe ejecutar");
        let dt_jit = t_jit.elapsed();

        let (aot_lxz1, stats_aot) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO)
                .expect("debe precompilar AOT y comprimir con Zstd");
        let caps_rec = inspeccionar_aot_lxz1(&aot_lxz1).expect("debe extraer capacidades LXA1");
        assert_eq!(caps_rec, caps);

        let t_aot = Instant::now();
        let out_aot = ejecutar_turbo_capturado(&aot_lxz1, &caps_rec, limites)
            .expect("Cranelift AOT+Zstd debe ejecutar");
        let dt_aot = t_aot.elapsed();

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);

        let speedup_aot = dt_wasmi.as_secs_f64() / dt_aot.as_secs_f64().max(1e-9);
        println!(
            "[BENCH Lux 400k iter] wasmi={:.2}ms | Cranelift JIT={:.2}ms | Cranelift AOT+Zstd={:.2}ms (speedup AOT: {:.1}x)",
            dt_wasmi.as_secs_f64() * 1000.0,
            dt_jit.as_secs_f64() * 1000.0,
            dt_aot.as_secs_f64() * 1000.0,
            speedup_aot
        );
        println!(
            "[AOT+Zstd] WASM={} B | Cranelift AOT crudo={} B -> LXZ1={} B (ahorro AOT {:.1}%)",
            wasm.len(),
            stats_aot.bytes_originales,
            stats_aot.bytes_comprimidos,
            stats_aot.ahorro_porcentaje
        );
    }

    #[test]
    fn test_turbo_respeta_combustible_y_rechaza_aot_corrupto() {
        let codigo = r#"
pide consola
sea i = 0
mientras i >= 0 {
    i += 1
}
muestra i
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar bucle infinito");
        let limites = LimitesEjecucion {
            max_memoria_bytes: 16 * 1024 * 1024,
            max_combustible: 50_000,
        };
        let err = ejecutar_turbo_capturado(&wasm, &caps, limites).unwrap_err();
        assert!(err.contains("Límite de pasos agotado"), "{}", err);

        let (mut aot_lxz1, _) = precompilar_aot_lxz1(&wasm, limites, 3).unwrap();
        let idx = aot_lxz1.len() - 1;
        aot_lxz1[idx] ^= 0x5A;
        let err_corr = ejecutar_turbo_capturado(&aot_lxz1, &caps, limites).unwrap_err();
        assert!(
            err_corr.contains("SHA-256")
                || err_corr.contains("Zstd")
                || err_corr.contains("Integridad"),
            "{}",
            err_corr
        );
    }

    #[test]
    fn test_turbo_argumentos_entorno_y_archivos_paridad_wasmi_jit_aot() {
        let base = std::env::temp_dir().join(format!("lux_turbo_hostcalls_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let base_str = base.to_string_lossy().replace('\\', "/");

        let codigo = format!(
            r#"
pide consola
pide sistema
pide entorno "APP_MODO"
pide archivos "{base}"

sea args = argumentos()
muestra "args=" + a_texto(longitud(args)) + ":" + args[0] + "," + args[1]
muestra "env=" + var_entorno("APP_MODO")

sea sub = "{base}/sub"
sea f = "{base}/sub/notas.txt"
sea b = "{base}/sub/bin.dat"
crear_carpeta(sub)
escribir_archivo(f, "hola ")
agregar_archivo(f, "cranelift")
muestra "existe=" + a_texto(existe_archivo(f))
muestra "contenido=" + leer_archivo(f)

sea meta = info_archivo(f)
muestra "meta=" + meta["existe"] + "|" + meta["tipo"] + "|" + meta["tamano"]

escribir_bytes(b, a_bytes("LUX!"))
muestra "bytes=" + a_texto(leer_bytes(b))

sea entradas = listar_carpeta(sub)
muestra "lista_n=" + a_texto(longitud(entradas))
muestra "borrado=" + a_texto(borrar_archivo(f))
muestra "borrado_b=" + a_texto(borrar_archivo(b))
"#,
            base = base_str
        );

        let (wasm, caps) = compilar_fuente(&codigo).expect("debe compilar hostcalls turbo");
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };
        let mut env_map = BTreeMap::new();
        env_map.insert("APP_MODO".to_string(), "produccion".to_string());
        let cfg = ConfigEjecucion {
            limites,
            entorno: env_map,
        };
        let prog_args = vec!["--rapido".to_string(), "42".to_string()];

        let out_wasmi =
            ejecutar_wasm_capturado_con_config(&wasm, &caps, prog_args.clone(), "", cfg.clone())
                .expect("wasmi debe ejecutar hostcalls");

        let out_jit =
            ejecutar_turbo_capturado_con_config(&wasm, &caps, prog_args.clone(), cfg.clone())
                .expect("Cranelift JIT debe ejecutar hostcalls");

        let (aot_lxz1, _) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO)
                .expect("debe precompilar AOT con hostcalls");
        let caps_aot = inspeccionar_aot_lxz1(&aot_lxz1).unwrap();
        let out_aot = ejecutar_turbo_capturado_con_config(&aot_lxz1, &caps_aot, prog_args, cfg)
            .expect("Cranelift AOT debe ejecutar hostcalls");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(out_jit.contains("args=2:--rapido,42"), "{}", out_jit);
        assert!(out_jit.contains("env=produccion"), "{}", out_jit);
        assert!(out_jit.contains("contenido=hola cranelift"), "{}", out_jit);
        assert!(out_jit.contains("meta=verdadero|archivo|14"), "{}", out_jit);
        assert!(out_jit.contains("bytes=LUX!"), "{}", out_jit);
        assert!(out_jit.contains("lista_n=2"), "{}", out_jit);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_turbo_respeta_sandbox_pide_entorno_y_archivos() {
        let base_ok = std::env::temp_dir().join(format!("lux_turbo_sbx_ok_{}", std::process::id()));
        let base_fuera =
            std::env::temp_dir().join(format!("lux_turbo_sbx_fuera_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base_ok);
        let _ = fs::remove_dir_all(&base_fuera);
        fs::create_dir_all(&base_ok).unwrap();
        fs::create_dir_all(&base_fuera).unwrap();
        let secreto = base_fuera.join("secreto.txt");
        fs::write(&secreto, "NO_LEER").unwrap();

        let limites = LimitesEjecucion::desde_entorno();

        // 1. Variable de entorno fuera de la lista blanca
        let cod_env = r#"
pide consola
pide entorno "PERMITIDA"
muestra var_entorno("BLOQUEADA")
"#;
        let (wasm_env, caps_env) = compilar_fuente(cod_env).unwrap();
        let mut mapa = BTreeMap::new();
        mapa.insert("BLOQUEADA".to_string(), "secreto".to_string());
        let err_env = ejecutar_turbo_capturado_con_config(
            &wasm_env,
            &caps_env,
            vec![],
            ConfigEjecucion {
                limites,
                entorno: mapa,
            },
        )
        .unwrap_err();
        assert!(err_env.contains("permiso denegado"), "{}", err_env);

        // 2. Ruta de archivo fuera del directorio autorizado por pide archivos
        let cod_fs = format!(
            r#"
pide consola
pide archivos "{ok}"
muestra leer_archivo("{fuera}")
"#,
            ok = base_ok.to_string_lossy().replace('\\', "/"),
            fuera = secreto.to_string_lossy().replace('\\', "/"),
        );
        let (wasm_fs, caps_fs) = compilar_fuente(&cod_fs).unwrap();
        let err_fs = ejecutar_turbo_capturado(&wasm_fs, &caps_fs, limites).unwrap_err();
        assert!(
            err_fs.contains("permiso denegado") || err_fs.contains("Error no capturado"),
            "{}",
            err_fs
        );

        // 3. Error de permiso capturable con intenta / atrapa
        let cod_atrapa = format!(
            r#"
pide consola
pide archivos "{ok}"
intentar {{
    leer_archivo("{fuera}")
    muestra "NO_DEBE"
}} capturar e {{
    muestra "ATRAPADO:" + e
}}
"#,
            ok = base_ok.to_string_lossy().replace('\\', "/"),
            fuera = secreto.to_string_lossy().replace('\\', "/"),
        );
        let (wasm_atrapa, caps_atrapa) = compilar_fuente(&cod_atrapa).unwrap();
        let out_atrapa = ejecutar_turbo_capturado(&wasm_atrapa, &caps_atrapa, limites)
            .expect("intenta/atrapa debe capturar el permiso denegado");
        assert!(out_atrapa.contains("ATRAPADO:"), "{}", out_atrapa);
        assert!(!out_atrapa.contains("NO_DEBE"), "{}", out_atrapa);

        // 4. Revocar capacidad 'sistema' bloquea 'argumentos()' antes de instanciar
        let cod_args = "pide consola\npide sistema\nmuestra longitud(argumentos())\n";
        let (wasm_args, mut caps_args) = compilar_fuente(cod_args).unwrap();
        caps_args.sistema = false;
        let err_args = ejecutar_turbo_capturado(&wasm_args, &caps_args, limites).unwrap_err();
        assert!(
            err_args.contains("no autorizado por 'pide'")
                && (err_args.contains("lux.argumentos")
                    || err_args.contains("lux.ejecutar_comando")
                    || err_args.contains("lux.ejecutar_shell")),
            "{}",
            err_args
        );

        let _ = fs::remove_dir_all(&base_ok);
        let _ = fs::remove_dir_all(&base_fuera);
    }

    #[test]
    fn test_turbo_sistema_comando_shell_y_tiempo_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        // 0. Capa estática: el verificador rechaza ejecutar_shell con pide sistema restringido
        let err_estatico = compilar_fuente(
            "pide consola\npide sistema \"echo\"\nmuestra ejecutar_shell(\"echo no\")\n",
        )
        .unwrap_err();
        assert!(err_estatico.contains("ejecutar_shell"), "{}", err_estatico);

        // 1. Lista blanca estricta: permite 'echo', bloquea 'uname' y valida ahora_ms/dormir
        let cod_restringido = r#"
pide consola
pide sistema "echo"
pide tiempo

sea t0 = ahora_ms()
dormir(20)
sea t1 = ahora_ms()
muestra "delta_ok=" + a_texto((t1 - t0) >= 15)
muestra "epoch_ok=" + a_texto(t0 > 1700000000000)

sea sal = ejecutar_comando("echo", ["hola", "cranelift"])
muestra "cmd=" + sal

intentar {
    ejecutar_comando("uname", [])
    muestra "CMD_NO_DEBE"
} capturar e {
    muestra "CMD_BLOQ:" + e
}
"#;
        let (wasm_r, caps_r) =
            compilar_fuente(cod_restringido).expect("debe compilar programa sistema+tiempo");

        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm_r, &caps_r, vec![], "", limites)
            .expect("wasmi debe ejecutar sistema restringido + tiempo");
        let out_jit = ejecutar_turbo_capturado(&wasm_r, &caps_r, limites)
            .expect("Cranelift JIT debe ejecutar sistema restringido + tiempo");

        let (aot_r, _) =
            precompilar_aot_lxz1_con_caps(&wasm_r, &caps_r, limites, NIVEL_ZSTD_DEFECTO)
                .expect("debe precompilar AOT sistema+tiempo");
        let caps_aot_r = inspeccionar_aot_lxz1(&aot_r).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot_r, &caps_aot_r, limites)
            .expect("Cranelift AOT debe ejecutar sistema restringido + tiempo");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(out_jit.contains("delta_ok=verdadero"), "{}", out_jit);
        assert!(out_jit.contains("epoch_ok=verdadero"), "{}", out_jit);
        assert!(out_jit.contains("cmd=hola cranelift"), "{}", out_jit);
        assert!(out_jit.contains("CMD_BLOQ:permiso denegado"), "{}", out_jit);
        assert!(!out_jit.contains("CMD_NO_DEBE"), "{}", out_jit);

        // 2. 'pide sistema' libre permite ejecutar_shell con paridad wasmi / JIT / AOT
        let cod_shell = r#"
pide consola
pide sistema
muestra "sh=" + ejecutar_shell("echo shell_ok_123")
"#;
        let (wasm_s, caps_s) = compilar_fuente(cod_shell).expect("debe compilar shell libre");
        let out_sh_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_s, &caps_s, vec![], "", limites)
                .expect("wasmi debe ejecutar shell");
        let out_sh_jit = ejecutar_turbo_capturado(&wasm_s, &caps_s, limites)
            .expect("Cranelift JIT debe ejecutar shell");

        let (aot_s, _) =
            precompilar_aot_lxz1_con_caps(&wasm_s, &caps_s, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_s = inspeccionar_aot_lxz1(&aot_s).unwrap();
        let out_sh_aot = ejecutar_turbo_capturado(&aot_s, &caps_aot_s, limites)
            .expect("Cranelift AOT debe ejecutar shell");

        assert_eq!(out_sh_wasmi, out_sh_jit);
        assert_eq!(out_sh_wasmi, out_sh_aot);
        assert!(out_sh_jit.contains("sh=shell_ok_123"), "{}", out_sh_jit);

        // 2b. Defensa en profundidad en runtime: ejecutar wasm_s con capacidades restringidas
        let mut caps_sh_restringida = caps_s.clone();
        caps_sh_restringida.sistema_libre = false;
        caps_sh_restringida.comandos_sistema = vec!["echo".to_string()];
        let err_sh_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_s, &caps_sh_restringida, vec![], "", limites)
                .unwrap_err();
        let err_sh_turbo =
            ejecutar_turbo_capturado(&wasm_s, &caps_sh_restringida, limites).unwrap_err();
        assert_eq!(err_sh_wasmi, err_sh_turbo);
        assert!(
            err_sh_turbo.contains("permiso denegado"),
            "{}",
            err_sh_turbo
        );

        // 3. Revocar 'pide tiempo' bloquea antes de instanciar
        let mut caps_sin_tiempo = caps_r.clone();
        caps_sin_tiempo.tiempo = false;
        let err_t = ejecutar_turbo_capturado(&wasm_r, &caps_sin_tiempo, limites).unwrap_err();
        assert!(err_t.contains("no autorizado por 'pide'"), "{}", err_t);
    }

    #[test]
    fn test_turbo_teclado_y_cripto_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };
        let cfg = ConfigEjecucion {
            limites,
            entorno: BTreeMap::new(),
        };

        // 1. Teclado (WASI fd_read): leer() + leer_todo() con entrada simulada
        let cod_teclado = r#"
pide consola
pide teclado
sea l1 = leer()
sea resto = leer_todo()
muestra "l1=" + l1
muestra "resto=" + resto
"#;
        let (wasm_t, caps_t) = compilar_fuente(cod_teclado).expect("debe compilar teclado");
        let entrada_sim = "primera linea\nsegunda linea\ntercera";

        let out_t_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_t, &caps_t, vec![], entrada_sim, limites)
                .expect("wasmi debe ejecutar teclado");
        let out_t_jit = ejecutar_turbo_capturado_con_entrada(
            &wasm_t,
            &caps_t,
            vec![],
            entrada_sim,
            cfg.clone(),
        )
        .expect("Cranelift JIT debe ejecutar teclado");

        let (aot_t, _) =
            precompilar_aot_lxz1_con_caps(&wasm_t, &caps_t, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_t = inspeccionar_aot_lxz1(&aot_t).unwrap();
        let out_t_aot = ejecutar_turbo_capturado_con_entrada(
            &aot_t,
            &caps_aot_t,
            vec![],
            entrada_sim,
            cfg.clone(),
        )
        .expect("Cranelift AOT debe ejecutar teclado");

        assert_eq!(out_t_wasmi, out_t_jit);
        assert_eq!(out_t_wasmi, out_t_aot);
        assert!(out_t_jit.contains("l1=primera linea"), "{}", out_t_jit);
        assert!(
            out_t_jit.contains("resto=segunda linea\ntercera"),
            "{}",
            out_t_jit
        );

        // Revocar pide teclado bloquea antes de instanciar
        let mut caps_sin_teclado = caps_t.clone();
        caps_sin_teclado.teclado = false;
        let err_sin_tec = ejecutar_turbo_capturado_con_entrada(
            &wasm_t,
            &caps_sin_teclado,
            vec![],
            entrada_sim,
            cfg.clone(),
        )
        .unwrap_err();
        assert!(err_sin_tec.contains("fd_read"), "{}", err_sin_tec);

        // 2. Cripto determinista + errores de decodificación capturados
        let cod_cripto_det = r#"
pide consola
pide cripto

muestra "sha=" + sha256("lux-cranelift")
muestra "shab=" + sha256_bytes(a_bytes("lux-cranelift"))
muestra "hmac=" + hmac_sha256("clave-turbo", "mensaje-turbo")
muestra "hmacb=" + hex_codificar(hmac_sha256_bytes("clave-turbo", "mensaje-turbo"))

sea h = hex_codificar(a_bytes("Lux!"))
muestra "hex=" + h + "|" + a_texto(hex_decodificar(h))

sea b64 = base64_codificar(a_bytes("Hola+Lux/=="))
muestra "b64=" + b64 + "|" + a_texto(base64_decodificar(b64))

sea b64u = base64url_codificar(a_bytes("Hola+Lux/=="))
muestra "b64u=" + b64u + "|" + a_texto(base64url_decodificar(b64u))

muestra "cmp_eq=" + a_texto(comparar_constante("secreto-lux", "secreto-lux"))
muestra "cmp_ne=" + a_texto(comparar_constante("secreto-lux", "secreto-otro"))

intentar {
    hex_decodificar("ZZ")
    muestra "HEX_NO_DEBE"
} capturar e {
    muestra "HEX_ERR=" + a_texto(longitud(e) > 0)
}

intentar {
    base64_decodificar("!!!")
    muestra "B64_NO_DEBE"
} capturar e {
    muestra "B64_ERR=" + a_texto(longitud(e) > 0)
}

intentar {
    base64url_decodificar("!!!")
    muestra "B64U_NO_DEBE"
} capturar e {
    muestra "B64U_ERR=" + a_texto(longitud(e) > 0)
}
"#;
        let (wasm_c, caps_c) =
            compilar_fuente(cod_cripto_det).expect("debe compilar cripto determinista");
        let out_c_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_c, &caps_c, vec![], "", limites)
                .expect("wasmi debe ejecutar cripto determinista");
        let out_c_jit = ejecutar_turbo_capturado(&wasm_c, &caps_c, limites)
            .expect("Cranelift JIT debe ejecutar cripto determinista");

        let (aot_c, _) =
            precompilar_aot_lxz1_con_caps(&wasm_c, &caps_c, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_c = inspeccionar_aot_lxz1(&aot_c).unwrap();
        let out_c_aot = ejecutar_turbo_capturado(&aot_c, &caps_aot_c, limites)
            .expect("Cranelift AOT debe ejecutar cripto determinista");

        assert_eq!(out_c_wasmi, out_c_jit);
        assert_eq!(out_c_wasmi, out_c_aot);
        assert!(out_c_jit.contains("cmp_eq=verdadero"), "{}", out_c_jit);
        assert!(out_c_jit.contains("cmp_ne=falso"), "{}", out_c_jit);
        assert!(out_c_jit.contains("HEX_ERR=verdadero"), "{}", out_c_jit);
        assert!(out_c_jit.contains("B64_ERR=verdadero"), "{}", out_c_jit);
        assert!(out_c_jit.contains("B64U_ERR=verdadero"), "{}", out_c_jit);
        assert!(!out_c_jit.contains("NO_DEBE"), "{}", out_c_jit);

        // 3. CSPRNG: aleatorio_bytes + uuid_v4 + validación de tamaño negativo
        let cod_rng = r#"
pide consola
pide cripto

sea r1 = aleatorio_bytes(32)
sea r2 = aleatorio_bytes(32)
muestra "rng_len=" + a_texto(longitud(r1) == 32)
muestra "rng_diff=" + a_texto(hex_codificar(r1) != hex_codificar(r2))

sea u1 = uuid_v4()
sea u2 = uuid_v4()
muestra "uuid_len=" + a_texto(longitud(u1) == 36)
muestra "uuid_diff=" + a_texto(u1 != u2)

intentar {
    aleatorio_bytes(-5)
    muestra "RNG_NO_DEBE"
} capturar e {
    muestra "RNG_ERR=" + a_texto(longitud(e) > 0)
}
"#;
        let (wasm_r, caps_r) = compilar_fuente(cod_rng).expect("debe compilar cripto CSPRNG");
        let out_r_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_r, &caps_r, vec![], "", limites).unwrap();
        let out_r_jit = ejecutar_turbo_capturado(&wasm_r, &caps_r, limites).unwrap();
        let (aot_r, _) =
            precompilar_aot_lxz1_con_caps(&wasm_r, &caps_r, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_r = inspeccionar_aot_lxz1(&aot_r).unwrap();
        let out_r_aot = ejecutar_turbo_capturado(&aot_r, &caps_aot_r, limites).unwrap();

        assert_eq!(out_r_wasmi, out_r_jit);
        assert_eq!(out_r_wasmi, out_r_aot);
        assert!(out_r_jit.contains("rng_len=verdadero"), "{}", out_r_jit);
        assert!(out_r_jit.contains("rng_diff=verdadero"), "{}", out_r_jit);
        assert!(out_r_jit.contains("uuid_len=verdadero"), "{}", out_r_jit);
        assert!(out_r_jit.contains("uuid_diff=verdadero"), "{}", out_r_jit);
        assert!(out_r_jit.contains("RNG_ERR=verdadero"), "{}", out_r_jit);
        assert!(!out_r_jit.contains("RNG_NO_DEBE"), "{}", out_r_jit);

        // 4. Revocar pide cripto bloquea antes de instanciar
        let mut caps_sin_cripto = caps_c.clone();
        caps_sin_cripto.cripto = false;
        let err_c = ejecutar_turbo_capturado(&wasm_c, &caps_sin_cripto, limites).unwrap_err();
        assert!(err_c.contains("no autorizado por 'pide'"), "{}", err_c);
    }

    #[test]
    fn test_turbo_base_datos_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        // 1. Paridad completa sobre :memory: (CRUD, transacciones commit/rollback, JSON, mapa y sandbox)
        let cod_mem = r#"
pide consola
pide base_datos ":memory:"

sea db = db_abrir(":memory:")
db_ejecutar(db, "CREATE TABLE sensores (id INTEGER PRIMARY KEY AUTOINCREMENT, nombre TEXT NOT NULL, valor INTEGER NOT NULL)", [])

db_iniciar(db)
sea n1 = db_ejecutar(db, "INSERT INTO sensores (nombre, valor) VALUES (?, ?)", ["solar", "1240"])
sea id1 = db_ultimo_id(db)
sea n2 = db_ejecutar(db, "INSERT INTO sensores (nombre, valor) VALUES (?, ?)", ["bateria", "98"])
sea id2 = db_ultimo_id(db)
db_confirmar(db)

db_iniciar(db)
db_ejecutar(db, "INSERT INTO sensores (nombre, valor) VALUES (?, ?)", ["fantasma", "0"])
db_revertir(db)

sea filas = db_consultar(db, "SELECT id, nombre, valor FROM sensores ORDER BY id ASC", [])
sea uno = db_consultar_uno(db, "SELECT nombre, valor FROM sensores WHERE id = ?", [a_texto(id1)])

muestra "ins=" + a_texto(n1) + "," + a_texto(n2) + "|ids=" + a_texto(id1) + "," + a_texto(id2)
muestra "filas=" + filas
muestra "uno=" + uno["nombre"] + ":" + uno["valor"]

intentar {
    db_abrir("no_autorizada.db")
    muestra "NO_DEBE_ABRIR"
} capturar e {
    muestra "SANDBOX_BD_ERR=" + a_texto(longitud(e) > 0)
}

db_cerrar(db)
"#;
        let (wasm_m, caps_m) = compilar_fuente(cod_mem).expect("debe compilar prueba base_datos");
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm_m, &caps_m, vec![], "", limites)
            .expect("wasmi debe ejecutar base_datos");
        let out_jit = ejecutar_turbo_capturado(&wasm_m, &caps_m, limites)
            .expect("Cranelift JIT debe ejecutar base_datos");

        let (aot_m, _) =
            precompilar_aot_lxz1_con_caps(&wasm_m, &caps_m, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_m = inspeccionar_aot_lxz1(&aot_m).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot_m, &caps_aot_m, limites)
            .expect("Cranelift AOT debe ejecutar base_datos");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(out_jit.contains("ins=1,1|ids=1,2"), "{}", out_jit);
        assert!(out_jit.contains("solar"), "{}", out_jit);
        assert!(!out_jit.contains("fantasma"), "{}", out_jit);
        assert!(out_jit.contains("uno=solar:1240"), "{}", out_jit);
        assert!(out_jit.contains("SANDBOX_BD_ERR=verdadero"), "{}", out_jit);
        assert!(!out_jit.contains("NO_DEBE_ABRIR"), "{}", out_jit);

        // 2. Persistencia real en archivo autorizado entre ejecución JIT y lectura AOT
        let dir_tmp = std::env::temp_dir().join(format!(
            "lux_turbo_bd_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir_tmp).unwrap();
        let ruta_db = dir_tmp.join("estado.db");
        let ruta_str = ruta_db.to_string_lossy().replace('\\', "/");

        let cod_escribir = format!(
            r#"
pide consola
pide base_datos "{ruta}"
sea db = db_abrir("{ruta}")
db_ejecutar(db, "CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT)", [])
db_ejecutar(db, "INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", ["motor", "cranelift-v5.5"])
db_cerrar(db)
muestra "ok_write"
"#,
            ruta = ruta_str
        );
        let cod_leer = format!(
            r#"
pide consola
pide base_datos "{ruta}"
sea db = db_abrir("{ruta}")
sea fila = db_consultar_uno(db, "SELECT v FROM kv WHERE k = ?", ["motor"])
db_cerrar(db)
muestra "leido=" + fila["v"]
"#,
            ruta = ruta_str
        );

        let (wasm_w, caps_w) = compilar_fuente(&cod_escribir).expect("compilar escritura db");
        let out_w = ejecutar_turbo_capturado(&wasm_w, &caps_w, limites).expect("JIT escribe db");
        assert!(out_w.contains("ok_write"), "{}", out_w);

        let (wasm_r, caps_r) = compilar_fuente(&cod_leer).expect("compilar lectura db");
        let (aot_r, _) =
            precompilar_aot_lxz1_con_caps(&wasm_r, &caps_r, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_r = inspeccionar_aot_lxz1(&aot_r).unwrap();
        let out_r = ejecutar_turbo_capturado(&aot_r, &caps_aot_r, limites).expect("AOT lee db");
        assert!(out_r.contains("leido=cranelift-v5.5"), "{}", out_r);

        let _ = std::fs::remove_dir_all(&dir_tmp);

        // 3. Revocar pide base_datos bloquea antes de instanciar (fail-closed)
        let mut caps_sin_bd = caps_m.clone();
        caps_sin_bd.base_datos = false;
        let err = ejecutar_turbo_capturado(&wasm_m, &caps_sin_bd, limites).unwrap_err();
        assert!(err.contains("no autorizado por 'pide'"), "{}", err);
    }

    #[test]
    fn test_turbo_red_http_cliente_y_servidor_paridad_wasmi_jit_aot() {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};

        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        // Helper: servidor HTTP mínimo en hilo local que atiende N peticiones deterministas
        let lanzar_mock_http = |n_reqs: usize| -> (u16, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let puerto = listener.local_addr().unwrap().port();
            let h = std::thread::spawn(move || {
                for _ in 0..n_reqs {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    let mut fin_cab = None;
                    let mut content_len = 0usize;
                    while let Ok(n) = stream.read(&mut chunk) {
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if fin_cab.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                fin_cab = Some(pos + 4);
                                let cab_txt = String::from_utf8_lossy(&buf[..pos]);
                                for l in cab_txt.lines() {
                                    if let Some((k, v)) = l.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(body_ini) = fin_cab {
                            if buf.len() >= body_ini + content_len {
                                break;
                            }
                        }
                    }
                    let req_txt = String::from_utf8_lossy(&buf);
                    let primera = req_txt.lines().next().unwrap_or("");
                    let body = fin_cab
                        .map(|i| String::from_utf8_lossy(&buf[i..]).to_string())
                        .unwrap_or_default();
                    let (status, resp_body) = if primera.starts_with("GET /hola ") {
                        ("200 OK", "saludo-lux".to_string())
                    } else if primera.starts_with("POST /eco ") {
                        let tiene_cab =
                            req_txt.to_ascii_lowercase().contains("x-prueba: cranelift");
                        ("201 Created", format!("eco:{}:cab={}", body, tiene_cab))
                    } else {
                        ("200 OK", format!("ok:{}", primera))
                    };
                    let resp = format!(
                        "HTTP/1.1 {}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status,
                        resp_body.len(),
                        resp_body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            });
            (puerto, h)
        };

        // 1. Cliente HTTP: http_obtener, http_enviar, http_peticion (4 y 5 args) + sandbox
        let (p_wasmi, h1) = lanzar_mock_http(3);
        let (p_jit, h2) = lanzar_mock_http(3);
        let (p_aot, h3) = lanzar_mock_http(3);

        let plantilla_cli = |puerto: u16| -> String {
            format!(
                r#"
pide consola
pide red "127.0.0.1"

sea r1 = http_obtener("http://127.0.0.1:{p}/hola")
muestra "get=" + r1["estado"] + "|" + r1["cuerpo"]

sea r2 = http_enviar("POST", "http://127.0.0.1:{p}/eco", {{"X-Prueba": "cranelift"}}, "dato-42")
muestra "post=" + r2["estado"] + "|" + r2["cuerpo"]

sea r3 = http_peticion("GET", "http://127.0.0.1:{p}/hola", {{}}, "", 4000)
muestra "pet_ok=" + r3["ok"] + "|" + r3["estado"] + "|" + r3["cuerpo"]

sea r4 = http_peticion("GET", "http://127.0.0.1:1/caido", {{}}, "", 400)
muestra "pet_fail=" + r4["ok"] + "|" + r4["estado"] + "|" + a_texto(longitud(r4["error"]) > 0)

intentar {{
    http_obtener("http://example.com/")
    muestra "NO_DEBE_PASAR"
}} capturar e {{
    muestra "SANDBOX_RED_ERR=" + a_texto(longitud(e) > 0)
}}
"#,
                p = puerto
            )
        };

        let (wasm_w, caps_w) = compilar_fuente(&plantilla_cli(p_wasmi)).unwrap();
        let out_cli_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_w, &caps_w, vec![], "", limites).unwrap();
        h1.join().unwrap();

        let (wasm_j, caps_j) = compilar_fuente(&plantilla_cli(p_jit)).unwrap();
        let out_cli_jit = ejecutar_turbo_capturado(&wasm_j, &caps_j, limites).unwrap();
        h2.join().unwrap();

        let (wasm_a, caps_a) = compilar_fuente(&plantilla_cli(p_aot)).unwrap();
        let (aot_a, _) =
            precompilar_aot_lxz1_con_caps(&wasm_a, &caps_a, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot_a = inspeccionar_aot_lxz1(&aot_a).unwrap();
        let out_cli_aot = ejecutar_turbo_capturado(&aot_a, &caps_aot_a, limites).unwrap();
        h3.join().unwrap();

        assert_eq!(out_cli_wasmi, out_cli_jit);
        assert_eq!(out_cli_wasmi, out_cli_aot);
        assert!(
            out_cli_jit.contains("get=200|saludo-lux"),
            "{}",
            out_cli_jit
        );
        assert!(
            out_cli_jit.contains("post=201|eco:dato-42:cab=true"),
            "{}",
            out_cli_jit
        );
        assert!(
            out_cli_jit.contains("pet_ok=verdadero|200|saludo-lux"),
            "{}",
            out_cli_jit
        );
        assert!(
            out_cli_jit.contains("pet_fail=falso|0|verdadero"),
            "{}",
            out_cli_jit
        );
        assert!(
            out_cli_jit.contains("SANDBOX_RED_ERR=verdadero"),
            "{}",
            out_cli_jit
        );
        assert!(!out_cli_jit.contains("NO_DEBE_PASAR"), "{}", out_cli_jit);

        // 2. Servidor HTTP en Lux: http_escuchar, http_puerto, http_aceptar, http_responder, http_cerrar
        let dir_tmp = std::env::temp_dir().join(format!(
            "lux_turbo_http_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir_tmp).unwrap();
        let dir_str = dir_tmp.to_string_lossy().replace('\\', "/");
        let ruta_puerto = dir_tmp.join("puerto.txt");
        let ruta_str = ruta_puerto.to_string_lossy().replace('\\', "/");

        let cod_srv = format!(
            r#"
pide consola
pide red "127.0.0.1"
pide archivos "{dir}"

sea srv = http_escuchar("127.0.0.1:0")
sea p = http_puerto(srv)
sea ok_w = escribir_archivo("{ruta}", a_texto(p))
si ok_w {{
    sea req = http_aceptar(srv)
    muestra "srv=" + req["metodo"] + "|" + req["ruta"] + "|" + req["cuerpo"]
    http_responder(req["id"], 200, {{"X-Srv": "LuxTurbo"}}, "eco:" + req["ruta"] + ":" + req["cuerpo"])
}} sino {{
    muestra "ERR_ESCRIBIR_PUERTO=" + a_texto(p)
}}
http_cerrar(srv)
"#,
            dir = dir_str,
            ruta = ruta_str
        );
        let (wasm_srv, caps_srv) = compilar_fuente(&cod_srv).expect("debe compilar servidor HTTP");
        let (aot_srv, _) =
            precompilar_aot_lxz1_con_caps(&wasm_srv, &caps_srv, limites, NIVEL_ZSTD_DEFECTO)
                .unwrap();
        let caps_aot_srv = inspeccionar_aot_lxz1(&aot_srv).unwrap();

        let lanzar_cliente_contra =
            |ruta_p: std::path::PathBuf| -> std::thread::JoinHandle<String> {
                std::thread::spawn(move || {
                    let mut puerto = 0u16;
                    for _ in 0..1500 {
                        if let Ok(txt) = std::fs::read_to_string(&ruta_p) {
                            if let Ok(n) = txt.trim().parse::<u16>() {
                                if n > 0 {
                                    puerto = n;
                                    break;
                                }
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    assert!(puerto > 0, "el servidor Lux no publicó su puerto a tiempo");
                    let mut s = TcpStream::connect(("127.0.0.1", puerto)).unwrap();
                    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                    let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(10)));
                    s.write_all(
                    b"POST /api/turbo HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 4\r\nConnection: close\r\n\r\nhola",
                )
                .unwrap();
                    let mut resp = String::new();
                    s.read_to_string(&mut resp).unwrap();
                    resp
                })
            };

        let _ = std::fs::remove_file(&ruta_puerto);
        let c1 = lanzar_cliente_contra(ruta_puerto.clone());
        let out_srv_wasmi =
            ejecutar_wasm_capturado_con_limites(&wasm_srv, &caps_srv, vec![], "", limites).unwrap();
        let resp_wasmi = c1.join().unwrap();

        let _ = std::fs::remove_file(&ruta_puerto);
        let c2 = lanzar_cliente_contra(ruta_puerto.clone());
        let out_srv_jit = ejecutar_turbo_capturado(&wasm_srv, &caps_srv, limites).unwrap();
        let resp_jit = c2.join().unwrap();

        let _ = std::fs::remove_file(&ruta_puerto);
        let c3 = lanzar_cliente_contra(ruta_puerto.clone());
        let out_srv_aot = ejecutar_turbo_capturado(&aot_srv, &caps_aot_srv, limites).unwrap();
        let resp_aot = c3.join().unwrap();

        let _ = std::fs::remove_dir_all(&dir_tmp);

        assert_eq!(out_srv_wasmi, out_srv_jit);
        assert_eq!(out_srv_wasmi, out_srv_aot);
        assert!(
            out_srv_jit.contains("srv=POST|/api/turbo|hola"),
            "{}",
            out_srv_jit
        );
        for resp in [&resp_wasmi, &resp_jit, &resp_aot] {
            assert!(resp.contains("200"), "{}", resp);
            assert!(resp.contains("X-Srv: LuxTurbo"), "{}", resp);
            assert!(resp.contains("eco:/api/turbo:hola"), "{}", resp);
        }

        // 3. Revocar pide red bloquea antes de instanciar (fail-closed)
        let mut caps_sin_red = caps_j.clone();
        caps_sin_red.red = false;
        let err = ejecutar_turbo_capturado(&wasm_j, &caps_sin_red, limites).unwrap_err();
        assert!(err.contains("no autorizado por 'pide'"), "{}", err);
    }

    #[test]
    fn test_turbo_red_tcp_ws_y_cache_paridad_wasmi_jit_aot() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        // 1. TCP cliente + WebSocket cliente (texto y bytes) + Caché HTTP stats en wasmi / JIT / AOT
        let lanzar_echo_tcp = || -> (u16, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let puerto = listener.local_addr().unwrap().port();
            let h = std::thread::spawn(move || {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut buf = [0u8; 64];
                    if let Ok(n) = s.read(&mut buf) {
                        let mut resp = b"ok:".to_vec();
                        resp.extend_from_slice(&buf[..n]);
                        let _ = s.write_all(&resp);
                    }
                }
            });
            (puerto, h)
        };

        let lanzar_echo_ws = || -> (i64, std::thread::JoinHandle<()>) {
            let mut srv_red = crate::red::GestorRed::default();
            let allow = vec!["127.0.0.1".to_string()];
            let srv = srv_red.escuchar("127.0.0.1:0", &allow).unwrap();
            let puerto = srv_red.puerto(srv).unwrap();
            let h = std::thread::spawn(move || {
                let conn = srv_red.aceptar(srv).unwrap();
                let txt = srv_red.recibir_texto(conn).unwrap();
                srv_red.enviar_texto(conn, &format!("eco:{}", txt)).unwrap();
                let bin = srv_red.recibir_bytes(conn).unwrap();
                let mut bin_resp = vec![0xAA];
                bin_resp.extend_from_slice(&bin);
                srv_red.enviar_bytes(conn, &bin_resp).unwrap();
                srv_red.cerrar(conn);
                srv_red.cerrar(srv);
            });
            (puerto, h)
        };

        let plantilla = |p_tcp: u16, p_ws: i64| -> String {
            format!(
                r#"
pide consola
pide red "127.0.0.1"
pide cripto

// TCP cliente (bytes)
sea tc = tcp_conectar("127.0.0.1:{p_tcp}")
tcp_timeout(tc, 5)
sea escritos = tcp_escribir(tc, hex_decodificar("6c7578"))
sea leidos = tcp_leer(tc, 64)
tcp_cerrar(tc)
muestra "tcp=" + a_texto(escritos) + "|" + hex_codificar(leidos)

// WebSocket cliente (texto + bytes)
sea ws = ws_conectar("ws://127.0.0.1:{p_ws}/chat")
ws_enviar(ws, "hola-turbo")
sea r_txt = ws_recibir(ws)
ws_enviar_bytes(ws, hex_decodificar("010203"))
sea r_bin = ws_recibir_bytes(ws)
ws_cerrar(ws)
muestra "ws=" + r_txt + "|" + hex_codificar(r_bin)

// Caché HTTP (activar + estadísticas + invalidar)
sea h = http_escuchar("127.0.0.1:0")
http_cache_activar(h, 32, 4)
sea st = http_cache_estadisticas(h)
sea inv = cache_invalidar(h, "/nada")
http_cerrar(h)
muestra "cache=" + st["activo"] + "|" + st["entradas"] + "|" + a_texto(inv)
"#,
                p_tcp = p_tcp,
                p_ws = p_ws
            )
        };

        let (pt1, ht1) = lanzar_echo_tcp();
        let (pw1, hw1) = lanzar_echo_ws();
        let (w1, c1) = compilar_fuente(&plantilla(pt1, pw1)).unwrap();
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&w1, &c1, vec![], "", limites).unwrap();
        ht1.join().unwrap();
        hw1.join().unwrap();

        let (pt2, ht2) = lanzar_echo_tcp();
        let (pw2, hw2) = lanzar_echo_ws();
        let (w2, c2) = compilar_fuente(&plantilla(pt2, pw2)).unwrap();
        let out_jit = ejecutar_turbo_capturado(&w2, &c2, limites).unwrap();
        ht2.join().unwrap();
        hw2.join().unwrap();

        let (pt3, ht3) = lanzar_echo_tcp();
        let (pw3, hw3) = lanzar_echo_ws();
        let (w3, c3) = compilar_fuente(&plantilla(pt3, pw3)).unwrap();
        let (aot3, _) =
            precompilar_aot_lxz1_con_caps(&w3, &c3, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot3 = inspeccionar_aot_lxz1(&aot3).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot3, &caps_aot3, limites).unwrap();
        ht3.join().unwrap();
        hw3.join().unwrap();

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        // "ok:lux" en hex = 6f6b3a6c7578
        assert!(out_jit.contains("tcp=3|6f6b3a6c7578"), "{}", out_jit);
        assert!(
            out_jit.contains("ws=eco:hola-turbo|aa010203"),
            "{}",
            out_jit
        );
        assert!(out_jit.contains("cache=verdadero|0|0"), "{}", out_jit);
    }

    #[test]
    fn test_turbo_estado_kv_colas_y_metricas_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        let codigo = r#"
pide consola
pide estado

funcion handler(msg: mapa<texto>) {
    sea _ = msg
}

// 1. Estado persistente
estado_guardar("nodo", "rpi-ats")
muestra "est=" + a_texto(estado_existe("nodo")) + "|" + estado_leer("nodo")
muestra "est_del=" + a_texto(estado_borrar("nodo")) + "|" + a_texto(estado_existe("nodo"))

// 2. KV atómico (poner, obtener, incrementar, CAS, borrar y estadísticas)
kv_poner("sesion", "v1", 60000)
sea cas_ok = kv_cas("sesion", "v1", "v2", 60000)
sea cas_fail = kv_cas("sesion", "v1", "v3", 60000)
sea c1 = kv_incrementar("hits", 3, 60000)
sea c2 = kv_incrementar("hits", 4, 60000)
sea val_s = kv_obtener("sesion")
sea st_kv = kv_estadisticas()
sea kv_del = kv_borrar("sesion")
muestra "kv=" + val_s + "|cas=" + a_texto(cas_ok) + "," + a_texto(cas_fail) + "|cnt=" + a_texto(c1) + "," + a_texto(c2) + "|ent=" + st_kv["entradas"] + "|del=" + a_texto(kv_del)

// 3. Colas internas (crear, enviar, capacidad, estadísticas, DLQ y error controlado)
cola_crear("trabajos", 2, 1)
sea e1 = cola_enviar("trabajos", "t1")
sea e2 = cola_enviar("trabajos", "t2")
sea e3 = cola_enviar("trabajos", "t3")
sea st_c = cola_estadisticas("trabajos")
sea dlq = cola_dlq_leer("trabajos", 5)
muestra "cola=" + a_texto(e1) + "," + a_texto(e2) + "," + a_texto(e3) + "|pend=" + st_c["pendientes"] + "|rech=" + st_c["rechazados"] + "|dlq=" + dlq

intentar {
    cola_consumir_con("no_existe", "handler", 1)
    muestra "NO_DEBE_PASAR"
} capturar err {
    muestra "COLA_ERR=" + a_texto(longitud(err) > 0)
}

// 4. Métricas Prometheus y señal de recarga
sea prom = metricas_prometheus(0)
muestra "prom_len=" + a_texto(longitud(prom) > 0)
muestra prom
muestra "recarga=" + a_texto(recarga_pendiente())
"#;

        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar prueba pide estado");
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm, &caps, vec![], "", limites)
            .expect("wasmi debe ejecutar pide estado");
        let out_jit = ejecutar_turbo_capturado(&wasm, &caps, limites)
            .expect("Cranelift JIT debe ejecutar pide estado");

        let (aot, _) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot = inspeccionar_aot_lxz1(&aot).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot, &caps_aot, limites)
            .expect("Cranelift AOT debe ejecutar pide estado");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(out_jit.contains("est=verdadero|rpi-ats"), "{}", out_jit);
        assert!(out_jit.contains("est_del=verdadero|falso"), "{}", out_jit);
        assert!(
            out_jit.contains("kv=v2|cas=verdadero,falso|cnt=3,7|ent=2|del=verdadero"),
            "{}",
            out_jit
        );
        assert!(
            out_jit.contains("cola=verdadero,verdadero,falso|pend=2|rech=1|dlq=[]"),
            "{}",
            out_jit
        );
        assert!(out_jit.contains("COLA_ERR=verdadero"), "{}", out_jit);
        assert!(!out_jit.contains("NO_DEBE_PASAR"), "{}", out_jit);
        assert!(out_jit.contains("prom_len=verdadero"), "{}", out_jit);
        assert!(out_jit.contains("lux_kv_"), "{}", out_jit);
        assert!(out_jit.contains("trabajos"), "{}", out_jit);
        assert!(out_jit.contains("recarga=falso"), "{}", out_jit);

        // 5. Revocar pide estado bloquea antes de instanciar (fail-closed)
        let mut caps_sin_estado = caps.clone();
        caps_sin_estado.estado = false;
        let err = ejecutar_turbo_capturado(&wasm, &caps_sin_estado, limites).unwrap_err();
        assert!(err.contains("no autorizado por 'pide'"), "{}", err);
    }

    #[test]
    fn test_turbo_kernel_ipc_memoria_y_procesos_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        let codigo = r#"
pide consola
pide kernel
pide cripto

sea mi_pid = kernel_mi_pid()
muestra "pid=" + a_texto(mi_pid)

// 1. Lanzar proceso hijo, montar alias y probar RPC + handles numéricos
sea cod_hijo = "pide kernel\n"
    + "sea activo = verdadero\n"
    + "mientras activo {\n"
    + "    sea m = kernel_recibir(3000)\n"
    + "    si longitud(m) == 0 {\n"
    + "        activo = falso\n"
    + "    } sino {\n"
    + "        si m[\"asunto\"] == \"fin\" {\n"
    + "            activo = falso\n"
    + "        } sino {\n"
    + "            kernel_responder(a_entero(m[\"corr_id\"]), \"eco:\" + m[\"asunto\"] + \":\" + m[\"carga\"])\n"
    + "        }\n"
    + "    }\n"
    + "}\n"

sea pid_hijo = kernel_lanzar("lux://proc/eco", cod_hijo, 0, "nunca")
kernel_montar("lux://servicio/eco", "lux://proc/eco")
sea r1 = kernel_llamar("lux://servicio/eco", "saludo", "cranelift", 3000)

sea h = kernel_abrir("lux://proc/eco")
sea r2 = kernel_llamar_id(h, 7, "rapido", 3000)
sea cerr_h = kernel_cerrar(h)
sea env_fin = kernel_enviar("lux://proc/eco", "fin", "")
sea desm = kernel_desmontar("lux://servicio/eco")
muestra "ipc=" + a_texto(pid_hijo > mi_pid) + "|" + r1 + "|" + r2 + "|" + a_texto(cerr_h) + "|" + a_texto(env_fin) + "|" + a_texto(desm)

// 2. Memoria compartida (crear, otorgar, escribir, presentar, esperar, leer, delta, liberar)
kernel_mem_crear("lux://mem/buf", 16)
kernel_mem_otorgar("lux://mem/buf", mi_pid, verdadero)
kernel_mem_otorgar_modo("lux://mem/buf", mi_pid, "rw")
sea v_esc = kernel_mem_escribir("lux://mem/buf", 0, hex_decodificar("6c7578"))
sea v_pres = kernel_mem_presentar("lux://mem/buf")
sea v_esp = kernel_mem_esperar("lux://mem/buf", 0, 100)
sea leido = kernel_mem_leer("lux://mem/buf", 0, 3)
sea delta = kernel_mem_delta("lux://mem/buf", 0)
sea lib = kernel_mem_liberar("lux://mem/buf")
muestra "mem=" + a_texto(v_esc) + "|" + a_texto(v_pres) + "|" + a_texto(v_esp) + "|" + hex_codificar(leido) + "|" + a_texto(longitud(delta) > 0) + "|" + a_texto(lib)

// 3. Inspección y detener proceso inexistente devuelve falso
sea info = kernel_inspeccionar("lux://sistema/procesos")
sea det_no = kernel_detener("lux://proc/no_existe")
muestra "insp=" + a_texto(longitud(info) > 20) + "|det=" + a_texto(det_no)
"#;

        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar prueba pide kernel");
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm, &caps, vec![], "", limites)
            .expect("wasmi debe ejecutar pide kernel");
        let out_jit = ejecutar_turbo_capturado(&wasm, &caps, limites)
            .expect("Cranelift JIT debe ejecutar pide kernel");

        let (aot, _) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot = inspeccionar_aot_lxz1(&aot).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot, &caps_aot, limites)
            .expect("Cranelift AOT debe ejecutar pide kernel");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(out_jit.contains("pid=1"), "{}", out_jit);
        assert!(
            out_jit.contains(
                "ipc=verdadero|eco:saludo:cranelift|eco:op:7:rapido|verdadero|verdadero|verdadero"
            ),
            "{}",
            out_jit
        );
        assert!(
            out_jit.contains("mem=2|1|1|6c7578|verdadero|verdadero"),
            "{}",
            out_jit
        );
        assert!(out_jit.contains("insp=verdadero|det=falso"), "{}", out_jit);

        // 4. Revocar pide kernel bloquea antes de instanciar (fail-closed)
        let mut caps_sin_kernel = caps.clone();
        caps_sin_kernel.kernel = false;
        let err = ejecutar_turbo_capturado(&wasm, &caps_sin_kernel, limites).unwrap_err();
        assert!(err.contains("no autorizado por 'pide'"), "{}", err);
    }

    #[test]
    fn test_turbo_luxnet_lxp1_y_salas_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        let codigo = r#"
pide consola
pide luxnet
pide cripto

sea mi_id = luxnet_mi_id()
sea srv = luxnet_escuchar("127.0.0.1:0")
sea puerto = luxnet_puerto(srv)
sea cli = luxnet_conectar("127.0.0.1:" + a_texto(puerto))
sea conn_srv = luxnet_aceptar(srv, 3000)

// 1. Petición -> recepción -> respuesta -> evento -> cuerpo_bytes
sea env_ok = luxnet_enviar(cli, "INVOCAR", 1, "/ping", "text/plain", hex_decodificar("686f6c61"))
sea pet = luxnet_recibir(conn_srv, 3000)
sea pet_bytes = luxnet_cuerpo_bytes(conn_srv)

sea resp_ok = luxnet_responder(conn_srv, 1, 20, "text/plain", hex_decodificar("6f6b"))
sea r1 = luxnet_recibir_respuesta(cli, 3000)
sea r1_bytes = luxnet_cuerpo_bytes(cli)

sea emit_ok = luxnet_emitir(conn_srv, 1, "text/plain", hex_decodificar("6576"))
sea r2 = luxnet_recibir_respuesta(cli, 3000)

muestra "lxp=" + a_texto(longitud(mi_id) > 10) + "|" + a_texto(puerto > 0) + "|" + a_texto(env_ok) + "|" + pet["verbo"] + "|" + pet["ruta"] + "|" + hex_codificar(pet_bytes) + "|" + a_texto(resp_ok) + "|" + r1["estado"] + "|" + hex_codificar(r1_bytes) + "|" + a_texto(emit_ok) + "|" + r2["estado"] + "|" + r2["cuerpo"]

// 2. Salas LXP/1: unir, contar, difundir, recibir evento de sala, salir
sea unido = luxnet_sala_unir("general", conn_srv, 1)
sea n1 = luxnet_sala_contar("general")
sea dif = luxnet_sala_difundir("general", "text/plain", hex_decodificar("73616c61"))
sea r3 = luxnet_recibir_respuesta(cli, 3000)
sea _ = luxnet_enviar(cli, "ENVIAR", 2, "/chat", "text/plain", hex_decodificar("6d7367"))
sea ev_sala = luxnet_sala_recibir("general", 3000)
sea salio = luxnet_sala_salir("general", conn_srv)
sea n2 = luxnet_sala_contar("general")

sea c1 = luxnet_cerrar(cli)
sea c2 = luxnet_cerrar(conn_srv)
sea c3 = luxnet_cerrar(srv)

muestra "sala=" + a_texto(unido) + "|" + a_texto(n1) + "|" + a_texto(dif) + "|" + r3["cuerpo"] + "|" + ev_sala["verbo"] + "|" + ev_sala["cuerpo"] + "|" + a_texto(salio) + "|" + a_texto(n2) + "|" + a_texto(c1) + "|" + a_texto(c2) + "|" + a_texto(c3)
"#;

        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar prueba pide luxnet");
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm, &caps, vec![], "", limites)
            .expect("wasmi debe ejecutar pide luxnet");
        let out_jit = ejecutar_turbo_capturado(&wasm, &caps, limites)
            .expect("Cranelift JIT debe ejecutar pide luxnet");

        let (aot, _) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot = inspeccionar_aot_lxz1(&aot).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot, &caps_aot, limites)
            .expect("Cranelift AOT debe ejecutar pide luxnet");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(
            out_jit.contains("lxp=verdadero|verdadero|verdadero|INVOCAR|/ping|686f6c61|verdadero|20|6f6b|verdadero|21|ev"),
            "{}",
            out_jit
        );
        assert!(
            out_jit.contains(
                "sala=verdadero|1|1|sala|ENVIAR|msg|verdadero|0|verdadero|verdadero|verdadero"
            ),
            "{}",
            out_jit
        );

        // 3. Revocar pide luxnet bloquea antes de instanciar (fail-closed)
        let mut caps_sin_luxnet = caps.clone();
        caps_sin_luxnet.luxnet = false;
        let err = ejecutar_turbo_capturado(&wasm, &caps_sin_luxnet, limites).unwrap_err();
        assert!(err.contains("no autorizado por 'pide'"), "{}", err);
    }

    #[test]
    fn test_turbo_puente_docker_y_cronos_paridad_wasmi_jit_aot() {
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        let codigo = r#"
pide consola
pide cronos
pide puente
pide docker

// 1. Cronos (ejecución lineal determinista)
sea univ = cronos_universo()
sea elegido = cronos_elegir(10, 20)
cronos_exigir(elegido == 10)
cronos_puntuar(42)
muestra "cronos=" + a_texto(univ) + "|" + a_texto(elegido)

// 2. Puente (runtime externo puntual + estado/detener de URI inexistente)
sea disp = puente_disponible("python3")
sea res = puente_ejecutar("python3", ["-c", "print('ok_puente')"], "", 3000)
sea est = puente_estado("lux://proc/puente_inexistente")
sea det = puente_detener("lux://proc/puente_inexistente")
muestra "puente=" + a_texto(disp) + "|" + res["ok"] + "|" + res["codigo"] + "|" + est["existe"] + "|" + a_texto(det)
muestra "puente_out=" + res["salida"]

// 3. Docker (ping a puerto cerrado devuelve falso con paridad exacta)
sea dping = docker_ping("http://127.0.0.1:1")
muestra "docker=" + a_texto(dping)
"#;

        let (wasm, caps) =
            compilar_fuente(codigo).expect("debe compilar prueba puente/docker/cronos");
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm, &caps, vec![], "", limites)
            .expect("wasmi debe ejecutar puente/docker/cronos");
        let out_jit = ejecutar_turbo_capturado(&wasm, &caps, limites)
            .expect("Cranelift JIT debe ejecutar puente/docker/cronos");

        let (aot, _) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO).unwrap();
        let caps_aot = inspeccionar_aot_lxz1(&aot).unwrap();
        let out_aot = ejecutar_turbo_capturado(&aot, &caps_aot, limites)
            .expect("Cranelift AOT debe ejecutar puente/docker/cronos");

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);
        assert!(out_jit.contains("cronos=1|10"), "{}", out_jit);
        assert!(
            out_jit.contains("puente=verdadero|verdadero|0|falso|falso"),
            "{}",
            out_jit
        );
        assert!(out_jit.contains("ok_puente"), "{}", out_jit);
        assert!(out_jit.contains("docker=falso"), "{}", out_jit);

        // 4. Fail-closed al revocar cada capacidad
        for revocar in ["cronos", "puente", "docker"] {
            let mut c = caps.clone();
            match revocar {
                "cronos" => c.cronos = false,
                "puente" => c.puente = false,
                "docker" => c.docker = false,
                _ => {}
            }
            let err = ejecutar_turbo_capturado(&wasm, &c, limites).unwrap_err();
            assert!(
                err.contains("no autorizado por 'pide'"),
                "al revocar {}: {}",
                revocar,
                err
            );
        }
    }
}
