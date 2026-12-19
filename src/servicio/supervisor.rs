use super::estado::{
    dir_estado_desde_raiz, enviar_comando_control, escribir_estado_atomico, leer_estado,
    leer_pid_supervisor, recoger_comandos_control,
};
use super::logs::EscritorLogRotativo;
use super::salud::{aislar_grupo_proceso, ejecutar_chequeo_salud, proceso_vivo};
#[cfg(unix)]
use super::salud::{enviar_sigkill_proceso, enviar_sigterm_proceso};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub(super) struct ProcesoActivo {
    child: Child,
    pid: u32,
    arrancado: Instant,
    hilos_log: Vec<JoinHandle<()>>,
}

pub(super) struct ServicioSupervisado {
    cfg: ServicioResuelto,
    ruta_log: PathBuf,
    log: Arc<Mutex<EscritorLogRotativo>>,
    proceso: Option<ProcesoActivo>,
    estado: String,
    reinicios: u64,
    ultimo_codigo_salida: Option<i32>,
    ultimo_error: Option<String>,
    salud_tipo: String,
    salud_estado: String,
    ultima_salud_ok: Option<u64>,
    iniciado_en: Option<u64>,
    backoff_actual_ms: u64,
    proximo_reinicio: Option<Instant>,
    detenido_manualmente: bool,
    fallos_salud_consecutivos: u32,
    salud_en_progreso: bool,
    proximo_chequeo_salud: Option<Instant>,
    proximo_sondeo_arranque: Option<Instant>,
    espera_dependencia_desde: Option<Instant>,
    forzar_recompilar_pendiente: bool,
    generacion: u64,
}

impl ServicioSupervisado {
    fn nuevo(
        cfg: ServicioResuelto,
        dir_estado: &Path,
        max_log_bytes: u64,
        max_respaldos: usize,
    ) -> Result<Self, String> {
        let ruta_log = dir_estado.join("logs").join(format!("{}.log", cfg.nombre));
        let log = Arc::new(Mutex::new(EscritorLogRotativo::nuevo(
            ruta_log.clone(),
            max_log_bytes,
            max_respaldos,
        )?));
        let salud_tipo = cfg.salud_tipo_str().to_string();
        let salud_estado = if cfg.chequeo_salud().is_some() {
            "pendiente".to_string()
        } else {
            "sin_configurar".to_string()
        };
        let estado = if cfg.depende_de.is_empty() {
            "arrancando".to_string()
        } else {
            "esperando_dependencia".to_string()
        };
        Ok(Self {
            cfg,
            ruta_log,
            log,
            proceso: None,
            estado,
            reinicios: 0,
            ultimo_codigo_salida: None,
            ultimo_error: None,
            salud_tipo,
            salud_estado,
            ultima_salud_ok: None,
            iniciado_en: None,
            backoff_actual_ms: 0,
            proximo_reinicio: None,
            detenido_manualmente: false,
            fallos_salud_consecutivos: 0,
            salud_en_progreso: false,
            proximo_chequeo_salud: None,
            proximo_sondeo_arranque: None,
            espera_dependencia_desde: None,
            forzar_recompilar_pendiente: false,
            generacion: 0,
        })
    }

    fn registrar_log(&self, msg: &str) {
        if let Ok(mut guard) = self.log.lock() {
            let _ = guard.escribir_linea(msg);
        }
    }

    pub(super) fn info_estado(&self) -> InfoEstadoServicio {
        InfoEstadoServicio {
            nombre: self.cfg.nombre.clone(),
            pid: self.proceso.as_ref().map(|p| p.pid),
            estado: self.estado.clone(),
            politica_reinicio: politica_como_str(self.cfg.politica_reinicio).to_string(),
            reinicios: self.reinicios,
            ultimo_codigo_salida: self.ultimo_codigo_salida,
            ultimo_error: self.ultimo_error.clone(),
            salud_tipo: self.salud_tipo.clone(),
            salud_estado: self.salud_estado.clone(),
            ultima_salud_ok: self.ultima_salud_ok,
            iniciado_en: self.iniciado_en,
            ruta_log: self.ruta_log.display().to_string(),
        }
    }
}

pub(super) fn leer_pipe_a_log<R: Read + Send + 'static>(
    reader: R,
    log: Arc<Mutex<EscritorLogRotativo>>,
    prefijo: &'static str,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut br = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match br.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let linea_cruda = String::from_utf8_lossy(&buf);
                    let linea = linea_cruda.trim_end_matches(&['\r', '\n'][..]);
                    let texto = if prefijo.is_empty() {
                        linea.to_string()
                    } else {
                        format!("{} {}", prefijo, linea)
                    };
                    if let Ok(mut g) = log.lock() {
                        let _ = g.escribir_linea(&texto);
                    }
                }
            }
        }
    })
}

