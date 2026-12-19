use super::*;

pub const MAGIA_DELTA_MEM: &[u8; 4] = b"LMDF";
pub const TIPO_DELTA_COMPLETO: u8 = 1;
pub const TIPO_DELTA_BLOQUES: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermisoMem {
    Lectura,
    Escritura,
    LecturaEscritura,
}

impl PermisoMem {
    pub fn desde_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "r" | "lectura" => Some(Self::Lectura),
            "w" | "escritura" => Some(Self::Escritura),
            "rw" | "wr" | "lectura_escritura" | "lectura-escritura" => Some(Self::LecturaEscritura),
            _ => None,
        }
    }

    pub fn puede_leer(self) -> bool {
        matches!(self, Self::Lectura | Self::LecturaEscritura)
    }

    pub fn puede_escribir(self) -> bool {
        matches!(self, Self::Escritura | Self::LecturaEscritura)
    }
}

pub(super) struct EstadoSenalSegmento {
    frame_version: u64,
    cerrado: bool,
}

pub(super) struct SenalSegmento {
    estado: std::sync::Mutex<EstadoSenalSegmento>,
    condvar: std::sync::Condvar,
}

impl SenalSegmento {
    fn nueva() -> Self {
        Self {
            estado: std::sync::Mutex::new(EstadoSenalSegmento {
                frame_version: 0,
                cerrado: false,
            }),
            condvar: std::sync::Condvar::new(),
        }
    }

    fn notificar(&self, nueva_version: u64) {
        let mut est = lock_seguro(&self.estado);
        est.frame_version = nueva_version;
        self.condvar.notify_all();
    }

    fn cerrar(&self) {
        let mut est = lock_seguro(&self.estado);
        est.cerrado = true;
        self.condvar.notify_all();
    }

    pub(super) fn despertar(&self) {
        let _est = lock_seguro(&self.estado);
        self.condvar.notify_all();
    }

    fn esperar_cambio(&self, version_conocida: u64, timeout_ms: u64) -> u64 {
        self.esperar_cambio_con_proceso(version_conocida, timeout_ms, None)
    }

    fn esperar_cambio_con_proceso(
        &self,
        version_conocida: u64,
        timeout_ms: u64,
        activo: Option<&AtomicBool>,
    ) -> u64 {
        let mut est = lock_seguro(&self.estado);
        let sigue_activo = || activo.map(|a| a.load(Ordering::Acquire)).unwrap_or(true);
        if est.frame_version > version_conocida
            || est.cerrado
            || timeout_ms == 0
            || !sigue_activo()
        {
            return est.frame_version;
        }
        let limite = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while est.frame_version <= version_conocida && !est.cerrado && sigue_activo() {
            let ahora = std::time::Instant::now();
            if ahora >= limite {
                break;
            }
            let restante = limite.saturating_duration_since(ahora);
            let (guard, res) = self
                .condvar
                .wait_timeout(est, restante)
                .unwrap_or_else(|e| e.into_inner());
            est = guard;
            if res.timed_out() {
                break;
            }
        }
        est.frame_version
    }
}

pub(super) fn codificar_frame_completo(version: u64, datos: &[u8]) -> Result<Vec<u8>, String> {
    let total = u32::try_from(datos.len())
        .map_err(|_| "Tamaño de segmento excede u32 para delta LMDF".to_string())?;
    let mut out = Vec::with_capacity(17 + datos.len());
    out.extend_from_slice(MAGIA_DELTA_MEM);
    out.push(TIPO_DELTA_COMPLETO);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(datos);
    Ok(out)
}

