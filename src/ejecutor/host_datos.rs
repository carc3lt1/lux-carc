use super::*;

pub(super) fn registrar(
    linker: &mut Linker<EstadoHost>,
    caps: &Capacidades,
) -> Result<(), String> {
    // ---- LUX HOST: base_datos (SQLite embebido) ----
    if caps.base_datos {
        linker
            .func_wrap(
                "lux",
                "db_abrir",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i64 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    match intentar_reproducir(&mut caller, "db_abrir") {
                        PasoReplay::Valor(ResultadoEvento::Entero(id)) => return id,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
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
                        Ok(id) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_abrir",
                                ruta,
                                ResultadoEvento::Entero(id),
                                false,
                            );
                            id
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_abrir",
                                ruta,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_abrir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i64 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    match intentar_reproducir(&mut caller, "db_ejecutar") {
                        PasoReplay::Valor(ResultadoEvento::Entero(n)) => return n,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.ejecutar(db_id, &sql, &params) {
                        Ok(n) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ejecutar",
                                sql,
                                ResultadoEvento::Entero(n),
                                false,
                            );
                            n
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ejecutar",
                                sql,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    match intentar_reproducir(&mut caller, "db_consultar") {
                        PasoReplay::Valor(ResultadoEvento::Texto(json)) => {
                            return escribir_texto_wasm(&mut caller, &json);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.consultar(db_id, &sql, &params) {
                        Ok(json) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar",
                                sql,
                                ResultadoEvento::Texto(json.clone()),
                                false,
                            );
                            escribir_texto_wasm(&mut caller, &json)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar",
                                sql,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar_uno",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    match intentar_reproducir(&mut caller, "db_consultar_uno") {
                        PasoReplay::Valor(ResultadoEvento::Mapa(fila)) => {
                            let pares: Vec<(&str, &str)> =
                                fila.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            return escribir_mapa_textos_wasm(&mut caller, &pares);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.consultar_uno(db_id, &sql, &params) {
                        Ok(fila) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar_uno",
                                sql,
                                ResultadoEvento::Mapa(fila.clone()),
                                false,
                            );
                            let pares: Vec<(&str, &str)> =
                                fila.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar_uno",
                                sql,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar_uno: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ultimo_id",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| -> i64 {
                    match intentar_reproducir(&mut caller, "db_ultimo_id") {
                        PasoReplay::Valor(ResultadoEvento::Entero(id)) => return id,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data().bd.ultimo_id(db_id) {
                        Ok(id) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ultimo_id",
                                String::new(),
                                ResultadoEvento::Entero(id),
                                false,
                            );
                            id
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ultimo_id",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ultimo_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_iniciar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    match intentar_reproducir(&mut caller, "db_iniciar") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().bd.iniciar(db_id) {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "db_iniciar",
                            String::new(),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_iniciar",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_iniciar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_confirmar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    match intentar_reproducir(&mut caller, "db_confirmar") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().bd.confirmar(db_id) {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "db_confirmar",
                            String::new(),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_confirmar",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_confirmar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_revertir",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    match intentar_reproducir(&mut caller, "db_revertir") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().bd.revertir(db_id) {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "db_revertir",
                            String::new(),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_revertir",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_revertir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_cerrar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    caller.data_mut().bd.cerrar(db_id);
                },
            )
            .map_err(|e| format!("Error enlazando db_cerrar: {}", e))?;
    }

    // ---- LUX HOST: cripto (ring) ----
    if caps.cripto {
        linker
            .func_wrap(
                "lux",
                "sha256",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "sha256_bytes",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&caller, clave_ptr);
                    let msg = leer_bytes_wasm(&caller, msg_ptr);
                    let hex = crate::cripto::hmac_sha256_hex(&clave, &msg);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256_bytes",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&caller, clave_ptr);
                    let msg = leer_bytes_wasm(&caller, msg_ptr);
                    let mac = crate::cripto::hmac_sha256_bytes(&clave, &msg);
                    escribir_bytes_wasm(&mut caller, &mac)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::hex_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hex_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::hex_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando hex_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let b64 = crate::cripto::base64_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::base64_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let b64 = crate::cripto::base64url_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64url_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::base64url_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64url_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "aleatorio_bytes",
                |mut caller: Caller<'_, EstadoHost>, n: i64| -> i32 {
                    match intentar_reproducir(&mut caller, "aleatorio_bytes") {
                        PasoReplay::Valor(ResultadoEvento::Bytes(bytes)) => {
                            return escribir_bytes_wasm(&mut caller, &bytes);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    match crate::cripto::aleatorio_bytes(n) {
                        Ok(bytes) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "aleatorio_bytes",
                                format!("n={}", n),
                                ResultadoEvento::Bytes(bytes.clone()),
                                false,
                            );
                            escribir_bytes_wasm(&mut caller, &bytes)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "aleatorio_bytes",
                                format!("n={}", n),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando aleatorio_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "uuid_v4",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    match intentar_reproducir(&mut caller, "uuid_v4") {
                        PasoReplay::Valor(ResultadoEvento::Texto(u)) => {
                            return escribir_texto_wasm(&mut caller, &u);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    match crate::cripto::uuid_v4() {
                        Ok(u) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "uuid_v4",
                                String::new(),
                                ResultadoEvento::Texto(u.clone()),
                                false,
                            );
                            escribir_texto_wasm(&mut caller, &u)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "uuid_v4",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando uuid_v4: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "comparar_constante",
                |caller: Caller<'_, EstadoHost>, a_ptr: i32, b_ptr: i32| -> i32 {
                    let a = leer_bytes_wasm(&caller, a_ptr);
                    let b = leer_bytes_wasm(&caller, b_ptr);
                    if crate::cripto::comparar_constante(&a, &b) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando comparar_constante: {}", e))?;
    }


    Ok(())
}
