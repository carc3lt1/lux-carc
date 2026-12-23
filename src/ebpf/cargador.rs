//! Cargador nativo de bytecode eBPF para Linux y Android (ARM64 / x86_64).
//!
//! Invoca directamente `SYS_bpf` y `SYS_perf_event_open` sin dependencias de `libbpf` ni LLVM.

use std::collections::HashMap;
use std::ffi::{c_long, CString};
use std::fs;
use std::io::Error;
use std::marker::PhantomData;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::ebpf::capacidades::{
    ContratoEbpf, DescriptorMapa, EngancheBpf, TipoMapaBpf, MAX_NOMBRE_BPF,
};
use crate::ebpf::codegen::ProgramaEbpf;

// Números de syscall según arquitectura Linux/Android.
#[cfg(target_arch = "aarch64")]
mod sys {
    use std::ffi::c_long;
    pub const SYS_IOCTL: c_long = 29;
    pub const SYS_CLOSE: c_long = 57;
    pub const SYS_PERF_EVENT_OPEN: c_long = 241;
    pub const SYS_BPF: c_long = 280;
}

#[cfg(target_arch = "x86_64")]
mod sys {
    use std::ffi::c_long;
    pub const SYS_IOCTL: c_long = 16;
    pub const SYS_CLOSE: c_long = 3;
    pub const SYS_PERF_EVENT_OPEN: c_long = 298;
    pub const SYS_BPF: c_long = 321;
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod sys {
    use std::ffi::c_long;
    pub const SYS_IOCTL: c_long = libc::SYS_ioctl as c_long;
    pub const SYS_CLOSE: c_long = libc::SYS_close as c_long;
    pub const SYS_PERF_EVENT_OPEN: c_long = libc::SYS_perf_event_open as c_long;
    pub const SYS_BPF: c_long = libc::SYS_bpf as c_long;
}

const BPF_MAP_CREATE: c_long = 0;
const BPF_MAP_LOOKUP_ELEM: c_long = 1;
const BPF_MAP_UPDATE_ELEM: c_long = 2;
const BPF_MAP_DELETE_ELEM: c_long = 3;
const BPF_MAP_GET_NEXT_KEY: c_long = 4;
const BPF_PROG_LOAD: c_long = 5;

const PERF_TYPE_TRACEPOINT: u32 = 2;
const PERF_FLAG_FD_CLOEXEC: c_long = 8;
const PERF_EVENT_IOC_ENABLE: c_long = 0x2400;
const PERF_EVENT_IOC_SET_BPF: c_long = 0x4004_2408;

const TAMANO_LOG_VERIFICADOR: usize = 65_536;
const ENOENT: i32 = 2;
const BPF_RINGBUF_HDR_SZ: usize = 8;
const BPF_RINGBUF_BUSY_BIT: u32 = 1 << 31;
const BPF_RINGBUF_DISCARD_BIT: u32 = 1 << 30;

extern "C" {
    fn syscall(num: c_long, ...) -> c_long;
}

#[repr(C)]
struct BpfMapCreateAttr {
    map_type: u32,
    key_size: u32,
    value_size: u32,
    max_entries: u32,
    map_flags: u32,
    inner_map_fd: u32,
    numa_node: u32,
    map_name: [u8; 16],
}

#[repr(C)]
struct BpfMapElemAttr {
    map_fd: u32,
    _pad: u32,
    key: u64,
    value_or_next: u64,
    flags: u64,
}

#[repr(C)]
struct BpfProgLoadAttr {
    prog_type: u32,
    insn_cnt: u32,
    insns: u64,
    license: u64,
    log_level: u32,
    log_size: u32,
    log_buf: u64,
    kern_version: u32,
    prog_flags: u32,
    prog_name: [u8; 16],
}

#[repr(C)]
struct PerfEventAttr {
    type_: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    config1: u64,
    config2: u64,
    _rest: [u64; 7],
}

/// Mapa activo en el kernel con su FD y metadatos del contrato.
#[derive(Debug, Clone)]
pub struct MapaCargado {
    pub fd: i32,
    pub descriptor: DescriptorMapa,
}

/// Sesión viva de un programa eBPF de Lux en Ring 0.
///
/// Al liberarse (`Drop`), desconecta todos los `perf_fds`, descarga el programa
/// y cierra todos los mapas sin dejar recursos huérfanos en el kernel.
#[derive(Debug)]
pub struct SesionEbpf {
    pub contrato: ContratoEbpf,
    pub prog_fd: i32,
    pub perf_fds: Vec<i32>,
    pub mapas: HashMap<String, MapaCargado>,
    pub cpus_adjuntas: Vec<i32>,
}

impl Drop for SesionEbpf {
    fn drop(&mut self) {
        for fd in self.perf_fds.drain(..) {
            cerrar_fd(fd);
        }
        cerrar_fd(self.prog_fd);
        self.prog_fd = -1;
        for (_, mapa) in self.mapas.drain() {
            cerrar_fd(mapa.fd);
        }
    }
}

impl SesionEbpf {
    /// Crea los mapas, parchea los FDs y verifica/carga el bytecode en el kernel sin adjuntarlo.
    pub fn cargar_sin_adjuntar(programa: &ProgramaEbpf, nombre_prog: &str) -> Result<Self, String> {
        let mut ensamblador = programa.ensamblador.clone();
        let mut mapas = HashMap::new();

        // 1. Crear cada mapa declarado en `pide ebpf`
        for desc in &programa.contrato.mapas {
            match crear_mapa_bpf(desc) {
                Ok(fd) => {
                    mapas.insert(
                        desc.nombre.clone(),
                        MapaCargado {
                            fd,
                            descriptor: desc.clone(),
                        },
                    );
                }
                Err(e) => {
                    for (_, m) in mapas.drain() {
                        cerrar_fd(m.fd);
                    }
                    return Err(e);
                }
            }
        }

        // 2. Parchear todos los `LD_MAP_FD` generados por `codegen.rs`
        if let Err(e) = aplicar_parches_fds(&mut ensamblador, &mapas) {
            for (_, m) in mapas.drain() {
                cerrar_fd(m.fd);
            }
            return Err(e);
        }

        // 3. Cargar y verificar el bytecode (JIT ARM64/x86_64)
        let insns = ensamblador.instrucciones();
        let prog_fd =
            match cargar_programa_bpf(programa.contrato.tipo_programa() as u32, insns, nombre_prog)
            {
                Ok(fd) => fd,
                Err(e) => {
                    for (_, m) in mapas.drain() {
                        cerrar_fd(m.fd);
                    }
                    return Err(e);
                }
            };

        Ok(Self {
            contrato: programa.contrato.clone(),
            prog_fd,
            perf_fds: Vec::new(),
            mapas,
            cpus_adjuntas: Vec::new(),
        })
    }

