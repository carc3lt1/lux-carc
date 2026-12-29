use super::turbo::{
    escribir_mapa_textos_wasm, escribir_texto_wasm, lanzar_error_host, leer_lista_textos_wasm,
    leer_texto_wasm, EstadoTurbo,
};
use crate::ast::Capacidades;
use wasmtime::{Caller, Linker};

pub(super) fn registrar_hostcalls_integracion_turbo(
    linker: &mut Linker<EstadoTurbo>,
    caps: &Capacidades,
) -> Result<(), String> {
    // ---- LUX HOST: puente (runtimes externos supervisados) ----
    if caps.puente {
        linker
            .func_wrap(
                "lux",
                "puente_disponible",
                |mut caller: Caller<'_, EstadoTurbo>, rt_ptr: i32| -> i32 {
                    let rt = leer_texto_wasm(&mut caller, rt_ptr);
                    match crate::puente::verificar_runtime_autorizado(&caller.data().caps, &rt) {
                        Ok(limpio) if crate::puente::runtime_en_path(&limpio) => 1,
                        _ => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_disponible en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_ejecutar",
                |mut caller: Caller<'_, EstadoTurbo>,
                 rt_ptr: i32,
                 args_ptr: i32,
                 entrada_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let rt = leer_texto_wasm(&mut caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&mut caller, args_ptr);
                    let entrada = leer_texto_wasm(&mut caller, entrada_ptr);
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
            .map_err(|e| format!("Error enlazando puente_ejecutar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_lanzar",
                |mut caller: Caller<'_, EstadoTurbo>,
                 uri_ptr: i32,
                 rt_ptr: i32,
                 args_ptr: i32|
                 -> i64 {
                    let uri = leer_texto_wasm(&mut caller, uri_ptr);
                    let rt = leer_texto_wasm(&mut caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&mut caller, args_ptr);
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
            .map_err(|e| format!("Error enlazando puente_lanzar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_lanzar_politica",
                |mut caller: Caller<'_, EstadoTurbo>,
                 uri_ptr: i32,
                 rt_ptr: i32,
                 args_ptr: i32,
                 politica_ptr: i32|
                 -> i64 {
                    let uri = leer_texto_wasm(&mut caller, uri_ptr);
                    let rt = leer_texto_wasm(&mut caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&mut caller, args_ptr);
                    let politica_str = leer_texto_wasm(&mut caller, politica_ptr);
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
            .map_err(|e| format!("Error enlazando puente_lanzar_politica en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_llamar",
                |mut caller: Caller<'_, EstadoTurbo>,
                 uri_ptr: i32,
                 asunto_ptr: i32,
                 carga_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let uri = leer_texto_wasm(&mut caller, uri_ptr);
                    let asunto = leer_texto_wasm(&mut caller, asunto_ptr);
                    let carga = leer_texto_wasm(&mut caller, carga_ptr);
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
            .map_err(|e| format!("Error enlazando puente_llamar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_detener",
                |mut caller: Caller<'_, EstadoTurbo>, uri_ptr: i32| -> i32 {
                    let uri = leer_texto_wasm(&mut caller, uri_ptr);
                    if caller.data().puente.detener(&uri) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_detener en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_estado",
                |mut caller: Caller<'_, EstadoTurbo>, uri_ptr: i32| -> i32 {
                    let uri = leer_texto_wasm(&mut caller, uri_ptr);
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
            .map_err(|e| format!("Error enlazando puente_estado en Cranelift: {}", e))?;
    }

    // ---- LUX HOST: docker (orquestación de contenedores OCI) ----
    if caps.docker {
        linker
            .func_wrap(
                "lux",
                "docker_ping",
                |mut caller: Caller<'_, EstadoTurbo>, ep_ptr: i32| -> i32 {
                    let ep = leer_texto_wasm(&mut caller, ep_ptr);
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
            .map_err(|e| format!("Error enlazando docker_ping en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_listar",
                |mut caller: Caller<'_, EstadoTurbo>, ep_ptr: i32, todos: i32| -> i32 {
                    let ep = leer_texto_wasm(&mut caller, ep_ptr);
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
            .map_err(|e| format!("Error enlazando docker_listar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_ejecutar",
                |mut caller: Caller<'_, EstadoTurbo>,
                 ep_ptr: i32,
                 img_ptr: i32,
                 cmd_ptr: i32,
                 env_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let ep = leer_texto_wasm(&mut caller, ep_ptr);
                    let img = leer_texto_wasm(&mut caller, img_ptr);
                    let cmd = leer_lista_textos_wasm(&mut caller, cmd_ptr);
                    let env = leer_lista_textos_wasm(&mut caller, env_ptr);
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
            .map_err(|e| format!("Error enlazando docker_ejecutar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_logs",
                |mut caller: Caller<'_, EstadoTurbo>,
                 ep_ptr: i32,
                 id_ptr: i32,
                 ultimas: i64|
                 -> i32 {
                    let ep = leer_texto_wasm(&mut caller, ep_ptr);
                    let id = leer_texto_wasm(&mut caller, id_ptr);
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
            .map_err(|e| format!("Error enlazando docker_logs en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_detener",
                |mut caller: Caller<'_, EstadoTurbo>, ep_ptr: i32, id_ptr: i32| -> i32 {
                    let ep = leer_texto_wasm(&mut caller, ep_ptr);
                    let id = leer_texto_wasm(&mut caller, id_ptr);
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
            .map_err(|e| format!("Error enlazando docker_detener en Cranelift: {}", e))?;
    }

    // ---- LUX HOST: cronos (multiversos deterministas) ----
    if caps.cronos {
        linker
            .func_wrap(
                "lux",
                "cronos_elegir",
                |mut caller: Caller<'_, EstadoTurbo>,
                 min: i64,
                 max: i64|
                 -> wasmtime::Result<i64> {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        match cinta.elegir(min, max) {
                            Ok(valor) => Ok(valor),
                            Err(_) => Err(wasmtime::Error::msg("cronos:colapso")),
                        }
                    } else if min > max {
                        Err(wasmtime::Error::msg(format!(
                            "cronos_elegir({}, {}): dominio vacío",
                            min, max
                        )))
                    } else {
                        Ok(min)
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_elegir en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_exigir",
                |mut caller: Caller<'_, EstadoTurbo>, condicion: i32| -> wasmtime::Result<()> {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        match cinta.exigir(condicion != 0) {
                            Ok(()) => Ok(()),
                            Err(_) => Err(wasmtime::Error::msg("cronos:colapso")),
                        }
                    } else if condicion != 0 {
                        Ok(())
                    } else {
                        Err(wasmtime::Error::msg(
                            "cronos_exigir falló en ejecución lineal (usa 'lux cronos' para explorar multiversos)",
                        ))
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_exigir en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_puntuar",
                |mut caller: Caller<'_, EstadoTurbo>, puntos: i64| {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        cinta.puntuar(puntos);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_puntuar en Cranelift: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_universo",
                |caller: Caller<'_, EstadoTurbo>| -> i64 {
                    caller
                        .data()
                        .cronos
                        .as_ref()
                        .map(|c| c.id_universo() as i64)
                        .unwrap_or(1)
                },
            )
            .map_err(|e| format!("Error enlazando cronos_universo en Cranelift: {}", e))?;
    }

    Ok(())
}