pub(super) fn codificar_delta_bloques(
    version: u64,
    anterior: &[u8],
    actual: &[u8],
) -> Result<Vec<u8>, String> {
    if anterior.len() != actual.len() {
        return codificar_frame_completo(version, actual);
    }
    let total = u32::try_from(actual.len())
        .map_err(|_| "Tamaño de segmento excede u32 para delta LMDF".to_string())?;

    let mut rangos: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let n = actual.len();
    while i < n {
        if anterior[i] == actual[i] {
            i += 1;
            continue;
        }
        let inicio = i;
        i += 1;
        while i < n && anterior[i] != actual[i] {
            i += 1;
        }
        if let Some(ultimo) = rangos.last_mut() {
            if inicio.saturating_sub(ultimo.1) <= 8 {
                ultimo.1 = i;
                continue;
            }
        }
        rangos.push((inicio, i));
    }

    let tam_delta: usize = 21 + rangos.iter().map(|(a, b)| 8 + (b - a)).sum::<usize>();
    if tam_delta >= 17 + n {
        return codificar_frame_completo(version, actual);
    }

    let num_bloques =
        u32::try_from(rangos.len()).map_err(|_| "Demasiados bloques en delta LMDF".to_string())?;
    let mut out = Vec::with_capacity(tam_delta);
    out.extend_from_slice(MAGIA_DELTA_MEM);
    out.push(TIPO_DELTA_BLOQUES);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&num_bloques.to_le_bytes());
    for (a, b) in rangos {
        let off = u32::try_from(a).map_err(|_| "Offset fuera de u32 en LMDF".to_string())?;
        let len = u32::try_from(b - a).map_err(|_| "Longitud fuera de u32 en LMDF".to_string())?;
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&actual[a..b]);
    }
    Ok(out)
}

#[allow(dead_code)]
pub fn aplicar_delta_memoria(destino: &mut Vec<u8>, paquete: &[u8]) -> Result<u64, String> {
    if paquete.len() < 17 || &paquete[0..4] != MAGIA_DELTA_MEM {
        return Err("Paquete LMDF inválido o truncado".to_string());
    }
    let tipo = paquete[4];
    let mut v_arr = [0u8; 8];
    v_arr.copy_from_slice(&paquete[5..13]);
    let version = u64::from_le_bytes(v_arr);
    let mut t_arr = [0u8; 4];
    t_arr.copy_from_slice(&paquete[13..17]);
    let total = u32::from_le_bytes(t_arr) as usize;

    match tipo {
        TIPO_DELTA_COMPLETO => {
            if paquete.len() != 17 + total {
                return Err(format!(
                    "Longitud de fotograma LMDF completo inconsistente ({} != {})",
                    paquete.len(),
                    17 + total
                ));
            }
            destino.clear();
            destino.extend_from_slice(&paquete[17..]);
            Ok(version)
        }
        TIPO_DELTA_BLOQUES => {
            if paquete.len() < 21 {
                return Err("Cabecera de bloques LMDF truncada".to_string());
            }
            if destino.len() != total {
                return Err(format!(
                    "Se requiere fotograma completo antes de aplicar delta (buffer {} != {})",
                    destino.len(),
                    total
                ));
            }
            let mut n_arr = [0u8; 4];
            n_arr.copy_from_slice(&paquete[17..21]);
            let num_bloques = u32::from_le_bytes(n_arr) as usize;
            let mut pos = 21usize;
            for _ in 0..num_bloques {
                let fin_hdr = pos
                    .checked_add(8)
                    .ok_or_else(|| "Desbordamiento de cabecera de bloque LMDF".to_string())?;
                if fin_hdr > paquete.len() {
                    return Err("Bloque LMDF truncado en cabecera".to_string());
                }
                let mut o_arr = [0u8; 4];
                o_arr.copy_from_slice(&paquete[pos..pos + 4]);
                let mut l_arr = [0u8; 4];
                l_arr.copy_from_slice(&paquete[pos + 4..pos + 8]);
                let off = u32::from_le_bytes(o_arr) as usize;
                let len = u32::from_le_bytes(l_arr) as usize;
                pos = fin_hdr;

                let fin_pkg = pos
                    .checked_add(len)
                    .ok_or_else(|| "Desbordamiento de datos LMDF".to_string())?;
                let fin_dst = off
                    .checked_add(len)
                    .ok_or_else(|| "Desbordamiento de destino LMDF".to_string())?;
                if fin_pkg > paquete.len() || fin_dst > destino.len() {
                    return Err("Bloque LMDF fuera de límites".to_string());
                }
                destino[off..fin_dst].copy_from_slice(&paquete[pos..fin_pkg]);
                pos = fin_pkg;
            }
            if pos != paquete.len() {
                return Err("Bytes sobrantes al final del delta LMDF".to_string());
            }
            Ok(version)
        }
        otro => Err(format!("Tipo de paquete LMDF desconocido: {}", otro)),
    }
}