    /// Carga, verifica y adjunta el programa al punto de enganche en todos los CPUs activos.
    pub fn cargar_y_adjuntar(programa: &ProgramaEbpf, nombre_prog: &str) -> Result<Self, String> {
        let mut sesion = Self::cargar_sin_adjuntar(programa, nombre_prog)?;
        sesion.adjuntar()?;
        Ok(sesion)
    }

    /// Adjunta un programa ya cargado según el `EngancheBpf` del contrato.
    pub fn adjuntar(&mut self) -> Result<(), String> {
        if !self.perf_fds.is_empty() {
            return Ok(());
        }

        match &self.contrato.enganche {
            EngancheBpf::Tracepoint { categoria, evento } => {
                let tp_id = leer_tracepoint_id(categoria, evento)?;
                // En Linux, PERF_EVENT_IOC_SET_BPF adjunta al prog_array global del tracepoint
                // (cubre todos los CPUs con un único perf_event ancla, igual que libbpf).
                let cpu = cpus_online().into_iter().next().unwrap_or(0);
                // SAFETY: PerfEventAttr es una estructura C POD donde todos los campos a cero son válidos.
                let mut attr: PerfEventAttr = unsafe { zeroed() };
                attr.type_ = PERF_TYPE_TRACEPOINT;
                attr.size = size_of::<PerfEventAttr>() as u32;
                attr.config = tp_id;
                attr.sample_period = 1;
                attr.wakeup_events = 1;

                let pfd = abrir_y_adjuntar_perf(&attr, cpu, self.prog_fd).map_err(|e| {
                    format!(
                        "No se pudo adjuntar tracepoint '{}/{}' (ancla CPU {}): {}",
                        categoria, evento, cpu, e
                    )
                })?;
                self.perf_fds = vec![pfd];
                self.cpus_adjuntas = vec![cpu];
                Ok(())
            }
            EngancheBpf::Kprobe { simbolo } => {
                let pmu_type = leer_pmu_kprobe_type()?;
                let c_simbolo = CString::new(simbolo.as_str())
                    .map_err(|_| format!("Símbolo kprobe con byte NUL inválido: '{}'", simbolo))?;
                let cpu = cpus_online().into_iter().next().unwrap_or(0);
                // SAFETY: PerfEventAttr es una estructura C POD donde todos los campos a cero son válidos.
                let mut attr: PerfEventAttr = unsafe { zeroed() };
                attr.type_ = pmu_type;
                attr.size = size_of::<PerfEventAttr>() as u32;
                attr.config = 0;
                attr.sample_period = 1;
                attr.wakeup_events = 1;
                attr.config1 = c_simbolo.as_ptr() as u64;
                attr.config2 = 0;

                let pfd = abrir_y_adjuntar_perf(&attr, cpu, self.prog_fd).map_err(|e| {
                    format!(
                        "No se pudo adjuntar kprobe '{}' (ancla CPU {}): {}",
                        simbolo, cpu, e
                    )
                })?;
                self.perf_fds = vec![pfd];
                self.cpus_adjuntas = vec![cpu];
                Ok(())
            }
            EngancheBpf::Xdp { interfaz } => Err(format!(
                "El programa XDP fue verificado y cargado (prog_fd={}), pero el adjunte XDP a interfaz '{}' se habilitará vía BPF_LINK_CREATE en la siguiente fase",
                self.prog_fd,
                interfaz.as_deref().unwrap_or("<sin interfaz>")
            )),
        }
    }

    /// Lee un valor `u64` de un mapa `Array` o `Hash` para una clave concreta.
    pub fn leer_valor(&self, nombre_mapa: &str, clave: u64) -> Result<Option<u64>, String> {
        let mapa = self
            .mapas
            .get(nombre_mapa)
            .ok_or_else(|| format!("Mapa '{}' no existe en la sesión eBPF", nombre_mapa))?;

        match mapa.descriptor.tipo {
            TipoMapaBpf::Array => {
                let k32 = u32::try_from(clave).map_err(|_| {
                    format!(
                        "Clave {} fuera de rango u32 para mapa Array '{}'",
                        clave, nombre_mapa
                    )
                })?;
                if k32 >= mapa.descriptor.max_entries {
                    return Ok(None);
                }
                let mut val: u64 = 0;
                let attr = BpfMapElemAttr {
                    map_fd: mapa.fd as u32,
                    _pad: 0,
                    key: &k32 as *const u32 as u64,
                    value_or_next: &mut val as *mut u64 as u64,
                    flags: 0,
                };
                bpf_lookup_raw(&attr, nombre_mapa)?;
                Ok(Some(val))
            }
            TipoMapaBpf::Hash => {
                let mut val: u64 = 0;
                let attr = BpfMapElemAttr {
                    map_fd: mapa.fd as u32,
                    _pad: 0,
                    key: &clave as *const u64 as u64,
                    value_or_next: &mut val as *mut u64 as u64,
                    flags: 0,
                };
                // SAFETY: attr y los búferes de clave/valor permanecen válidos durante la syscall SYS_BPF.
                let ret = unsafe {
                    syscall(
                        sys::SYS_BPF,
                        BPF_MAP_LOOKUP_ELEM,
                        &attr as *const _ as c_long,
                        size_of::<BpfMapElemAttr>() as c_long,
                    )
                };
                if ret < 0 {
                    let err = Error::last_os_error();
                    if err.raw_os_error() == Some(ENOENT) {
                        return Ok(None);
                    }
                    return Err(format!(
                        "BPF_MAP_LOOKUP_ELEM falló en '{}': {}",
                        nombre_mapa, err
                    ));
                }
                Ok(Some(val))
            }
            TipoMapaBpf::RingBuf => Err(format!(
                "'{}' es un ringbuf; no admite lectura por clave",
                nombre_mapa
            )),
        }
    }

