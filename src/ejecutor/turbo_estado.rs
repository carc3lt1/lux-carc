use super::turbo::{
    escribir_mapa_textos_wasm, escribir_texto_wasm, exigir_permiso_red, lanzar_error_host,
    leer_texto_wasm, EstadoTurbo,
};
use super::{LimitesEjecucion, MAX_COLAS};
use crate::ast::Capacidades;
use crate::runtime::{ADDR_EMPTY_STR, ADDR_HEAP_BASE, ADDR_HEAP_PTR};
use wasmtime::{Caller, Linker};

fn exigir_permiso_estado(caller: &Caller<'_, EstadoTurbo>) -> Result<(), String> {
    if !caller.data().caps.estado {
        return Err("permiso denegado: operación de estado requiere 'pide estado'".to_string());
    }
    Ok(())
}

fn leer_memoria_estatica_wasm(caller: &mut Caller<'_, EstadoTurbo>) -> Vec<u8> {
    caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .map(|mem| {
            let data = mem.data(&*caller);
            let off = ADDR_HEAP_BASE as usize;
            let hb = if off + 4 <= data.len() {
                u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
                    as usize
            } else {
                0
            };
            data[..hb.min(data.len())].to_vec()
        })
        .unwrap_or_default()
}

fn leer_heap_ptr_wasm(caller: &mut Caller<'_, EstadoTurbo>) -> u32 {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return 0;
    };
    let data = mem.data(&*caller);
    let idx = ADDR_HEAP_PTR as usize;
    if idx + 4 > data.len() {
        return 0;
    }
    u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]])
}

