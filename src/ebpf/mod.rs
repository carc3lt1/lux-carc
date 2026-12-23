//! Backend experimental de Lux a bytecode eBPF (Linux 6.6+ ARM64/x86_64).
//!
//! Módulos aislados:
//! - `isa`: codificación de instrucciones de 8 bytes y ensamblador con backpatching.
//! - `capacidades`: validación de declaraciones `pide ebpf "..."` y contrato de mapas/helpers.
//! - `codegen`: compilador del subconjunto determinista del AST de Lux a `Vec<BpfInsn>`.
//! - `cargador`: cargador nativo Linux/Android vía `SYS_bpf`, `perf_event_open` y `RingBuf`.
//! - `puente_ipc`: puente de eventos `RingBuf` (Ring 0) hacia `NucleoLux` local o remoto (`LUXKIPC01`).

#[allow(dead_code)]
pub mod capacidades;
#[cfg(all(feature = "cli", any(target_os = "linux", target_os = "android")))]
#[allow(dead_code)]
pub mod cargador;
#[allow(dead_code)]
pub mod codegen;
#[allow(dead_code)]
pub mod isa;
#[cfg(all(
    feature = "cli",
    not(feature = "playground"),
    any(target_os = "linux", target_os = "android")
))]
#[allow(dead_code)]
pub mod puente_ipc;