    /// Escribe un valor `u64` desde espacio de usuario en un mapa `Array` o `Hash`.
    pub fn escribir_valor(&self, nombre_mapa: &str, clave: u64, valor: u64) -> Result<(), String> {
        let mapa = self
            .mapas
            .get(nombre_mapa)
            .ok_or_else(|| format!("Mapa '{}' no existe en la sesión eBPF", nombre_mapa))?;

        match mapa.descriptor.tipo {
            TipoMapaBpf::Array => {
                let k32 = u32::try_from(clave).map_err(|_| {
                    format!(
                        "Clave {} fuera de rango u32 para mapa Array '{}'",
                        clave, nombre_mapa
                    )
                })?;
                let attr = BpfMapElemAttr {
                    map_fd: mapa.fd as u32,
                    _pad: 0,
                    key: &k32 as *const u32 as u64,
                    value_or_next: &valor as *const u64 as u64,
                    flags: 0,
                };
                bpf_update_raw(&attr, nombre_mapa)
            }
            TipoMapaBpf::Hash => {
                let attr = BpfMapElemAttr {
                    map_fd: mapa.fd as u32,
                    _pad: 0,
                    key: &clave as *const u64 as u64,
                    value_or_next: &valor as *const u64 as u64,
                    flags: 0,
                };
                bpf_update_raw(&attr, nombre_mapa)
            }
            TipoMapaBpf::RingBuf => Err(format!(
                "'{}' es un ringbuf; no admite escritura desde espacio de usuario",
                nombre_mapa
            )),
        }
    }

    /// Elimina una clave en un mapa `Hash`.
    pub fn borrar_clave(&self, nombre_mapa: &str, clave: u64) -> Result<bool, String> {
        let mapa = self
            .mapas
            .get(nombre_mapa)
            .ok_or_else(|| format!("Mapa '{}' no existe en la sesión eBPF", nombre_mapa))?;
        if mapa.descriptor.tipo != TipoMapaBpf::Hash {
            return Err(format!(
                "Solo los mapas 'mapa_hash' permiten borrar claves ('{}')",
                nombre_mapa
            ));
        }
        let attr = BpfMapElemAttr {
            map_fd: mapa.fd as u32,
            _pad: 0,
            key: &clave as *const u64 as u64,
            value_or_next: 0,
            flags: 0,
        };
        // SAFETY: attr y el puntero de clave permanecen válidos durante la syscall SYS_BPF.
        let ret = unsafe {
            syscall(
                sys::SYS_BPF,
                BPF_MAP_DELETE_ELEM,
                &attr as *const _ as c_long,
                size_of::<BpfMapElemAttr>() as c_long,
            )
        };
        if ret < 0 {
            let err = Error::last_os_error();
            if err.raw_os_error() == Some(ENOENT) {
                return Ok(false);
            }
            return Err(format!(
                "BPF_MAP_DELETE_ELEM falló en '{}': {}",
                nombre_mapa, err
            ));
        }
        Ok(true)
    }

    /// Devuelve los pares `(clave, valor)` ordenados por clave:
    /// - En `Hash`: todas las entradas presentes mediante `BPF_MAP_GET_NEXT_KEY`.
    /// - En `Array`: todas las entradas con valor distinto de cero.
    pub fn volcar_mapa(&self, nombre_mapa: &str) -> Result<Vec<(u64, u64)>, String> {
        let mapa = self
            .mapas
            .get(nombre_mapa)
            .ok_or_else(|| format!("Mapa '{}' no existe en la sesión eBPF", nombre_mapa))?;

        match mapa.descriptor.tipo {
            TipoMapaBpf::Array => {
                let mut out = Vec::new();
                for k in 0..mapa.descriptor.max_entries {
                    if let Some(v) = self.leer_valor(nombre_mapa, u64::from(k))? {
                        if v != 0 {
                            out.push((u64::from(k), v));
                        }
                    }
                }
                Ok(out)
            }
            TipoMapaBpf::Hash => {
                let mut out = Vec::new();
                let mut clave_actual: Option<u64> = None;
                let limite_iter = mapa.descriptor.max_entries.saturating_mul(2).max(16);

                for _ in 0..limite_iter {
                    let mut siguiente: u64 = 0;
                    let key_ptr = match &clave_actual {
                        Some(k) => k as *const u64 as u64,
                        None => 0,
                    };
                    let attr = BpfMapElemAttr {
                        map_fd: mapa.fd as u32,
                        _pad: 0,
                        key: key_ptr,
                        value_or_next: &mut siguiente as *mut u64 as u64,
                        flags: 0,
                    };
                    // SAFETY: attr y los punteros de clave actual/siguiente son válidos durante SYS_BPF.
                    let ret = unsafe {
                        syscall(
                            sys::SYS_BPF,
                            BPF_MAP_GET_NEXT_KEY,
                            &attr as *const _ as c_long,
                            size_of::<BpfMapElemAttr>() as c_long,
                        )
                    };
                    if ret < 0 {
                        let err = Error::last_os_error();
                        if err.raw_os_error() == Some(ENOENT) {
                            break;
                        }
                        return Err(format!(
                            "BPF_MAP_GET_NEXT_KEY falló en '{}': {}",
                            nombre_mapa, err
                        ));
                    }
                    if let Some(val) = self.leer_valor(nombre_mapa, siguiente)? {
                        out.push((siguiente, val));
                    }
                    clave_actual = Some(siguiente);
                }

                out.sort_by_key(|(k, _)| *k);
                Ok(out)
            }
            TipoMapaBpf::RingBuf => Err(format!(
                "'{}' es un ringbuf; no se puede volcar como tabla clave-valor",
                nombre_mapa
            )),
        }
    }

