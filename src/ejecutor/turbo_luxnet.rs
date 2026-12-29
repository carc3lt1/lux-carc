use super::turbo::{
    escribir_bytes_wasm, escribir_mapa_textos_wasm, escribir_texto_wasm, lanzar_error_host,
    leer_bytes_wasm, leer_texto_wasm, EstadoTurbo,
};
use crate::ast::Capacidades;
use crate::runtime::ADDR_EMPTY_STR;
use wasmtime::{Caller, Linker};

fn verificar_acceso_luxnet(caller: &Caller<'_, EstadoTurbo>, destino: &str) -> Result<(), String> {
    let caps = &caller.data().caps;
    if !caps.luxnet {
        return Err("Permiso 'pide luxnet' no concedido".to_string());
    }
    if caps.luxnet_libre {
        return Ok(());
    }
    let dn = destino.trim().to_ascii_lowercase();
    let ok = caps.destinos_luxnet.iter().any(|p| {
        let pn = p.trim().to_ascii_lowercase();
        if pn == "*" || pn == "lux://*" || pn == dn {
            true
        } else if let Some(pref) = pn.strip_suffix('*') {
            dn.starts_with(pref)
        } else {
            false
        }
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "Destino LuxNet '{}' no autorizado por los permisos 'pide luxnet'",
            destino
        ))
    }
}

