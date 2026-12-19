use super::*;
use super::ipc::MensajeIpc;
use std::time::Duration;

impl NucleoLux {
    pub(super) fn validar_atenuacion_padre(
        &self,
        padre_pid: Option<u64>,
        canon: &str,
        capacidades: &Capacidades,
    ) -> Result<(), String> {
        let Some(ppid) = padre_pid else {
            return Ok(());
        };
        let padre = self
            .obtener_proceso(ppid)
            .ok_or_else(|| format!("El proceso padre @{} no existe", ppid))?;
        if !padre.estado().esta_activo() {
            return Err(format!(
                "El proceso padre @{} no está activo (estado: {})",
                ppid,
                padre.estado().etiqueta()
            ));
        }
        if let Err(violaciones) = capacidades.es_subconjunto_de(&padre.capacidades) {
            return Err(format!(
                "Atenuación de capacidades violada al lanzar '{}': {}",
                canon,
                violaciones.join("; ")
            ));
        }
        Ok(())
    }

    pub(super) fn construir_registro_proceso(
        &self,
        pid: u64,
        padre_pid: Option<u64>,
        canon: String,
        capacidades: Capacidades,
        max_fuel: u64,
        politica: PoliticaReinicio,
    ) -> Arc<RegistroProceso> {
        Arc::new(RegistroProceso {
            pid,
            padre_pid,
            direccion: canon,
            capacidades,
            max_fuel,
            politica,
            buzon: BuzonIpc::nuevo(self.config.capacidad_buzon),
            activo: AtomicBool::new(true),
            meta: Mutex::new(MetaProceso {
                estado: EstadoProceso::Iniciando,
                fuel_consumido: 0,
                reinicios_recientes: Vec::new(),
                total_reinicios: 0,
                contextos_rpc: Vec::new(),
                handles: Vec::new(),
                hotswap_en_curso: false,
                candidato_hotswap: false,
                senales_esperando: Vec::new(),
            }),
        })
    }

    /// Registra un nuevo proceso en `lux://proc/<nombre>` aplicando atenuación estricta de capacidades.
    pub fn registrar_proceso(
        &self,
        padre_pid: Option<u64>,
        direccion_str: &str,
        capacidades: Capacidades,
        max_fuel: u64,
        politica: PoliticaReinicio,
    ) -> Result<u64, String> {
        let dir = DireccionKernel::parsear(direccion_str)?;
        if !matches!(
            dir,
            DireccionKernel::Logica {
                espacio: EspacioKernel::Proc,
                ..
            }
        ) {
            return Err(format!(
                "Los procesos deben registrarse bajo 'lux://proc/<nombre>', no '{}'",
                dir
            ));
        }
        let canon = dir.canonica();
        self.validar_atenuacion_padre(padre_pid, &canon, &capacidades)?;

        // Reservar ruta lógica y verificar cuota de forma atómica (orden: rutas_proc -> procesos)
        let mut rutas = write_seguro(&self.rutas_proc);
        let mut procs = write_seguro(&self.procesos);

        let activos = procs.values().filter(|p| p.estado().esta_activo()).count();
        if activos >= self.config.max_procesos {
            return Err(format!(
                "Límite de procesos activos alcanzado ({})",
                self.config.max_procesos
            ));
        }

        if let Some(&pid_existente) = rutas.get(&canon) {
            if let Some(p) = procs.get(&pid_existente) {
                if p.estado().esta_activo() {
                    return Err(format!(
                        "La dirección '{}' ya está ocupada por el proceso activo @{}",
                        canon, pid_existente
                    ));
                }
            }
        }

        let pid = self.siguiente_pid.fetch_add(1, Ordering::Relaxed);
        let reg = self.construir_registro_proceso(
            pid,
            padre_pid,
            canon.clone(),
            capacidades,
            max_fuel,
            politica,
        );

        procs.insert(pid, reg);
        rutas.insert(canon.clone(), pid);
        drop(procs);
        drop(rutas);

        self.registrar_evento(
            "proceso_creado",
            pid,
            &canon,
            &format!(
                "padre={:?}, max_fuel={}, politica={}",
                padre_pid,
                max_fuel,
                politica.como_str()
            ),
        );
        Ok(pid)
    }