    /// Mapea (`mmap`) y registra en `epoll` todos los mapas `ringbuf` declarados en la sesión.
    pub fn abrir_ringbufs(&self) -> Result<ConsumidorRingBuf<'_>, String> {
        let page_size = tamano_pagina_so()?;
        let mut anillos = Vec::new();

        for desc in &self.contrato.mapas {
            if desc.tipo != TipoMapaBpf::RingBuf {
                continue;
            }
            let mapa = self
                .mapas
                .get(&desc.nombre)
                .ok_or_else(|| format!("RingBuf '{}' no está cargado en la sesión", desc.nombre))?;
            anillos.push(AnilloMmap::abrir(
                desc.nombre.clone(),
                mapa.fd,
                desc.max_entries as usize,
                page_size,
            )?);
        }

        if anillos.is_empty() {
            return Err("La sesión eBPF no declara ningún mapa de tipo 'ringbuf'".to_string());
        }

        // SAFETY: epoll_create1(EPOLL_CLOEXEC) no dereferencia punteros ni rompe invariantes.
        let epoll_fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epoll_fd < 0 {
            return Err(format!("epoll_create1 falló: {}", Error::last_os_error()));
        }

        for (idx, anillo) in anillos.iter().enumerate() {
            let mut ev = libc::epoll_event {
                events: libc::EPOLLIN as u32,
                u64: idx as u64,
            };
            // SAFETY: epoll_fd y anillo.map_fd son descriptores válidos y ev apunta a memoria en pila.
            let ret =
                unsafe { libc::epoll_ctl(epoll_fd, libc::EPOLL_CTL_ADD, anillo.map_fd, &mut ev) };
            if ret < 0 {
                let err = Error::last_os_error();
                cerrar_fd(epoll_fd);
                return Err(format!(
                    "epoll_ctl(ADD) falló para ringbuf '{}': {}",
                    anillo.nombre, err
                ));
            }
        }

        Ok(ConsumidorRingBuf {
            epoll_fd,
            anillos,
            _sesion: PhantomData,
        })
    }
}

fn cerrar_fd(fd: i32) {
    if fd >= 0 {
        // SAFETY: fd >= 0 es un descriptor abierto gestionado por este módulo.
        unsafe {
            syscall(sys::SYS_CLOSE, fd as c_long);
        }
    }
}

fn formatear_nombre_bpf(nombre: &str) -> [u8; 16] {
    let mut buf = [0u8; 16];
    let bytes = nombre.as_bytes();
    let n = bytes.len().min(MAX_NOMBRE_BPF);
    buf[..n].copy_from_slice(&bytes[..n]);
    buf
}

fn crear_mapa_bpf(desc: &DescriptorMapa) -> Result<i32, String> {
    let attr = BpfMapCreateAttr {
        map_type: desc.tipo as u32,
        key_size: desc.key_size,
        value_size: desc.value_size,
        max_entries: desc.max_entries,
        map_flags: 0,
        inner_map_fd: 0,
        numa_node: 0,
        map_name: formatear_nombre_bpf(&desc.nombre),
    };
    // SAFETY: attr referencia un BpfMapCreateAttr válido durante la syscall SYS_BPF.
    let fd = unsafe {
        syscall(
            sys::SYS_BPF,
            BPF_MAP_CREATE,
            &attr as *const _ as c_long,
            size_of::<BpfMapCreateAttr>() as c_long,
        )
    } as i32;
    if fd < 0 {
        return Err(format!(
            "BPF_MAP_CREATE falló para '{}' ({:?}): {}",
            desc.nombre,
            desc.tipo,
            Error::last_os_error()
        ));
    }
    Ok(fd)
}

fn aplicar_parches_fds(
    asm: &mut crate::ebpf::isa::EnsambladorBpf,
    mapas: &HashMap<String, MapaCargado>,
) -> Result<(), String> {
    let pendientes: Vec<String> = asm
        .parches_mapa()
        .iter()
        .map(|(_, nombre)| nombre.clone())
        .collect();
    for nombre in pendientes {
        let mapa = mapas.get(&nombre).ok_or_else(|| {
            format!(
                "Falta el descriptor del mapa '{}' al parchear el bytecode eBPF",
                nombre
            )
        })?;
        asm.parchear_mapa_fd(&nombre, mapa.fd);
    }
    Ok(())
}

fn cargar_programa_bpf(
    prog_type: u32,
    insns: &[crate::ebpf::isa::BpfInsn],
    nombre_prog: &str,
) -> Result<i32, String> {
    if insns.is_empty() {
        return Err("No se puede cargar un programa eBPF vacío".to_string());
    }
    let license = b"GPL\0";
    let mut log_buf = vec![0u8; TAMANO_LOG_VERIFICADOR];
    let attr = BpfProgLoadAttr {
        prog_type,
        insn_cnt: insns.len() as u32,
        insns: insns.as_ptr() as u64,
        license: license.as_ptr() as u64,
        log_level: 1,
        log_size: log_buf.len() as u32,
        log_buf: log_buf.as_mut_ptr() as u64,
        kern_version: 0,
        prog_flags: 0,
        prog_name: formatear_nombre_bpf(nombre_prog),
    };
    // SAFETY: attr y los búferes de instrucciones, licencia y log viven durante SYS_BPF.
    let prog_fd = unsafe {
        syscall(
            sys::SYS_BPF,
            BPF_PROG_LOAD,
            &attr as *const _ as c_long,
            size_of::<BpfProgLoadAttr>() as c_long,
        )
    } as i32;
    if prog_fd < 0 {
        let err = Error::last_os_error();
        let fin = log_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(log_buf.len());
        let log = String::from_utf8_lossy(&log_buf[..fin]).trim().to_string();
        return Err(if log.is_empty() {
            format!("BPF_PROG_LOAD falló ({}) sin registro del verificador", err)
        } else {
            format!("Verificador eBPF rechazó el programa ({}):\n{}", err, log)
        });
    }
    Ok(prog_fd)
}

