use super::*;
use std::sync::Condvar;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct MensajeIpc {
    pub id: u64,
    pub corr_id: Option<u64>,
    pub origen_pid: u64,
    pub origen_uri: String,
    pub destino: String,
    pub asunto: String,
    pub carga: String,
    pub marca_ms: u64,
    pub deadline: Option<Instant>,
}

pub(super) struct EstadoBuzon {
    cola: VecDeque<MensajeIpc>,
    pausado: bool,
    cerrado: bool,
    enviados: u64,
    recibidos: u64,
    rechazados: u64,
}

pub struct BuzonIpc {
    capacidad: usize,
    estado: Mutex<EstadoBuzon>,
    cv: Condvar,
}

impl BuzonIpc {
    pub fn nuevo(capacidad: usize) -> Self {
        Self {
            capacidad: capacidad.max(1),
            estado: Mutex::new(EstadoBuzon {
                cola: VecDeque::new(),
                pausado: false,
                cerrado: false,
                enviados: 0,
                recibidos: 0,
                rechazados: 0,
            }),
            cv: Condvar::new(),
        }
    }

    /// Encola un mensaje en O(1). Devuelve `Ok(false)` si el buzón alcanzó su cuota (backpressure).
    pub fn enviar(&self, msg: MensajeIpc) -> Result<bool, String> {
        let mut st = lock_seguro(&self.estado);
        if st.cerrado {
            return Err("El buzón del proceso destino está cerrado".to_string());
        }
        if st.cola.len() >= self.capacidad {
            st.rechazados += 1;
            return Ok(false);
        }
        st.cola.push_back(msg);
        st.enviados += 1;
        if !st.pausado {
            self.cv.notify_one();
        }
        Ok(true)
    }

    /// Recibe el siguiente mensaje bloqueando hasta `timeout_ms` (0 = no bloqueante).
    pub fn recibir(&self, timeout_ms: u64) -> Option<MensajeIpc> {
        let mut st = lock_seguro(&self.estado);
        if !st.pausado {
            if let Some(m) = st.cola.pop_front() {
                st.recibidos += 1;
                return Some(m);
            }
        }
        if timeout_ms == 0 || st.cerrado {
            return None;
        }
        let limite = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if !st.pausado {
                if let Some(m) = st.cola.pop_front() {
                    st.recibidos += 1;
                    return Some(m);
                }
            }
            if st.cerrado {
                return None;
            }
            let ahora = Instant::now();
            if ahora >= limite {
                return None;
            }
            let (nuevo, _) = self
                .cv
                .wait_timeout(st, limite - ahora)
                .unwrap_or_else(|e| e.into_inner());
            st = nuevo;
        }
    }

    pub fn pausar(&self) {
        let mut st = lock_seguro(&self.estado);
        st.pausado = true;
    }

    pub fn reanudar(&self) {
        let mut st = lock_seguro(&self.estado);
        st.pausado = false;
        self.cv.notify_all();
    }

    #[cfg(test)]
    pub fn esta_pausado(&self) -> bool {
        lock_seguro(&self.estado).pausado
    }

    pub fn drenar_y_cerrar(&self) -> VecDeque<MensajeIpc> {
        let mut st = lock_seguro(&self.estado);
        let drained = std::mem::take(&mut st.cola);
        st.cerrado = true;
        st.pausado = false;
        self.cv.notify_all();
        drained
    }

    pub fn reinyectar_al_frente(
        &self,
        previos: VecDeque<MensajeIpc>,
    ) -> Result<usize, VecDeque<MensajeIpc>> {
        if previos.is_empty() {
            return Ok(0);
        }
        let mut st = lock_seguro(&self.estado);
        if st.cerrado {
            return Err(previos);
        }
        let n = previos.len();
        for msg in previos.into_iter().rev() {
            st.cola.push_front(msg);
        }
        st.enviados += n as u64;
        if !st.pausado {
            self.cv.notify_all();
        }
        Ok(n)
    }

    pub fn reinyectar_al_final(
        &self,
        nuevos: VecDeque<MensajeIpc>,
    ) -> Result<usize, VecDeque<MensajeIpc>> {
        if nuevos.is_empty() {
            return Ok(0);
        }
        let mut st = lock_seguro(&self.estado);
        if st.cerrado {
            return Err(nuevos);
        }
        let n = nuevos.len();
        for msg in nuevos {
            st.cola.push_back(msg);
        }
        st.enviados += n as u64;
        if !st.pausado {
            self.cv.notify_all();
        }
        Ok(n)
    }

    pub fn esta_cerrado(&self) -> bool {
        lock_seguro(&self.estado).cerrado
    }

    pub fn cerrar(&self) {
        let mut st = lock_seguro(&self.estado);
        st.cerrado = true;
        st.pausado = false;
        self.cv.notify_all();
    }

    pub fn metricas(&self) -> (usize, u64, u64, u64) {
        let st = lock_seguro(&self.estado);
        (st.cola.len(), st.enviados, st.recibidos, st.rechazados)
    }
}

