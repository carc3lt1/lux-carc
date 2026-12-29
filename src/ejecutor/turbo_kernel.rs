use super::turbo::{
    escribir_bytes_wasm, escribir_mapa_textos_wasm, escribir_texto_wasm, lanzar_error_host,
    leer_bytes_wasm, leer_texto_wasm, recargar_combustible_espera, EstadoTurbo,
};
use super::{
    lanzar_hilo_proceso_kernel, lanzar_hilo_proceso_kernel_con_senal, obtener_clave_puente_kernel,
    resolver_ruta_segura, validar_ruta_archivo, validar_wasm_kernel, LimitesEjecucion,
    SenalArranqueHotswap,
};
use crate::ast::Capacidades;
use crate::runtime::ADDR_EMPTY_STR;
use std::path::Path;
use wasmtime::{Caller, Linker};

fn exigir_permiso_kernel(caller: &Caller<'_, EstadoTurbo>) -> Result<(), String> {
    if !caller.data().caps.kernel {
        return Err("Permiso de kernel denegado: requiere 'pide kernel'".to_string());
    }
    Ok(())
}

fn verificar_acceso_kernel(
    caller: &Caller<'_, EstadoTurbo>,
    direccion: &str,
) -> Result<(), String> {
    let d = caller.data();
    if !d.caps.kernel {
        return Err("Permiso de kernel denegado: requiere 'pide kernel'".to_string());
    }
    if d.caps.kernel_libre {
        return Ok(());
    }
    if crate::kernel::direccion_autorizada(direccion, &d.caps.rutas_kernel, false) {
        return Ok(());
    }
    if let Ok(crate::kernel::DireccionKernel::Pid(pid)) =
        crate::kernel::DireccionKernel::parsear(direccion)
    {
        if let Some(proc) = d.nucleo.obtener_proceso(pid) {
            if crate::kernel::direccion_autorizada(&proc.direccion, &d.caps.rutas_kernel, false) {
                return Ok(());
            }
        }
    }
    Err(format!(
        "Permiso de kernel denegado para '{}' (autorizado: {:?})",
        direccion, d.caps.rutas_kernel
    ))
}

fn verificar_acceso_red_kernel(caller: &Caller<'_, EstadoTurbo>, nodo: &str) -> Result<(), String> {
    let d = caller.data();
    if !d.caps.red {
        return Err(format!(
            "Acceder al nodo remoto '{}' vía 'lux://red/*' requiere permiso 'pide red'",
            nodo
        ));
    }
    if d.caps.red_libre || d.caps.red_vpn() {
        return Ok(());
    }
    let nodo_norm = nodo.trim().to_ascii_lowercase();
    let host_solo = nodo_norm.split(':').next().unwrap_or("");
    let autorizado = d.destinos_red.iter().any(|p| {
        let pn = p.trim().to_ascii_lowercase();
        pn == "*" || pn == nodo_norm || pn == host_solo
    });
    if autorizado {
        Ok(())
    } else {
        Err(format!(
            "Permiso de red denegado para nodo remoto '{}' (autorizado en 'pide red': {:?})",
            nodo, d.destinos_red
        ))
    }
}

fn resolver_codigo_o_archivo_kernel(
    caller: &Caller<'_, EstadoTurbo>,
    fuente_o_ruta: &str,
    operacion: &str,
) -> Result<String, String> {
    if !fuente_o_ruta.contains('\n') && fuente_o_ruta.trim().ends_with(".lux") {
        let caps_padre = &caller.data().caps;
        if !caps_padre.archivos {
            return Err(format!(
                "Cargar un archivo .lux con {}() requiere 'pide archivos' (o pasa código Lux inline)",
                operacion
            ));
        }
        let ruta_segura = if caps_padre.archivos_libre {
            resolver_ruta_segura(Path::new(fuente_o_ruta.trim()))?
        } else {
            validar_ruta_archivo(fuente_o_ruta.trim(), &caller.data().rutas_archivos)?
        };
        std::fs::read_to_string(&ruta_segura)
            .map_err(|e| format!("No se pudo leer '{}': {}", fuente_o_ruta, e))
    } else {
        Ok(fuente_o_ruta.to_string())
    }
}