pub(super) struct SegmentoMemoria {
    pub(super) propietario_pid: u64,
    pub(super) datos: Vec<u8>,
    pub(super) frente: Option<Vec<u8>>,
    pub(super) ultimo_delta: Vec<u8>,
    pub(super) frame_version: u64,
    pub(super) senal: Arc<SenalSegmento>,
    pub(super) permisos: HashMap<u64, PermisoMem>,
    pub(super) version: u64,
    pub(super) ultimo_escritor_pid: u64,
    pub(super) digest_sha256: [u8; 32],
    pub(super) frente_digest_sha256: Option<[u8; 32]>,
}

pub(super) fn calcular_sha256_segmento(datos: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, datos);
    let mut salida = [0u8; 32];
    salida.copy_from_slice(digest.as_ref());
    salida
}

impl SegmentoMemoria {
    pub(super) fn verificar_consistencia_datos(&self, canon: &str) -> Result<(), String> {
        let actual = calcular_sha256_segmento(&self.datos);
        if actual != self.digest_sha256 {
            return Err(format!(
                "Fallo de integridad SHA-256 en segmento '{}' (versión {}, último escritor @{})",
                canon, self.version, self.ultimo_escritor_pid
            ));
        }
        Ok(())
    }

    pub(super) fn verificar_consistencia_frente(&self, canon: &str) -> Result<(), String> {
        if let (Some(frente), Some(esperado)) = (self.frente.as_deref(), self.frente_digest_sha256)
        {
            let actual = calcular_sha256_segmento(frente);
            if actual != esperado {
                return Err(format!(
                    "Fallo de integridad SHA-256 en front buffer de '{}' (frame {}, último escritor @{})",
                    canon, self.frame_version, self.ultimo_escritor_pid
                ));
            }
        }
        Ok(())
    }
}

impl NucleoLux {
    pub fn mem_crear(
        &self,
        propietario_pid: u64,
        direccion_str: &str,
        tamano: usize,
    ) -> Result<(), String> {
        let dir = self.resolver_direccion(direccion_str)?;
        if !matches!(
            dir,
            DireccionKernel::Logica {
                espacio: EspacioKernel::Mem,
                ..
            }
        ) {
            return Err(format!(
                "Los segmentos de memoria deben vivir bajo 'lux://mem/<nombre>', no '{}'",
                dir
            ));
        }
        if tamano == 0 || tamano > self.config.max_segmento_bytes {
            return Err(format!(
                "Tamaño de segmento inválido ({} bytes; máximo permitido: {} bytes)",
                tamano, self.config.max_segmento_bytes
            ));
        }
        let canon = dir.canonica();

        let mut segs = write_seguro(&self.segmentos);
        if segs.contains_key(&canon) {
            return Err(format!("El segmento '{}' ya existe", canon));
        }

        let mut usada = lock_seguro(&self.mem_usada_bytes);
        if usada.saturating_add(tamano) > self.config.cuota_memoria_total_bytes {
            return Err(format!(
                "Cuota global de memoria compartida excedida ({} + {} > {} bytes)",
                *usada, tamano, self.config.cuota_memoria_total_bytes
            ));
        }

        let mut permisos = HashMap::new();
        permisos.insert(propietario_pid, PermisoMem::LecturaEscritura);
        let datos = vec![0u8; tamano];
        let digest_sha256 = calcular_sha256_segmento(&datos);

        segs.insert(
            canon.clone(),
            SegmentoMemoria {
                propietario_pid,
                datos,
                frente: None,
                ultimo_delta: Vec::new(),
                frame_version: 0,
                senal: Arc::new(SenalSegmento::nueva()),
                permisos,
                version: 1,
                ultimo_escritor_pid: propietario_pid,
                digest_sha256,
                frente_digest_sha256: None,
            },
        );
        *usada += tamano;
        drop(usada);
        drop(segs);

        self.registrar_evento(
            "mem_creada",
            propietario_pid,
            &canon,
            &format!("{} bytes", tamano),
        );
        Ok(())
    }

