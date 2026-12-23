//! Backend experimental de Lux a bytecode eBPF (Linux 6.6+ ARM64/x86_64).
//!
//! Diseñado en módulos aislados:
//! - `isa`: codificación de instrucciones de 8 bytes y ensamblador con backpatching.

pub mod isa;
