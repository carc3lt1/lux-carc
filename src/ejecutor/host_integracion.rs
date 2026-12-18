use super::*;

pub(super) fn registrar(
    linker: &mut Linker<EstadoHost>,
    caps: &Capacidades,
) -> Result<(), String> {
    // ---- LUX HOST: luxnet (LXP/1 full-duplex cifrado + relay NAT) ----
    if caps.luxnet {
        linker
            .func_wrap(
                "lux",
                "luxnet_mi_id",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    let id = caller.data().luxnet.mi_id();
                    escribir_texto_wasm(&mut caller, &id)
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_mi_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().luxnet.puerto(srv_id) {
                        Ok(p) => p as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64, timeout_ms: i64| -> i64 {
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
            .map_err(|e| format!("Error enlazando luxnet_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_conectar",
                |mut caller: Caller<'_, EstadoHost>, dest_ptr: i32| -> i64 {
                    let dest = leer_texto_wasm(&caller, dest_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 conn_id: i64,
                 verbo_ptr: i32,
                 id_flujo: i64,
                 ruta_ptr: i32,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i32 {
                    let verbo = leer_texto_wasm(&caller, verbo_ptr);
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_recibir",
                |mut caller: Caller<'_, EstadoHost>, conn_id: i64, timeout_ms: i64| -> i32 {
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
            .map_err(|e| format!("Error enlazando luxnet_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_responder",
                |mut caller: Caller<'_, EstadoHost>,
                 conn_id: i64,
                 id_flujo: i64,
                 codigo: i64,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i32 {
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_responder: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_emitir",
                |mut caller: Caller<'_, EstadoHost>,
                 conn_id: i64,
                 id_flujo: i64,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i32 {
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_emitir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_recibir_respuesta",
                |mut caller: Caller<'_, EstadoHost>, conn_id: i64, timeout_ms: i64| -> i32 {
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
            .map_err(|e| format!("Error enlazando luxnet_recibir_respuesta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_cuerpo_bytes",
                |mut caller: Caller<'_, EstadoHost>, conn_id: i64| -> i32 {
                    match caller.data().luxnet.ultimo_cuerpo_bytes(conn_id) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_cuerpo_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_cerrar",
                |caller: Caller<'_, EstadoHost>, handle_id: i64| -> i32 {
                    if caller.data().luxnet.cerrar(handle_id) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_unir",
                |mut caller: Caller<'_, EstadoHost>,
                 sala_ptr: i32,
                 conn_id: i64,
                 id_flujo: i64|
                 -> i32 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_sala_unir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_salir",
                |caller: Caller<'_, EstadoHost>, sala_ptr: i32, conn_id: i64| -> i32 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    if caller.data().luxnet.sala_salir(&sala, conn_id) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_salir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_difundir",
                |caller: Caller<'_, EstadoHost>,
                 sala_ptr: i32,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i64 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    caller.data().luxnet.sala_difundir(&sala, &tipo, datos) as i64
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_difundir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_recibir",
                |mut caller: Caller<'_, EstadoHost>, sala_ptr: i32, timeout_ms: i64| -> i32 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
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
            .map_err(|e| format!("Error enlazando luxnet_sala_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_contar",
                |caller: Caller<'_, EstadoHost>, sala_ptr: i32| -> i64 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    caller.data().luxnet.sala_contar(&sala) as i64
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_contar: {}", e))?;
    }

    if caps.puente {
        linker
            .func_wrap(
                "lux",
                "puente_disponible",
                |caller: Caller<'_, EstadoHost>, rt_ptr: i32| -> i32 {
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    match crate::puente::verificar_runtime_autorizado(&caller.data().caps, &rt) {
                        Ok(limpio) if crate::puente::runtime_en_path(&limpio) => 1,
                        _ => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_disponible: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 rt_ptr: i32,
                 args_ptr: i32,
                 entrada_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let entrada = leer_texto_wasm(&caller, entrada_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::puente::ejecutar_puntual(
                        &caps_act,
                        &rt,
                        &args,
                        &entrada,
                        timeout_ms.max(0) as u64,
                    ) {
                        Ok(res) => {
                            let ok_s = if res.ok { "verdadero" } else { "falso" };
                            let to_s = if res.timeout { "verdadero" } else { "falso" };
                            let cod_s = res.codigo.to_string();
                            let pares = vec![
                                ("ok", ok_s),
                                ("codigo", cod_s.as_str()),
                                ("salida", res.salida.as_str()),
                                ("error", res.error.as_str()),
                                ("timeout", to_s),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_lanzar",
                |mut caller: Caller<'_, EstadoHost>,
                 uri_ptr: i32,
                 rt_ptr: i32,
                 args_ptr: i32|
                 -> i64 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let caps_act = caller.data().caps.clone();
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let padre_pid = caller.data().kernel_pid;
                    let gestor = std::sync::Arc::clone(&caller.data().puente);
                    match gestor.lanzar(&caps_act, &nucleo, padre_pid, &uri, &rt, &args) {
                        Ok(pid) => pid as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_lanzar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_lanzar_politica",
                |mut caller: Caller<'_, EstadoHost>,
                 uri_ptr: i32,
                 rt_ptr: i32,
                 args_ptr: i32,
                 politica_ptr: i32|
                 -> i64 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let politica_str = leer_texto_wasm(&caller, politica_ptr);
                    let politica = match crate::kernel::PoliticaReinicio::desde_str(&politica_str) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let caps_act = caller.data().caps.clone();
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let padre_pid = caller.data().kernel_pid;
                    let gestor = std::sync::Arc::clone(&caller.data().puente);
                    match gestor.lanzar_con_politica(
                        &caps_act, &nucleo, padre_pid, &uri, &rt, &args, politica,
                    ) {
                        Ok(pid) => pid as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_lanzar_politica: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_llamar",
                |mut caller: Caller<'_, EstadoHost>,
                 uri_ptr: i32,
                 asunto_ptr: i32,
                 carga_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let asunto = leer_texto_wasm(&caller, asunto_ptr);
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().puente);
                    match gestor.llamar(&uri, &asunto, &carga, timeout_ms.max(0) as u64) {
                        Ok(resp) => {
                            let ok_s = if resp.ok { "verdadero" } else { "falso" };
                            let pares = vec![
                                ("ok", ok_s),
                                ("carga", resp.carga.as_str()),
                                ("error", resp.error.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_llamar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_detener",
                |caller: Caller<'_, EstadoHost>, uri_ptr: i32| -> i32 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    if caller.data().puente.detener(&uri) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_estado",
                |mut caller: Caller<'_, EstadoHost>, uri_ptr: i32| -> i32 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let est = caller.data().puente.estado(&uri);
                    let existe_s = if est.existe { "verdadero" } else { "falso" };
                    let activo_s = if est.activo { "verdadero" } else { "falso" };
                    let pid_s = est.pid.to_string();
                    let os_pid_s = est.os_pid.to_string();
                    let reinicios_s = est.reinicios.to_string();
                    let backoff_s = est.backoff_ms.to_string();
                    let pares = vec![
                        ("existe", existe_s),
                        ("uri", est.uri.as_str()),
                        ("estado", est.estado.as_str()),
                        ("activo", activo_s),
                        ("pid", pid_s.as_str()),
                        ("os_pid", os_pid_s.as_str()),
                        ("politica", est.politica.as_str()),
                        ("reinicios", reinicios_s.as_str()),
                        ("backoff_ms", backoff_s.as_str()),
                        ("ultimo_error", est.ultimo_error.as_str()),
                    ];
                    escribir_mapa_textos_wasm(&mut caller, &pares)
                },
            )
            .map_err(|e| format!("Error enlazando puente_estado: {}", e))?;
    }

    if caps.docker {
        linker
            .func_wrap(
                "lux",
                "docker_ping",
                |mut caller: Caller<'_, EstadoHost>, ep_ptr: i32| -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::ping(&caps_act, &ep) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_ping: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_listar",
                |mut caller: Caller<'_, EstadoHost>, ep_ptr: i32, todos: i32| -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::listar_contenedores(&caps_act, &ep, todos != 0) {
                        Ok(json) => escribir_texto_wasm(&mut caller, &json),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_texto_wasm(&mut caller, "[]")
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_listar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 ep_ptr: i32,
                 img_ptr: i32,
                 cmd_ptr: i32,
                 env_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let img = leer_texto_wasm(&caller, img_ptr);
                    let cmd = leer_lista_textos_wasm(&caller, cmd_ptr);
                    let env = leer_lista_textos_wasm(&caller, env_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::ejecutar_contenedor(
                        &caps_act,
                        &ep,
                        &img,
                        &cmd,
                        &env,
                        timeout_ms.max(0) as u64,
                    ) {
                        Ok(res) => {
                            let ok_s = if res.ok { "verdadero" } else { "falso" };
                            let cod_s = res.codigo.to_string();
                            let pares = vec![
                                ("ok", ok_s),
                                ("id", res.id.as_str()),
                                ("codigo", cod_s.as_str()),
                                ("salida", res.salida.as_str()),
                                ("error", res.error.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_logs",
                |mut caller: Caller<'_, EstadoHost>,
                 ep_ptr: i32,
                 id_ptr: i32,
                 ultimas: i64|
                 -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::obtener_logs(&caps_act, &ep, &id, ultimas.max(0) as u64) {
                        Ok(logs) => escribir_texto_wasm(&mut caller, &logs),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_texto_wasm(&mut caller, "")
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_logs: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_detener",
                |mut caller: Caller<'_, EstadoHost>, ep_ptr: i32, id_ptr: i32| -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::detener_contenedor(&caps_act, &ep, &id) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_detener: {}", e))?;
    }

    Ok(())
}
