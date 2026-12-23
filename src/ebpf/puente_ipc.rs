//! Puente de eventos `BPF_MAP_TYPE_RINGBUF` (Ring 0) hacia el microkernel `NucleoLux`.
//!
//! Soporta entrega directa en memoria (`NucleoLux::enviar`) y envío cifrado por red
//! (`LUXKIPC01` / ChaCha20-Poly1305) para separar privilegios entre la sonda eBPF y WASM.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crate::ebpf::capacidades::EngancheBpf;
use crate::ebpf::cargador::{EventoRingBuf, SesionEbpf};
use crate::ebpf::codegen::ProgramaEbpf;
use crate::enjambre::enviar_ipc_remoto;
use crate::kernel::NucleoLux;

/// Destino IPC donde se inyectarán los eventos provenientes de Ring 0.
#[derive(Clone)]
pub enum DestinoIpc {
    /// Entrega directa al buzón de un proceso en el mismo `NucleoLux` (`origen_pid = 0`).
    Local {
        nucleo: Arc<NucleoLux>,
        destino: String,
        asunto: String,
    },
    /// Envío cifrado (`LUXKIPC01`) hacia un `NucleoLux` remoto o sin privilegios.
    Remoto {
        nodo: String,
        clave: String,
        origen_uri: String,
        destino: String,
        asunto: String,
        timeout_ms: u64,
    },
}

/// Métricas acumuladas del puente Ring 0 -> IPC.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EstadisticasPuente {
    pub enviados: u64,
    pub rechazados_backpressure: u64,
    pub errores: u64,
    pub ultimo_error: Option<String>,
}

/// Controlador de una sonda eBPF ejecutándose en un hilo dedicado conectado a IPC.
pub struct ManejadorSondaIpc {
    detener: Arc<AtomicBool>,
    hilo: Option<JoinHandle<EstadisticasPuente>>,
    pub prog_fd: i32,
}

impl ManejadorSondaIpc {
    /// Señaliza la detención, espera el cierre del hilo y devuelve las métricas finales.
    pub fn detener_y_esperar(mut self) -> EstadisticasPuente {
        self.detener.store(true, Ordering::Release);
        match self.hilo.take() {
            Some(handle) => handle.join().unwrap_or_default(),
            None => EstadisticasPuente::default(),
        }
    }
}

impl Drop for ManejadorSondaIpc {
    fn drop(&mut self) {
        self.detener.store(true, Ordering::Release);
        if let Some(handle) = self.hilo.take() {
            let _ = handle.join();
        }
    }
}

/// Serializa un `EventoRingBuf` en JSON compacto (RFC 8259) listo para `json_*` en módulos WASM.
pub fn serializar_evento_ipc(ev: &EventoRingBuf, enganche: &str, seq: u64) -> String {
    let campos: Vec<String> = ev.campos_u64().iter().map(|v| v.to_string()).collect();
    format!(
        "{{\"seq\":{},\"mapa\":\"{}\",\"enganche\":\"{}\",\"campos\":[{}]}}",
        seq,
        escapar_json(&ev.mapa),
        escapar_json(enganche),
        campos.join(",")
    )
}

/// Publica un único evento `RingBuf` hacia el `DestinoIpc` configurado.
///
/// Devuelve `Ok(true)` si fue encolado, `Ok(false)` si el buzón destino lo rechazó por *backpressure*.
pub fn publicar_evento_ipc(
    destino: &DestinoIpc,
    ev: &EventoRingBuf,
    enganche: &str,
    seq: u64,
) -> Result<bool, String> {
    let carga = serializar_evento_ipc(ev, enganche, seq);
    match destino {
        DestinoIpc::Local {
            nucleo,
            destino,
            asunto,
        } => nucleo.enviar(0, destino, asunto, &carga),
        DestinoIpc::Remoto {
            nodo,
            clave,
            origen_uri,
            destino,
            asunto,
            timeout_ms,
        } => {
            enviar_ipc_remoto(
                nodo,
                clave,
                origen_uri,
                destino,
                asunto,
                &carga,
                false,
                *timeout_ms,
            )?;
            Ok(true)
        }
    }
}

/// Publica un lote de eventos `RingBuf` actualizando el contador de secuencia y métricas.
pub fn bombear_lote_ipc(
    destino: &DestinoIpc,
    eventos: &[EventoRingBuf],
    enganche: &str,
    seq: &mut u64,
    stats: &mut EstadisticasPuente,
) {
    for ev in eventos {
        *seq = seq.wrapping_add(1);
        match publicar_evento_ipc(destino, ev, enganche, *seq) {
            Ok(true) => stats.enviados += 1,
            Ok(false) => stats.rechazados_backpressure += 1,
            Err(e) => {
                stats.errores += 1;
                stats.ultimo_error = Some(e);
            }
        }
    }
}