    pub fn mem_otorgar(
        &self,
        solicitante_pid: u64,
        direccion_str: &str,
        destino_pid: u64,
        permiso: PermisoMem,
    ) -> Result<(), String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let mut segs = write_seguro(&self.segmentos);
        let seg = segs
            .get_mut(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
        if solicitante_pid != 0 && seg.propietario_pid != solicitante_pid {
            return Err(format!(
                "Solo el propietario (@{}) puede otorgar permisos sobre '{}'",
                seg.propietario_pid, canon
            ));
        }
        seg.permisos.insert(destino_pid, permiso);
        Ok(())
    }

    pub fn mem_otorgar_modo(
        &self,
        solicitante_pid: u64,
        direccion_str: &str,
        destino_pid: u64,
        modo: &str,
    ) -> Result<(), String> {
        let m = modo.trim().to_ascii_lowercase();
        if matches!(m.as_str(), "ninguno" | "revocar" | "none" | "") {
            let canon = self.resolver_direccion(direccion_str)?.canonica();
            let mut segs = write_seguro(&self.segmentos);
            let seg = segs
                .get_mut(&canon)
                .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
            if solicitante_pid != 0 && seg.propietario_pid != solicitante_pid {
                return Err(format!(
                    "Solo el propietario (@{}) puede revocar permisos sobre '{}'",
                    seg.propietario_pid, canon
                ));
            }
            seg.permisos.remove(&destino_pid);
            return Ok(());
        }
        let permiso = PermisoMem::desde_str(&m).ok_or_else(|| {
            format!(
                "Modo de memoria inválido '{}'. Usa 'r', 'w', 'rw' o 'ninguno'",
                modo
            )
        })?;
        self.mem_otorgar(solicitante_pid, direccion_str, destino_pid, permiso)
    }