pub(super) fn registrar_hostcalls_estado_turbo(
    linker: &mut Linker<EstadoTurbo>,
    caps: &Capacidades,
) -> Result<(), String> {
    if !caps.estado {
        return Ok(());
    }

    // ---- Estado persistente (Hot-Swapping / Enjambre) ----
    linker
        .func_wrap(
            "lux",
            "estado_guardar",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32, valor_ptr: i32| {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                let valor = leer_texto_wasm(&mut caller, valor_ptr);
                if let Ok(mut est) = caller.data().estado_persistente.lock() {
                    est.insert(clave, valor);
                }
            },
        )
        .map_err(|e| format!("Error enlazando estado_guardar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "estado_leer",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                let val = caller
                    .data()
                    .estado_persistente
                    .lock()
                    .ok()
                    .and_then(|est| est.get(&clave).cloned());
                match val {
                    Some(v) => escribir_texto_wasm(&mut caller, &v),
                    None => ADDR_EMPTY_STR,
                }
            },
        )
        .map_err(|e| format!("Error enlazando estado_leer en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "estado_existe",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                if caller
                    .data()
                    .estado_persistente
                    .lock()
                    .map(|est| est.contains_key(&clave))
                    .unwrap_or(false)
                {
                    1
                } else {
                    0
                }
            },
        )
        .map_err(|e| format!("Error enlazando estado_existe en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "estado_borrar",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                if caller
                    .data()
                    .estado_persistente
                    .lock()
                    .map(|mut est| est.remove(&clave).is_some())
                    .unwrap_or(false)
                {
                    1
                } else {
                    0
                }
            },
        )
        .map_err(|e| format!("Error enlazando estado_borrar en Cranelift: {}", e))?;

    // ---- KV atómico en memoria (TTL / CAS / contadores) ----
    linker
        .func_wrap(
            "lux",
            "kv_poner",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32, valor_ptr: i32, ttl_ms: i64| {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                let valor = leer_texto_wasm(&mut caller, valor_ptr);
                if let Ok(mut kv) = caller.data().kv.lock() {
                    kv.poner(&clave, &valor, ttl_ms);
                }
            },
        )
        .map_err(|e| format!("Error enlazando kv_poner en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kv_obtener",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                let val = caller
                    .data()
                    .kv
                    .lock()
                    .ok()
                    .and_then(|mut kv| kv.obtener(&clave));
                match val {
                    Some(v) => escribir_texto_wasm(&mut caller, &v),
                    None => ADDR_EMPTY_STR,
                }
            },
        )
        .map_err(|e| format!("Error enlazando kv_obtener en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kv_incrementar",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32, delta: i64, ttl_ms: i64| -> i64 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                caller
                    .data()
                    .kv
                    .lock()
                    .map(|mut kv| kv.incrementar(&clave, delta, ttl_ms))
                    .unwrap_or(0)
            },
        )
        .map_err(|e| format!("Error enlazando kv_incrementar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kv_cas",
            |mut caller: Caller<'_, EstadoTurbo>,
             clave_ptr: i32,
             esp_ptr: i32,
             nuevo_ptr: i32,
             ttl_ms: i64|
             -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                let esperado = leer_texto_wasm(&mut caller, esp_ptr);
                let nuevo = leer_texto_wasm(&mut caller, nuevo_ptr);
                if caller
                    .data()
                    .kv
                    .lock()
                    .map(|mut kv| kv.cas(&clave, &esperado, &nuevo, ttl_ms))
                    .unwrap_or(false)
                {
                    1
                } else {
                    0
                }
            },
        )
        .map_err(|e| format!("Error enlazando kv_cas en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kv_borrar",
            |mut caller: Caller<'_, EstadoTurbo>, clave_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let clave = leer_texto_wasm(&mut caller, clave_ptr);
                if caller
                    .data()
                    .kv
                    .lock()
                    .map(|mut kv| kv.borrar(&clave))
                    .unwrap_or(false)
                {
                    1
                } else {
                    0
                }
            },
        )
        .map_err(|e| format!("Error enlazando kv_borrar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kv_estadisticas",
            |mut caller: Caller<'_, EstadoTurbo>| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return escribir_mapa_textos_wasm(&mut caller, &[]);
                }
                let pares = caller
                    .data()
                    .kv
                    .lock()
                    .map(|kv| kv.estadisticas())
                    .unwrap_or_default();
                let refs: Vec<(&str, &str)> = pares
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                escribir_mapa_textos_wasm(&mut caller, &refs)
            },
        )
        .map_err(|e| format!("Error enlazando kv_estadisticas en Cranelift: {}", e))?;

    // ---- Colas internas / DLQ / consumidores ----
    linker
        .func_wrap(
            "lux",
            "cola_crear",
            |mut caller: Caller<'_, EstadoTurbo>, nombre_ptr: i32, max_msg: i64, max_ret: i64| {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let nombre = leer_texto_wasm(&mut caller, nombre_ptr);
                if nombre.is_empty() {
                    return;
                }
                let cap = max_msg.max(1) as usize;
                let ret = max_ret.max(0) as u32;
                let excedido = if let Ok(mut mapa) = caller.data().colas.lock() {
                    if !mapa.contains_key(&nombre) && mapa.len() >= MAX_COLAS {
                        true
                    } else {
                        mapa.insert(
                            nombre,
                            std::sync::Arc::new(crate::colas::ColaInterna::nueva(cap, ret)),
                        );
                        false
                    }
                } else {
                    false
                };
                if excedido {
                    lanzar_error_host(
                        &mut caller,
                        &format!(
                            "límite de seguridad alcanzado: máximo {} colas simultáneas",
                            MAX_COLAS
                        ),
                    );
                }
            },
        )
        .map_err(|e| format!("Error enlazando cola_crear en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "cola_enviar",
            |mut caller: Caller<'_, EstadoTurbo>, nombre_ptr: i32, carga_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let nombre = leer_texto_wasm(&mut caller, nombre_ptr);
                let carga = leer_texto_wasm(&mut caller, carga_ptr);
                let cola_opt = caller
                    .data()
                    .colas
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&nombre).cloned());
                if let Some(c) = cola_opt {
                    if c.enviar(carga) {
                        return 1;
                    }
                }
                0
            },
        )
        .map_err(|e| format!("Error enlazando cola_enviar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "cola_consumir_con",
            |mut caller: Caller<'_, EstadoTurbo>,
             nombre_ptr: i32,
             fn_ptr: i32,
             num_workers: i64| {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let nombre = leer_texto_wasm(&mut caller, nombre_ptr);
                let nombre_fn = leer_texto_wasm(&mut caller, fn_ptr);
                let cola_opt = caller
                    .data()
                    .colas
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&nombre).cloned());
                let Some(cola) = cola_opt else {
                    lanzar_error_host(
                        &mut caller,
                        &format!("cola_consumir_con(): la cola '{}' no existe", nombre),
                    );
                    return;
                };
                let Some(wasm_bytes) = caller.data().wasm_actual.clone() else {
                    lanzar_error_host(
                        &mut caller,
                        "cola_consumir_con() requiere bytes WASM originales (no disponible en artefacto AOT LXA1 sin WASM)",
                    );
                    return;
                };
                let memoria_estatica = leer_memoria_estatica_wasm(&mut caller);

                let res = {
                    let d = caller.data();
                    crate::colas::arrancar_consumidores_cola(
                        cola,
                        std::sync::Arc::clone(&d.colas),
                        nombre,
                        nombre_fn,
                        num_workers,
                        wasm_bytes,
                        memoria_estatica,
                        d.caps.clone(),
                        d.args.clone(),
                        std::sync::Arc::clone(&d.estado_persistente),
                        std::sync::Arc::clone(&d.kv),
                        std::sync::Arc::clone(&d.caches_http),
                        std::sync::Arc::clone(&d.pools_workers),
                        std::sync::Arc::clone(&d.enrutadores),
                        std::sync::Arc::clone(&d.tareas_cron),
                        LimitesEjecucion {
                            max_memoria_bytes: d.max_memoria_bytes,
                            max_combustible: d.max_combustible,
                        },
                        std::sync::Arc::new(d.entorno_proyecto.clone()),
                    )
                };

                match res {
                    Ok(manejador) => caller.data_mut().fondo_activos.push(manejador),
                    Err(e) => lanzar_error_host(&mut caller, &e),
                }
            },
        )
        .map_err(|e| format!("Error enlazando cola_consumir_con en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "cola_dlq_leer",
            |mut caller: Caller<'_, EstadoTurbo>, nombre_ptr: i32, limite: i64| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return escribir_texto_wasm(&mut caller, "[]");
                }
                let nombre = leer_texto_wasm(&mut caller, nombre_ptr);
                let lim = limite.max(0) as usize;
                let json = caller
                    .data()
                    .colas
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&nombre).cloned())
                    .map(|c| c.dlq_json(lim))
                    .unwrap_or_else(|| "[]".to_string());
                escribir_texto_wasm(&mut caller, &json)
            },
        )
        .map_err(|e| format!("Error enlazando cola_dlq_leer en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "cola_estadisticas",
            |mut caller: Caller<'_, EstadoTurbo>, nombre_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return escribir_mapa_textos_wasm(&mut caller, &[]);
                }
                let nombre = leer_texto_wasm(&mut caller, nombre_ptr);
                let pares = caller
                    .data()
                    .colas
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&nombre).cloned())
                    .map(|c| c.estadisticas())
                    .unwrap_or_else(|| {
                        vec![
                            ("pendientes".to_string(), "0".to_string()),
                            ("procesados".to_string(), "0".to_string()),
                            ("reintentos".to_string(), "0".to_string()),
                            ("dlq".to_string(), "0".to_string()),
                            ("rechazados".to_string(), "0".to_string()),
                            ("workers".to_string(), "0".to_string()),
                        ]
                    });
                let refs: Vec<(&str, &str)> = pares
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                escribir_mapa_textos_wasm(&mut caller, &refs)
            },
        )
        .map_err(|e| format!("Error enlazando cola_estadisticas en Cranelift: {}", e))?;

    // ---- Observabilidad Prometheus y señal de recarga ----
    linker
        .func_wrap(
            "lux",
            "metricas_prometheus",
            |mut caller: Caller<'_, EstadoTurbo>, srv_id: i64| -> i32 {
                if let Err(e) = exigir_permiso_estado(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let texto = {
                    let d = caller.data();
                    let workers_pares = d
                        .pools_workers
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .map(|ctrl| ctrl.estadisticas());
                    let fw_pares = Some(d.red.filtro_estadisticas(srv_id));
                    crate::observabilidad::generar_prometheus(
                        srv_id,
                        &d.kv,
                        &d.caches_http,
                        workers_pares,
                        fw_pares,
                        &d.enrutadores,
                        &d.colas,
                        &d.tareas_cron,
                    )
                };
                escribir_texto_wasm(&mut caller, &texto)
            },
        )
        .map_err(|e| format!("Error enlazando metricas_prometheus en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "recarga_pendiente",
            |caller: Caller<'_, EstadoTurbo>| -> i32 {
                if !caller.data().caps.estado {
                    return 0;
                }
                0
            },
        )
        .map_err(|e| format!("Error enlazando recarga_pendiente en Cranelift: {}", e))?;

    // ---- Migración en vivo de enjambre (requiere estado + red) ----
    if caps.red {
        linker
            .func_wrap(
                "lux",
                "enjambre_migrar",
                |mut caller: Caller<'_, EstadoTurbo>, dest_ptr: i32, clave_ptr: i32| -> i32 {
                    let destino = leer_texto_wasm(&mut caller, dest_ptr);
                    let clave = leer_texto_wasm(&mut caller, clave_ptr);
                    if !caller.data().caps.estado {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'enjambre_migrar' requiere 'pide estado'",
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if let Err(e) = crate::red::validar_destino_cadena(&destino, &permitidos) {
                        lanzar_error_host(&mut caller, &e);
                        return ADDR_EMPTY_STR;
                    }
                    let Some(wasm_bytes) = caller.data().wasm_actual.clone() else {
                        lanzar_error_host(
                            &mut caller,
                            "enjambre_migrar() requiere bytes WASM originales (no disponible en artefacto AOT LXA1 sin WASM)",
                        );
                        return ADDR_EMPTY_STR;
                    };
                    let heap_ptr = leer_heap_ptr_wasm(&mut caller);
                    let snapshot = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|m| {
                            crate::caja_negra::SnapshotMemoria::capturar(
                                0,
                                m.data(&caller),
                                heap_ptr,
                            )
                        });
                    let (caps_paq, args, estado_persistente) = {
                        let d = caller.data();
                        let est: Vec<(String, String)> = d
                            .estado_persistente
                            .lock()
                            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                            .unwrap_or_default();
                        (d.caps.clone(), d.args.clone(), est)
                    };
                    let paquete = crate::enjambre::PaqueteMigracion::nuevo(
                        "instancia-viva.lux",
                        "nodo-origen",
                        wasm_bytes,
                        &caps_paq,
                        args,
                        estado_persistente,
                        snapshot,
                    );
                    match crate::enjambre::enviar_migracion(&destino, &clave, &paquete) {
                        Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando enjambre_migrar en Cranelift: {}", e))?;
    }

    Ok(())
}