/// Carga y adjunta un programa eBPF con `ringbuf` y lanza un hilo `epoll` dedicado que
/// inyecta cada evento recibido en Ring 0 directamente en `destino`.
pub fn lanzar_sonda_hilo(
    programa: &ProgramaEbpf,
    nombre_prog: &str,
    destino: DestinoIpc,
) -> Result<ManejadorSondaIpc, String> {
    if !programa.contrato.tiene_ringbuf() {
        return Err(
            "El programa eBPF debe declarar al menos un mapa 'ringbuf' para enlazarlo al bus IPC"
                .to_string(),
        );
    }

    let sesion = SesionEbpf::cargar_y_adjuntar(programa, nombre_prog)?;
    let prog_fd = sesion.prog_fd;
    let enganche = describir_enganche_corto(&programa.contrato.enganche);
    let detener = Arc::new(AtomicBool::new(false));
    let detener_hilo = Arc::clone(&detener);

    let hilo = thread::Builder::new()
        .name(format!("lux-ebpf-ipc-{}", nombre_prog))
        .spawn(move || {
            let mut stats = EstadisticasPuente::default();
            let mut seq = 0u64;
            let mut consumidor = match sesion.abrir_ringbufs() {
                Ok(c) => c,
                Err(e) => {
                    stats.errores += 1;
                    stats.ultimo_error = Some(e);
                    return stats;
                }
            };

            while !detener_hilo.load(Ordering::Acquire) {
                match consumidor.esperar_eventos(100) {
                    Ok(lote) if !lote.is_empty() => {
                        bombear_lote_ipc(&destino, &lote, &enganche, &mut seq, &mut stats);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        stats.errores += 1;
                        stats.ultimo_error = Some(e);
                    }
                }
            }

            let finales = consumidor.drenar_disponibles();
            if !finales.is_empty() {
                bombear_lote_ipc(&destino, &finales, &enganche, &mut seq, &mut stats);
            }
            stats
        })
        .map_err(|e| format!("No se pudo iniciar el hilo puente eBPF->IPC: {}", e))?;

    Ok(ManejadorSondaIpc {
        detener,
        hilo: Some(hilo),
        prog_fd,
    })
}

fn describir_enganche_corto(enganche: &EngancheBpf) -> String {
    match enganche {
        EngancheBpf::Tracepoint { categoria, evento } => {
            format!("tracepoint:{}/{}", categoria, evento)
        }
        EngancheBpf::Kprobe { simbolo } => format!("kprobe:{}", simbolo),
        EngancheBpf::Xdp { interfaz } => {
            format!("xdp:{}", interfaz.as_deref().unwrap_or("*"))
        }
    }
}

fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Capacidades;
    use crate::ebpf::codegen::compilar_ebpf;
    use crate::enjambre::iniciar_puente_kernel_remoto;
    use crate::kernel::PoliticaReinicio;
    use crate::parser;

    fn evento_sintetico(mapa: &str, campos: &[u64]) -> EventoRingBuf {
        let mut datos = Vec::with_capacity(campos.len() * 8);
        for &c in campos {
            datos.extend_from_slice(&c.to_le_bytes());
        }
        EventoRingBuf {
            mapa: mapa.to_string(),
            datos,
        }
    }

    #[test]
    fn serializa_evento_ringbuf_en_json_valido() {
        let ev = evento_sintetico("eventos", &[1234, 0, 99_887_766]);
        let json = serializar_evento_ipc(&ev, "tracepoint:sched/sched_process_exec", 7);
        assert_eq!(
            json,
            r#"{"seq":7,"mapa":"eventos","enganche":"tracepoint:sched/sched_process_exec","campos":[1234,0,99887766]}"#
        );
    }

    #[test]
    fn puente_local_inyecta_eventos_ringbuf_en_nucleolux() {
        let nucleo = NucleoLux::por_defecto();
        let pid = nucleo
            .registrar_proceso(
                None,
                "lux://proc/guardian",
                Capacidades::default(),
                1_000_000,
                PoliticaReinicio::Nunca,
            )
            .expect("registro de proceso receptor");

        let destino = DestinoIpc::Local {
            nucleo: Arc::clone(&nucleo),
            destino: "lux://proc/guardian".to_string(),
            asunto: "ebpf.exec".to_string(),
        };

        let lote = vec![
            evento_sintetico("eventos", &[4242, 1000, 111]),
            evento_sintetico("eventos", &[4243, 0, 222]),
        ];
        let mut seq = 0u64;
        let mut stats = EstadisticasPuente::default();
        bombear_lote_ipc(
            &destino,
            &lote,
            "tracepoint:sched/sched_process_exec",
            &mut seq,
            &mut stats,
        );

        assert_eq!(stats.enviados, 2);
        assert_eq!(stats.errores, 0);

        let m1 = nucleo.recibir(pid, 200).unwrap().expect("mensaje 1");
        assert_eq!(m1.origen_pid, 0);
        assert_eq!(m1.origen_uri, "@0");
        assert_eq!(m1.asunto, "ebpf.exec");
        assert!(m1.carga.contains("\"campos\":[4242,1000,111]"));

        let m2 = nucleo.recibir(pid, 200).unwrap().expect("mensaje 2");
        assert!(m2.carga.contains("\"seq\":2"));
        assert!(m2.carga.contains("\"campos\":[4243,0,222]"));
    }

    #[test]
    fn puente_remoto_luxkipc01_entrega_eventos_cifrados_a_nucleolux() {
        let nucleo = NucleoLux::por_defecto();
        let pid = nucleo
            .registrar_proceso(
                None,
                "lux://proc/sensor_ebpf",
                Capacidades::default(),
                1_000_000,
                PoliticaReinicio::Nunca,
            )
            .expect("registro receptor remoto");

        let clave = "clave_secreta_ebpf_luxkipc_prueba_2026".to_string();
        let (addr, detener) =
            iniciar_puente_kernel_remoto("127.0.0.1:0", clave.clone(), Arc::clone(&nucleo))
                .expect("iniciar puente LUXKIPC01");

        let destino = DestinoIpc::Remoto {
            nodo: addr.to_string(),
            clave,
            origen_uri: "lux://sistema/ebpf".to_string(),
            destino: "lux://proc/sensor_ebpf".to_string(),
            asunto: "ebpf.openat2".to_string(),
            timeout_ms: 2000,
        };

        let ev = evento_sintetico("eventos", &[8218, 0, 14963171473584]);
        let mut seq = 0u64;
        let mut stats = EstadisticasPuente::default();
        bombear_lote_ipc(
            &destino,
            &[ev],
            "kprobe:do_sys_openat2",
            &mut seq,
            &mut stats,
        );

        detener.store(true, Ordering::Relaxed);

        assert_eq!(stats.enviados, 1, "ultimo_error={:?}", stats.ultimo_error);
        assert_eq!(stats.errores, 0);

        let msg = nucleo
            .recibir(pid, 500)
            .unwrap()
            .expect("mensaje cifrado recibido en NucleoLux");
        assert_eq!(msg.asunto, "ebpf.openat2");
        assert!(msg.carga.contains("\"enganche\":\"kprobe:do_sys_openat2\""));
        assert!(msg.carga.contains("\"campos\":[8218,0,14963171473584]"));
    }

    /// Prueba E2E real en kernel 6.6.118 (ejecutar como root con `--ignored --nocapture`):
    /// una sonda Lux en Ring 0 alimenta en vivo el buzón IPC de un proceso registrado en `NucleoLux`.
    #[test]
    #[ignore]
    fn e2e_kernel_66118_ringbuf_hacia_nucleolux_en_vivo() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "ringbuf:eventos:64"

sea pid = k_pid()
sea uid = k_uid()
sea ts = k_tiempo_ns()
k_ringbuf_enviar("eventos", pid, uid, ts)
"#;
        let prog = parser::parsear(codigo).expect("parseo Lux");
        let ebpf = compilar_ebpf(&prog).expect("compilación eBPF");

        let nucleo = NucleoLux::por_defecto();
        let pid_receptor = nucleo
            .registrar_proceso(
                None,
                "lux://proc/guardian_ring0",
                Capacidades::default(),
                1_000_000,
                PoliticaReinicio::Nunca,
            )
            .expect("registrar receptor IPC");

        let destino = DestinoIpc::Local {
            nucleo: Arc::clone(&nucleo),
            destino: "lux://proc/guardian_ring0".to_string(),
            asunto: "ebpf.exec".to_string(),
        };

        let sonda = lanzar_sonda_hilo(&ebpf, "lux_ipc_e2e", destino)
            .expect("lanzar sonda eBPF->IPC en 6.6.118");

        let bin_true = if std::path::Path::new("/system/bin/true").exists() {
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
            if let Some(msg) = nucleo.recibir(pid_receptor, 200).unwrap() {
                recibidos.push(msg);
            }
        }

        let stats = sonda.detener_y_esperar();
        println!(
            "[+] Ring 0 -> NucleoLux IPC en vivo: recibidos={}, stats={:?} | muestra={}",
            recibidos.len(),
            stats,
            recibidos.first().map(|m| m.carga.as_str()).unwrap_or("-")
        );
        assert!(
            recibidos.len() >= 5,
            "esperados >= 5 mensajes IPC, recibidos {}",
            recibidos.len()
        );
        assert_eq!(stats.errores, 0);
        assert!(recibidos[0].carga.contains("\"mapa\":\"eventos\""));
    }
}
