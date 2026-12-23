//! Cargador nativo de bytecode eBPF para Linux y Android (ARM64 / x86_64).
//!
//! Invoca directamente `SYS_bpf` y `SYS_perf_event_open` sin dependencias de `libbpf` ni LLVM.

use std::collections::HashMap;
use std::ffi::{c_long, CString};
use std::fs;
use std::io::Error;
use std::mem::{size_of, zeroed};
use std::path::Path;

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
    pub fn cargar_sin_adjuntar(
        programa: &ProgramaEbpf,
        nombre_prog: &str,
    ) -> Result<Self, String> {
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
        let prog_fd = match cargar_programa_bpf(programa.contrato.tipo_programa() as u32, insns, nombre_prog) {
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
    pub fn cargar_y_adjuntar(
        programa: &ProgramaEbpf,
        nombre_prog: &str,
    ) -> Result<Self, String> {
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
                    format!("Clave {} fuera de rango u32 para mapa Array '{}'", clave, nombre_mapa)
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
                    return Err(format!("BPF_MAP_LOOKUP_ELEM falló en '{}': {}", nombre_mapa, err));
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
                    format!("Clave {} fuera de rango u32 para mapa Array '{}'", clave, nombre_mapa)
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
            return Err(format!("Solo los mapas 'mapa_hash' permiten borrar claves ('{}')", nombre_mapa));
        }
        let attr = BpfMapElemAttr {
            map_fd: mapa.fd as u32,
            _pad: 0,
            key: &clave as *const u64 as u64,
            value_or_next: 0,
            flags: 0,
        };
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
            return Err(format!("BPF_MAP_DELETE_ELEM falló en '{}': {}", nombre_mapa, err));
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
}

fn cerrar_fd(fd: i32) {
    if fd >= 0 {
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
        let fin = log_buf.iter().position(|&b| b == 0).unwrap_or(log_buf.len());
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
    if unsafe { syscall(sys::SYS_IOCTL, pfd as c_long, PERF_EVENT_IOC_SET_BPF, prog_fd as c_long) } < 0 {
        let err = Error::last_os_error();
        cerrar_fd(pfd);
        return Err(format!("PERF_EVENT_IOC_SET_BPF: {}", err));
    }
    if unsafe { syscall(sys::SYS_IOCTL, pfd as c_long, PERF_EVENT_IOC_ENABLE, 0 as c_long) } < 0 {
        let err = Error::last_os_error();
        cerrar_fd(pfd);
        return Err(format!("PERF_EVENT_IOC_ENABLE: {}", err));
    }
    Ok(pfd)
}

fn leer_tracepoint_id(categoria: &str, evento: &str) -> Result<u64, String> {
    let candidatos = [
        format!("/sys/kernel/tracing/events/{}/{}/id", categoria, evento),
        format!("/sys/kernel/debug/tracing/events/{}/{}/id", categoria, evento),
    ];
    for ruta in &candidatos {
        if Path::new(ruta).exists() {
            let contenido = fs::read_to_string(ruta)
                .map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
            return contenido
                .trim()
                .parse::<u64>()
                .map_err(|_| format!("ID de tracepoint inválido en '{}': '{}'", ruta, contenido.trim()));
        }
    }
    Err(format!(
        "No se encontró el tracepoint '{}/{}' en tracefs (¿ejecutas con permisos root/CAP_BPF?)",
        categoria, evento
    ))
}

fn leer_pmu_kprobe_type() -> Result<u32, String> {
    let ruta = "/sys/bus/event_source/devices/kprobe/type";
    let contenido = fs::read_to_string(ruta)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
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
}