pub(super) fn detener_proceso_activo(proc: &mut ProcesoActivo, gracia_ms: u64) {
    #[cfg(unix)]
    {
        if matches!(proc.child.try_wait(), Ok(None)) {
            enviar_sigterm_proceso(proc.pid, true);
            let limite = Instant::now() + Duration::from_millis(gracia_ms);
            loop {
                match proc.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if Instant::now() >= limite {
                            enviar_sigkill_proceso(proc.pid, true);
                            let _ = proc.child.wait();
                            break;
                        }
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = gracia_ms;
        if matches!(proc.child.try_wait(), Ok(None)) {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
    }

    for h in proc.hilos_log.drain(..) {
        let _ = h.join();
    }
}

pub(super) fn lanzar_servicio(
    srv: &mut ServicioSupervisado,
    ruta_manifiesto: &Path,
    raiz_proyecto: &Path,
    ejecutable: &Path,
    gracia_salud_ms: u64,
    forzar_recompilar: bool,
) -> Result<(), String> {
    let ruta_wasm = match preparar_artefacto_servicio(&srv.cfg, ruta_manifiesto, forzar_recompilar)
    {
        Ok(p) => p,
        Err(e) => {
            srv.estado = "rechazado".to_string();
            srv.ultimo_error = Some(e.clone());
            srv.proximo_reinicio = None;
            srv.registrar_log(&format!(
                "[supervisor] Rechazado al preparar '{}': {}",
                srv.cfg.nombre, e
            ));
            return Err(e);
        }
    };

    let mut cmd = Command::new(ejecutable);
    cmd.arg("ejecutar");
    let artefacto_es_luxb = srv.cfg.es_luxb_directo
        || srv.cfg.blindar
        || ruta_wasm
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("luxb"));
    if artefacto_es_luxb {
        if let Some(ref p) = srv.cfg.llave_archivo {
            cmd.arg("--llave-archivo").arg(p);
        } else if let Some(ref var) = srv.cfg.llave_env {
            cmd.arg("--llave-env").arg(var);
        } else if let Some(ref var) = srv.cfg.frase_env {
            cmd.arg("--frase-env").arg(var);
        } else if srv.cfg.llave_remota.is_some() || srv.cfg.relay_boveda.is_some() {
            if let Some(ref ep) = srv.cfg.llave_remota {
                cmd.arg("--llave-remota").arg(ep);
            }
            if let Some(ref pub_k) = srv.cfg.servidor_boveda_pub {
                cmd.arg("--servidor-pub").arg(pub_k);
            }
            if let Some(ref nodo) = srv.cfg.identidad_nodo {
                cmd.arg("--identidad-nodo").arg(nodo);
            }
            if let Some(ref relay) = srv.cfg.relay_boveda {
                cmd.arg("--relay-boveda").arg(relay);
            }
        }
    }
    cmd.arg(&ruta_wasm);
    if let Some(mb) = srv.cfg.limites.max_memoria_mb {
        cmd.arg("--max-memoria").arg(mb.to_string());
    }
    if let Some(comb) = srv.cfg.limites.max_combustible {
        cmd.arg("--max-combustible").arg(comb.to_string());
    }
    cmd.current_dir(raiz_proyecto);
    cmd.envs(&srv.cfg.entorno);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    aislar_grupo_proceso(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| {
        let msg = format!(
            "No se pudo lanzar proceso hijo para '{}': {}",
            srv.cfg.nombre, e
        );
        srv.ultimo_error = Some(msg.clone());
        srv.registrar_log(&format!("[supervisor] {}", msg));
        msg
    })?;

    let pid = child.id();
    let mut hilos_log = Vec::new();
    if let Some(out) = child.stdout.take() {
        hilos_log.push(leer_pipe_a_log(out, Arc::clone(&srv.log), ""));
    }
    if let Some(err) = child.stderr.take() {
        hilos_log.push(leer_pipe_a_log(err, Arc::clone(&srv.log), "[stderr]"));
    }

    srv.generacion = srv.generacion.wrapping_add(1);
    let ahora_inst = Instant::now();
    srv.proceso = Some(ProcesoActivo {
        child,
        pid,
        arrancado: ahora_inst,
        hilos_log,
    });
    srv.estado = "activo".to_string();
    srv.iniciado_en = Some(ahora_unix_seg());
    srv.detenido_manualmente = false;
    srv.proximo_reinicio = None;
    srv.espera_dependencia_desde = None;
    srv.forzar_recompilar_pendiente = false;
    srv.fallos_salud_consecutivos = 0;
    srv.salud_en_progreso = false;
    srv.proximo_sondeo_arranque = None;
    srv.salud_tipo = srv.cfg.salud_tipo_str().to_string();
    if srv.cfg.chequeo_salud().is_some() {
        srv.salud_estado = "pendiente".to_string();
        let espera_inicial = match srv.cfg.gracia_inicio_ms {
            Some(ms) => ms,
            None => gracia_salud_ms.max(srv.cfg.intervalo_ms.min(50)),
        };
        srv.proximo_chequeo_salud = Some(ahora_inst + Duration::from_millis(espera_inicial));
    } else {
        srv.salud_estado = "sin_configurar".to_string();
        srv.proximo_chequeo_salud = None;
    }
    srv.registrar_log(&format!(
        "[supervisor] Servicio '{}' iniciado (PID={}, wasm={})",
        srv.cfg.nombre,
        pid,
        ruta_wasm.display()
    ));
    Ok(())
}

pub(super) struct EstadoDepSnapshot {
    estado: String,
    salud_estado: String,
    tiene_proceso: bool,
    tiene_chequeo: bool,
    arrancado: Option<Instant>,
}

pub(super) fn capturar_snapshots_servicios(
    servicios: &[ServicioSupervisado],
) -> BTreeMap<String, EstadoDepSnapshot> {
    servicios
        .iter()
        .map(|s| {
            (
                s.cfg.nombre.clone(),
                EstadoDepSnapshot {
                    estado: s.estado.clone(),
                    salud_estado: s.salud_estado.clone(),
                    tiene_proceso: s.proceso.is_some(),
                    tiene_chequeo: s.cfg.chequeo_salud().is_some(),
                    arrancado: s.proceso.as_ref().map(|p| p.arrancado),
                },
            )
        })
        .collect()
}

pub(super) fn iniciar_o_esperar_dependencias(
    srv: &mut ServicioSupervisado,
    ruta_manifiesto: &Path,
    raiz_proyecto: &Path,
    ejecutable: &Path,
    gracia_salud_ms: u64,
    forzar_recompilar: bool,
) {
    if srv.cfg.depende_de.is_empty() {
        let _ = lanzar_servicio(
            srv,
            ruta_manifiesto,
            raiz_proyecto,
            ejecutable,
            gracia_salud_ms,
            forzar_recompilar,
        );
    } else {
        srv.estado = "esperando_dependencia".to_string();
        srv.espera_dependencia_desde = None;
        srv.proximo_reinicio = None;
        srv.proximo_sondeo_arranque = None;
        srv.forzar_recompilar_pendiente = forzar_recompilar;
        srv.registrar_log(&format!(
            "[supervisor] Servicio '{}' esperando dependencias: {}",
            srv.cfg.nombre,
            srv.cfg.depende_de.join(", ")
        ));
    }
}

pub(super) fn evaluar_dependencias_pendientes(
    servicios: &mut [ServicioSupervisado],
    ruta_man_abs: &Path,
    raiz_proyecto: &Path,
    ejecutable: &Path,
    gracia_salud_ms: u64,
    ahora: Instant,
) -> (bool, BTreeSet<String>) {
    let snapshots = capturar_snapshots_servicios(servicios);
    let mut estado_cambiado = false;
    let mut dependencias_esperadas = BTreeSet::new();

    for srv in servicios.iter_mut() {
        if srv.estado != "esperando_dependencia" || srv.detenido_manualmente {
            continue;
        }
        let mut fallo_dep: Option<String> = None;
        let mut pendientes: Vec<String> = Vec::new();
        let mut alguna_esperando_su_propia_dep = false;

        for dep_nombre in &srv.cfg.depende_de {
            let Some(snap) = snapshots.get(dep_nombre) else {
                fallo_dep = Some(format!(
                    "La dependencia '{}' no está supervisada",
                    dep_nombre
                ));
                break;
            };
            if matches!(snap.estado.as_str(), "rechazado" | "fallido" | "detenido") {
                fallo_dep = Some(format!(
                    "La dependencia '{}' terminó en estado '{}'",
                    dep_nombre, snap.estado
                ));
                break;
            }
            if snap.estado == "esperando_dependencia" {
                alguna_esperando_su_propia_dep = true;
                pendientes.push(dep_nombre.clone());
                continue;
            }
            let listo = if snap.tiene_chequeo {
                snap.tiene_proceso && snap.salud_estado == "saludable"
            } else {
                snap.tiene_proceso
                    && snap.estado == "activo"
                    && snap.arrancado.is_some_and(|t| {
                        ahora.saturating_duration_since(t) >= Duration::from_millis(gracia_salud_ms)
                    })
            };
            if !listo {
                pendientes.push(dep_nombre.clone());
            }
        }

        if let Some(motivo) = fallo_dep {
            srv.estado = "fallido".to_string();
            srv.espera_dependencia_desde = None;
            srv.ultimo_error = Some(motivo.clone());
            srv.registrar_log(&format!(
                "[supervisor] No se pudo iniciar '{}': {}",
                srv.cfg.nombre, motivo
            ));
            estado_cambiado = true;
            continue;
        }

        if pendientes.is_empty() {
            let recomp = srv.forzar_recompilar_pendiente;
            srv.registrar_log(&format!(
                "[supervisor] Dependencias listas para '{}', iniciando...",
                srv.cfg.nombre
            ));
            let _ = lanzar_servicio(
                srv,
                ruta_man_abs,
                raiz_proyecto,
                ejecutable,
                gracia_salud_ms,
                recomp,
            );
            estado_cambiado = true;
            continue;
        }

        if !alguna_esperando_su_propia_dep {
            let desde = *srv.espera_dependencia_desde.get_or_insert(ahora);
            if ahora.saturating_duration_since(desde)
                >= Duration::from_millis(srv.cfg.espera_dependencia_ms)
            {
                let detalle: Vec<String> = pendientes
                    .iter()
                    .map(|d| match snapshots.get(d) {
                        Some(s) => format!("{}(estado={}, salud={})", d, s.estado, s.salud_estado),
                        None => d.clone(),
                    })
                    .collect();
                let msg = format!(
                    "Tiempo agotado ({}ms) esperando dependencias de '{}': {}",
                    srv.cfg.espera_dependencia_ms,
                    srv.cfg.nombre,
                    detalle.join(", ")
                );
                srv.estado = "fallido".to_string();
                srv.espera_dependencia_desde = None;
                srv.ultimo_error = Some(msg.clone());
                srv.registrar_log(&format!("[supervisor] {}", msg));
                estado_cambiado = true;
                continue;
            }
        }

        for p in pendientes {
            dependencias_esperadas.insert(p);
        }
    }

    (estado_cambiado, dependencias_esperadas)
}

/// Ejecuta el bucle principal del supervisor nativo en primer plano.
pub fn ejecutar_supervisor(ruta_manifiesto: &Path, cfg: &ConfigSupervisor) -> Result<(), String> {
    let (manifiesto_inicial, ruta_man_abs) =
        manifiesto::cargar_manifiesto_desde_archivo(ruta_manifiesto)?;
    let raiz_proyecto = raiz_desde_manifiesto(&ruta_man_abs);
    let dir_estado = dir_estado_desde_raiz(&raiz_proyecto, cfg.dir_estado.as_deref());
    fs::create_dir_all(dir_estado.join("logs")).map_err(|e| {
        format!(
            "No se pudo crear directorio de estado '{}': {}",
            dir_estado.display(),
            e
        )
    })?;

    if let Some(pid_existente) = leer_pid_supervisor(&dir_estado) {
        if pid_existente != std::process::id() && proceso_vivo(pid_existente) {
            return Err(format!(
                "Ya existe un supervisor activo (PID {}) en '{}'",
                pid_existente,
                dir_estado.display()
            ));
        }
    }

    let ejecutable = match &cfg.ejecutable {
        Some(p) => p.clone(),
        None => std::env::current_exe()
            .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?,
    };

    let servicios_resueltos =
        resolver_servicios_manifiesto(&manifiesto_inicial, &ruta_man_abs, &cfg.solo_servicios)?;

    let mut servicios: Vec<ServicioSupervisado> = Vec::with_capacity(servicios_resueltos.len());
    for srv_res in servicios_resueltos {
        servicios.push(ServicioSupervisado::nuevo(
            srv_res,
            &dir_estado,
            cfg.max_log_bytes,
            cfg.max_respaldos_log,
        )?);
    }

    #[cfg(unix)]
    let _guardia_senales = GuardiaSenales::instalar()?;

    let ruta_pid = dir_estado.join("supervisor.pid");
    escribir_atomico(&ruta_pid, format!("{}\n", std::process::id()).as_bytes())?;

    // Limpiar control.cmd residual de una ejecución previa muerta
    let _ = fs::remove_file(dir_estado.join("control.cmd"));

    for srv in &mut servicios {
        iniciar_o_esperar_dependencias(
            srv,
            &ruta_man_abs,
            &raiz_proyecto,
            &ejecutable,
            cfg.gracia_salud_ms,
            false,
        );
    }
    escribir_estado_atomico(&dir_estado, &ruta_man_abs, true, &servicios)?;

    type RespuestaSalud = (String, u64, bool, Result<(), String>);
    let (tx_salud, rx_salud): (Sender<RespuestaSalud>, Receiver<RespuestaSalud>) = mpsc::channel();

    let mut terminar = false;
    while !terminar {
        if let Some(ref flag) = cfg.bandera_parada {
            if flag.load(Ordering::SeqCst) {
                terminar = true;
            }
        }
        #[cfg(unix)]
        if SENAL_TERMINAR.load(Ordering::SeqCst) {
            terminar = true;
        }
        if terminar {
            break;
        }

        let mut estado_cambiado = false;
        let mut solicitar_recarga = false;

        #[cfg(unix)]
        if SENAL_RECARGAR.swap(false, Ordering::SeqCst) {
            solicitar_recarga = true;
        }

        // 1. Procesar buzón control.cmd
        let comandos = recoger_comandos_control(&dir_estado);
        for cmd in comandos {
            if cmd == "detener" {
                terminar = true;
                break;
            } else if let Some(nombre) = cmd.strip_prefix("detener:") {
                if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                    srv.detenido_manualmente = true;
                    srv.proximo_reinicio = None;
                    srv.espera_dependencia_desde = None;
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Deteniendo servicio '{}' por comando",
                            nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                    srv.estado = "detenido".to_string();
                    estado_cambiado = true;
                }
            } else if cmd == "reiniciar" {
                for srv in servicios.iter_mut().rev() {
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Reiniciando servicio '{}' por comando",
                            srv.cfg.nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                }
                for srv in &mut servicios {
                    srv.backoff_actual_ms = 0;
                    srv.ultimo_error = None;
                    srv.detenido_manualmente = false;
                    srv.reinicios = srv.reinicios.saturating_add(1);
                    iniciar_o_esperar_dependencias(
                        srv,
                        &ruta_man_abs,
                        &raiz_proyecto,
                        &ejecutable,
                        cfg.gracia_salud_ms,
                        false,
                    );
                    estado_cambiado = true;
                }
            } else if let Some(nombre) = cmd.strip_prefix("reiniciar:") {
                if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Reiniciando servicio '{}' por comando",
                            nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                    srv.backoff_actual_ms = 0;
                    srv.ultimo_error = None;
                    srv.detenido_manualmente = false;
                    srv.reinicios = srv.reinicios.saturating_add(1);
                    iniciar_o_esperar_dependencias(
                        srv,
                        &ruta_man_abs,
                        &raiz_proyecto,
                        &ejecutable,
                        cfg.gracia_salud_ms,
                        false,
                    );
                    estado_cambiado = true;
                }
            } else if cmd == "recargar" {
                solicitar_recarga = true;
            }
        }

        if terminar {
            break;
        }

        // 2. Recarga en caliente (SIGHUP o control.cmd recargar)
        if solicitar_recarga {
            match manifiesto::cargar_manifiesto_desde_archivo(&ruta_man_abs).and_then(|(m, r)| {
                resolver_servicios_manifiesto(&m, &r, &cfg.solo_servicios).map(|lista| (r, lista))
            }) {
                Ok((nueva_ruta_abs, nuevos)) => {
                    let nombres_nuevos: BTreeSet<String> =
                        nuevos.iter().map(|s| s.nombre.clone()).collect();

                    // Detener y eliminar servicios que ya no están (en orden inverso al topológico)
                    for i in (0..servicios.len()).rev() {
                        if !nombres_nuevos.contains(&servicios[i].cfg.nombre) {
                            let mut eliminado = servicios.remove(i);
                            if let Some(mut proc) = eliminado.proceso.take() {
                                eliminado.registrar_log(&format!(
                                    "[supervisor] Servicio '{}' eliminado en recarga, deteniendo...",
                                    eliminado.cfg.nombre
                                ));
                                detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                            }
                            estado_cambiado = true;
                        }
                    }

                    // Reconstruir lista en el nuevo orden topológico, preservando intactos los sin cambios
                    let mut existentes_por_nombre: BTreeMap<String, ServicioSupervisado> =
                        servicios
                            .drain(..)
                            .map(|s| (s.cfg.nombre.clone(), s))
                            .collect();

                    for nuevo_cfg in nuevos {
                        if let Some(mut existente) = existentes_por_nombre.remove(&nuevo_cfg.nombre)
                        {
                            if existente.cfg.huella == nuevo_cfg.huella {
                                servicios.push(existente);
                                continue;
                            }
                            existente.registrar_log(&format!(
                                "[supervisor] Configuración/código de '{}' modificado, recargando...",
                                nuevo_cfg.nombre
                            ));
                            if let Some(mut proc) = existente.proceso.take() {
                                detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                            }
                            existente.cfg = nuevo_cfg;
                            existente.salud_tipo = existente.cfg.salud_tipo_str().to_string();
                            existente.backoff_actual_ms = 0;
                            existente.ultimo_error = None;
                            existente.detenido_manualmente = false;
                            iniciar_o_esperar_dependencias(
                                &mut existente,
                                &nueva_ruta_abs,
                                &raiz_proyecto,
                                &ejecutable,
                                cfg.gracia_salud_ms,
                                true,
                            );
                            servicios.push(existente);
                            estado_cambiado = true;
                        } else {
                            let mut nuevo_srv = ServicioSupervisado::nuevo(
                                nuevo_cfg,
                                &dir_estado,
                                cfg.max_log_bytes,
                                cfg.max_respaldos_log,
                            )?;
                            iniciar_o_esperar_dependencias(
                                &mut nuevo_srv,
                                &nueva_ruta_abs,
                                &raiz_proyecto,
                                &ejecutable,
                                cfg.gracia_salud_ms,
                                false,
                            );
                            servicios.push(nuevo_srv);
                            estado_cambiado = true;
                        }
                    }
                }
                Err(err_recarga) => {
                    for srv in &servicios {
                        srv.registrar_log(&format!(
                            "[supervisor] Error al recargar manifiesto (se mantiene configuración actual): {}",
                            err_recarga
                        ));
                    }
                }
            }
        }

        // 3. Procesar resultados de healthchecks (HTTP, TCP, latido)
        while let Ok((nombre, gen, es_sondeo_arranque, res_salud)) = rx_salud.try_recv() {
            if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                if srv.generacion != gen {
                    continue;
                }
                srv.salud_en_progreso = false;
                match res_salud {
                    Ok(()) => {
                        srv.fallos_salud_consecutivos = 0;
                        srv.proximo_sondeo_arranque = None;
                        srv.proximo_chequeo_salud =
                            Some(Instant::now() + Duration::from_millis(srv.cfg.intervalo_ms));
                        if srv.salud_estado != "saludable" {
                            srv.salud_estado = "saludable".to_string();
                            estado_cambiado = true;
                        }
                        if srv.ultimo_error.is_some() {
                            srv.ultimo_error = None;
                            estado_cambiado = true;
                        }
                        srv.ultima_salud_ok = Some(ahora_unix_seg());
                    }
                    Err(motivo) => {
                        if es_sondeo_arranque {
                            srv.proximo_sondeo_arranque =
                                Some(Instant::now() + Duration::from_millis(40));
                            continue;
                        }
                        srv.proximo_chequeo_salud =
                            Some(Instant::now() + Duration::from_millis(srv.cfg.intervalo_ms));
                        srv.fallos_salud_consecutivos =
                            srv.fallos_salud_consecutivos.saturating_add(1);
                        srv.ultimo_error = Some(format!(
                            "Healthcheck fallido ({}/{}): {}",
                            srv.fallos_salud_consecutivos, cfg.max_fallos_salud, motivo
                        ));
                        srv.registrar_log(&format!(
                            "[supervisor] Healthcheck ({}) de '{}' falló ({}/{}): {}",
                            srv.salud_tipo,
                            srv.cfg.nombre,
                            srv.fallos_salud_consecutivos,
                            cfg.max_fallos_salud,
                            motivo
                        ));
                        if srv.fallos_salud_consecutivos >= cfg.max_fallos_salud {
                            srv.salud_estado = "no_saludable".to_string();
                            srv.registrar_log(&format!(
                                "[supervisor] Máximo de fallos de salud alcanzado en '{}', reiniciando...",
                                srv.cfg.nombre
                            ));
                            if let Some(mut proc) = srv.proceso.take() {
                                detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                            }
                            let espera = calcular_siguiente_backoff(
                                srv.backoff_actual_ms,
                                cfg.backoff_inicial_ms,
                                cfg.max_backoff_ms,
                            );
                            srv.backoff_actual_ms = espera;
                            srv.estado = "esperando_reinicio".to_string();
                            srv.proximo_reinicio =
                                Some(Instant::now() + Duration::from_millis(espera));
                        } else {
                            srv.salud_estado = "degradado".to_string();
                        }
                        estado_cambiado = true;
                    }
                }
            }
        }

        // 4. Evaluar servicios en espera de dependencias (depende_de)
        let ahora = Instant::now();
        let (cambio_deps, dependencias_esperadas) = evaluar_dependencias_pendientes(
            &mut servicios,
            &ruta_man_abs,
            &raiz_proyecto,
            &ejecutable,
            cfg.gracia_salud_ms,
            ahora,
        );
        if cambio_deps {
            estado_cambiado = true;
        }

        // 5. Supervisar hijos activos, salud y reinicios con backoff
        let ahora = Instant::now();
        for srv in &mut servicios {
            if let Some(mut proc) = srv.proceso.take() {
                match proc.child.try_wait() {
                    Ok(Some(status)) => {
                        for h in proc.hilos_log.drain(..) {
                            let _ = h.join();
                        }
                        let duracion_vida = ahora.saturating_duration_since(proc.arrancado);
                        let codigo = status.code();
                        let exito = status.success();
                        srv.ultimo_codigo_salida = codigo;

                        if duracion_vida >= Duration::from_millis(cfg.umbral_estable_ms) {
                            srv.backoff_actual_ms = 0;
                        }

                        if !exito {
                            srv.ultimo_error = Some(match codigo {
                                Some(c) => format!("Proceso finalizó con código {}", c),
                                None => "Proceso terminado por señal".to_string(),
                            });
                        }

                        srv.registrar_log(&format!(
                            "[supervisor] Servicio '{}' terminó (PID={}, código={:?})",
                            srv.cfg.nombre, proc.pid, codigo
                        ));

                        let debe_reiniciar = if srv.detenido_manualmente {
                            false
                        } else {
                            match srv.cfg.politica_reinicio {
                                PoliticaReinicioServicio::Siempre => true,
                                PoliticaReinicioServicio::EnFallo => !exito,
                                PoliticaReinicioServicio::Nunca => false,
                            }
                        };

                        if debe_reiniciar {
                            let espera = calcular_siguiente_backoff(
                                srv.backoff_actual_ms,
                                cfg.backoff_inicial_ms,
                                cfg.max_backoff_ms,
                            );
                            srv.backoff_actual_ms = espera;
                            srv.estado = "esperando_reinicio".to_string();
                            srv.proximo_reinicio = Some(ahora + Duration::from_millis(espera));
                            srv.registrar_log(&format!(
                                "[supervisor] Programado reinicio #{} de '{}' en {}ms",
                                srv.reinicios + 1,
                                srv.cfg.nombre,
                                espera
                            ));
                        } else if exito || srv.detenido_manualmente {
                            srv.estado = "detenido".to_string();
                            srv.proximo_reinicio = None;
                        } else {
                            srv.estado = "fallido".to_string();
                            srv.proximo_reinicio = None;
                        }
                        estado_cambiado = true;
                    }
                    Ok(None) => {
                        // Sigue vivo
                        if srv.backoff_actual_ms > 0
                            && ahora.saturating_duration_since(proc.arrancado)
                                >= Duration::from_millis(cfg.umbral_estable_ms)
                        {
                            srv.backoff_actual_ms = 0;
                        }

                        if let Some(chequeo) = srv.cfg.chequeo_salud() {
                            let esperando_dep = dependencias_esperadas.contains(&srv.cfg.nombre)
                                && srv.salud_estado != "saludable";
                            let gracia_efectiva =
                                srv.cfg.gracia_inicio_ms.unwrap_or(cfg.gracia_salud_ms);
                            let toca_liveness =
                                srv.proximo_chequeo_salud.is_some_and(|p| ahora >= p)
                                    && ahora.saturating_duration_since(proc.arrancado)
                                        >= Duration::from_millis(gracia_efectiva);
                            let toca_sondeo_arranque = esperando_dep
                                && srv.proximo_sondeo_arranque.is_none_or(|p| ahora >= p);

                            if !srv.salud_en_progreso && (toca_liveness || toca_sondeo_arranque) {
                                let es_liveness = toca_liveness;
                                srv.salud_en_progreso = true;
                                if !es_liveness {
                                    srv.proximo_sondeo_arranque =
                                        Some(ahora + Duration::from_millis(40));
                                }
                                let nombre_clon = srv.cfg.nombre.clone();
                                let gen = srv.generacion;
                                let tx = tx_salud.clone();
                                let timeout = Duration::from_millis(cfg.timeout_salud_ms);
                                thread::spawn(move || {
                                    let res = ejecutar_chequeo_salud(&chequeo, timeout);
                                    let _ = tx.send((nombre_clon, gen, !es_liveness, res));
                                });
                            }
                        }

                        srv.proceso = Some(proc);
                    }
                    Err(e) => {
                        srv.ultimo_error = Some(format!("Error esperando proceso: {}", e));
                        srv.estado = "fallido".to_string();
                        estado_cambiado = true;
                    }
                }
            } else if let Some(prox) = srv.proximo_reinicio {
                if ahora >= prox && !srv.detenido_manualmente {
                    srv.proximo_reinicio = None;
                    srv.reinicios = srv.reinicios.saturating_add(1);
                    let _ = lanzar_servicio(
                        srv,
                        &ruta_man_abs,
                        &raiz_proyecto,
                        &ejecutable,
                        cfg.gracia_salud_ms,
                        false,
                    );
                    estado_cambiado = true;
                }
            }
        }

        if estado_cambiado {
            escribir_estado_atomico(&dir_estado, &ruta_man_abs, true, &servicios)?;
        }

        thread::sleep(Duration::from_millis(cfg.intervalo_bucle_ms.max(5)));
    }

    // Apagado ordenado de todos los hijos en orden inverso al topológico
    for srv in servicios.iter_mut().rev() {
        if let Some(mut proc) = srv.proceso.take() {
            srv.registrar_log(&format!(
                "[supervisor] Apagado ordenado de '{}'",
                srv.cfg.nombre
            ));
            detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
        }
        if srv.estado != "fallido" && srv.estado != "rechazado" {
            srv.estado = "detenido".to_string();
        }
    }
    escribir_estado_atomico(&dir_estado, &ruta_man_abs, false, &servicios)?;
    let _ = fs::remove_file(&ruta_pid);
    Ok(())
}