fn bpf_lookup_raw(attr: &BpfMapElemAttr, nombre: &str) -> Result<(), String> {
    // SAFETY: attr y los búferes de clave/valor permanecen válidos durante la syscall SYS_BPF.
    let ret = unsafe {
        syscall(
            sys::SYS_BPF,
            BPF_MAP_LOOKUP_ELEM,
            attr as *const _ as c_long,
            size_of::<BpfMapElemAttr>() as c_long,
        )
    };
    if ret < 0 {
        return Err(format!(
            "BPF_MAP_LOOKUP_ELEM falló en '{}': {}",
            nombre,
            Error::last_os_error()
        ));
    }
    Ok(())
}

fn bpf_update_raw(attr: &BpfMapElemAttr, nombre: &str) -> Result<(), String> {
    // SAFETY: attr referencia un BpfMapElemAttr válido durante la syscall SYS_BPF.
    let ret = unsafe {
        syscall(
            sys::SYS_BPF,
            BPF_MAP_UPDATE_ELEM,
            attr as *const _ as c_long,
            size_of::<BpfMapElemAttr>() as c_long,
        )
    };
    if ret < 0 {
        return Err(format!(
            "BPF_MAP_UPDATE_ELEM falló en '{}': {}",
            nombre,
            Error::last_os_error()
        ));
    }
    Ok(())
}

fn abrir_y_adjuntar_perf(attr: &PerfEventAttr, cpu: i32, prog_fd: i32) -> Result<i32, String> {
    // SAFETY: attr referencia un PerfEventAttr inicializado durante SYS_PERF_EVENT_OPEN.
    let pfd = unsafe {
        syscall(
            sys::SYS_PERF_EVENT_OPEN,
            attr as *const _ as c_long,
            -1 as c_long,
            cpu as c_long,
            -1 as c_long,
            PERF_FLAG_FD_CLOEXEC,
        )
    } as i32;
    if pfd < 0 {
        return Err(format!("perf_event_open: {}", Error::last_os_error()));
    }
    // SAFETY: pfd es un descriptor perf_event abierto y el argumento de ioctl es válido.
    if unsafe {
        syscall(
            sys::SYS_IOCTL,
            pfd as c_long,
            PERF_EVENT_IOC_SET_BPF,
            prog_fd as c_long,
        )
    } < 0
    {
        let err = Error::last_os_error();
        cerrar_fd(pfd);
        return Err(format!("PERF_EVENT_IOC_SET_BPF: {}", err));
    }
    // SAFETY: pfd es un descriptor perf_event abierto y el argumento de ioctl es válido.
    if unsafe {
        syscall(
            sys::SYS_IOCTL,
            pfd as c_long,
            PERF_EVENT_IOC_ENABLE,
            0 as c_long,
        )
    } < 0
    {
        let err = Error::last_os_error();
        cerrar_fd(pfd);
        return Err(format!("PERF_EVENT_IOC_ENABLE: {}", err));
    }
    Ok(pfd)
}

fn leer_tracepoint_id(categoria: &str, evento: &str) -> Result<u64, String> {
    let candidatos = [
        format!("/sys/kernel/tracing/events/{}/{}/id", categoria, evento),
        format!(
            "/sys/kernel/debug/tracing/events/{}/{}/id",
            categoria, evento
        ),
    ];
    for ruta in &candidatos {
        if Path::new(ruta).exists() {
            let contenido = fs::read_to_string(ruta)
                .map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
            return contenido.trim().parse::<u64>().map_err(|_| {
                format!(
                    "ID de tracepoint inválido en '{}': '{}'",
                    ruta,
                    contenido.trim()
                )
            });
        }
    }
    Err(format!(
        "No se encontró el tracepoint '{}/{}' en tracefs (¿ejecutas con permisos root/CAP_BPF?)",
        categoria, evento
    ))
}

fn leer_pmu_kprobe_type() -> Result<u32, String> {
    let ruta = "/sys/bus/event_source/devices/kprobe/type";
    let contenido =
        fs::read_to_string(ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
    contenido
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("Tipo PMU kprobe inválido: '{}'", contenido.trim()))
}

fn cpus_online() -> Vec<i32> {
    if let Ok(texto) = fs::read_to_string("/sys/devices/system/cpu/online") {
        let lista = parsear_lista_cpus(&texto);
        if !lista.is_empty() {
            return lista;
        }
    }
    let n = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1) as i32;
    (0..n).collect()
}

/// Parsea el formato de `/sys/devices/system/cpu/online` (ej. `"0-7"` o `"0-3,6-7"`).
pub fn parsear_lista_cpus(texto: &str) -> Vec<i32> {
    let mut cpus = Vec::new();
    for parte in texto.trim().split(',') {
        let p = parte.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((ini_s, fin_s)) = p.split_once('-') {
            if let (Ok(ini), Ok(fin)) = (ini_s.trim().parse::<i32>(), fin_s.trim().parse::<i32>()) {
                if ini >= 0 && fin >= ini {
                    cpus.extend(ini..=fin);
                }
            }
        } else if let Ok(cpu) = p.parse::<i32>() {
            if cpu >= 0 {
                cpus.push(cpu);
            }
        }
    }
    cpus
}

/// Evento binario recibido desde Ring 0 a través de un mapa `BPF_MAP_TYPE_RINGBUF`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventoRingBuf {
    pub mapa: String,
    pub datos: Vec<u8>,
}

impl EventoRingBuf {
    /// Decodifica el payload como palabras `u64` little-endian (formato de `k_ringbuf_enviar`).
    pub fn campos_u64(&self) -> Vec<u64> {
        self.datos
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_le_bytes)
            .collect()
    }
}