fn sincronizar_fuel_kernel(caller: &Caller<'_, EstadoTurbo>) {
    let pid = caller.data().kernel_pid;
    let max_fuel = caller.data().max_combustible;
    if pid > 0 && max_fuel > 0 {
        if let Ok(restante) = caller.get_fuel() {
            caller
                .data()
                .nucleo
                .registrar_fuel(pid, max_fuel.saturating_sub(restante));
        }
    }
}

fn aplicar_penalizacion_fuel_ipc(caller: &mut Caller<'_, EstadoTurbo>, penalizacion: u64) {
    if penalizacion == 0 {
        return;
    }
    if let Ok(actual) = caller.get_fuel() {
        let nuevo = actual.saturating_sub(penalizacion);
        let _ = caller.set_fuel(nuevo);
        sincronizar_fuel_kernel(caller);
    }
}

fn manejar_error_rpc_kernel(
    caller: &mut Caller<'_, EstadoTurbo>,
    nucleo: &std::sync::Arc<crate::kernel::NucleoLux>,
    err: &crate::kernel::ErrorRpc,
) {
    if matches!(
        err.motivo,
        crate::kernel::MotivoFalloRpc::CicloDetectado
            | crate::kernel::MotivoFalloRpc::CircuitoAbierto
    ) {
        let penalizacion = nucleo.config().penalizacion_fuel_ciclo_ipc;
        aplicar_penalizacion_fuel_ipc(caller, penalizacion);
    }
    lanzar_error_host(caller, &err.mensaje);
}

#[allow(clippy::too_many_arguments)]
fn despachar_ipc_remoto_kernel(
    caller: &mut Caller<'_, EstadoTurbo>,
    nucleo: &std::sync::Arc<crate::kernel::NucleoLux>,
    pid: u64,
    nodo: &str,
    destino_remoto: &str,
    asunto: &str,
    carga: &str,
    esperar_respuesta: bool,
    timeout_ms: u64,
) -> Result<String, String> {
    verificar_acceso_red_kernel(caller, nodo)?;
    let clave = obtener_clave_puente_kernel()?;
    let origen_uri = nucleo
        .obtener_proceso(pid)
        .map(|p| p.direccion.clone())
        .unwrap_or_else(|| format!("@{}", pid));
    crate::enjambre::enviar_ipc_remoto(
        nodo,
        &clave,
        &origen_uri,
        destino_remoto,
        asunto,
        carga,
        esperar_respuesta,
        timeout_ms,
    )
}

