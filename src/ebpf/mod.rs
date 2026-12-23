//! Backend experimental de Lux a bytecode eBPF (Linux 6.6+ ARM64/x86_64).
//!
//! Módulos aislados:
//! - `isa`: codificación de instrucciones de 8 bytes y ensamblador con backpatching.
//! - `capacidades`: validación de declaraciones `pide ebpf "..."` y contrato de mapas/helpers.
//! - `codegen`: compilador del subconjunto determinista del AST de Lux a `Vec<BpfInsn>`.

#[allow(dead_code)]
pub mod capacidades;
#[allow(dead_code)]
pub mod codegen;
#[allow(dead_code)]
pub mod isa;