struct AnilloMmap {
    nombre: String,
    map_fd: i32,
    ring_size: usize,
    page_size: usize,
    cons_ptr: *mut libc::c_void,
    prod_ptr: *mut libc::c_void,
    prod_mmap_len: usize,
    data_ptr: *const u8,
}

impl AnilloMmap {
    fn abrir(
        nombre: String,
        map_fd: i32,
        ring_size: usize,
        page_size: usize,
    ) -> Result<Self, String> {
        if ring_size < page_size || !ring_size.is_power_of_two() {
            return Err(format!(
                "Tamaño inválido ({}B) para ringbuf '{}' con páginas de {}B",
                ring_size, nombre, page_size
            ));
        }

        // SAFETY: map_fd es un mapa ringbuf BPF válido y la longitud está alineada al tamaño de página.
        let cons_ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                page_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                map_fd,
                0,
            )
        };
        if cons_ptr == libc::MAP_FAILED {
            return Err(format!(
                "mmap(consumer_page) falló para ringbuf '{}': {}",
                nombre,
                Error::last_os_error()
            ));
        }

        let doble = ring_size
            .checked_mul(2)
            .ok_or_else(|| format!("Desbordamiento de tamaño en ringbuf '{}'", nombre))?;
        let prod_mmap_len = page_size
            .checked_add(doble)
            .ok_or_else(|| format!("Desbordamiento de mmap en ringbuf '{}'", nombre))?;

        // SAFETY: map_fd es un mapa ringbuf BPF válido y la longitud está alineada al tamaño de página.
        let prod_ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                prod_mmap_len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                map_fd,
                page_size as libc::off_t,
            )
        };
        if prod_ptr == libc::MAP_FAILED {
            let err = Error::last_os_error();
            // SAFETY: los punteros provienen de un mmap previo exitoso y se liberan con su longitud exacta.
            unsafe {
                libc::munmap(cons_ptr, page_size);
            }
            return Err(format!(
                "mmap(producer+data) falló para ringbuf '{}': {}",
                nombre, err
            ));
        }

        // SAFETY: prod_ptr cubre al menos page_size + ring_size bytes mapeados contiguamente.
        let data_ptr = unsafe { (prod_ptr as *const u8).add(page_size) };
        Ok(Self {
            nombre,
            map_fd,
            ring_size,
            page_size,
            cons_ptr,
            prod_ptr,
            prod_mmap_len,
            data_ptr,
        })
    }

    fn drenar(&self, salida: &mut Vec<EventoRingBuf>) -> usize {
        // SAFETY: los punteros al anillo y contadores atómicos apuntan a memoria válida de tamaño ring_size.
        unsafe {
            let cons_atomic = &*(self.cons_ptr as *const AtomicUsize);
            let prod_atomic = &*(self.prod_ptr as *const AtomicUsize);
            drenar_anillo_raw(
                &self.nombre,
                cons_atomic,
                prod_atomic,
                self.data_ptr,
                self.ring_size,
                salida,
            )
        }
    }
}

impl Drop for AnilloMmap {
    fn drop(&mut self) {
        // SAFETY: los punteros provienen de un mmap previo exitoso y se liberan con su longitud exacta.
        unsafe {
            libc::munmap(self.prod_ptr, self.prod_mmap_len);
            libc::munmap(self.cons_ptr, self.page_size);
        }
    }
}

/// Consumidor `epoll` + `mmap` para recibir eventos de uno o más mapas `ringbuf` en tiempo real.
pub struct ConsumidorRingBuf<'a> {
    epoll_fd: i32,
    anillos: Vec<AnilloMmap>,
    _sesion: PhantomData<&'a SesionEbpf>,
}

impl Drop for ConsumidorRingBuf<'_> {
    fn drop(&mut self) {
        cerrar_fd(self.epoll_fd);
        self.epoll_fd = -1;
    }
}

impl ConsumidorRingBuf<'_> {
    pub fn cantidad_anillos(&self) -> usize {
        self.anillos.len()
    }

    /// Extrae sin bloquear todos los registros confirmados pendientes en todos los anillos.
    pub fn drenar_disponibles(&mut self) -> Vec<EventoRingBuf> {
        let mut eventos = Vec::new();
        for anillo in &self.anillos {
            anillo.drenar(&mut eventos);
        }
        eventos
    }

    /// Drena eventos pendientes o bloquea con `epoll_wait` hasta `timeout_ms` milisegundos.
    pub fn esperar_eventos(&mut self, timeout_ms: i32) -> Result<Vec<EventoRingBuf>, String> {
        let mut eventos = self.drenar_disponibles();
        if !eventos.is_empty() || timeout_ms == 0 {
            return Ok(eventos);
        }

        let mut listos = vec![libc::epoll_event { events: 0, u64: 0 }; self.anillos.len().max(1)];
        // SAFETY: epoll_fd es válido y listos tiene capacidad suficiente para el máximo indicado.
        let n = unsafe {
            libc::epoll_wait(
                self.epoll_fd,
                listos.as_mut_ptr(),
                listos.len() as i32,
                timeout_ms,
            )
        };
        if n < 0 {
            let err = Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                return Ok(Vec::new());
            }
            return Err(format!("epoll_wait falló en ringbuf: {}", err));
        }

        for ev in &listos[..n as usize] {
            let idx = ev.u64 as usize;
            if let Some(anillo) = self.anillos.get(idx) {
                anillo.drenar(&mut eventos);
            }
        }
        Ok(eventos)
    }
}

fn tamano_pagina_so() -> Result<usize, String> {
    // SAFETY: sysconf(_SC_PAGESIZE) es una consulta POSIX sin punteros.
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if ps <= 0 {
        return Err(format!(
            "sysconf(_SC_PAGESIZE) falló: {}",
            Error::last_os_error()
        ));
    }
    Ok(ps as usize)
}