pub(super) fn registrar_hostcalls_luxnet_turbo(
    linker: &mut Linker<EstadoTurbo>,
    caps: &Capacidades,
) -> Result<(), String> {
    if !caps.luxnet {
        return Ok(());
    }

    linker
        .func_wrap(
            "lux",
            "luxnet_mi_id",
            |mut caller: Caller<'_, EstadoTurbo>| -> i32 {
                let id = caller.data().luxnet.mi_id();
                escribir_texto_wasm(&mut caller, &id)
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_mi_id en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_escuchar",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32| -> i64 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_luxnet(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }
                match caller.data().luxnet.escuchar(&dir) {
                    Ok(id) => id,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_escuchar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_puerto",
            |mut caller: Caller<'_, EstadoTurbo>, srv_id: i64| -> i64 {
                match caller.data().luxnet.puerto(srv_id) {
                    Ok(p) => p as i64,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_puerto en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_aceptar",
            |mut caller: Caller<'_, EstadoTurbo>, srv_id: i64, timeout_ms: i64| -> i64 {
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.aceptar(srv_id, timeout_ms.max(0) as u64) {
                    Ok(conn_id) => conn_id,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_aceptar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_conectar",
            |mut caller: Caller<'_, EstadoTurbo>, dest_ptr: i32| -> i64 {
                let dest = leer_texto_wasm(&mut caller, dest_ptr);
                if let Err(e) = verificar_acceso_luxnet(&caller, &dest) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.conectar(&dest, 10_000) {
                    Ok(conn_id) => conn_id,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_conectar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_enviar",
            |mut caller: Caller<'_, EstadoTurbo>,
             conn_id: i64,
             verbo_ptr: i32,
             id_flujo: i64,
             ruta_ptr: i32,
             tipo_ptr: i32,
             datos_ptr: i32|
             -> i32 {
                let verbo = leer_texto_wasm(&mut caller, verbo_ptr);
                let ruta = leer_texto_wasm(&mut caller, ruta_ptr);
                let tipo = leer_texto_wasm(&mut caller, tipo_ptr);
                let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.enviar_peticion(
                    conn_id,
                    &verbo,
                    id_flujo.max(0) as u32,
                    &ruta,
                    &tipo,
                    datos,
                ) {
                    Ok(()) => 1,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_enviar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_recibir",
            |mut caller: Caller<'_, EstadoTurbo>, conn_id: i64, timeout_ms: i64| -> i32 {
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.recibir_peticion(conn_id, timeout_ms.max(0) as u64) {
                    Ok(Some((par, pet))) => {
                        let flujo_s = pet.id_flujo.to_string();
                        let bytes_s = pet.cuerpo.len().to_string();
                        let cuerpo_s = String::from_utf8_lossy(&pet.cuerpo).to_string();
                        let pares: Vec<(&str, &str)> = vec![
                            ("ok", "verdadero"),
                            ("verbo", pet.verbo.nombre()),
                            ("id_flujo", flujo_s.as_str()),
                            ("ruta", pet.ruta.as_str()),
                            ("tipo", pet.tipo_contenido.as_str()),
                            ("par", par.as_str()),
                            ("cuerpo", cuerpo_s.as_str()),
                            ("bytes", bytes_s.as_str()),
                        ];
                        escribir_mapa_textos_wasm(&mut caller, &pares)
                    }
                    Ok(None) => escribir_mapa_textos_wasm(&mut caller, &[]),
                    Err(e) => {
                        let pares = vec![
                            ("ok", "falso"),
                            ("cerrado", "verdadero"),
                            ("error", e.as_str()),
                        ];
                        escribir_mapa_textos_wasm(&mut caller, &pares)
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_recibir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_responder",
            |mut caller: Caller<'_, EstadoTurbo>,
             conn_id: i64,
             id_flujo: i64,
             codigo: i64,
             tipo_ptr: i32,
             datos_ptr: i32|
             -> i32 {
                let tipo = leer_texto_wasm(&mut caller, tipo_ptr);
                let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.responder(
                    conn_id,
                    id_flujo.max(0) as u32,
                    codigo.clamp(0, 255) as u8,
                    &tipo,
                    datos,
                ) {
                    Ok(()) => 1,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_responder en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_emitir",
            |mut caller: Caller<'_, EstadoTurbo>,
             conn_id: i64,
             id_flujo: i64,
             tipo_ptr: i32,
             datos_ptr: i32|
             -> i32 {
                let tipo = leer_texto_wasm(&mut caller, tipo_ptr);
                let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.responder(
                    conn_id,
                    id_flujo.max(0) as u32,
                    crate::lxp::EstadoLxp::Evento as u8,
                    &tipo,
                    datos,
                ) {
                    Ok(()) => 1,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_emitir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_recibir_respuesta",
            |mut caller: Caller<'_, EstadoTurbo>, conn_id: i64, timeout_ms: i64| -> i32 {
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.recibir_respuesta(conn_id, timeout_ms.max(0) as u64) {
                    Ok(Some((par, resp))) => {
                        let est_s = (resp.estado as u8).to_string();
                        let flujo_s = resp.id_flujo.to_string();
                        let bytes_s = resp.cuerpo.len().to_string();
                        let cuerpo_s = String::from_utf8_lossy(&resp.cuerpo).to_string();
                        let pares: Vec<(&str, &str)> = vec![
                            ("ok", "verdadero"),
                            ("estado", est_s.as_str()),
                            ("id_flujo", flujo_s.as_str()),
                            ("tipo", resp.tipo_contenido.as_str()),
                            ("par", par.as_str()),
                            ("cuerpo", cuerpo_s.as_str()),
                            ("bytes", bytes_s.as_str()),
                        ];
                        escribir_mapa_textos_wasm(&mut caller, &pares)
                    }
                    Ok(None) => escribir_mapa_textos_wasm(&mut caller, &[]),
                    Err(e) => {
                        let pares = vec![
                            ("ok", "falso"),
                            ("cerrado", "verdadero"),
                            ("error", e.as_str()),
                        ];
                        escribir_mapa_textos_wasm(&mut caller, &pares)
                    }
                }
            },
        )
        .map_err(|e| {
            format!(
                "Error enlazando luxnet_recibir_respuesta en Cranelift: {}",
                e
            )
        })?;

    linker
        .func_wrap(
            "lux",
            "luxnet_cuerpo_bytes",
            |mut caller: Caller<'_, EstadoTurbo>, conn_id: i64| -> i32 {
                match caller.data().luxnet.ultimo_cuerpo_bytes(conn_id) {
                    Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        ADDR_EMPTY_STR
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_cuerpo_bytes en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_cerrar",
            |caller: Caller<'_, EstadoTurbo>, handle_id: i64| -> i32 {
                if caller.data().luxnet.cerrar(handle_id) {
                    1
                } else {
                    0
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_cerrar en Cranelift: {}", e))?;

    // ---- Salas LXP/1 ----
    linker
        .func_wrap(
            "lux",
            "luxnet_sala_unir",
            |mut caller: Caller<'_, EstadoTurbo>,
             sala_ptr: i32,
             conn_id: i64,
             id_flujo: i64|
             -> i32 {
                let sala = leer_texto_wasm(&mut caller, sala_ptr);
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.sala_unir(&sala, conn_id, id_flujo.max(0) as u32) {
                    Ok(true) => 1,
                    Ok(false) => 0,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_sala_unir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_sala_salir",
            |mut caller: Caller<'_, EstadoTurbo>, sala_ptr: i32, conn_id: i64| -> i32 {
                let sala = leer_texto_wasm(&mut caller, sala_ptr);
                if caller.data().luxnet.sala_salir(&sala, conn_id) {
                    1
                } else {
                    0
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_sala_salir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_sala_difundir",
            |mut caller: Caller<'_, EstadoTurbo>,
             sala_ptr: i32,
             tipo_ptr: i32,
             datos_ptr: i32|
             -> i64 {
                let sala = leer_texto_wasm(&mut caller, sala_ptr);
                let tipo = leer_texto_wasm(&mut caller, tipo_ptr);
                let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                caller.data().luxnet.sala_difundir(&sala, &tipo, datos) as i64
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_sala_difundir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_sala_recibir",
            |mut caller: Caller<'_, EstadoTurbo>, sala_ptr: i32, timeout_ms: i64| -> i32 {
                let sala = leer_texto_wasm(&mut caller, sala_ptr);
                let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                match gestor.sala_recibir(&sala, timeout_ms.max(0) as u64) {
                    Some(ev) if ev.desconectado => {
                        let cid_s = ev.conn_id.to_string();
                        let pares = vec![
                            ("ok", "falso"),
                            ("desconectado", "verdadero"),
                            ("conn_id", cid_s.as_str()),
                            ("error", ev.error.as_str()),
                        ];
                        escribir_mapa_textos_wasm(&mut caller, &pares)
                    }
                    Some(ev) => {
                        if let Some(pet) = ev.peticion {
                            let cid_s = ev.conn_id.to_string();
                            let flujo_s = pet.id_flujo.to_string();
                            let bytes_s = pet.cuerpo.len().to_string();
                            let cuerpo_s = String::from_utf8_lossy(&pet.cuerpo).to_string();
                            let pares: Vec<(&str, &str)> = vec![
                                ("ok", "verdadero"),
                                ("conn_id", cid_s.as_str()),
                                ("verbo", pet.verbo.nombre()),
                                ("id_flujo", flujo_s.as_str()),
                                ("ruta", pet.ruta.as_str()),
                                ("tipo", pet.tipo_contenido.as_str()),
                                ("par", ev.par.as_str()),
                                ("cuerpo", cuerpo_s.as_str()),
                                ("bytes", bytes_s.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        } else {
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                    None => escribir_mapa_textos_wasm(&mut caller, &[]),
                }
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_sala_recibir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "luxnet_sala_contar",
            |mut caller: Caller<'_, EstadoTurbo>, sala_ptr: i32| -> i64 {
                let sala = leer_texto_wasm(&mut caller, sala_ptr);
                caller.data().luxnet.sala_contar(&sala) as i64
            },
        )
        .map_err(|e| format!("Error enlazando luxnet_sala_contar en Cranelift: {}", e))?;

    Ok(())
}
