use super::*;

pub(super) fn registrar(linker: &mut Linker<EstadoHost>, caps: &Capacidades) -> Result<(), String> {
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
                    if let ModoCajaNegra::Grabar(ref mut g) = caller.data_mut().caja_negra {
                        g.salida_consola.extend_from_slice(&buf);
                    }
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
            .map_err(|e| format!("Error enlazando leer_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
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
            .map_err(|e| format!("Error enlazando escribir_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "agregar_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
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
            .map_err(|e| format!("Error enlazando agregar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "existe_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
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
            .map_err(|e| format!("Error enlazando existe_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "borrar_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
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
            .map_err(|e| format!("Error enlazando borrar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "crear_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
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
            .map_err(|e| format!("Error enlazando crear_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "listar_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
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
            .map_err(|e| format!("Error enlazando listar_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "leer_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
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
            .map_err(|e| format!("Error enlazando leer_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, datos_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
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
            .map_err(|e| format!("Error enlazando escribir_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "info_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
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
            .map_err(|e| format!("Error enlazando info_archivo: {}", e))?;
    }

    // ---- LUX HOST: sistema ----
    if caps.sistema {
        linker
            .func_wrap(
                "lux",
                "ejecutar_comando",
                |mut caller: Caller<'_, EstadoHost>, prog_ptr: i32, args_ptr: i32| -> i32 {
                    let prog = leer_texto_wasm(&caller, prog_ptr);
                    let permitidos = match exigir_permiso_sistema(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !permitidos.is_empty() && !permitidos.iter().any(|c| c == &prog) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: comando '{}' no autorizado por 'pide sistema'",
                                prog
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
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
            .map_err(|e| format!("Error enlazando ejecutar_comando: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ejecutar_shell",
                |mut caller: Caller<'_, EstadoHost>, cmd_ptr: i32| -> i32 {
                    let permitidos = match exigir_permiso_sistema(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !permitidos.is_empty() {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'ejecutar_shell' no está permitido con 'pide sistema' restringido",
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let cmd = leer_texto_wasm(&caller, cmd_ptr);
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
            .map_err(|e| format!("Error enlazando ejecutar_shell: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "argumentos",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    if let Err(e) = exigir_permiso_sistema(&caller) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let args = caller.data().args.clone();
                    escribir_lista_textos_wasm(&mut caller, &args)
                },
            )
            .map_err(|e| format!("Error enlazando argumentos: {}", e))?;
    }

    // ---- LUX HOST: entorno ----
    if caps.entorno {
        linker
            .func_wrap(
                "lux",
                "var_entorno",
                |mut caller: Caller<'_, EstadoHost>, nombre_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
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
            .map_err(|e| format!("Error enlazando var_entorno: {}", e))?;
    }

    // ---- LUX HOST: tiempo ----
    if caps.tiempo {
        linker
            .func_wrap(
                "lux",
                "tarea_cada",
                |mut caller: Caller<'_, EstadoHost>,
                 nombre_ptr: i32,
                 intervalo_ms: i64,
                 fn_ptr: i32|
                 -> i64 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return 0;
                    }
                    let guardia_cron = match reservar_cupo_cron(&caller.data().tareas_cron) {
                        Ok(g) => g,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let hb = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            data[..hb.min(data.len())].to_vec()
                        })
                        .unwrap_or_default();

                    let res = {
                        let d = caller.data();
                        crate::colas::arrancar_tarea_cron(
                            nombre,
                            intervalo_ms,
                            nombre_fn,
                            d.wasm_actual.clone(),
                            memoria_estatica,
                            d.caps.clone(),
                            d.args.clone(),
                            std::sync::Arc::clone(&d.estado_persistente),
                            std::sync::Arc::clone(&d.kv),
                            std::sync::Arc::clone(&d.caches_http),
                            std::sync::Arc::clone(&d.colas),
                            std::sync::Arc::clone(&d.pools_workers),
                            std::sync::Arc::clone(&d.enrutadores),
                            std::sync::Arc::clone(&d.tareas_cron),
                            LimitesEjecucion {
                                max_memoria_bytes: LimitesEjecucion::default().max_memoria_bytes,
                                max_combustible: d.max_combustible,
                            },
                            std::sync::Arc::clone(&d.entorno_proyecto),
                        )
                    };

                    match res {
                        Ok(ctrl) => {
                            let id = caller.data().siguiente_tarea_id;
                            caller.data_mut().siguiente_tarea_id = id.saturating_add(1);
                            if let Ok(mut mapa) = caller.data().tareas_cron.lock() {
                                mapa.insert(id, ctrl);
                                drop(guardia_cron);
                            }
                            id
                        }
                        Err(e) => {
                            drop(guardia_cron);
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tarea_cada: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tarea_detener",
                |caller: Caller<'_, EstadoHost>, id: i64| {
                    let ctrl_opt = caller
                        .data()
                        .tareas_cron
                        .lock()
                        .ok()
                        .and_then(|mut m| m.remove(&id));
                    if let Some(ctrl_arc) = ctrl_opt {
                        if let Ok(mut ctrl) = ctrl_arc.lock() {
                            ctrl.detener_y_esperar();
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tarea_detener: {}", e))?;
        linker
            .func_wrap(
                "lux",
                "ahora_ms",
                |mut caller: Caller<'_, EstadoHost>| -> i64 {
                    match intentar_reproducir(&mut caller, "ahora_ms") {
                        PasoReplay::Valor(ResultadoEvento::Entero(ms)) => return ms,
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    let ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    registrar_evento_wasm(
                        &mut caller,
                        "ahora_ms",
                        String::new(),
                        ResultadoEvento::Entero(ms),
                        false,
                    );
                    ms
                },
            )
            .map_err(|e| format!("Error enlazando ahora_ms: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "dormir",
                |mut caller: Caller<'_, EstadoHost>, ms: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    if ms > 0 {
                        thread::sleep(Duration::from_millis(ms as u64));
                        recargar_combustible_espera(&mut caller);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando dormir: {}", e))?;
    }

    // ---- LUX HOST: cronos (Multiversos / backtracking determinista) ----
    if caps.cronos {
        linker
            .func_wrap(
                "lux",
                "cronos_elegir",
                |mut caller: Caller<'_, EstadoHost>,
                 min: i64,
                 max: i64|
                 -> Result<i64, wasmi::Error> {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        match cinta.elegir(min, max) {
                            Ok(valor) => Ok(valor),
                            Err(_) => Err(wasmi::Error::new("cronos:colapso")),
                        }
                    } else if min > max {
                        Err(wasmi::Error::new(format!(
                            "cronos_elegir({}, {}): dominio vacío",
                            min, max
                        )))
                    } else {
                        Ok(min)
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_elegir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_exigir",
                |mut caller: Caller<'_, EstadoHost>, condicion: i32| -> Result<(), wasmi::Error> {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        match cinta.exigir(condicion != 0) {
                            Ok(()) => Ok(()),
                            Err(_) => Err(wasmi::Error::new("cronos:colapso")),
                        }
                    } else if condicion != 0 {
                        Ok(())
                    } else {
                        Err(wasmi::Error::new(
                            "cronos_exigir falló en ejecución lineal (usa 'lux cronos' para explorar multiversos)",
                        ))
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_exigir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_puntuar",
                |mut caller: Caller<'_, EstadoHost>, puntos: i64| {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        cinta.puntuar(puntos);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_puntuar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_universo",
                |caller: Caller<'_, EstadoHost>| -> i64 {
                    caller
                        .data()
                        .cronos
                        .as_ref()
                        .map(|c| c.id_universo() as i64)
                        .unwrap_or(1)
                },
            )
            .map_err(|e| format!("Error enlazando cronos_universo: {}", e))?;
    }

    Ok(())
}
