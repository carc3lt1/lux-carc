use super::*;

pub(super) fn registrar(linker: &mut Linker<EstadoHost>, caps: &Capacidades) -> Result<(), String> {
    // ---- LUX HOST: red (WebSockets RFC 6455) ----
    if caps.red {
        linker
            .func_wrap(
                "lux",
                "ws_conectar",
                |mut caller: Caller<'_, EstadoHost>, url_ptr: i32| -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.conectar(&url, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return -1;
                            }
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_enviar",
                |mut caller: Caller<'_, EstadoHost>, id: i64, msg_ptr: i32| {
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    if let Err(e) = caller.data_mut().red.enviar_texto(id, &msg) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_recibir",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().red.recibir_texto(id) {
                        Ok(msg) => {
                            let ptr = escribir_texto_wasm(&mut caller, &msg);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return ADDR_EMPTY_STR;
                            }
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_enviar_bytes",
                |mut caller: Caller<'_, EstadoHost>, id: i64, datos_ptr: i32| {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    if let Err(e) = caller.data_mut().red.enviar_bytes(id, &datos) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_enviar_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_recibir_bytes",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().red.recibir_bytes(id) {
                        Ok(datos) => {
                            let ptr = escribir_bytes_wasm(&mut caller, &datos);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return ADDR_EMPTY_STR;
                            }
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_recibir_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando ws_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.tcp_escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.tcp_puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.tcp_aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_conectar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.tcp_conectar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_leer",
                |mut caller: Caller<'_, EstadoHost>, id: i64, max: i64| -> i32 {
                    match caller.data_mut().red.tcp_leer(id, max) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_leer: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_escribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, datos_ptr: i32| -> i64 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    match caller.data_mut().red.tcp_escribir(id, &datos) {
                        Ok(n) => n,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_escribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_timeout",
                |mut caller: Caller<'_, EstadoHost>, id: i64, seg: i64| {
                    if let Err(e) = caller.data_mut().red.tcp_timeout(id, seg) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.tcp_cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando tcp_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_puente",
                |mut caller: Caller<'_, EstadoHost>, id_a: i64, id_b: i64| {
                    if let Err(e) = caller.data_mut().red.tcp_puente(id_a, id_b) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_puente: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_puente_tcp",
                |mut caller: Caller<'_, EstadoHost>, id_ws: i64, id_tcp: i64| {
                    if let Err(e) = caller.data_mut().red.ws_puente_tcp(id_ws, id_tcp) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_puente_tcp: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tls_conectar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.tls_conectar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tls_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tls_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.tls_aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tls_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_obtener",
                |mut caller: Caller<'_, EstadoHost>, url_ptr: i32| -> i32 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_obtener(&url, &permitidos) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_obtener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_enviar_timeout",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        timeout_ms,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_enviar_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_peticion",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        30_000,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("ok", "verdadero"),
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                    ("error", ""),
                                ],
                            )
                        }
                        Err(e) => {
                            if e.starts_with("permiso denegado:") || e.starts_with("bloqueo anti-")
                            {
                                lanzar_error_host(&mut caller, &e);
                                0
                            } else {
                                escribir_mapa_textos_wasm(
                                    &mut caller,
                                    &[
                                        ("ok", "falso"),
                                        ("estado", "0"),
                                        ("cuerpo", ""),
                                        ("cabeceras", "{}"),
                                        ("url_final", ""),
                                        ("error", &e),
                                    ],
                                )
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_peticion: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_peticion_bytes",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_bytes_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_bytes_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        30_000,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("ok", "verdadero"),
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                    ("error", ""),
                                ],
                            )
                        }
                        Err(e) => {
                            if e.starts_with("permiso denegado:") || e.starts_with("bloqueo anti-")
                            {
                                lanzar_error_host(&mut caller, &e);
                                0
                            } else {
                                escribir_mapa_textos_wasm(
                                    &mut caller,
                                    &[
                                        ("ok", "falso"),
                                        ("estado", "0"),
                                        ("cuerpo", ""),
                                        ("cabeceras", "{}"),
                                        ("url_final", ""),
                                        ("error", &e),
                                    ],
                                )
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_peticion_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_peticion_bytes_timeout",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_bytes_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_bytes_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        timeout_ms,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("ok", "verdadero"),
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                    ("error", ""),
                                ],
                            )
                        }
                        Err(e) => {
                            if e.starts_with("permiso denegado:") || e.starts_with("bloqueo anti-")
                            {
                                lanzar_error_host(&mut caller, &e);
                                0
                            } else {
                                escribir_mapa_textos_wasm(
                                    &mut caller,
                                    &[
                                        ("ok", "falso"),
                                        ("estado", "0"),
                                        ("cuerpo", ""),
                                        ("cabeceras", "{}"),
                                        ("url_final", ""),
                                        ("error", &e),
                                    ],
                                )
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_peticion_bytes_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_peticion_timeout",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        timeout_ms,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("ok", "verdadero"),
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                    ("error", ""),
                                ],
                            )
                        }
                        Err(e) => {
                            if e.starts_with("permiso denegado:") || e.starts_with("bloqueo anti-")
                            {
                                lanzar_error_host(&mut caller, &e);
                                0
                            } else {
                                escribir_mapa_textos_wasm(
                                    &mut caller,
                                    &[
                                        ("ok", "falso"),
                                        ("estado", "0"),
                                        ("cuerpo", ""),
                                        ("cabeceras", "{}"),
                                        ("url_final", ""),
                                        ("error", &e),
                                    ],
                                )
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_peticion_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    match intentar_reproducir(&mut caller, "http_escuchar") {
                        PasoReplay::Valor(ResultadoEvento::Entero(id)) => return id,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.http_escuchar(&dir, &permitidos) {
                        Ok(id) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_escuchar",
                                dir,
                                ResultadoEvento::Entero(id),
                                false,
                            );
                            id
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_escuchar",
                                dir,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match intentar_reproducir(&mut caller, "http_puerto") {
                        PasoReplay::Valor(ResultadoEvento::Entero(p)) => return p,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data().red.http_puerto(srv_id) {
                        Ok(p) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_puerto",
                                format!("srv={}", srv_id),
                                ResultadoEvento::Entero(p),
                                false,
                            );
                            p
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_puerto",
                                format!("srv={}", srv_id),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    match intentar_reproducir(&mut caller, "http_aceptar") {
                        PasoReplay::Valor(ResultadoEvento::Mapa(pares)) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            let refs: Vec<(&str, &str)> = pares
                                .iter()
                                .map(|(k, v)| (k.as_str(), v.as_str()))
                                .collect();
                            return escribir_mapa_textos_wasm(&mut caller, &refs);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().red.http_aceptar(srv_id) {
                        Ok(req) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            let pares = vec![
                                ("id".to_string(), req.id.clone()),
                                ("metodo".to_string(), req.metodo.clone()),
                                ("ruta".to_string(), req.ruta.clone()),
                                ("consulta".to_string(), req.consulta.clone()),
                                ("cabeceras".to_string(), req.cabeceras_json.clone()),
                                ("cuerpo".to_string(), req.cuerpo.clone()),
                                ("ip".to_string(), req.ip.clone()),
                            ];
                            registrar_evento_wasm(
                                &mut caller,
                                "http_aceptar",
                                format!("{} {}", req.metodo, req.ruta),
                                ResultadoEvento::Mapa(pares),
                                true,
                            );
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("id", &req.id),
                                    ("metodo", &req.metodo),
                                    ("ruta", &req.ruta),
                                    ("consulta", &req.consulta),
                                    ("cabeceras", &req.cabeceras_json),
                                    ("cuerpo", &req.cuerpo),
                                    ("ip", &req.ip),
                                ],
                            )
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return 0;
                            }
                            registrar_evento_wasm(
                                &mut caller,
                                "http_aceptar",
                                format!("srv={}", srv_id),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_responder",
                |mut caller: Caller<'_, EstadoHost>,
                 id_ptr: i32,
                 estado: i64,
                 cab_ptr: i32,
                 cuerpo_ptr: i32| {
                    match intentar_reproducir(&mut caller, "http_responder") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    match caller
                        .data_mut()
                        .red
                        .http_responder(&id, estado, &cabeceras, &cuerpo)
                    {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "http_responder",
                            format!("status={}", estado),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_responder",
                                format!("status={}", estado),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_responder: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    caller.data_mut().red.http_cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando http_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_filtrar_con",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64, fn_ptr: i32| {
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let wasm_bytes = caller.data().wasm_actual.clone();
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let heap_base = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            let limite = heap_base.min(data.len());
                            data[..limite].to_vec()
                        })
                        .unwrap_or_default();
                    let res = crate::firewall::FiltroFirewall::nuevo(
                        &wasm_bytes,
                        &nombre_fn,
                        &memoria_estatica,
                    )
                    .and_then(|filtro| caller.data_mut().red.registrar_filtro(srv_id, filtro));
                    if let Err(e) = res {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando red_filtrar_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_filtro_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    match intentar_reproducir(&mut caller, "red_filtro_estadisticas") {
                        PasoReplay::Valor(ResultadoEvento::Mapa(pares)) => {
                            let refs: Vec<(&str, &str)> = pares
                                .iter()
                                .map(|(k, v)| (k.as_str(), v.as_str()))
                                .collect();
                            return escribir_mapa_textos_wasm(&mut caller, &refs);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return escribir_mapa_textos_wasm(&mut caller, &[]);
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => {
                            return escribir_mapa_textos_wasm(&mut caller, &[]);
                        }
                        PasoReplay::NoActivo => {}
                    }
                    let pares = if caller.data().red.tiene_filtro(srv_id) {
                        caller.data().red.filtro_estadisticas(srv_id)
                    } else {
                        caller
                            .data()
                            .pools_workers
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&srv_id).cloned())
                            .and_then(|pool| pool.estadisticas_firewall())
                            .unwrap_or_else(|| caller.data().red.filtro_estadisticas(srv_id))
                    };
                    registrar_evento_wasm(
                        &mut caller,
                        "red_filtro_estadisticas",
                        srv_id.to_string(),
                        ResultadoEvento::Mapa(pares.clone()),
                        false,
                    );
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando red_filtro_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "firewall_contar",
                |mut caller: Caller<'_, EstadoHost>, _clave_ptr: i32, _ventana_ms: i64| -> i64 {
                    lanzar_error_host(
                        &mut caller,
                        "firewall_contar() solo puede usarse dentro de una función registrada con red_filtrar_con()",
                    );
                    0
                },
            )
            .map_err(|e| format!("Error enlazando firewall_contar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "firewall_banear",
                |mut caller: Caller<'_, EstadoHost>, _ip_ptr: i32, _duracion_ms: i64| {
                    lanzar_error_host(
                        &mut caller,
                        "firewall_banear() solo puede usarse dentro de una función registrada con red_filtrar_con()",
                    );
                },
            )
            .map_err(|e| format!("Error enlazando firewall_banear: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_servir_con",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64, fn_ptr: i32, num_workers: i64| {
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let heap_base = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            let limite = heap_base.min(data.len());
                            data[..limite].to_vec()
                        })
                        .unwrap_or_default();

                    let extraido = match caller.data_mut().red.extraer_servidor_http(srv_id) {
                        Ok(e) => e,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                    };

                    let cfg = {
                        let d = caller.data();
                        crate::workers::ConfigPoolWorkers {
                            srv_id,
                            nombre_fn,
                            num_workers,
                            wasm_bytes: d.wasm_actual.clone(),
                            memoria_estatica,
                            caps: d.caps.clone(),
                            args: d.args.clone(),
                            estado_persistente: std::sync::Arc::clone(&d.estado_persistente),
                            kv: std::sync::Arc::clone(&d.kv),
                            caches_http: std::sync::Arc::clone(&d.caches_http),
                            colas: std::sync::Arc::clone(&d.colas),
                            tareas_cron: std::sync::Arc::clone(&d.tareas_cron),
                            pools_workers: std::sync::Arc::clone(&d.pools_workers),
                            enrutadores: std::sync::Arc::clone(&d.enrutadores),
                            senal_recarga: d.senal_recarga.clone(),
                            limites: LimitesEjecucion {
                                max_memoria_bytes: LimitesEjecucion::default().max_memoria_bytes,
                                max_combustible: d.max_combustible,
                            },
                            entorno_proyecto: std::sync::Arc::clone(&d.entorno_proyecto),
                        }
                    };

                    let (extraido_devuelto, res) =
                        crate::workers::ejecutar_pool_http(cfg, extraido);
                    caller
                        .data_mut()
                        .red
                        .restaurar_servidor_http(srv_id, extraido_devuelto);

                    match res {
                        Ok(true) => {
                            caller.data_mut().detenido_por_recarga = true;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_servir_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_servir_detener",
                |caller: Caller<'_, EstadoHost>, srv_id: i64| {
                    if let Ok(mapa) = caller.data().pools_workers.lock() {
                        if let Some(ctrl) = mapa.get(&srv_id) {
                            ctrl.detener
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_servir_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_workers_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let pares = caller
                        .data()
                        .pools_workers
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .map(|ctrl| ctrl.estadisticas())
                        .unwrap_or_else(|| {
                            vec![
                                ("activo".to_string(), "falso".to_string()),
                                ("workers".to_string(), "0".to_string()),
                                ("procesadas".to_string(), "0".to_string()),
                                ("en_vuelo".to_string(), "0".to_string()),
                                ("errores".to_string(), "0".to_string()),
                                ("cola_rechazadas".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando http_workers_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_enrutar_con",
                |mut caller: Caller<'_, EstadoHost>,
                 srv_id: i64,
                 fn_ptr: i32,
                 max_conexiones: i64| {
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let heap_base = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            let limite = heap_base.min(data.len());
                            data[..limite].to_vec()
                        })
                        .unwrap_or_default();

                    let extraido = match caller.data_mut().red.extraer_servidor_enrutador(srv_id) {
                        Ok(e) => e,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                    };

                    let cfg = {
                        let d = caller.data();
                        crate::enrutador::ConfigEnrutador {
                            srv_id,
                            nombre_fn,
                            max_conexiones,
                            wasm_bytes: d.wasm_actual.clone(),
                            memoria_estatica,
                            destinos_red: d.destinos_red.clone(),
                            enrutadores: std::sync::Arc::clone(&d.enrutadores),
                            senal_recarga: d.senal_recarga.clone(),
                        }
                    };

                    let (extraido_devuelto, res) =
                        crate::enrutador::ejecutar_enrutador(cfg, extraido);
                    caller
                        .data_mut()
                        .red
                        .restaurar_servidor_enrutador(srv_id, extraido_devuelto);

                    match res {
                        Ok(true) => {
                            caller.data_mut().detenido_por_recarga = true;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando red_enrutar_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_enrutador_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let pares = caller
                        .data()
                        .enrutadores
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .map(|ctrl| ctrl.estadisticas())
                        .unwrap_or_else(|| {
                            vec![
                                ("activo".to_string(), "falso".to_string()),
                                ("funcion".to_string(), String::new()),
                                ("enrutadas".to_string(), "0".to_string()),
                                ("bloqueadas".to_string(), "0".to_string()),
                                ("errores_backend".to_string(), "0".to_string()),
                                ("rechazadas_limite".to_string(), "0".to_string()),
                                ("activas".to_string(), "0".to_string()),
                                ("bytes_enviados".to_string(), "0".to_string()),
                                ("bytes_recibidos".to_string(), "0".to_string()),
                                ("ultimo_us".to_string(), "0".to_string()),
                                ("promedio_us".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando red_enrutador_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_balancear",
                |mut caller: Caller<'_, EstadoHost>, _g: i32, _c: i32| -> i32 {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_balancear() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                    ADDR_EMPTY_STR
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_balancear: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_sni",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_sni() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                    ADDR_EMPTY_STR
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_sni: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_sano",
                |mut caller: Caller<'_, EstadoHost>, _d: i32| -> i32 {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_sano() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                    0
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_sano: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_detener",
                |mut caller: Caller<'_, EstadoHost>| {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_detener() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cache_activar",
                |caller: Caller<'_, EstadoHost>, srv_id: i64, max_entradas: i64, max_mb: i64| {
                    if let Ok(mut mapa) = caller.data().caches_http.lock() {
                        mapa.insert(
                            srv_id,
                            std::sync::Arc::new(std::sync::Mutex::new(
                                crate::cache::CacheHttp::nueva(max_entradas, max_mb),
                            )),
                        );
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_cache_activar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_responder_cache",
                |mut caller: Caller<'_, EstadoHost>,
                 srv_id: i64,
                 id_ptr: i32,
                 estado: i64,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 ttl_ms: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let clave_opt = caller.data_mut().red.tomar_clave_cache_http(&id);

                    let mut cab_miss: Vec<(String, String)> = cabeceras
                        .iter()
                        .filter(|(k, _)| !k.eq_ignore_ascii_case("x-lux-cache"))
                        .cloned()
                        .collect();
                    cab_miss.push(("X-Lux-Cache".to_string(), "MISS".to_string()));

                    if let Err(e) = caller
                        .data_mut()
                        .red
                        .http_responder(&id, estado, &cab_miss, &cuerpo)
                    {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }

                    if ttl_ms > 0 {
                        if let Some(clave) = clave_opt {
                            let cache_opt = caller
                                .data()
                                .caches_http
                                .lock()
                                .ok()
                                .and_then(|m| m.get(&srv_id).cloned());
                            if let Some(cache_arc) = cache_opt {
                                let es_head = clave.starts_with("HEAD ");
                                let bytes_hit = crate::cache::serializar_respuesta_http_cache(
                                    estado, &cabeceras, &cuerpo, es_head,
                                );
                                if let Ok(mut cache) = cache_arc.lock() {
                                    cache.guardar(clave, bytes_hit, ttl_ms);
                                }
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_responder_cache: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cache_invalidar",
                |caller: Caller<'_, EstadoHost>, srv_id: i64, ruta_ptr: i32| -> i64 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cache_opt = caller
                        .data()
                        .caches_http
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned());
                    if let Some(cache_arc) = cache_opt {
                        if let Ok(mut cache) = cache_arc.lock() {
                            return cache.invalidar_exacta(&ruta);
                        }
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando cache_invalidar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cache_invalidar_prefijo",
                |caller: Caller<'_, EstadoHost>, srv_id: i64, pref_ptr: i32| -> i64 {
                    let prefijo = leer_texto_wasm(&caller, pref_ptr);
                    let cache_opt = caller
                        .data()
                        .caches_http
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned());
                    if let Some(cache_arc) = cache_opt {
                        if let Ok(mut cache) = cache_arc.lock() {
                            return cache.invalidar_prefijo(&prefijo);
                        }
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando cache_invalidar_prefijo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cache_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let pares = caller
                        .data()
                        .caches_http
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .and_then(|c| c.lock().ok().map(|guard| guard.estadisticas()))
                        .unwrap_or_else(|| {
                            vec![
                                ("activo".to_string(), "falso".to_string()),
                                ("entradas".to_string(), "0".to_string()),
                                ("bytes_usados".to_string(), "0".to_string()),
                                ("hits".to_string(), "0".to_string()),
                                ("misses".to_string(), "0".to_string()),
                                ("evicciones".to_string(), "0".to_string()),
                                ("invalidaciones".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando http_cache_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "traza_otlp_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 url_ptr: i32,
                 srv_ptr: i32,
                 op_ptr: i32,
                 dur_ms: i64,
                 attrs_ptr: i32|
                 -> i32 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let servicio = leer_texto_wasm(&caller, srv_ptr);
                    let operacion = leer_texto_wasm(&caller, op_ptr);
                    let attrs = leer_mapa_textos_wasm(&caller, attrs_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let payload = crate::observabilidad::construir_payload_otlp_json(
                        &servicio, &operacion, dur_ms, &attrs,
                    );
                    let cabeceras =
                        vec![("Content-Type".to_string(), "application/json".to_string())];
                    let ok = caller
                        .data_mut()
                        .red
                        .http_enviar("POST", &url, &cabeceras, &payload, &permitidos)
                        .is_ok();
                    if ok {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando traza_otlp_enviar: {}", e))?;

        if caps.archivos {
            linker
                .func_wrap(
                    "lux",
                    "https_escuchar",
                    |mut caller: Caller<'_, EstadoHost>,
                     dir_ptr: i32,
                     cert_ptr: i32,
                     clave_ptr: i32|
                     -> i64 {
                        let dir = leer_texto_wasm(&caller, dir_ptr);
                        let cert = leer_texto_wasm(&caller, cert_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        let permitidos = match exigir_permiso_red(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let rutas = match exigir_permiso_archivos(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        let cert_path = match validar_ruta_archivo(&cert, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let clave_path = match validar_ruta_archivo(&clave, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        match caller.data_mut().red.https_escuchar(
                            &dir,
                            &cert_path,
                            &clave_path,
                            &permitidos,
                        ) {
                            Ok(id) => id,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                -1
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando https_escuchar: {}", e))?;
            linker
                .func_wrap(
                    "lux",
                    "tls_escuchar",
                    |mut caller: Caller<'_, EstadoHost>,
                     dir_ptr: i32,
                     cert_ptr: i32,
                     clave_ptr: i32|
                     -> i64 {
                        let dir = leer_texto_wasm(&caller, dir_ptr);
                        let cert = leer_texto_wasm(&caller, cert_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        let permitidos = match exigir_permiso_red(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let rutas = match exigir_permiso_archivos(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        let cert_path = match validar_ruta_archivo(&cert, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let clave_path = match validar_ruta_archivo(&clave, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        match caller.data_mut().red.tls_escuchar(
                            &dir,
                            &cert_path,
                            &clave_path,
                            &permitidos,
                        ) {
                            Ok(id) => id,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                -1
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando tls_escuchar: {}", e))?;
        }

        linker
            .func_wrap(
                "lux",
                "mqtt_conectar",
                |mut caller: Caller<'_, EstadoHost>,
                 url_ptr: i32,
                 cid_ptr: i32,
                 user_ptr: i32,
                 pass_ptr: i32|
                 -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cid = leer_texto_wasm(&caller, cid_ptr);
                    let user = leer_texto_wasm(&caller, user_ptr);
                    let pass = leer_texto_wasm(&caller, pass_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller
                        .data_mut()
                        .mqtt
                        .conectar(&url, &cid, &user, &pass, &permitidos)
                    {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_publicar",
                |mut caller: Caller<'_, EstadoHost>, id: i64, tema_ptr: i32, msg_ptr: i32| -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    match caller.data_mut().mqtt.publicar(id, &tema, &msg) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_publicar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_publicar_opciones",
                |mut caller: Caller<'_, EstadoHost>,
                 id: i64,
                 tema_ptr: i32,
                 msg_ptr: i32,
                 qos: i64,
                 retenido: i32|
                 -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    match caller.data_mut().mqtt.publicar_opciones(
                        id,
                        &tema,
                        &msg,
                        qos,
                        retenido != 0,
                    ) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_publicar_opciones: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_suscribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, tema_ptr: i32, qos: i64| -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    match caller.data_mut().mqtt.suscribir(id, &tema, qos) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_suscribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_desuscribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, tema_ptr: i32| -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    match caller.data_mut().mqtt.desuscribir(id, &tema) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_desuscribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_recibir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, timeout_ms: i64| -> i32 {
                    match caller.data_mut().mqtt.recibir(id, timeout_ms) {
                        Ok(Some(json)) => {
                            let ptr = escribir_texto_wasm(&mut caller, &json);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Ok(None) => {
                            recargar_combustible_espera(&mut caller);
                            ADDR_EMPTY_STR
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_ping",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().mqtt.ping(id) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_ping: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    if caller.data_mut().mqtt.cerrar(id) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_cerrar: {}", e))?;
        linker
            .func_wrap(
                "lux",
                "mqtt_conectar_opciones",
                |mut caller: Caller<'_, EstadoHost>,
                 url_ptr: i32,
                 cid_ptr: i32,
                 user_ptr: i32,
                 pass_ptr: i32,
                 opts_ptr: i32|
                 -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cid = leer_texto_wasm(&caller, cid_ptr);
                    let user = leer_texto_wasm(&caller, user_ptr);
                    let pass = leer_texto_wasm(&caller, pass_ptr);
                    let opts = leer_texto_wasm(&caller, opts_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().mqtt.conectar_opciones(
                        &url,
                        &cid,
                        &user,
                        &pass,
                        &opts,
                        &permitidos,
                    ) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_conectar_opciones: {}", e))?;
        linker
            .func_wrap(
                "lux",
                "mqtt_reconectar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().mqtt.reconectar(id, &permitidos) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_reconectar: {}", e))?;
    }

    Ok(())
}