pub(super) struct EstadoRpc {
    pub(super) destino_pid: AtomicU64,
    pub(super) resultado: Mutex<Option<Result<String, String>>>,
    pub(super) cv: Condvar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotivoFalloRpc {
    CicloDetectado,
    CircuitoAbierto,
    DeadlineExpirado,
    Otro,
}

#[derive(Debug, Clone)]
pub struct ErrorRpc {
    pub motivo: MotivoFalloRpc,
    pub mensaje: String,
}

#[derive(Debug, Clone)]
pub(super) enum EstadoCircuitBreaker {
    Cerrado { fallos_consecutivos: u32 },
    Abierto { hasta: Instant },
    SemiAbierto { sonda_en_vuelo: bool },
}

impl NucleoLux {
    /// Resuelve y valida una URI de destino una sola vez, devolviendo un descriptor numérico base 1.
    pub fn abrir_handle(&self, origen_pid: u64, direccion_str: &str) -> Result<u32, String> {
        let origen_proc = self
            .obtener_proceso(origen_pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", origen_pid))?;
        if !origen_proc.estado().esta_activo() {
            return Err(format!("El proceso origen @{} no está activo", origen_pid));
        }

        let dir = self.resolver_direccion(direccion_str)?;
        let direccion_canonica = dir.canonica();
        let destino = if let Some((nodo, destino_remoto)) = dir.extraer_destino_remoto()? {
            DestinoHandle::Remoto {
                nodo,
                destino_remoto,
            }
        } else {
            let destino_pid = match dir {
                DireccionKernel::Pid(pid) => pid,
                DireccionKernel::Logica {
                    espacio: EspacioKernel::Proc,
                    ruta,
                } => {
                    let canon = format!("lux://proc/{}", ruta);
                    read_seguro(&self.rutas_proc)
                        .get(&canon)
                        .copied()
                        .ok_or_else(|| format!("No existe ningún proceso activo en '{}'", canon))?
                }
                otra => {
                    return Err(format!(
                        "La dirección '{}' resolvió a '{}', que no apunta a un proceso",
                        direccion_str, otra
                    ));
                }
            };
            let proc_dest = self
                .obtener_proceso(destino_pid)
                .ok_or_else(|| format!("Proceso destino @{} no encontrado", destino_pid))?;
            if !proc_dest.estado().esta_activo() {
                return Err(format!(
                    "El proceso destino @{} ('{}') no está activo ({})",
                    destino_pid,
                    direccion_canonica,
                    proc_dest.estado().etiqueta()
                ));
            }
            DestinoHandle::Local { destino_pid }
        };

        let mut meta = lock_seguro(&origen_proc.meta);
        if !meta.estado.esta_activo() {
            return Err(format!("El proceso origen @{} no está activo", origen_pid));
        }
        let entrada = HandleIpc {
            direccion_canonica,
            destino,
        };
        if let Some(pos) = meta.handles.iter().position(|slot| slot.is_none()) {
            meta.handles[pos] = Some(entrada);
            return Ok((pos + 1) as u32);
        }
        if meta.handles.len() >= MAX_HANDLES_POR_PROCESO {
            return Err(format!(
                "Límite de handles IPC por proceso alcanzado ({})",
                MAX_HANDLES_POR_PROCESO
            ));
        }
        meta.handles.push(Some(entrada));
        Ok(meta.handles.len() as u32)
    }

    /// Libera el descriptor numérico en O(1), dejando el slot disponible para reutilización.
    pub fn cerrar_handle(&self, origen_pid: u64, handle: u32) -> Result<bool, String> {
        let origen_proc = self
            .obtener_proceso(origen_pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", origen_pid))?;
        if handle == 0 {
            return Ok(false);
        }
        let mut meta = lock_seguro(&origen_proc.meta);
        let Some(slot) = meta.handles.get_mut((handle - 1) as usize) else {
            return Ok(false);
        };
        if slot.is_none() {
            return Ok(false);
        }
        *slot = None;
        Ok(true)
    }

    pub(crate) fn resolver_handle(
        &self,
        origen_pid: u64,
        handle: u32,
    ) -> Result<(String, DestinoHandle), String> {
        if handle == 0 {
            return Err("Handle IPC inválido: 0".to_string());
        }
        let origen_proc = self
            .obtener_proceso(origen_pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", origen_pid))?;
        let meta = lock_seguro(&origen_proc.meta);
        let slot = meta
            .handles
            .get((handle - 1) as usize)
            .and_then(|s| s.as_ref())
            .ok_or_else(|| format!("Handle IPC inválido o cerrado: {}", handle))?;
        Ok((slot.direccion_canonica.clone(), slot.destino.clone()))
    }

    /// Envía un mensaje IPC en O(1) usando un descriptor numérico pre-resuelto.
    pub fn enviar_por_handle(
        &self,
        origen_pid: u64,
        handle: u32,
        op_id: u32,
        carga: &str,
    ) -> Result<bool, String> {
        let (canon, destino) = self.resolver_handle(origen_pid, handle)?;
        match destino {
            DestinoHandle::Local { destino_pid } => {
                let asunto = format!("op:{}", op_id);
                self.enviar_a_pid(origen_pid, destino_pid, &asunto, carga)
            }
            DestinoHandle::Remoto { .. } => Err(format!(
                "El handle {} ('{}') apunta a un destino remoto 'lux://red/*' y requiere transporte del host",
                handle, canon
            )),
        }
    }

    pub fn enviar(
        &self,
        origen_pid: u64,
        destino_str: &str,
        asunto: &str,
        carga: &str,
    ) -> Result<bool, String> {
        let destino_pid = self.resolver_pid(destino_str)?;
        self.enviar_a_pid(origen_pid, destino_pid, asunto, carga)
    }

    pub(crate) fn enviar_a_pid(
        &self,
        origen_pid: u64,
        destino_pid: u64,
        asunto: &str,
        carga: &str,
    ) -> Result<bool, String> {
        let proc_dest = self
            .obtener_proceso(destino_pid)
            .ok_or_else(|| format!("Proceso destino @{} no encontrado", destino_pid))?;
        let origen_uri = self
            .obtener_proceso(origen_pid)
            .map(|p| p.direccion.clone())
            .unwrap_or_else(|| format!("@{}", origen_pid));

        let msg = MensajeIpc {
            id: self.siguiente_msg_id.fetch_add(1, Ordering::Relaxed),
            corr_id: None,
            origen_pid,
            origen_uri,
            destino: proc_dest.direccion.clone(),
            asunto: asunto.to_string(),
            carga: carga.to_string(),
            marca_ms: ahora_ms(),
            deadline: None,
        };
        proc_dest.buzon.enviar(msg)
    }

    pub fn recibir(&self, pid: u64, timeout_ms: u64) -> Result<Option<MensajeIpc>, String> {
        let proc = self
            .obtener_proceso(pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid))?;
        let estado_prev = proc.estado();
        if estado_prev == EstadoProceso::Ejecutando && timeout_ms > 0 {
            lock_seguro(&proc.meta).estado = EstadoProceso::EsperandoIpc;
        }
        let msg = proc.buzon.recibir(timeout_ms);
        if let Some(ref m) = msg {
            if let (Some(cid), Some(dl)) = (m.corr_id, m.deadline) {
                let activos: HashSet<u64> = {
                    let rpcs = lock_seguro(&self.rpcs);
                    let meta = lock_seguro(&proc.meta);
                    meta.contextos_rpc
                        .iter()
                        .filter(|(old_cid, _)| rpcs.contains_key(old_cid))
                        .map(|(old_cid, _)| *old_cid)
                        .collect()
                };
                let mut meta = lock_seguro(&proc.meta);
                if meta.estado == EstadoProceso::EsperandoIpc {
                    meta.estado = EstadoProceso::Ejecutando;
                }
                meta.contextos_rpc
                    .retain(|(old_cid, _)| activos.contains(old_cid));
                meta.contextos_rpc.push((cid, dl));
                return Ok(msg);
            }
        }
        let mut meta = lock_seguro(&proc.meta);
        if meta.estado == EstadoProceso::EsperandoIpc {
            meta.estado = EstadoProceso::Ejecutando;
        }
        Ok(msg)
    }

    pub(super) fn umbral_cb_efectivo(&self) -> u32 {
        self.config.circuit_breaker_umbral_fallos.max(3)
    }

    pub(super) fn enfriamiento_cb_efectivo(&self) -> Duration {
        Duration::from_millis(self.config.circuit_breaker_enfriamiento_ms.max(1))
    }

    pub(super) fn adquirir_permiso_cb(
        &self,
        destino_pid: u64,
        destino_uri: &str,
    ) -> Result<bool, ErrorRpc> {
        let ahora = Instant::now();
        let mut cbs = lock_seguro(&self.circuit_breakers);
        match cbs.get_mut(&destino_pid) {
            None | Some(EstadoCircuitBreaker::Cerrado { .. }) => Ok(false),
            Some(st @ EstadoCircuitBreaker::Abierto { .. }) => {
                let hasta = match *st {
                    EstadoCircuitBreaker::Abierto { hasta } => hasta,
                    _ => ahora,
                };
                if ahora < hasta {
                    let restante_ms = hasta.saturating_duration_since(ahora).as_millis();
                    return Err(ErrorRpc {
                        motivo: MotivoFalloRpc::CircuitoAbierto,
                        mensaje: format!(
                            "Circuit breaker abierto para '{}' (@{}): enfriamiento activo ({} ms restantes)",
                            destino_uri, destino_pid, restante_ms
                        ),
                    });
                }
                *st = EstadoCircuitBreaker::SemiAbierto {
                    sonda_en_vuelo: true,
                };
                Ok(true)
            }
            Some(EstadoCircuitBreaker::SemiAbierto { sonda_en_vuelo }) => {
                if *sonda_en_vuelo {
                    return Err(ErrorRpc {
                        motivo: MotivoFalloRpc::CircuitoAbierto,
                        mensaje: format!(
                            "Circuit breaker semi-abierto para '{}' (@{}): sonda en vuelo",
                            destino_uri, destino_pid
                        ),
                    });
                }
                *sonda_en_vuelo = true;
                Ok(true)
            }
        }
    }

    pub(super) fn registrar_exito_cb(&self, destino_pid: u64) {
        let mut cbs = lock_seguro(&self.circuit_breakers);
        cbs.insert(
            destino_pid,
            EstadoCircuitBreaker::Cerrado {
                fallos_consecutivos: 0,
            },
        );
    }

    pub(super) fn registrar_fallo_cb(&self, destino_pid: u64) {
        let umbral = self.umbral_cb_efectivo();
        let enfriamiento = self.enfriamiento_cb_efectivo();
        let ahora = Instant::now();
        let mut cbs = lock_seguro(&self.circuit_breakers);
        match cbs.get_mut(&destino_pid) {
            Some(EstadoCircuitBreaker::Cerrado {
                fallos_consecutivos,
            }) => {
                *fallos_consecutivos = fallos_consecutivos.saturating_add(1);
                if *fallos_consecutivos >= umbral {
                    cbs.insert(
                        destino_pid,
                        EstadoCircuitBreaker::Abierto {
                            hasta: ahora + enfriamiento,
                        },
                    );
                }
            }
            Some(EstadoCircuitBreaker::SemiAbierto { .. }) => {
                cbs.insert(
                    destino_pid,
                    EstadoCircuitBreaker::Abierto {
                        hasta: ahora + enfriamiento,
                    },
                );
            }
            Some(EstadoCircuitBreaker::Abierto { .. }) => {}
            None => {
                let fallos = 1;
                if fallos >= umbral {
                    cbs.insert(
                        destino_pid,
                        EstadoCircuitBreaker::Abierto {
                            hasta: ahora + enfriamiento,
                        },
                    );
                } else {
                    cbs.insert(
                        destino_pid,
                        EstadoCircuitBreaker::Cerrado {
                            fallos_consecutivos: fallos,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn liberar_sonda_cb(&self, destino_pid: u64) {
        let mut cbs = lock_seguro(&self.circuit_breakers);
        if let Some(EstadoCircuitBreaker::SemiAbierto { sonda_en_vuelo }) =
            cbs.get_mut(&destino_pid)
        {
            *sonda_en_vuelo = false;
        }
    }

    /// RPC síncrono correlacionado con detección de ciclos, deadlines jerárquicos y circuit breaker.
    pub fn llamar(
        &self,
        origen_pid: u64,
        destino_str: &str,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, String> {
        self.llamar_detallado(origen_pid, destino_str, asunto, carga, timeout_ms)
            .map_err(|e| e.mensaje)
    }

    /// Ejecuta una llamada RPC síncrona en O(1) usando un descriptor numérico pre-resuelto.
    #[allow(dead_code)]
    pub fn llamar_por_handle(
        &self,
        origen_pid: u64,
        handle: u32,
        op_id: u32,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, String> {
        self.llamar_por_handle_detallado(origen_pid, handle, op_id, carga, timeout_ms)
            .map_err(|e| e.mensaje)
    }

    pub fn llamar_por_handle_detallado(
        &self,
        origen_pid: u64,
        handle: u32,
        op_id: u32,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, ErrorRpc> {
        let err_otro = |mensaje: String| ErrorRpc {
            motivo: MotivoFalloRpc::Otro,
            mensaje,
        };
        let (canon, destino) = self
            .resolver_handle(origen_pid, handle)
            .map_err(&err_otro)?;
        match destino {
            DestinoHandle::Local { destino_pid } => {
                let asunto = format!("op:{}", op_id);
                self.llamar_detallado_pid(origen_pid, destino_pid, &asunto, carga, timeout_ms)
            }
            DestinoHandle::Remoto { .. } => Err(err_otro(format!(
                "El handle {} ('{}') apunta a un destino remoto 'lux://red/*' y requiere transporte del host",
                handle, canon
            ))),
        }
    }

    pub fn llamar_detallado(
        &self,
        origen_pid: u64,
        destino_str: &str,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, ErrorRpc> {
        let err_otro = |mensaje: String| ErrorRpc {
            motivo: MotivoFalloRpc::Otro,
            mensaje,
        };
        let destino_pid = self.resolver_pid(destino_str).map_err(&err_otro)?;
        self.llamar_detallado_pid(origen_pid, destino_pid, asunto, carga, timeout_ms)
    }

    pub(crate) fn llamar_detallado_pid(
        &self,
        origen_pid: u64,
        destino_pid: u64,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, ErrorRpc> {
        let err_otro = |mensaje: String| ErrorRpc {
            motivo: MotivoFalloRpc::Otro,
            mensaje,
        };
        if destino_pid == origen_pid && origen_pid != 0 {
            self.ciclos_rpc_bloqueados.fetch_add(1, Ordering::Relaxed);
            return Err(ErrorRpc {
                motivo: MotivoFalloRpc::CicloDetectado,
                mensaje: format!(
                    "Ciclo RPC directo prohibido: auto-llamada síncrona sobre @{} (provocaría deadlock)",
                    origen_pid
                ),
            });
        }
        let proc_dest = self
            .obtener_proceso(destino_pid)
            .ok_or_else(|| err_otro(format!("Proceso destino @{} no encontrado", destino_pid)))?;
        if !proc_dest.estado().esta_activo() {
            return Err(err_otro(format!(
                "El proceso destino @{} no está activo ({})",
                destino_pid,
                proc_dest.estado().etiqueta()
            )));
        }

        let origen_proc = if origen_pid != 0 {
            self.obtener_proceso(origen_pid)
        } else {
            None
        };
        let origen_uri = origen_proc
            .as_ref()
            .map(|p| p.direccion.clone())
            .unwrap_or_else(|| format!("@{}", origen_pid));

        let ahora = Instant::now();
        let deadline_propio = ahora + Duration::from_millis(timeout_ms.max(1));
        let deadline_padre = origen_proc.as_ref().and_then(|p| {
            lock_seguro(&p.meta)
                .contextos_rpc
                .iter()
                .map(|(_, dl)| *dl)
                .min()
        });
        let deadline_efectivo = if let Some(dl_padre) = deadline_padre {
            self.deadlines_propagados.fetch_add(1, Ordering::Relaxed);
            if ahora >= dl_padre {
                return Err(ErrorRpc {
                    motivo: MotivoFalloRpc::DeadlineExpirado,
                    mensaje: format!(
                        "Deadline RPC padre expirado antes de llamar a '{}' (@{})",
                        proc_dest.direccion, destino_pid
                    ),
                });
            }
            deadline_propio.min(dl_padre)
        } else {
            deadline_propio
        };

        // Detección atómica de ciclos transitivos y registro de arista con guardia RAII.
        let _guardia_arista = if origen_pid != 0 {
            let mut grafo = lock_seguro(&self.grafo_rpc);
            if let Some(camino) = buscar_camino_rpc(&grafo, destino_pid, origen_pid) {
                self.ciclos_rpc_bloqueados.fetch_add(1, Ordering::Relaxed);
                let mut traza = Vec::with_capacity(camino.len() + 1);
                traza.push(format!("@{}", origen_pid));
                for nodo in camino {
                    traza.push(format!("@{}", nodo));
                }
                return Err(ErrorRpc {
                    motivo: MotivoFalloRpc::CicloDetectado,
                    mensaje: format!(
                        "Ciclo RPC detectado: {} (bloqueado para evitar deadlock)",
                        traza.join(" -> ")
                    ),
                });
            }
            *grafo
                .entry(origen_pid)
                .or_default()
                .entry(destino_pid)
                .or_insert(0) += 1;
            Some(GuardiaAristaRpc {
                grafo: &self.grafo_rpc,
                origen_pid,
                destino_pid,
            })
        } else {
            None
        };

        let es_sonda = self.adquirir_permiso_cb(destino_pid, &proc_dest.direccion)?;
        let mut guardia_cb = GuardiaSondaCb {
            nucleo: self,
            destino_pid,
            es_sonda,
            finalizado: false,
        };

        let corr_id = self.siguiente_msg_id.fetch_add(1, Ordering::Relaxed);
        let estado_rpc = Arc::new(EstadoRpc {
            destino_pid: AtomicU64::new(destino_pid),
            resultado: Mutex::new(None),
            cv: Condvar::new(),
        });

        lock_seguro(&self.rpcs).insert(corr_id, Arc::clone(&estado_rpc));

        let msg = MensajeIpc {
            id: corr_id,
            corr_id: Some(corr_id),
            origen_pid,
            origen_uri,
            destino: proc_dest.direccion.clone(),
            asunto: asunto.to_string(),
            carga: carga.to_string(),
            marca_ms: ahora_ms(),
            deadline: Some(deadline_efectivo),
        };

        match proc_dest.buzon.enviar(msg) {
            Ok(true) => {}
            Ok(false) => {
                lock_seguro(&self.rpcs).remove(&corr_id);
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                return Err(err_otro(format!(
                    "Buzón lleno en '{}' (@{}): backpressure activado",
                    proc_dest.direccion, destino_pid
                )));
            }
            Err(e) => {
                lock_seguro(&self.rpcs).remove(&corr_id);
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                return Err(err_otro(e));
            }
        }

        let mut res = lock_seguro(&estado_rpc.resultado);
        while res.is_none() {
            let ahora_espera = Instant::now();
            if ahora_espera >= deadline_efectivo {
                drop(res);
                lock_seguro(&self.rpcs).remove(&corr_id);
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                let espera_real_ms = deadline_efectivo
                    .saturating_duration_since(ahora)
                    .as_millis();
                return Err(ErrorRpc {
                    motivo: if deadline_padre.is_some_and(|dl| dl <= deadline_propio) {
                        MotivoFalloRpc::DeadlineExpirado
                    } else {
                        MotivoFalloRpc::Otro
                    },
                    mensaje: format!(
                        "Timeout RPC ({} ms efectivos) esperando respuesta de '{}'",
                        espera_real_ms.max(1),
                        proc_dest.direccion
                    ),
                });
            }
            let (nuevo, _) = estado_rpc
                .cv
                .wait_timeout(res, deadline_efectivo - ahora_espera)
                .unwrap_or_else(|e| e.into_inner());
            res = nuevo;
        }

        let respuesta = res.take().unwrap();
        drop(res);
        lock_seguro(&self.rpcs).remove(&corr_id);
        match respuesta {
            Ok(val) => {
                guardia_cb.registrar_exito();
                Ok(val)
            }
            Err(e) => {
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                Err(err_otro(e))
            }
        }
    }

    pub fn responder(&self, corr_id: u64, carga: &str) -> Result<bool, String> {
        let Some(estado_rpc) = lock_seguro(&self.rpcs).remove(&corr_id) else {
            return Ok(false);
        };
        let destino_pid = estado_rpc.destino_pid.load(Ordering::Acquire);
        *lock_seguro(&estado_rpc.resultado) = Some(Ok(carga.to_string()));
        estado_rpc.cv.notify_all();
        if let Some(proc) = self.obtener_proceso(destino_pid) {
            lock_seguro(&proc.meta)
                .contextos_rpc
                .retain(|(cid, _)| *cid != corr_id);
        }
        Ok(true)
    }

    pub fn responder_como(
        &self,
        respondedor_pid: u64,
        corr_id: u64,
        carga: &str,
    ) -> Result<bool, String> {
        if respondedor_pid != 0 {
            if let Some(proc) = self.obtener_proceso(respondedor_pid) {
                lock_seguro(&proc.meta)
                    .contextos_rpc
                    .retain(|(cid, _)| *cid != corr_id);
            }
        }
        self.responder(corr_id, carga)
    }

    // ==================== 4. SEGMENTOS DE MEMORIA `lux://mem/*` ====================
}

struct GuardiaAristaRpc<'a> {
    grafo: &'a Mutex<HashMap<u64, HashMap<u64, usize>>>,
    origen_pid: u64,
    destino_pid: u64,
}

impl Drop for GuardiaAristaRpc<'_> {
    fn drop(&mut self) {
        let mut grafo = lock_seguro(self.grafo);
        if let Some(dests) = grafo.get_mut(&self.origen_pid) {
            if let Some(cnt) = dests.get_mut(&self.destino_pid) {
                if *cnt > 1 {
                    *cnt -= 1;
                } else {
                    dests.remove(&self.destino_pid);
                }
            }
            if dests.is_empty() {
                grafo.remove(&self.origen_pid);
            }
        }
    }
}

struct GuardiaSondaCb<'a> {
    nucleo: &'a NucleoLux,
    destino_pid: u64,
    es_sonda: bool,
    finalizado: bool,
}

impl GuardiaSondaCb<'_> {
    fn registrar_exito(&mut self) {
        self.finalizado = true;
        self.nucleo.registrar_exito_cb(self.destino_pid);
    }

    fn registrar_fallo_si_activo(&mut self, proc_dest: &RegistroProceso) {
        self.finalizado = true;
        if proc_dest.estado().esta_activo() {
            self.nucleo.registrar_fallo_cb(self.destino_pid);
        } else {
            self.nucleo.liberar_sonda_cb(self.destino_pid);
        }
    }
}

impl Drop for GuardiaSondaCb<'_> {
    fn drop(&mut self) {
        if !self.finalizado && self.es_sonda {
            self.nucleo.liberar_sonda_cb(self.destino_pid);
        }
    }
}

fn buscar_camino_rpc(
    grafo: &HashMap<u64, HashMap<u64, usize>>,
    inicio: u64,
    objetivo: u64,
) -> Option<Vec<u64>> {
    let mut visitados = HashSet::new();
    let mut padres: HashMap<u64, u64> = HashMap::new();
    let mut cola = VecDeque::new();
    visitados.insert(inicio);
    cola.push_back(inicio);

    while let Some(actual) = cola.pop_front() {
        if actual == objetivo {
            let mut camino = vec![objetivo];
            let mut cursor = objetivo;
            while let Some(&prev) = padres.get(&cursor) {
                camino.push(prev);
                cursor = prev;
            }
            camino.reverse();
            return Some(camino);
        }
        if let Some(vecinos) = grafo.get(&actual) {
            for (&sig, &cnt) in vecinos {
                if cnt > 0 && visitados.insert(sig) {
                    padres.insert(sig, actual);
                    cola.push_back(sig);
                }
            }
        }
    }
    None
}