    pub fn mem_presentar(&self, pid: u64, direccion_str: &str) -> Result<u64, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let (nueva_version, senal) = {
            let mut segs = write_seguro(&self.segmentos);
            let seg = segs
                .get_mut(&canon)
                .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
            let autorizado = pid == 0
                || seg.propietario_pid == pid
                || seg
                    .permisos
                    .get(&pid)
                    .map(|p| p.puede_escribir())
                    .unwrap_or(false);
            if !autorizado {
                return Err(format!(
                    "Permiso denegado: @{} no tiene escritura para presentar '{}'",
                    pid, canon
                ));
            }
            seg.verificar_consistencia_datos(&canon)?;
            seg.verificar_consistencia_frente(&canon)?;
            let next_ver = seg.frame_version + 1;
            let paquete = match seg.frente.as_deref() {
                Some(anterior) => codificar_delta_bloques(next_ver, anterior, &seg.datos)?,
                None => codificar_frame_completo(next_ver, &seg.datos)?,
            };
            if let Some(frente) = seg.frente.as_mut() {
                frente.copy_from_slice(&seg.datos);
            } else {
                seg.frente = Some(seg.datos.clone());
            }
            seg.ultimo_delta = paquete;
            seg.frame_version = next_ver;
            seg.frente_digest_sha256 = Some(seg.digest_sha256);
            seg.ultimo_escritor_pid = pid;
            (next_ver, Arc::clone(&seg.senal))
        };
        senal.notificar(nueva_version);
        Ok(nueva_version)
    }

    pub fn mem_esperar(
        &self,
        pid: u64,
        direccion_str: &str,
        version_conocida: u64,
        timeout_ms: u64,
    ) -> Result<u64, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let senal = {
            let segs = read_seguro(&self.segmentos);
            let seg = segs
                .get(&canon)
                .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
            let autorizado = pid == 0
                || seg.propietario_pid == pid
                || seg
                    .permisos
                    .get(&pid)
                    .map(|p| p.puede_leer())
                    .unwrap_or(false);
            if !autorizado {
                return Err(format!(
                    "Permiso denegado: @{} no tiene lectura para esperar '{}'",
                    pid, canon
                ));
            }
            Arc::clone(&seg.senal)
        };
        if pid == 0 {
            return Ok(senal.esperar_cambio(version_conocida, timeout_ms));
        }
        let Some(proc) = self.obtener_proceso(pid) else {
            return Ok(senal.esperar_cambio(version_conocida, timeout_ms));
        };

        struct GuardiaEspera<'a> {
            proc: &'a RegistroProceso,
            weak: Weak<SenalSegmento>,
        }
        impl Drop for GuardiaEspera<'_> {
            fn drop(&mut self) {
                let mut meta = lock_seguro(&self.proc.meta);
                meta.senales_esperando
                    .retain(|w| !Weak::ptr_eq(w, &self.weak) && w.strong_count() > 0);
            }
        }

        let weak_reg = Arc::downgrade(&senal);
        {
            let mut meta = lock_seguro(&proc.meta);
            if !meta.estado.esta_activo() {
                return Ok(senal.esperar_cambio_con_proceso(
                    version_conocida,
                    0,
                    Some(&proc.activo),
                ));
            }
            meta.senales_esperando.retain(|w| w.strong_count() > 0);
            meta.senales_esperando.push(weak_reg.clone());
        }
        let _guardia = GuardiaEspera {
            proc: proc.as_ref(),
            weak: weak_reg,
        };
        Ok(senal.esperar_cambio_con_proceso(version_conocida, timeout_ms, Some(&proc.activo)))
    }

    pub fn mem_delta(
        &self,
        pid: u64,
        direccion_str: &str,
        desde_version: u64,
    ) -> Result<Vec<u8>, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let segs = read_seguro(&self.segmentos);
        let seg = segs
            .get(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
        let autorizado = pid == 0
            || seg.propietario_pid == pid
            || seg
                .permisos
                .get(&pid)
                .map(|p| p.puede_leer())
                .unwrap_or(false);
        if !autorizado {
            return Err(format!(
                "Permiso denegado: @{} no tiene lectura sobre '{}'",
                pid, canon
            ));
        }
        if seg.frame_version == 0 || desde_version >= seg.frame_version {
            return Ok(Vec::new());
        }
        if seg.frente.is_some() {
            seg.verificar_consistencia_frente(&canon)?;
        } else {
            seg.verificar_consistencia_datos(&canon)?;
        }
        if desde_version.saturating_add(1) == seg.frame_version && !seg.ultimo_delta.is_empty() {
            return Ok(seg.ultimo_delta.clone());
        }
        let frente = seg.frente.as_deref().unwrap_or(&seg.datos);
        codificar_frame_completo(seg.frame_version, frente)
    }

    pub fn mem_escribir(
        &self,
        pid: u64,
        direccion_str: &str,
        offset: usize,
        datos: &[u8],
    ) -> Result<u64, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let mut segs = write_seguro(&self.segmentos);
        let seg = segs
            .get_mut(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;

        let autorizado = pid == 0
            || seg.propietario_pid == pid
            || seg
                .permisos
                .get(&pid)
                .map(|p| p.puede_escribir())
                .unwrap_or(false);
        if !autorizado {
            return Err(format!(
                "Permiso denegado: @{} no tiene escritura sobre '{}'",
                pid, canon
            ));
        }

        let fin = offset
            .checked_add(datos.len())
            .ok_or_else(|| "Desbordamiento de offset en segmento de memoria".to_string())?;
        if fin > seg.datos.len() {
            return Err(format!(
                "Escritura fuera de límites en '{}' ({}..{} > {})",
                canon,
                offset,
                fin,
                seg.datos.len()
            ));
        }
        seg.verificar_consistencia_datos(&canon)?;
        seg.datos[offset..fin].copy_from_slice(datos);
        seg.version += 1;
        seg.ultimo_escritor_pid = pid;
        seg.digest_sha256 = calcular_sha256_segmento(&seg.datos);
        Ok(seg.version)
    }

    pub fn mem_leer(
        &self,
        pid: u64,
        direccion_str: &str,
        offset: usize,
        longitud: usize,
    ) -> Result<(Vec<u8>, u64), String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let segs = read_seguro(&self.segmentos);
        let seg = segs
            .get(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;

        let autorizado = pid == 0
            || seg.propietario_pid == pid
            || seg
                .permisos
                .get(&pid)
                .map(|p| p.puede_leer())
                .unwrap_or(false);
        if !autorizado {
            return Err(format!(
                "Permiso denegado: @{} no tiene lectura sobre '{}'",
                pid, canon
            ));
        }

        let fin = offset
            .checked_add(longitud)
            .ok_or_else(|| "Desbordamiento de offset en segmento de memoria".to_string())?;
        if fin > seg.datos.len() {
            return Err(format!(
                "Lectura fuera de límites en '{}' ({}..{} > {})",
                canon,
                offset,
                fin,
                seg.datos.len()
            ));
        }
        seg.verificar_consistencia_datos(&canon)?;
        Ok((seg.datos[offset..fin].to_vec(), seg.version))
    }

    pub fn mem_liberar(&self, pid: u64, direccion_str: &str) -> Result<bool, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let mut segs = write_seguro(&self.segmentos);
        let Some(seg) = segs.get(&canon) else {
            return Ok(false);
        };
        if pid != 0 && seg.propietario_pid != pid {
            return Err(format!(
                "Solo el propietario (@{}) puede liberar '{}'",
                seg.propietario_pid, canon
            ));
        }
        let tam = seg.datos.len();
        if let Some(eliminado) = segs.remove(&canon) {
            eliminado.senal.cerrar();
        }
        let mut usada = lock_seguro(&self.mem_usada_bytes);
        *usada = usada.saturating_sub(tam);
        Ok(true)
    }

    /// Transfiere atómicamente la propiedad y permisos de los segmentos `lux://mem/*` de `pid_viejo` a `pid_nuevo`.
    pub fn transferir_segmentos(&self, pid_viejo: u64, pid_nuevo: u64) -> usize {
        self.transferir_segmentos_con_snapshot(pid_viejo, pid_nuevo)
            .0
            .len()
    }

    pub(super) fn transferir_segmentos_con_snapshot(
        &self,
        pid_viejo: u64,
        pid_nuevo: u64,
    ) -> (Vec<String>, Vec<(String, PermisoMem)>) {
        if pid_viejo == pid_nuevo {
            return (Vec::new(), Vec::new());
        }
        let mut propios = Vec::new();
        let mut compartidos = Vec::new();
        let mut segs = write_seguro(&self.segmentos);
        for (canon, seg) in segs.iter_mut() {
            if seg.propietario_pid == pid_viejo {
                seg.propietario_pid = pid_nuevo;
                if let Some(perm) = seg.permisos.remove(&pid_viejo) {
                    seg.permisos.entry(pid_nuevo).or_insert(perm);
                }
                propios.push(canon.clone());
            } else if let Some(perm) = seg.permisos.remove(&pid_viejo) {
                seg.permisos.entry(pid_nuevo).or_insert(perm);
                compartidos.push((canon.clone(), perm));
            }
        }
        (propios, compartidos)
    }

    pub(super) fn reclamar_segmentos_de(&self, pid: u64) -> usize {
        let mut segs = write_seguro(&self.segmentos);
        let mut a_borrar = Vec::new();
        let mut bytes_liberados = 0usize;
        for (clave, seg) in segs.iter() {
            if seg.propietario_pid == pid {
                a_borrar.push(clave.clone());
                bytes_liberados += seg.datos.len();
            }
        }
        for k in &a_borrar {
            if let Some(eliminado) = segs.remove(k) {
                eliminado.senal.cerrar();
            }
        }
        if bytes_liberados > 0 {
            let mut usada = lock_seguro(&self.mem_usada_bytes);
            *usada = usada.saturating_sub(bytes_liberados);
        }
        a_borrar.len()
    }

    // ==================== 5. /proc VIRTUAL (`lux://sistema/*`) ====================
}