/// Relanza el supervisor en segundo plano (`setsid`), espera a que `supervisor.pid` esté activo e imprime info.
pub fn iniciar_segundo_plano(
    ruta_manifiesto: &Path,
    cfg: &ConfigSupervisor,
) -> Result<u32, String> {
    let (manifiesto, ruta_man_abs) = manifiesto::cargar_manifiesto_desde_archivo(ruta_manifiesto)?;
    let _ = resolver_servicios_manifiesto(&manifiesto, &ruta_man_abs, &cfg.solo_servicios)?;

    let raiz_proyecto = raiz_desde_manifiesto(&ruta_man_abs);
    let dir_estado = dir_estado_desde_raiz(&raiz_proyecto, cfg.dir_estado.as_deref());
    if let Some(pid_existente) = leer_pid_supervisor(&dir_estado) {
        if proceso_vivo(pid_existente) {
            return Err(format!(
                "Ya existe un supervisor activo (PID {}) en '{}'",
                pid_existente,
                dir_estado.display()
            ));
        }
    }

    let logs_dir = dir_estado.join("logs");
    fs::create_dir_all(&logs_dir).map_err(|e| {
        format!(
            "No se pudo crear directorio de logs '{}': {}",
            logs_dir.display(),
            e
        )
    })?;
    let ruta_sup_log = logs_dir.join("supervisor.log");
    let archivo_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ruta_sup_log)
        .map_err(|e| {
            format!(
                "No se pudo abrir log del supervisor '{}': {}",
                ruta_sup_log.display(),
                e
            )
        })?;
    let archivo_err = archivo_log
        .try_clone()
        .map_err(|e| format!("No se pudo duplicar descriptor de log: {}", e))?;

    let ejecutable = match &cfg.ejecutable {
        Some(p) => p.clone(),
        None => std::env::current_exe()
            .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?,
    };

    let mut cmd = Command::new(&ejecutable);
    cmd.arg("servicio")
        .arg("iniciar")
        .arg("--manifiesto")
        .arg(&ruta_man_abs)
        .arg("--dir-estado")
        .arg(&dir_estado)
        .arg("--max-log-bytes")
        .arg(cfg.max_log_bytes.to_string());
    if !cfg.solo_servicios.is_empty() {
        cmd.arg("--solo").arg(cfg.solo_servicios.join(","));
    }
    cmd.current_dir(&raiz_proyecto)
        .stdin(Stdio::null())
        .stdout(Stdio::from(archivo_log))
        .stderr(Stdio::from(archivo_err));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: el closure no captura estado y solo invoca libc::setsid() y last_os_error() (async-signal-safe).
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("No se pudo iniciar supervisor en segundo plano: {}", e))?;
    let pid_esperado = child.id();

    let limite = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid_archivo) = leer_pid_supervisor(&dir_estado) {
            if pid_archivo == pid_esperado && proceso_vivo(pid_archivo) {
                return Ok(pid_archivo);
            }
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                return Err(format!(
                    "El supervisor en segundo plano finalizó prematuramente ({}). Revisa '{}'",
                    st,
                    ruta_sup_log.display()
                ));
            }
            Ok(None) => {}
            Err(e) => {
                return Err(format!("Error esperando arranque en segundo plano: {}", e));
            }
        }
        if Instant::now() >= limite {
            return Err(format!(
                "Tiempo agotado esperando '{}'/supervisor.pid. Revisa '{}'",
                dir_estado.display(),
                ruta_sup_log.display()
            ));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

/// Detiene globalmente el supervisor o un servicio concreto y espera confirmación.
pub fn detener_control(
    dir_estado: &Path,
    servicio: Option<&str>,
    timeout_ms: u64,
) -> Result<(), String> {
    if let Some(nombre) = servicio {
        validar_nombre_servicio(nombre)?;
        enviar_comando_control(dir_estado, &format!("detener:{}", nombre))?;
        let limite = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if let Ok(rep) = leer_estado(dir_estado) {
                if let Some(srv) = rep.servicios.iter().find(|s| s.nombre == nombre) {
                    if !matches!(
                        srv.estado.as_str(),
                        "activo" | "arrancando" | "esperando_dependencia" | "esperando_reinicio"
                    ) {
                        return Ok(());
                    }
                } else {
                    return Err(format!(
                        "El servicio '{}' no está gestionado por el supervisor",
                        nombre
                    ));
                }
            }
            if Instant::now() >= limite {
                return Err(format!(
                    "Tiempo agotado esperando detención del servicio '{}'",
                    nombre
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    } else {
        let Some(sup_pid) = leer_pid_supervisor(dir_estado) else {
            return Err(format!(
                "No hay supervisor activo (falta '{}/supervisor.pid')",
                dir_estado.display()
            ));
        };
        if !proceso_vivo(sup_pid) {
            let _ = fs::remove_file(dir_estado.join("supervisor.pid"));
            return Ok(());
        }

        let _ = enviar_comando_control(dir_estado, "detener");
        #[cfg(unix)]
        enviar_sigterm_proceso(sup_pid, false);

        let limite = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let pid_existe = leer_pid_supervisor(dir_estado).is_some();
            if !pid_existe && !proceso_vivo(sup_pid) {
                return Ok(());
            }
            if !proceso_vivo(sup_pid) {
                let _ = fs::remove_file(dir_estado.join("supervisor.pid"));
                return Ok(());
            }
            if Instant::now() >= limite {
                return Err(format!(
                    "Tiempo agotado esperando detención limpia del supervisor (PID {})",
                    sup_pid
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}