pub(super) fn registrar_hostcalls_kernel_turbo(
    linker: &mut Linker<EstadoTurbo>,
    caps: &Capacidades,
) -> Result<(), String> {
    if !caps.kernel {
        return Ok(());
    }

    // ---- Identidad y ciclo de vida de procesos ----
    linker
        .func_wrap(
            "lux",
            "kernel_mi_pid",
            |caller: Caller<'_, EstadoTurbo>| -> i64 {
                if !caller.data().caps.kernel {
                    return 0;
                }
                caller.data().kernel_pid as i64
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mi_pid en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_lanzar",
            |mut caller: Caller<'_, EstadoTurbo>,
             dir_ptr: i32,
             fuente_ptr: i32,
             max_fuel: i64,
             politica_ptr: i32|
             -> i64 {
                let direccion = leer_texto_wasm(&mut caller, dir_ptr);
                let fuente_o_ruta = leer_texto_wasm(&mut caller, fuente_ptr);
                let politica_str = leer_texto_wasm(&mut caller, politica_ptr);

                if let Err(e) = verificar_acceso_kernel(&caller, &direccion) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }

                let politica = match crate::kernel::PoliticaReinicio::desde_str(&politica_str) {
                    Ok(p) => p,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                };

                let fuente = match resolver_codigo_o_archivo_kernel(
                    &caller,
                    &fuente_o_ruta,
                    "kernel_lanzar",
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                };

                let (wasm_hijo, caps_hijo) = match crate::compilar_fuente(&fuente) {
                    Ok(res) => res,
                    Err(e) => {
                        lanzar_error_host(
                            &mut caller,
                            &format!("Error compilando proceso hijo '{}': {}", direccion, e),
                        );
                        return -1;
                    }
                };

                let fuel_hijo = if max_fuel > 0 {
                    max_fuel as u64
                } else {
                    LimitesEjecucion::default().max_combustible
                };
                let padre_pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                let entorno_hijo = std::sync::Arc::new(caller.data().entorno_proyecto.clone());

                let pid_hijo = match nucleo.registrar_proceso(
                    if padre_pid > 0 { Some(padre_pid) } else { None },
                    &direccion,
                    caps_hijo.clone(),
                    fuel_hijo,
                    politica,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                };

                lanzar_hilo_proceso_kernel(
                    nucleo,
                    pid_hijo,
                    wasm_hijo,
                    caps_hijo,
                    fuel_hijo,
                    entorno_hijo,
                );
                pid_hijo as i64
            },
        )
        .map_err(|e| format!("Error enlazando kernel_lanzar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_detener",
            |mut caller: Caller<'_, EstadoTurbo>, dest_ptr: i32| -> i32 {
                let dest = leer_texto_wasm(&mut caller, dest_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                let Ok(pid) = nucleo.resolver_pid(&dest) else {
                    return 0;
                };
                let Some(proc) = nucleo.obtener_proceso(pid) else {
                    return 0;
                };
                if !proc.estado().esta_activo() {
                    return 0;
                }
                match nucleo.finalizar_proceso(pid, crate::kernel::EstadoProceso::Detenido) {
                    Ok(()) => 1,
                    Err(_) => 0,
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_detener en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_recargar",
            |mut caller: Caller<'_, EstadoTurbo>,
             dest_ptr: i32,
             codigo_ptr: i32,
             max_fuel: i64|
             -> i64 {
                let destino = leer_texto_wasm(&mut caller, dest_ptr);
                let fuente_o_ruta = leer_texto_wasm(&mut caller, codigo_ptr);

                if let Err(e) = verificar_acceso_kernel(&caller, &destino) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }

                let fuente = match resolver_codigo_o_archivo_kernel(
                    &caller,
                    &fuente_o_ruta,
                    "kernel_recargar",
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                };

                let (wasm_nuevo, caps_nuevo) = match crate::compilar_fuente(&fuente) {
                    Ok(res) => res,
                    Err(e) => {
                        lanzar_error_host(
                            &mut caller,
                            &format!("Error compilando hot-swap para '{}': {}", destino, e),
                        );
                        return -1;
                    }
                };
                if let Err(e) = validar_wasm_kernel(&wasm_nuevo, &caps_nuevo) {
                    lanzar_error_host(
                        &mut caller,
                        &format!("Módulo WASM inválido en hot-swap para '{}': {}", destino, e),
                    );
                    return -1;
                }

                let fuel_nuevo = if max_fuel > 0 {
                    max_fuel as u64
                } else {
                    LimitesEjecucion::default().max_combustible
                };
                let padre_pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                let entorno_hijo = std::sync::Arc::new(caller.data().entorno_proyecto.clone());

                let prep = match nucleo.preparar_hotswap(
                    if padre_pid > 0 { Some(padre_pid) } else { None },
                    &destino,
                    caps_nuevo.clone(),
                    fuel_nuevo,
                    None,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                };

                let senal = SenalArranqueHotswap::nueva();
                lanzar_hilo_proceso_kernel_con_senal(
                    std::sync::Arc::clone(&nucleo),
                    prep.pid_nuevo,
                    wasm_nuevo,
                    caps_nuevo,
                    fuel_nuevo,
                    entorno_hijo,
                    Some(std::sync::Arc::clone(&senal)),
                );

                if let Err(err_arr) =
                    senal.esperar_arranque(std::time::Duration::from_millis(35))
                {
                    let _ = nucleo.revertir_hotswap(&prep, &err_arr);
                    senal.resolver_transaccion(false, Some(&err_arr));
                    lanzar_error_host(
                        &mut caller,
                        &format!(
                            "Hot-swap revertido para '{}': el nuevo proceso @{} falló al iniciar ({})",
                            prep.direccion, prep.pid_nuevo, err_arr
                        ),
                    );
                    return -1;
                }

                match nucleo.confirmar_hotswap(&prep) {
                    Ok(_) => {
                        senal.resolver_transaccion(true, None);
                        prep.pid_nuevo as i64
                    }
                    Err(e) => {
                        let _ = nucleo.revertir_hotswap(&prep, &e);
                        senal.resolver_transaccion(false, Some(&e));
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_recargar en Cranelift: {}", e))?;

    // ---- Tabla de montaje lux:// ----
    linker
        .func_wrap(
            "lux",
            "kernel_montar",
            |mut caller: Caller<'_, EstadoTurbo>, alias_ptr: i32, dest_ptr: i32| {
                let alias = leer_texto_wasm(&mut caller, alias_ptr);
                let dest = leer_texto_wasm(&mut caller, dest_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &alias) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                if let Err(e) = caller.data().nucleo.montar(&alias, &dest) {
                    lanzar_error_host(&mut caller, &e);
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_montar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_desmontar",
            |mut caller: Caller<'_, EstadoTurbo>, alias_ptr: i32| -> i32 {
                let alias = leer_texto_wasm(&mut caller, alias_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &alias) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                match caller.data().nucleo.desmontar(&alias) {
                    Ok(true) => 1,
                    Ok(false) => 0,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_desmontar en Cranelift: {}", e))?;

    // ---- IPC asíncrono, RPC y handles numéricos ----
    linker
        .func_wrap(
            "lux",
            "kernel_enviar",
            |mut caller: Caller<'_, EstadoTurbo>,
             dest_ptr: i32,
             asunto_ptr: i32,
             carga_ptr: i32|
             -> i32 {
                let dest = leer_texto_wasm(&mut caller, dest_ptr);
                let asunto = leer_texto_wasm(&mut caller, asunto_ptr);
                let carga = leer_texto_wasm(&mut caller, carga_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                match nucleo
                    .resolver_direccion(&dest)
                    .and_then(|d| d.extraer_destino_remoto())
                {
                    Ok(Some((nodo, destino_remoto))) => {
                        match despachar_ipc_remoto_kernel(
                            &mut caller,
                            &nucleo,
                            pid,
                            &nodo,
                            &destino_remoto,
                            &asunto,
                            &carga,
                            false,
                            5000,
                        ) {
                            Ok(resp) => {
                                if resp == "1" {
                                    1
                                } else {
                                    0
                                }
                            }
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                0
                            }
                        }
                    }
                    Ok(None) => match nucleo.enviar(pid, &dest, &asunto, &carga) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    },
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_enviar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_recibir",
            |mut caller: Caller<'_, EstadoTurbo>, timeout_ms: i64| -> i32 {
                if let Err(e) = exigir_permiso_kernel(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return escribir_mapa_textos_wasm(&mut caller, &[]);
                }
                if let Some(ref senal) = caller.data().hotswap_arranque {
                    senal.marcar_listo();
                }
                let pid = caller.data().kernel_pid;
                let t_ms = timeout_ms.max(0) as u64;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                match nucleo.recibir(pid, t_ms) {
                    Ok(Some(msg)) => {
                        let id_s = msg.id.to_string();
                        let corr_s = msg.corr_id.map(|c| c.to_string()).unwrap_or_default();
                        let origen_pid_s = msg.origen_pid.to_string();
                        let marca_s = msg.marca_ms.to_string();
                        let pares: Vec<(&str, &str)> = vec![
                            ("ok", "verdadero"),
                            ("id", id_s.as_str()),
                            ("corr_id", corr_s.as_str()),
                            ("origen_pid", origen_pid_s.as_str()),
                            ("origen", msg.origen_uri.as_str()),
                            ("destino", msg.destino.as_str()),
                            ("asunto", msg.asunto.as_str()),
                            ("carga", msg.carga.as_str()),
                            ("marca_ms", marca_s.as_str()),
                        ];
                        let ptr = escribir_mapa_textos_wasm(&mut caller, &pares);
                        recargar_combustible_espera(&mut caller);
                        ptr
                    }
                    Ok(None) => {
                        if t_ms > 0 {
                            recargar_combustible_espera(&mut caller);
                        }
                        escribir_mapa_textos_wasm(&mut caller, &[])
                    }
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        escribir_mapa_textos_wasm(&mut caller, &[])
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_recibir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_llamar",
            |mut caller: Caller<'_, EstadoTurbo>,
             dest_ptr: i32,
             asunto_ptr: i32,
             carga_ptr: i32,
             timeout_ms: i64|
             -> i32 {
                let dest = leer_texto_wasm(&mut caller, dest_ptr);
                let asunto = leer_texto_wasm(&mut caller, asunto_ptr);
                let carga = leer_texto_wasm(&mut caller, carga_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                let t_ms = timeout_ms.max(1) as u64;
                match nucleo
                    .resolver_direccion(&dest)
                    .and_then(|d| d.extraer_destino_remoto())
                {
                    Ok(Some((nodo, destino_remoto))) => {
                        match despachar_ipc_remoto_kernel(
                            &mut caller,
                            &nucleo,
                            pid,
                            &nodo,
                            &destino_remoto,
                            &asunto,
                            &carga,
                            true,
                            t_ms,
                        ) {
                            Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                ADDR_EMPTY_STR
                            }
                        }
                    }
                    Ok(None) => match nucleo.llamar_detallado(pid, &dest, &asunto, &carga, t_ms) {
                        Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                        Err(err) => {
                            manejar_error_rpc_kernel(&mut caller, &nucleo, &err);
                            ADDR_EMPTY_STR
                        }
                    },
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        ADDR_EMPTY_STR
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_llamar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_abrir",
            |mut caller: Caller<'_, EstadoTurbo>, dest_ptr: i32| -> i64 {
                let dest = leer_texto_wasm(&mut caller, dest_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                if let Ok(Some((nodo, _))) = nucleo
                    .resolver_direccion(&dest)
                    .and_then(|d| d.extraer_destino_remoto())
                {
                    if let Err(e) = verificar_acceso_red_kernel(&caller, &nodo) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                }
                match nucleo.abrir_handle(pid, &dest) {
                    Ok(h) => h as i64,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_abrir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_cerrar",
            |mut caller: Caller<'_, EstadoTurbo>, handle: i64| -> i32 {
                if let Err(e) = exigir_permiso_kernel(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let Ok(h) = u32::try_from(handle) else {
                    return 0;
                };
                let pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                match nucleo.cerrar_handle(pid, h) {
                    Ok(true) => 1,
                    Ok(false) => 0,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_cerrar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_enviar_id",
            |mut caller: Caller<'_, EstadoTurbo>, handle: i64, op_id: i64, carga_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_kernel(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let Some(h) = u32::try_from(handle).ok().filter(|&v| v > 0) else {
                    lanzar_error_host(&mut caller, &format!("Handle IPC inválido: {}", handle));
                    return 0;
                };
                let Ok(op) = u32::try_from(op_id) else {
                    lanzar_error_host(&mut caller, &format!("op_id IPC fuera de rango: {}", op_id));
                    return 0;
                };
                let carga = leer_texto_wasm(&mut caller, carga_ptr);
                let pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                match nucleo.resolver_handle(pid, h) {
                    Ok((_, crate::kernel::DestinoHandle::Local { .. })) => {
                        match nucleo.enviar_por_handle(pid, h, op, &carga) {
                            Ok(true) => 1,
                            Ok(false) => 0,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                0
                            }
                        }
                    }
                    Ok((
                        _,
                        crate::kernel::DestinoHandle::Remoto {
                            nodo,
                            destino_remoto,
                        },
                    )) => {
                        let asunto = format!("op:{}", op);
                        match despachar_ipc_remoto_kernel(
                            &mut caller,
                            &nucleo,
                            pid,
                            &nodo,
                            &destino_remoto,
                            &asunto,
                            &carga,
                            false,
                            5000,
                        ) {
                            Ok(resp) => {
                                if resp == "1" {
                                    1
                                } else {
                                    0
                                }
                            }
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                0
                            }
                        }
                    }
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_enviar_id en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_llamar_id",
            |mut caller: Caller<'_, EstadoTurbo>,
             handle: i64,
             op_id: i64,
             carga_ptr: i32,
             timeout_ms: i64|
             -> i32 {
                if let Err(e) = exigir_permiso_kernel(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let Some(h) = u32::try_from(handle).ok().filter(|&v| v > 0) else {
                    lanzar_error_host(&mut caller, &format!("Handle IPC inválido: {}", handle));
                    return ADDR_EMPTY_STR;
                };
                let Ok(op) = u32::try_from(op_id) else {
                    lanzar_error_host(&mut caller, &format!("op_id IPC fuera de rango: {}", op_id));
                    return ADDR_EMPTY_STR;
                };
                let carga = leer_texto_wasm(&mut caller, carga_ptr);
                let pid = caller.data().kernel_pid;
                let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                let t_ms = timeout_ms.max(1) as u64;
                match nucleo.resolver_handle(pid, h) {
                    Ok((_, crate::kernel::DestinoHandle::Local { .. })) => {
                        match nucleo.llamar_por_handle_detallado(pid, h, op, &carga, t_ms) {
                            Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                            Err(err) => {
                                manejar_error_rpc_kernel(&mut caller, &nucleo, &err);
                                ADDR_EMPTY_STR
                            }
                        }
                    }
                    Ok((
                        _,
                        crate::kernel::DestinoHandle::Remoto {
                            nodo,
                            destino_remoto,
                        },
                    )) => {
                        let asunto = format!("op:{}", op);
                        match despachar_ipc_remoto_kernel(
                            &mut caller,
                            &nucleo,
                            pid,
                            &nodo,
                            &destino_remoto,
                            &asunto,
                            &carga,
                            true,
                            t_ms,
                        ) {
                            Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                ADDR_EMPTY_STR
                            }
                        }
                    }
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        ADDR_EMPTY_STR
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_llamar_id en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_responder",
            |mut caller: Caller<'_, EstadoTurbo>, corr_id: i64, carga_ptr: i32| -> i32 {
                if let Err(e) = exigir_permiso_kernel(&caller) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let pid = caller.data().kernel_pid;
                let carga = leer_texto_wasm(&mut caller, carga_ptr);
                match caller
                    .data()
                    .nucleo
                    .responder_como(pid, corr_id.max(0) as u64, &carga)
                {
                    Ok(true) => 1,
                    Ok(false) => 0,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_responder en Cranelift: {}", e))?;

    // ---- Memoria compartida y sincronización por versión ----
    linker
        .func_wrap(
            "lux",
            "kernel_mem_crear",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32, tamano: i64| {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let pid = caller.data().kernel_pid;
                if let Err(e) = caller
                    .data()
                    .nucleo
                    .mem_crear(pid, &dir, tamano.max(0) as usize)
                {
                    lanzar_error_host(&mut caller, &e);
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_crear en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_otorgar",
            |mut caller: Caller<'_, EstadoTurbo>,
             dir_ptr: i32,
             destino_pid: i64,
             escritura: i32| {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let pid = caller.data().kernel_pid;
                let perm = if escritura != 0 {
                    crate::kernel::PermisoMem::LecturaEscritura
                } else {
                    crate::kernel::PermisoMem::Lectura
                };
                if let Err(e) =
                    caller
                        .data()
                        .nucleo
                        .mem_otorgar(pid, &dir, destino_pid.max(0) as u64, perm)
                {
                    lanzar_error_host(&mut caller, &e);
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_otorgar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_escribir",
            |mut caller: Caller<'_, EstadoTurbo>,
             dir_ptr: i32,
             offset: i64,
             datos_ptr: i32|
             -> i64 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }
                let datos = leer_bytes_wasm(&mut caller, datos_ptr);
                let pid = caller.data().kernel_pid;
                match caller
                    .data()
                    .nucleo
                    .mem_escribir(pid, &dir, offset.max(0) as usize, &datos)
                {
                    Ok(ver) => ver as i64,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_escribir en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_leer",
            |mut caller: Caller<'_, EstadoTurbo>,
             dir_ptr: i32,
             offset: i64,
             longitud: i64|
             -> i32 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let pid = caller.data().kernel_pid;
                match caller.data().nucleo.mem_leer(
                    pid,
                    &dir,
                    offset.max(0) as usize,
                    longitud.max(0) as usize,
                ) {
                    Ok((bytes, _ver)) => escribir_bytes_wasm(&mut caller, &bytes),
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        ADDR_EMPTY_STR
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_leer en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_liberar",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32| -> i32 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return 0;
                }
                let pid = caller.data().kernel_pid;
                match caller.data().nucleo.mem_liberar(pid, &dir) {
                    Ok(true) => 1,
                    Ok(false) => 0,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        0
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_liberar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_otorgar_modo",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32, destino_pid: i64, modo_ptr: i32| {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return;
                }
                let modo = leer_texto_wasm(&mut caller, modo_ptr);
                let pid = caller.data().kernel_pid;
                if let Err(e) = caller.data().nucleo.mem_otorgar_modo(
                    pid,
                    &dir,
                    destino_pid.max(0) as u64,
                    &modo,
                ) {
                    lanzar_error_host(&mut caller, &e);
                }
            },
        )
        .map_err(|e| {
            format!(
                "Error enlazando kernel_mem_otorgar_modo en Cranelift: {}",
                e
            )
        })?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_presentar",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32| -> i64 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }
                let pid = caller.data().kernel_pid;
                match caller.data().nucleo.mem_presentar(pid, &dir) {
                    Ok(ver) => ver as i64,
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_presentar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_esperar",
            |mut caller: Caller<'_, EstadoTurbo>,
             dir_ptr: i32,
             version_conocida: i64,
             timeout_ms: i64|
             -> i64 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return -1;
                }
                if let Some(ref senal) = caller.data().hotswap_arranque {
                    senal.marcar_listo();
                }
                let pid = caller.data().kernel_pid;
                let ver_conocida = version_conocida.max(0) as u64;
                let t_ms = timeout_ms.max(0) as u64;
                match caller
                    .data()
                    .nucleo
                    .mem_esperar(pid, &dir, ver_conocida, t_ms)
                {
                    Ok(ver) => {
                        if ver > ver_conocida || t_ms > 0 {
                            recargar_combustible_espera(&mut caller);
                        }
                        ver as i64
                    }
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        -1
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_esperar en Cranelift: {}", e))?;

    linker
        .func_wrap(
            "lux",
            "kernel_mem_delta",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32, desde_version: i64| -> i32 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                let pid = caller.data().kernel_pid;
                match caller
                    .data()
                    .nucleo
                    .mem_delta(pid, &dir, desde_version.max(0) as u64)
                {
                    Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        ADDR_EMPTY_STR
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_mem_delta en Cranelift: {}", e))?;

    // ---- Inspección del microkernel ----
    linker
        .func_wrap(
            "lux",
            "kernel_inspeccionar",
            |mut caller: Caller<'_, EstadoTurbo>, dir_ptr: i32| -> i32 {
                let dir = leer_texto_wasm(&mut caller, dir_ptr);
                if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                    lanzar_error_host(&mut caller, &e);
                    return ADDR_EMPTY_STR;
                }
                sincronizar_fuel_kernel(&caller);
                match caller.data().nucleo.inspeccionar(&dir) {
                    Ok(json) => escribir_texto_wasm(&mut caller, &json),
                    Err(e) => {
                        lanzar_error_host(&mut caller, &e);
                        ADDR_EMPTY_STR
                    }
                }
            },
        )
        .map_err(|e| format!("Error enlazando kernel_inspeccionar en Cranelift: {}", e))?;

    Ok(())
}