    pub(super) fn remapear_handles_destino(&self, pid_origen_dest: u64, pid_nuevo_dest: u64) {
        let lista_procs: Vec<Arc<RegistroProceso>> = {
            let procs = read_seguro(&self.procesos);
            procs
                .values()
                .filter(|p| p.estado().esta_activo())
                .cloned()
                .collect()
        };
        for proc in lista_procs {
            let mut meta = lock_seguro(&proc.meta);
            for slot in meta.handles.iter_mut().flatten() {
                if let DestinoHandle::Local { destino_pid } = &mut slot.destino {
                    if *destino_pid == pid_origen_dest {
                        *destino_pid = pid_nuevo_dest;
                    }
                }
            }
        }
    }

    pub(super) fn remapear_rpcs_mensajes(&self, mensajes: &VecDeque<MensajeIpc>, pid_nuevo: u64) {
        let cids: Vec<u64> = mensajes.iter().filter_map(|m| m.corr_id).collect();
        if cids.is_empty() {
            return;
        }
        let rpcs = lock_seguro(&self.rpcs);
        for cid in cids {
            if let Some(est) = rpcs.get(&cid) {
                est.destino_pid.store(pid_nuevo, Ordering::Release);
            }
        }
    }

    /// Prepara un hot-swap atómico sin caída: pausa el buzón del proceso actual, registra el nuevo PID
    /// en `lux://proc/<nombre>` y transfiere sus segmentos `lux://mem/*` manteniendo posibilidad de rollback.
    pub fn preparar_hotswap(
        &self,
        padre_pid: Option<u64>,
        destino_str: &str,
        capacidades: Capacidades,
        max_fuel: u64,
        politica: Option<PoliticaReinicio>,
    ) -> Result<PreparacionHotswap, String> {
        let pid_viejo = self.resolver_pid(destino_str)?;
        if padre_pid == Some(pid_viejo) {
            return Err(format!(
                "Un proceso (@{}) no puede recargarse a sí mismo en caliente",
                pid_viejo
            ));
        }

        let proc_viejo = self
            .obtener_proceso(pid_viejo)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid_viejo))?;
        let canon = proc_viejo.direccion.clone();
        self.validar_atenuacion_padre(padre_pid, &canon, &capacidades)?;

        let padre_nuevo = proc_viejo.padre_pid.or(padre_pid);
        let politica_nueva = politica.unwrap_or(proc_viejo.politica);

        let pid_nuevo = {
            let mut rutas = write_seguro(&self.rutas_proc);
            let mut procs = write_seguro(&self.procesos);

            let activos = procs.values().filter(|p| p.estado().esta_activo()).count();
            if activos > self.config.max_procesos {
                return Err(format!(
                    "Límite de procesos activos alcanzado para hot-swap ({})",
                    self.config.max_procesos
                ));
            }
            {
                let mut meta_v = lock_seguro(&proc_viejo.meta);
                if !meta_v.estado.esta_activo() {
                    return Err(format!(
                        "El proceso '{}' (@{}) ya no está activo para hot-swap",
                        canon, pid_viejo
                    ));
                }
                if meta_v.hotswap_en_curso || meta_v.candidato_hotswap {
                    return Err(format!(
                        "Ya existe un hot-swap en curso sobre '{}' (@{})",
                        canon, pid_viejo
                    ));
                }
                if let Some(&pid_ruta) = rutas.get(&canon) {
                    if pid_ruta != pid_viejo {
                        return Err(format!(
                            "Ya existe un hot-swap o relevo activo sobre '{}' (@{})",
                            canon, pid_ruta
                        ));
                    }
                }
                meta_v.hotswap_en_curso = true;
            }

            let pid_nuevo = self.siguiente_pid.fetch_add(1, Ordering::Relaxed);
            let reg_nuevo = self.construir_registro_proceso(
                pid_nuevo,
                padre_nuevo,
                canon.clone(),
                capacidades,
                max_fuel,
                politica_nueva,
            );
            lock_seguro(&reg_nuevo.meta).candidato_hotswap = true;
            proc_viejo.buzon.pausar();
            reg_nuevo.buzon.pausar();
            procs.insert(pid_nuevo, reg_nuevo);
            rutas.insert(canon.clone(), pid_nuevo);
            pid_nuevo
        };

        let (segmentos_propios, permisos_compartidos) =
            self.transferir_segmentos_con_snapshot(pid_viejo, pid_nuevo);

        Ok(PreparacionHotswap {
            pid_viejo,
            pid_nuevo,
            direccion: canon,
            segmentos_propios,
            permisos_compartidos,
        })
    }

    /// Confirma un hot-swap preparado: transfiere handles IPC y cola del buzón sin pérdida,
    /// reanuda la entrega en `pid_nuevo`, registra evento `"hotswap"` y detiene limpiamente `pid_viejo`.
    pub fn confirmar_hotswap(&self, prep: &PreparacionHotswap) -> Result<ResultadoHotswap, String> {
        let proc_viejo = self
            .obtener_proceso(prep.pid_viejo)
            .ok_or_else(|| format!("Proceso origen @{} no encontrado", prep.pid_viejo))?;
        let proc_nuevo = self
            .obtener_proceso(prep.pid_nuevo)
            .ok_or_else(|| format!("Proceso nuevo @{} no encontrado", prep.pid_nuevo))?;
        if !proc_viejo.estado().esta_activo() {
            return Err(format!(
                "No se puede confirmar hot-swap: el proceso origen @{} ya no está activo ({})",
                prep.pid_viejo,
                proc_viejo.estado().etiqueta()
            ));
        }
        if !proc_nuevo.estado().esta_activo() || proc_nuevo.buzon.esta_cerrado() {
            return Err(format!(
                "No se puede confirmar hot-swap: @{} no está activo ({})",
                prep.pid_nuevo,
                proc_nuevo.estado().etiqueta()
            ));
        }

        {
            let mut rutas = write_seguro(&self.rutas_proc);
            rutas.insert(prep.direccion.clone(), prep.pid_nuevo);
        }
        self.remapear_handles_destino(prep.pid_viejo, prep.pid_nuevo);

        let extras = self.transferir_segmentos(prep.pid_viejo, prep.pid_nuevo);
        let segmentos_preservados = prep.segmentos_propios.len() + extras;

        let mensajes_viejos = proc_viejo.buzon.drenar_y_cerrar();
        self.remapear_rpcs_mensajes(&mensajes_viejos, prep.pid_nuevo);
        let mensajes_transferidos = match proc_nuevo.buzon.reinyectar_al_frente(mensajes_viejos) {
            Ok(n) => n,
            Err(_) => {
                return Err(format!(
                    "El buzón del nuevo proceso @{} se cerró antes de confirmar",
                    prep.pid_nuevo
                ));
            }
        };
        proc_nuevo.buzon.reanudar();
        lock_seguro(&proc_nuevo.meta).candidato_hotswap = false;

        self.registrar_evento(
            "hotswap",
            prep.pid_nuevo,
            &prep.direccion,
            &format!(
                "pid_viejo={}, pid_nuevo={}, mensajes_transferidos={}, segmentos_preservados={}",
                prep.pid_viejo, prep.pid_nuevo, mensajes_transferidos, segmentos_preservados
            ),
        );

        let _ = self.finalizar_proceso_interno(prep.pid_viejo, EstadoProceso::Detenido, false);

        Ok(ResultadoHotswap {
            pid_viejo: prep.pid_viejo,
            pid_nuevo: prep.pid_nuevo,
            direccion: prep.direccion.clone(),
            mensajes_transferidos,
            segmentos_preservados,
        })
    }

    /// Revierte un hot-swap fallido devolviendo ruta, segmentos, handles y mensajes a `pid_viejo` sin caída.
    pub fn revertir_hotswap(&self, prep: &PreparacionHotswap, motivo: &str) -> Result<(), String> {
        {
            let mut rutas = write_seguro(&self.rutas_proc);
            match rutas.get(&prep.direccion).copied() {
                Some(actual) if actual == prep.pid_nuevo => {
                    rutas.insert(prep.direccion.clone(), prep.pid_viejo);
                }
                None => {
                    rutas.insert(prep.direccion.clone(), prep.pid_viejo);
                }
                _ => {}
            }
        }

        self.remapear_handles_destino(prep.pid_nuevo, prep.pid_viejo);

        {
            let mut segs = write_seguro(&self.segmentos);
            for canon in &prep.segmentos_propios {
                if let Some(seg) = segs.get_mut(canon) {
                    if seg.propietario_pid == prep.pid_nuevo {
                        seg.propietario_pid = prep.pid_viejo;
                        if let Some(p) = seg.permisos.remove(&prep.pid_nuevo) {
                            seg.permisos.entry(prep.pid_viejo).or_insert(p);
                        }
                    }
                }
            }
            for (canon, perm) in &prep.permisos_compartidos {
                if let Some(seg) = segs.get_mut(canon) {
                    if seg.propietario_pid != prep.pid_viejo {
                        seg.permisos.remove(&prep.pid_nuevo);
                        seg.permisos.entry(prep.pid_viejo).or_insert(*perm);
                    }
                }
            }
        }

        if let (Some(proc_nuevo), Some(proc_viejo)) = (
            self.obtener_proceso(prep.pid_nuevo),
            self.obtener_proceso(prep.pid_viejo),
        ) {
            let pendientes = proc_nuevo.buzon.drenar_y_cerrar();
            self.remapear_rpcs_mensajes(&pendientes, prep.pid_viejo);
            let _ = proc_viejo.buzon.reinyectar_al_final(pendientes);
            proc_viejo.buzon.reanudar();
            lock_seguro(&proc_viejo.meta).hotswap_en_curso = false;
        } else if let Some(proc_viejo) = self.obtener_proceso(prep.pid_viejo) {
            proc_viejo.buzon.reanudar();
            lock_seguro(&proc_viejo.meta).hotswap_en_curso = false;
        }

        let _ = self.finalizar_proceso_interno(
            prep.pid_nuevo,
            EstadoProceso::Fallido(motivo.to_string()),
            false,
        );

        self.registrar_evento(
            "hotswap_revertido",
            prep.pid_viejo,
            &prep.direccion,
            &format!(
                "pid_viejo={}, pid_fallido={}, motivo={}",
                prep.pid_viejo, prep.pid_nuevo, motivo
            ),
        );
        Ok(())
    }

    pub fn obtener_proceso(&self, pid: u64) -> Option<Arc<RegistroProceso>> {
        read_seguro(&self.procesos).get(&pid).cloned()
    }

    pub fn actualizar_estado(&self, pid: u64, nuevo: EstadoProceso) -> Result<(), String> {
        let proc = self
            .obtener_proceso(pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid))?;
        lock_seguro(&proc.meta).estado = nuevo;
        Ok(())
    }

    pub fn registrar_fuel(&self, pid: u64, consumido: u64) {
        if let Some(proc) = self.obtener_proceso(pid) {
            lock_seguro(&proc.meta).fuel_consumido = consumido;
        }
    }

    /// Evalúa la política de supervisión y protege contra bucles de crasheo (*crash-loop breaker*).
    pub fn evaluar_reinicio(&self, pid: u64, fue_fallo: bool) -> bool {
        let Some(proc) = self.obtener_proceso(pid) else {
            return false;
        };
        let aplica = match proc.politica {
            PoliticaReinicio::Nunca => false,
            PoliticaReinicio::SiFalla => fue_fallo,
            PoliticaReinicio::Siempre => true,
        };
        if !aplica {
            return false;
        }
        let ahora = Instant::now();
        let ventana = Duration::from_millis(self.config.ventana_reinicios_ms);
        let mut meta = lock_seguro(&proc.meta);
        meta.reinicios_recientes
            .retain(|&t| ahora.saturating_duration_since(t) <= ventana);
        if meta.reinicios_recientes.len() >= self.config.max_reinicios_ventana {
            return false;
        }
        meta.reinicios_recientes.push(ahora);
        meta.total_reinicios += 1;
        true
    }

    pub fn registrar_reinicio(&self, pid: u64, motivo: &str) {
        if let Some(proc) = self.obtener_proceso(pid) {
            {
                let mut meta = lock_seguro(&proc.meta);
                meta.estado = EstadoProceso::Iniciando;
                meta.contextos_rpc.clear();
                meta.handles.clear();
            }
            lock_seguro(&self.circuit_breakers).remove(&pid);
            let mut rpcs = lock_seguro(&self.rpcs);
            let huerfanos: Vec<u64> = rpcs
                .iter()
                .filter(|(_, e)| e.destino_pid.load(Ordering::Acquire) == pid)
                .map(|(&cid, _)| cid)
                .collect();
            for cid in huerfanos {
                if let Some(est) = rpcs.remove(&cid) {
                    *lock_seguro(&est.resultado) = Some(Err(format!(
                        "Proceso destino @{} ('{}') falló y se está reiniciando ({})",
                        pid, proc.direccion, motivo
                    )));
                    est.cv.notify_all();
                }
            }
            drop(rpcs);
            self.registrar_evento("proceso_reiniciado", pid, &proc.direccion, motivo);
        }
    }

    /// Detiene todos los procesos activos excepto el indicado (limpieza al finalizar el proceso raíz).
    pub fn detener_todos_activos_excepto(&self, excluir_pid: u64) {
        let activos: Vec<u64> = {
            let procs = read_seguro(&self.procesos);
            procs
                .values()
                .filter(|p| p.pid != excluir_pid && p.estado().esta_activo())
                .map(|p| p.pid)
                .collect()
        };
        for pid in activos {
            let _ = self.finalizar_proceso(pid, EstadoProceso::Detenido);
        }
    }

    /// Termina un proceso, reclama sus segmentos `lux://mem/*`, desbloquea RPCs pendientes y notifica al padre.
    pub fn finalizar_proceso(&self, pid: u64, estado_final: EstadoProceso) -> Result<(), String> {
        self.finalizar_proceso_interno(pid, estado_final, true)
    }

    pub(super) fn finalizar_proceso_interno(
        &self,
        pid: u64,
        estado_final: EstadoProceso,
        notificar_padre: bool,
    ) -> Result<(), String> {
        let proc = self
            .obtener_proceso(pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid))?;
        let detalle = match &estado_final {
            EstadoProceso::Fallido(e) => e.clone(),
            otro => otro.etiqueta().to_string(),
        };

        proc.activo.store(false, Ordering::SeqCst);
        let senales_wait = {
            let mut meta = lock_seguro(&proc.meta);
            meta.estado = estado_final.clone();
            meta.hotswap_en_curso = false;
            meta.candidato_hotswap = false;
            meta.contextos_rpc.clear();
            meta.handles.clear();
            std::mem::take(&mut meta.senales_esperando)
        };
        proc.buzon.cerrar();
        for w in senales_wait {
            if let Some(s) = w.upgrade() {
                s.despertar();
            }
        }
        lock_seguro(&self.circuit_breakers).remove(&pid);

        // Liberar ruta lógica si sigue apuntando a este PID
        {
            let mut rutas = write_seguro(&self.rutas_proc);
            if rutas.get(&proc.direccion).copied() == Some(pid) {
                rutas.remove(&proc.direccion);
            }
        }

        // Reclamar automáticamente todos los segmentos de memoria propiedad de este PID
        let liberados = self.reclamar_segmentos_de(pid);

        // Desbloquear inmediatamente cualquier RPC síncrono esperando a este PID (anti-deadlock)
        {
            let mut rpcs = lock_seguro(&self.rpcs);
            let huérfanos: Vec<u64> = rpcs
                .iter()
                .filter(|(_, e)| e.destino_pid.load(Ordering::Acquire) == pid)
                .map(|(&cid, _)| cid)
                .collect();
            for cid in huérfanos {
                if let Some(est) = rpcs.remove(&cid) {
                    *lock_seguro(&est.resultado) = Some(Err(format!(
                        "Proceso destino @{} ('{}') terminó antes de responder ({})",
                        pid, proc.direccion, detalle
                    )));
                    est.cv.notify_all();
                }
            }
        }

        // Notificar al proceso padre si está vivo
        if notificar_padre {
            if let Some(ppid) = proc.padre_pid {
                if let Some(padre) = self.obtener_proceso(ppid) {
                    if padre.estado().esta_activo() {
                        let msg = MensajeIpc {
                            id: self.siguiente_msg_id.fetch_add(1, Ordering::Relaxed),
                            corr_id: None,
                            origen_pid: 0,
                            origen_uri: "lux://sistema/eventos".to_string(),
                            destino: padre.direccion.clone(),
                            asunto: "proceso_finalizado".to_string(),
                            carga: format!(
                                "{{\"pid\":{},\"direccion\":{},\"estado\":{},\"detalle\":{},\"segmentos_reclamados\":{}}}",
                                pid,
                                json_esc(&proc.direccion),
                                json_esc(estado_final.etiqueta()),
                                json_esc(&detalle),
                                liberados
                            ),
                            marca_ms: ahora_ms(),
                            deadline: None,
                        };
                        let _ = padre.buzon.enviar(msg);
                    }
                }
            }
        }

        // Podar historial de procesos inactivos más antiguos conservando siempre activos y los más recientes
        {
            let mut procs = write_seguro(&self.procesos);
            if procs.len() > MAX_HISTORIAL_PROCESOS {
                let mut inactivos: Vec<u64> = procs
                    .iter()
                    .filter(|(_, p)| !p.estado().esta_activo())
                    .map(|(&id, _)| id)
                    .collect();
                inactivos.sort_unstable();
                let a_podar = (procs.len() - MAX_HISTORIAL_PROCESOS).min(inactivos.len());
                for id in inactivos.into_iter().take(a_podar) {
                    procs.remove(&id);
                }
            }
        }

        self.registrar_evento(
            "proceso_finalizado",
            pid,
            &proc.direccion,
            &format!("estado={}, segmentos_reclamados={}", detalle, liberados),
        );
        Ok(())
    }

    // ==================== 3. BUS IPC ASÍNCRONO, HANDLES Y RPC SÍNCRONO ====================
}