/// Calcula el avance total en bytes de un registro RingBuf (8B cabecera + payload alineado a 8B).
#[inline]
pub fn redondear_tamano_registro(len_word: u32) -> usize {
    let payload = (len_word & !(BPF_RINGBUF_BUSY_BIT | BPF_RINGBUF_DISCARD_BIT)) as usize;
    (payload + BPF_RINGBUF_HDR_SZ + 7) & !7
}

/// Drena en orden los registros confirmados de un búfer circular doblemente mapeado (`2 * ring_size`).
unsafe fn drenar_anillo_raw(
    nombre: &str,
    cons_pos_atomic: &AtomicUsize,
    prod_pos_atomic: &AtomicUsize,
    data_ptr: *const u8,
    ring_size: usize,
    salida: &mut Vec<EventoRingBuf>,
) -> usize {
    let mask = ring_size - 1;
    let mut leidos = 0usize;
    let mut cons_pos = cons_pos_atomic.load(Ordering::Relaxed);
    let mut hubo_datos = true;

    while hubo_datos {
        hubo_datos = false;
        let prod_pos = prod_pos_atomic.load(Ordering::Acquire);

        while (prod_pos.wrapping_sub(cons_pos) as isize) > 0 {
            let offset = cons_pos & mask;
            let hdr_ptr = data_ptr.add(offset) as *const AtomicU32;
            let len_word = (*hdr_ptr).load(Ordering::Acquire);

            if (len_word & BPF_RINGBUF_BUSY_BIT) != 0 {
                return leidos;
            }

            hubo_datos = true;
            let payload_len =
                (len_word & !(BPF_RINGBUF_BUSY_BIT | BPF_RINGBUF_DISCARD_BIT)) as usize;
            if payload_len > ring_size {
                return leidos;
            }

            cons_pos = cons_pos.wrapping_add(redondear_tamano_registro(len_word));

            if (len_word & BPF_RINGBUF_DISCARD_BIT) == 0 {
                let sample_ptr = data_ptr.add(offset + BPF_RINGBUF_HDR_SZ);
                let datos = std::slice::from_raw_parts(sample_ptr, payload_len).to_vec();
                salida.push(EventoRingBuf {
                    mapa: nombre.to_string(),
                    datos,
                });
                leidos += 1;
            }

            cons_pos_atomic.store(cons_pos, Ordering::Release);
        }
    }
    leidos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ebpf::codegen::compilar_ebpf;
    use crate::parser;

    #[test]
    fn tamanos_abi_linux_son_exactos() {
        assert_eq!(size_of::<BpfMapCreateAttr>(), 44);
        assert_eq!(size_of::<BpfMapElemAttr>(), 32);
        assert_eq!(size_of::<BpfProgLoadAttr>(), 64);
        assert_eq!(size_of::<PerfEventAttr>(), 128);
    }

    #[test]
    fn formatea_nombre_bpf_truncando_a_15_bytes_con_nul() {
        let nombre = formatear_nombre_bpf("nombre_demasiado_largo_para_bpf");
        assert_eq!(&nombre[..15], b"nombre_demasiad");
        assert_eq!(nombre[15], 0);
    }

    #[test]
    fn parsea_rangos_cpus_online_correctamente() {
        assert_eq!(parsear_lista_cpus("0-7\n"), vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(parsear_lista_cpus("0"), vec![0]);
        assert_eq!(parsear_lista_cpus("0-2,5,7-8"), vec![0, 1, 2, 5, 7, 8]);
    }

    #[test]
    fn parchea_fds_desde_programa_compilado_y_detecta_faltantes() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "mapa:execs:1"
k_mapa_inc("execs", 0)
"#;
        let prog = parser::parsear(codigo).expect("parseo válido");
        let ebpf = compilar_ebpf(&prog).expect("compilación válida");

        let mut asm = ebpf.ensamblador.clone();
        let mut mapas = HashMap::new();
        mapas.insert(
            "execs".to_string(),
            MapaCargado {
                fd: 42,
                descriptor: ebpf.contrato.mapas[0].clone(),
            },
        );
        aplicar_parches_fds(&mut asm, &mapas).expect("debe parchear fd");
        let (idx, _) = &ebpf.parches_mapa()[0];
        assert_eq!(asm.instrucciones()[*idx].imm, 42);

        let mut asm_vacio = ebpf.ensamblador.clone();
        let err = aplicar_parches_fds(&mut asm_vacio, &HashMap::new()).unwrap_err();
        assert!(err.contains("Falta el descriptor"));
    }

    /// Prueba E2E real en Ring 0 (ejecutar como root con `--ignored --nocapture`):
    /// compila código Lux real con `mapa` (Array) y `mapa_hash` (Hash por UID),
    /// lo carga en el kernel 6.6.118 en todos los CPUs y cuenta 5 ejecuciones reales.
    #[test]
    #[ignore]
    fn e2e_kernel_66118_compila_y_ejecuta_lux_en_ring0() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "mapa:execs:1"
pide ebpf "mapa_hash:por_uid:128"
sea uid = k_uid()
k_mapa_inc("execs", 0)
k_mapa_inc("por_uid", uid)
"#;
        let prog = parser::parsear(codigo).expect("parseo de Lux");
        let ebpf = compilar_ebpf(&prog).expect("compilación a eBPF");
        let sesion = SesionEbpf::cargar_y_adjuntar(&ebpf, "lux_e2e_exec")
            .expect("carga y adjunte en kernel 6.6.118");

        let antes = sesion.leer_valor("execs", 0).unwrap().unwrap_or(0);
        let bin_true = if Path::new("/system/bin/true").exists() {
            "/system/bin/true"
        } else {
            "true"
        };
        for _ in 0..5 {
            let _ = std::process::Command::new(bin_true).status();
        }
        let despues = sesion.leer_valor("execs", 0).unwrap().unwrap_or(0);
        let por_uid = sesion.volcar_mapa("por_uid").unwrap();
        let delta = despues.saturating_sub(antes);

        println!(
            "[+] Lux en Ring 0 (ancla CPU {:?} global, {} insns) -> execs antes={}, despues={} (delta=+{}) | mapa_hash por_uid={:?}",
            sesion.cpus_adjuntas,
            ebpf.instrucciones().len(),
            antes,
            despues,
            delta,
            por_uid
        );
        assert!(delta >= 5, "esperado delta >= 5, obtenido {}", delta);
        assert!(!por_uid.is_empty(), "mapa_hash por_uid no debe estar vacío");
    }

    #[test]
    fn redondeo_tamano_registro_ringbuf_respeta_alineacion_y_flags() {
        assert_eq!(redondear_tamano_registro(8), 16);
        assert_eq!(redondear_tamano_registro(24), 32);
        assert_eq!(redondear_tamano_registro(1), 16);
        assert_eq!(redondear_tamano_registro(24 | BPF_RINGBUF_DISCARD_BIT), 32);
        assert_eq!(redondear_tamano_registro(16 | BPF_RINGBUF_BUSY_BIT), 24);
    }

    #[test]
    fn drena_anillo_con_eventos_descartados_ocupados_y_wraparound() {
        // Anillo simulado de 64B doblemente mapeado en 128B (16 x u64, alineado a 8B).
        let ring_size = 64usize;
        let mut doble = vec![0u64; 16];
        let base = doble.as_mut_ptr() as *mut u8;
        let cons = AtomicUsize::new(0);
        let prod = AtomicUsize::new(0);

        let escribir = |off: usize, hdr: u32, campos: &[u64]|
            // SAFETY: el búfer de prueba tiene espacio suficiente en off para cabecera y campos u64.
            unsafe {
            let p = base.add(off);
            (p as *mut u32).write(hdr);
            (p.add(4) as *mut u32).write(0);
            for (i, &v) in campos.iter().enumerate() {
                (p.add(8 + i * 8) as *mut u64).write(v);
            }
        };

        // 1) Registro válido en offset 0 (24B -> avance 32B)
        escribir(0, 24, &[101, 1000, 999_999]);
        // 2) Registro descartado en offset 32 (8B -> avance 16B)
        escribir(32, 8 | BPF_RINGBUF_DISCARD_BIT, &[777]);
        // 3) Registro aún ocupado (BUSY) en offset 48 que cruza el borde 64->72 (16B -> avance 24B)
        escribir(48, 16 | BPF_RINGBUF_BUSY_BIT, &[202, 2000]);
        prod.store(72, Ordering::Release);

        let mut eventos = Vec::new();
        // SAFETY: los punteros al anillo y contadores atómicos apuntan a memoria válida de tamaño ring_size.
        let n1 =
            unsafe { drenar_anillo_raw("eventos", &cons, &prod, base, ring_size, &mut eventos) };
        assert_eq!(n1, 1);
        assert_eq!(eventos.len(), 1);
        assert_eq!(eventos[0].campos_u64(), vec![101, 1000, 999_999]);
        // Debe haberse detenido justo en el registro BUSY (offset 48)
        assert_eq!(cons.load(Ordering::Acquire), 48);

        // El productor confirma el registro en offset 48 (limpia BUSY_BIT)
        // SAFETY: los punteros al anillo y contadores atómicos apuntan a memoria válida de tamaño ring_size.
        unsafe {
            (*(base.add(48) as *const AtomicU32)).store(16, Ordering::Release);
        }
        // SAFETY: los punteros al anillo y contadores atómicos apuntan a memoria válida de tamaño ring_size.
        let n2 =
            unsafe { drenar_anillo_raw("eventos", &cons, &prod, base, ring_size, &mut eventos) };
        assert_eq!(n2, 1);
        assert_eq!(eventos.len(), 2);
        assert_eq!(eventos[1].campos_u64(), vec![202, 2000]);
        assert_eq!(cons.load(Ordering::Acquire), 72);
    }

    /// Prueba E2E real de RingBuf en kernel 6.6.118 (ejecutar como root con `--ignored --nocapture`).
    #[test]
    #[ignore]
    fn e2e_kernel_66118_ringbuf_eventos_en_tiempo_real() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "ringbuf:eventos:64"

sea pid = k_pid()
sea uid = k_uid()
sea ts = k_tiempo_ns()
k_ringbuf_enviar("eventos", pid, uid, ts)
"#;
        let prog = parser::parsear(codigo).expect("parseo Lux ringbuf");
        let ebpf = compilar_ebpf(&prog).expect("compilación eBPF ringbuf");
        let sesion = SesionEbpf::cargar_y_adjuntar(&ebpf, "lux_e2e_rb")
            .expect("carga y adjunte ringbuf en 6.6.118");
        let mut consumidor = sesion.abrir_ringbufs().expect("abrir mmap/epoll ringbuf");
        assert_eq!(consumidor.cantidad_anillos(), 1);

        let bin_true = if Path::new("/system/bin/true").exists() {
            "/system/bin/true"
        } else {
            "true"
        };
        for _ in 0..5 {
            let _ = std::process::Command::new(bin_true).status();
        }

        let mut recibidos = Vec::new();
        let limite = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while recibidos.len() < 5 && std::time::Instant::now() < limite {
            recibidos.extend(consumidor.esperar_eventos(250).expect("epoll_wait ringbuf"));
        }

        println!(
            "[+] RingBuf en vivo ({} insns) -> {} eventos recibidos. Muestra: {:?}",
            ebpf.instrucciones().len(),
            recibidos.len(),
            recibidos
                .iter()
                .take(5)
                .map(|e| e.campos_u64())
                .collect::<Vec<_>>()
        );
        assert!(
            recibidos.len() >= 5,
            "esperados >= 5 eventos ringbuf, recibidos {}",
            recibidos.len()
        );
        for ev in &recibidos {
            let campos = ev.campos_u64();
            assert_eq!(campos.len(), 3);
            assert!(campos[0] > 0, "pid debe ser > 0");
            assert!(campos[2] > 0, "timestamp ktime_get_ns debe ser > 0");
        }
    }
}
