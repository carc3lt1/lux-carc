//! Subcomando CLI `lux ebpf` para inspeccionar, compilar y ejecutar programas Lux en Ring 0.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ebpf::capacidades::{EngancheBpf, TipoMapaBpf};
use crate::ebpf::codegen::{compilar_ebpf, ProgramaEbpf};
use crate::parser;

pub fn ejecutar(args: &[String]) -> Result<(), String> {
    match args.first().map(|s| s.as_str()) {
        None | Some("ayuda" | "--help" | "-h") => {
            imprimir_ayuda();
            Ok(())
        }
        Some("inspeccionar") => cmd_inspeccionar(&args[1..]),
        Some("compilar") => cmd_compilar(&args[1..]),
        Some("ejecutar") => cmd_ejecutar(&args[1..]),
        Some(otro) => Err(format!(
            "Subcomando 'lux ebpf {}' desconocido. Usa 'lux ebpf ayuda' para ver las opciones.",
            otro
        )),
    }
}

fn imprimir_ayuda() {
    println!("Uso: lux ebpf <subcomando> [opciones]");
    println!();
    println!("Subcomandos:");
    println!("  inspeccionar <archivo.lux> [--hex]      Audita contrato pide ebpf, mapas y bytecode (sin root)");
    println!("  compilar <archivo.lux> [-o salida.ebpf] Genera el bytecode eBPF crudo en disco");
    println!("  ejecutar <archivo.lux> [opciones]       Carga, adjunta en Ring 0 y lee mapas en vivo (Linux/root)");
    println!();
    println!("Opciones de 'ejecutar':");
    println!("  --segundos <N>        Duración en segundos antes de descargar (por defecto: 5)");
    println!("  --intervalo-ms <M>    Frecuencia de lectura de mapas en ms (por defecto: 1000)");
    println!("  --json                Imprime el volcado final de mapas en formato JSON");
    println!(
        "  --ipc <host:puerto>   Reenvía eventos ringbuf vía LUXKIPC01 cifrado a un NucleoLux"
    );
    println!("  --destino <uri>       Destino IPC en el NucleoLux (por defecto: lux://proc/ebpf)");
    println!("  --asunto <texto>      Asunto del mensaje IPC (por defecto: ebpf.evento)");
    println!("  --clave <secreto>     Clave compartida LUXKIPC01 (o env LUX_IPC_CLAVE)");
}

fn compilar_desde_archivo(ruta: &str) -> Result<ProgramaEbpf, String> {
    let codigo =
        fs::read_to_string(ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
    let programa = parser::parsear(&codigo)?;
    compilar_ebpf(&programa)
}

fn describir_enganche(enganche: &EngancheBpf) -> String {
    match enganche {
        EngancheBpf::Tracepoint { categoria, evento } => {
            format!("tracepoint ({}/{})", categoria, evento)
        }
        EngancheBpf::Kprobe { simbolo } => format!("kprobe ({})", simbolo),
        EngancheBpf::Xdp { interfaz } => match interfaz {
            Some(iface) => format!("xdp ({})", iface),
            None => "xdp (sin interfaz)".to_string(),
        },
    }
}

fn nombre_tipo_mapa(tipo: TipoMapaBpf) -> &'static str {
    match tipo {
        TipoMapaBpf::Hash => "mapa_hash",
        TipoMapaBpf::Array => "mapa_array",
        TipoMapaBpf::RingBuf => "ringbuf",
    }
}

fn formatear_inspeccion(ruta: &str, prog: &ProgramaEbpf, mostrar_hex: bool) -> String {
    let mut out = String::new();
    let insns = prog.instrucciones();
    out.push_str(&format!("Archivo:       {}\n", ruta));
    out.push_str(&format!(
        "Enganche:      {} (prog_type={})\n",
        describir_enganche(&prog.contrato.enganche),
        prog.contrato.tipo_programa() as u32
    ));
    out.push_str(&format!(
        "Instrucciones: {} ({} bytes)\n",
        insns.len(),
        insns.len() * 8
    ));
    out.push_str(&format!("Pila usada:    {} / 512 bytes\n", prog.bytes_pila));
    out.push_str(&format!(
        "Log kernel:    {}\n",
        if prog.contrato.log_habilitado {
            "habilitado"
        } else {
            "silencioso"
        }
    ));

    if prog.contrato.mapas.is_empty() {
        out.push_str("Mapas:         ninguno\n");
    } else {
        out.push_str("Mapas:\n");
        for m in &prog.contrato.mapas {
            out.push_str(&format!(
                "  - {} ({}, key={}B, val={}B, max={})\n",
                m.nombre,
                nombre_tipo_mapa(m.tipo),
                m.key_size,
                m.value_size,
                m.max_entries
            ));
        }
    }

    if !prog.parches_mapa().is_empty() {
        out.push_str("Parches FD:\n");
        for (idx, nombre) in prog.parches_mapa() {
            out.push_str(&format!("  - insn[{:03}] -> mapa '{}'\n", idx, nombre));
        }
    }

    if mostrar_hex {
        out.push_str("Bytecode (8B LE):\n");
        for (idx, insn) in insns.iter().enumerate() {
            let b = insn.a_bytes();
            out.push_str(&format!(
                "  {:03}: {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}  | op=0x{:02x} dst=r{} src=r{} off={} imm={}\n",
                idx,
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                insn.code, insn.dst(), insn.src(), insn.off, insn.imm
            ));
        }
    }
    out
}

fn cmd_inspeccionar(args: &[String]) -> Result<(), String> {
    let mut ruta: Option<String> = None;
    let mut mostrar_hex = false;

    for arg in args {
        match arg.as_str() {
            "--hex" => mostrar_hex = true,
            otro if otro.starts_with('-') => {
                return Err(format!(
                    "Opción desconocida en 'lux ebpf inspeccionar': '{}'",
                    otro
                ));
            }
            valor => {
                if ruta.is_some() {
                    return Err(
                        "Solo se admite un archivo '.lux' en 'lux ebpf inspeccionar'".to_string(),
                    );
                }
                ruta = Some(valor.to_string());
            }
        }
    }

    let ruta = ruta.ok_or("Uso: lux ebpf inspeccionar <archivo.lux> [--hex]")?;
    let prog = compilar_desde_archivo(&ruta)?;
    print!("{}", formatear_inspeccion(&ruta, &prog, mostrar_hex));
    Ok(())
}

fn ruta_salida_por_defecto(entrada: &str) -> PathBuf {
    let p = Path::new(entrada);
    p.with_extension("ebpf")
}

fn cmd_compilar(args: &[String]) -> Result<(), String> {
    let mut entrada: Option<String> = None;
    let mut salida: Option<PathBuf> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--salida" => {
                let valor = args
                    .get(i + 1)
                    .ok_or("Falta la ruta de salida tras -o / --salida")?;
                salida = Some(PathBuf::from(valor));
                i += 2;
            }
            otro if otro.starts_with('-') => {
                return Err(format!(
                    "Opción desconocida en 'lux ebpf compilar': '{}'",
                    otro
                ));
            }
            valor => {
                if entrada.is_some() {
                    return Err(
                        "Solo se admite un archivo de entrada en 'lux ebpf compilar'".to_string(),
                    );
                }
                entrada = Some(valor.to_string());
                i += 1;
            }
        }
    }

    let entrada = entrada.ok_or("Uso: lux ebpf compilar <archivo.lux> [-o salida.ebpf]")?;
    let salida = salida.unwrap_or_else(|| ruta_salida_por_defecto(&entrada));
    let prog = compilar_desde_archivo(&entrada)?;
    let bytes = prog.a_bytes();
    fs::write(&salida, &bytes)
        .map_err(|e| format!("No se pudo escribir '{}': {}", salida.display(), e))?;

    println!(
        "[+] Compilado '{}' -> '{}' ({} insns, {} bytes, {} mapa(s))",
        entrada,
        salida.display(),
        prog.instrucciones().len(),
        bytes.len(),
        prog.contrato.mapas.len()
    );
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpcionesEjecutar {
    ruta: String,
    segundos: u64,
    intervalo_ms: u64,
    en_json: bool,
    ipc_nodo: Option<String>,
    ipc_destino: String,
    ipc_asunto: String,
    ipc_clave: Option<String>,
}

fn parsear_opciones_ejecutar(args: &[String]) -> Result<OpcionesEjecutar, String> {
    let mut ruta: Option<String> = None;
    let mut segundos: u64 = 5;
    let mut intervalo_ms: u64 = 1000;
    let mut en_json = false;
    let mut ipc_nodo: Option<String> = None;
    let mut ipc_destino = "lux://proc/ebpf".to_string();
    let mut ipc_asunto = "ebpf.evento".to_string();
    let mut ipc_clave: Option<String> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "--segundos" | "-s" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("Falta el valor numérico tras --segundos")?;
                segundos = raw
                    .parse::<u64>()
                    .map_err(|_| format!("Valor inválido para --segundos: '{}'", raw))?;
                if segundos == 0 {
                    return Err("--segundos debe ser mayor que 0".to_string());
                }
                i += 2;
            }
            "--intervalo-ms" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("Falta el valor numérico tras --intervalo-ms")?;
                intervalo_ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("Valor inválido para --intervalo-ms: '{}'", raw))?;
                if intervalo_ms == 0 {
                    return Err("--intervalo-ms debe ser mayor que 0".to_string());
                }
                i += 2;
            }
            "--json" => {
                en_json = true;
                i += 1;
            }
            "--ipc" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("Falta la dirección host:puerto tras --ipc")?;
                ipc_nodo = Some(raw.clone());
                i += 2;
            }
            "--destino" => {
                ipc_destino = args
                    .get(i + 1)
                    .ok_or("Falta la URI destino tras --destino")?
                    .clone();
                i += 2;
            }
            "--asunto" => {
                ipc_asunto = args
                    .get(i + 1)
                    .ok_or("Falta el asunto tras --asunto")?
                    .clone();
                i += 2;
            }
            "--clave" => {
                ipc_clave = Some(
                    args.get(i + 1)
                        .ok_or("Falta el secreto tras --clave")?
                        .clone(),
                );
                i += 2;
            }
            otro if otro.starts_with('-') => {
                return Err(format!(
                    "Opción desconocida en 'lux ebpf ejecutar': '{}'",
                    otro
                ));
            }
            valor => {
                if ruta.is_some() {
                    return Err(
                        "Solo se admite un archivo '.lux' en 'lux ebpf ejecutar'".to_string()
                    );
                }
                ruta = Some(valor.to_string());
                i += 1;
            }
        }
    }

    let ruta = ruta.ok_or(
        "Uso: lux ebpf ejecutar <archivo.lux> [--segundos N] [--intervalo-ms M] [--json] [--ipc host:puerto]",
    )?;

    Ok(OpcionesEjecutar {
        ruta,
        segundos,
        intervalo_ms,
        en_json,
        ipc_nodo,
        ipc_destino,
        ipc_asunto,
        ipc_clave,
    })
}

fn nombre_programa_desde_ruta(ruta: &str) -> String {
    let base = Path::new(ruta)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("lux_ebpf");
    let limpio: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(11)
        .collect();
    if limpio.is_empty() {
        "lux_ebpf".to_string()
    } else {
        format!("lux_{}", limpio)
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn cmd_ejecutar(args: &[String]) -> Result<(), String> {
    use std::thread;
    use std::time::{Duration, Instant};

    use crate::ebpf::cargador::{EventoRingBuf, SesionEbpf};
    use crate::ebpf::puente_ipc::{bombear_lote_ipc, DestinoIpc, EstadisticasPuente};

    let opts = parsear_opciones_ejecutar(args)?;
    let prog = compilar_desde_archivo(&opts.ruta)?;

    let puente_ipc = if let Some(ref nodo) = opts.ipc_nodo {
        if !prog.contrato.tiene_ringbuf() {
            return Err(
                "La opción --ipc requiere que el programa declare al menos un 'ringbuf' en 'pide ebpf'"
                    .to_string(),
            );
        }
        let clave = opts
            .ipc_clave
            .clone()
            .or_else(|| std::env::var("LUX_IPC_CLAVE").ok())
            .filter(|k| !k.trim().is_empty())
            .ok_or("La opción --ipc requiere una clave compartida mediante --clave <secreto> o env LUX_IPC_CLAVE")?;
        Some(DestinoIpc::Remoto {
            nodo: nodo.clone(),
            clave,
            origen_uri: "lux://sistema/ebpf".to_string(),
            destino: opts.ipc_destino.clone(),
            asunto: opts.ipc_asunto.clone(),
            timeout_ms: 2000,
        })
    } else {
        None
    };

    let nombre_prog = nombre_programa_desde_ruta(&opts.ruta);
    let sesion = SesionEbpf::cargar_y_adjuntar(&prog, &nombre_prog)?;
    let mut ringbufs = if prog.contrato.tiene_ringbuf() {
        Some(sesion.abrir_ringbufs()?)
    } else {
        None
    };

    let enganche_desc = describir_enganche(&prog.contrato.enganche);

    if !opts.en_json {
        let sufijo_rb = match &ringbufs {
            Some(rb) => format!(" | {} ringbuf(s) epoll", rb.cantidad_anillos()),
            None => String::new(),
        };
        let sufijo_ipc = match &opts.ipc_nodo {
            Some(nodo) => format!(" | IPC -> {} ({})", nodo, opts.ipc_destino),
            None => String::new(),
        };
        println!(
            "[+] Lux eBPF activo en Ring 0: {} | {} insns | {}B pila | prog_fd={} | ancla CPU {:?}{}{}",
            enganche_desc,
            prog.instrucciones().len(),
            prog.bytes_pila,
            sesion.prog_fd,
            sesion.cpus_adjuntas,
            sufijo_rb,
            sufijo_ipc
        );
    }

    let mapas_kv: Vec<String> = prog
        .contrato
        .mapas
        .iter()
        .filter(|m| matches!(m.tipo, TipoMapaBpf::Array | TipoMapaBpf::Hash))
        .map(|m| m.nombre.clone())
        .collect();

    let inicio = Instant::now();
    let duracion = Duration::from_secs(opts.segundos);
    let paso = Duration::from_millis(opts.intervalo_ms.min(opts.segundos * 1000));
    let mut siguiente_snapshot = inicio + paso;
    let mut total_eventos_rb: usize = 0;
    let mut eventos_json: Vec<EventoRingBuf> = Vec::new();
    let mut seq_ipc: u64 = 0;
    let mut stats_ipc = EstadisticasPuente::default();

    while inicio.elapsed() < duracion {
        let ahora = Instant::now();
        let restante = duracion.saturating_sub(inicio.elapsed());
        let hasta_snap = siguiente_snapshot.saturating_duration_since(ahora);
        let espera = restante.min(hasta_snap);

        if let Some(ref mut rb) = ringbufs {
            let timeout_ms = if espera.is_zero() {
                0
            } else {
                espera.as_millis().clamp(1, i32::MAX as u128) as i32
            };
            let lote = rb.esperar_eventos(timeout_ms)?;
            if !lote.is_empty() {
                if let Some(ref dest) = puente_ipc {
                    bombear_lote_ipc(dest, &lote, &enganche_desc, &mut seq_ipc, &mut stats_ipc);
                }
                for ev in lote {
                    total_eventos_rb += 1;
                    if opts.en_json {
                        eventos_json.push(ev);
                    } else {
                        println!(
                            "[{:>5.2}s] ringbuf:{} -> {:?}",
                            inicio.elapsed().as_secs_f32(),
                            ev.mapa,
                            ev.campos_u64()
                        );
                    }
                }
            }
        } else if !espera.is_zero() {
            thread::sleep(espera);
        }

        let ahora = Instant::now();
        if ahora >= siguiente_snapshot && inicio.elapsed() < duracion {
            if !opts.en_json && !mapas_kv.is_empty() {
                imprimir_snapshot(&sesion, &mapas_kv, inicio.elapsed().as_secs_f32())?;
            }
            while siguiente_snapshot <= ahora {
                siguiente_snapshot += paso;
            }
        }
    }

    if let Some(ref mut rb) = ringbufs {
        let finales = rb.drenar_disponibles();
        if !finales.is_empty() {
            if let Some(ref dest) = puente_ipc {
                bombear_lote_ipc(dest, &finales, &enganche_desc, &mut seq_ipc, &mut stats_ipc);
            }
            for ev in finales {
                total_eventos_rb += 1;
                if opts.en_json {
                    eventos_json.push(ev);
                } else {
                    println!(
                        "[{:>5.2}s] ringbuf:{} -> {:?}",
                        inicio.elapsed().as_secs_f32(),
                        ev.mapa,
                        ev.campos_u64()
                    );
                }
            }
        }
    }

    if opts.en_json {
        let ipc_opt = puente_ipc.as_ref().map(|_| &stats_ipc);
        imprimir_json_final(
            &prog,
            &sesion,
            &mapas_kv,
            &eventos_json,
            ipc_opt,
            opts.segundos,
        )?;
    } else {
        if !mapas_kv.is_empty() {
            println!("=== VOLCADO FINAL ({}s) ===", opts.segundos);
            imprimir_snapshot(&sesion, &mapas_kv, opts.segundos as f32)?;
        }
        if prog.contrato.tiene_ringbuf() {
            println!("[+] Total eventos ringbuf recibidos: {}", total_eventos_rb);
        }
        if puente_ipc.is_some() {
            println!(
                "[+] Puente IPC: enviados={}, backpressure={}, errores={}",
                stats_ipc.enviados, stats_ipc.rechazados_backpressure, stats_ipc.errores
            );
        }
        println!("[+] Programa eBPF descargado limpiamente.");
    }

    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn imprimir_snapshot(
    sesion: &crate::ebpf::cargador::SesionEbpf,
    mapas_kv: &[String],
    segundos: f32,
) -> Result<(), String> {
    print!("[{:>4.1}s]", segundos);
    for nombre in mapas_kv {
        let pares = sesion.volcar_mapa(nombre)?;
        print!(" {}={:?}", nombre, pares);
    }
    println!();
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn imprimir_json_final(
    prog: &ProgramaEbpf,
    sesion: &crate::ebpf::cargador::SesionEbpf,
    mapas_kv: &[String],
    eventos: &[crate::ebpf::cargador::EventoRingBuf],
    stats_ipc: Option<&crate::ebpf::puente_ipc::EstadisticasPuente>,
    segundos: u64,
) -> Result<(), String> {
    let mut mapas_json = Vec::with_capacity(mapas_kv.len());
    for nombre in mapas_kv {
        let pares = sesion.volcar_mapa(nombre)?;
        let items: Vec<String> = pares
            .iter()
            .map(|(k, v)| format!("[{},{}]", k, v))
            .collect();
        mapas_json.push(format!("\"{}\":[{}]", nombre, items.join(",")));
    }
    let eventos_json: Vec<String> = eventos
        .iter()
        .map(|ev| {
            let campos: Vec<String> = ev.campos_u64().iter().map(|v| v.to_string()).collect();
            format!(
                "{{\"mapa\":\"{}\",\"campos\":[{}]}}",
                ev.mapa,
                campos.join(",")
            )
        })
        .collect();
    let bloque_ipc = match stats_ipc {
        Some(st) => format!(
            ",\"ipc\":{{\"enviados\":{},\"rechazados\":{},\"errores\":{}}}",
            st.enviados, st.rechazados_backpressure, st.errores
        ),
        None => String::new(),
    };
    println!(
        "{{\"enganche\":\"{}\",\"instrucciones\":{},\"bytes_pila\":{},\"segundos\":{},\"mapas\":{{{}}},\"total_eventos\":{},\"eventos\":[{}]{}}}",
        describir_enganche(&prog.contrato.enganche),
        prog.instrucciones().len(),
        prog.bytes_pila,
        segundos,
        mapas_json.join(","),
        eventos.len(),
        eventos_json.join(","),
        bloque_ipc
    );
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn cmd_ejecutar(args: &[String]) -> Result<(), String> {
    let _ = parsear_opciones_ejecutar(args)?;
    Err(
        "El subcomando 'lux ebpf ejecutar' solo está soportado en Linux y Android (SYS_bpf)"
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspeccionar_formatea_contrato_mapas_y_hex() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "mapa:execs:1"
k_mapa_inc("execs", 0)
"#;
        let prog = parser::parsear(codigo).expect("parseo válido");
        let ebpf = compilar_ebpf(&prog).expect("compilación válida");
        let texto = formatear_inspeccion("demo.lux", &ebpf, true);

        assert!(texto.contains("tracepoint (sched/sched_process_exec)"));
        assert!(texto.contains("execs (mapa_array"));
        assert!(texto.contains("Parches FD:"));
        assert!(texto.contains("Bytecode (8B LE):"));
    }

    #[test]
    fn parsea_opciones_ejecutar_y_rechaza_valores_invalidos() {
        let args = vec![
            "monitor.lux".to_string(),
            "--segundos".to_string(),
            "10".to_string(),
            "--intervalo-ms".to_string(),
            "500".to_string(),
            "--json".to_string(),
        ];
        let opts = parsear_opciones_ejecutar(&args).expect("opciones válidas");
        assert_eq!(opts.ruta, "monitor.lux");
        assert_eq!(opts.segundos, 10);
        assert_eq!(opts.intervalo_ms, 500);
        assert!(opts.en_json);

        let err = parsear_opciones_ejecutar(&[
            "monitor.lux".to_string(),
            "--segundos".to_string(),
            "0".to_string(),
        ])
        .unwrap_err();
        assert!(err.contains("mayor que 0"));
    }

    #[test]
    fn compila_archivo_lux_a_ebpf_en_disco() {
        let dir = std::env::temp_dir().join("lux_cli_ebpf_test");
        let _ = fs::create_dir_all(&dir);
        let src = dir.join("conteo.lux");
        let out = dir.join("conteo.ebpf");
        fs::write(
            &src,
            "pide ebpf \"traza:sched/sched_process_exec\"\npide ebpf \"mapa:execs:1\"\nk_mapa_inc(\"execs\", 0)\n",
        )
        .unwrap();

        cmd_compilar(&[
            src.to_string_lossy().to_string(),
            "-o".to_string(),
            out.to_string_lossy().to_string(),
        ])
        .expect("compilación CLI exitosa");

        let bytes = fs::read(&out).expect("debe existir archivo .ebpf");
        assert!(bytes.len() >= 16 && bytes.len().is_multiple_of(8));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parsea_opciones_ipc_en_ejecutar() {
        let args = vec![
            "sonda.lux".to_string(),
            "--ipc".to_string(),
            "127.0.0.1:9000".to_string(),
            "--destino".to_string(),
            "lux://proc/monitor".to_string(),
            "--asunto".to_string(),
            "ebpf.exec".to_string(),
            "--clave".to_string(),
            "mi_clave".to_string(),
        ];
        let opts = parsear_opciones_ejecutar(&args).expect("opciones ipc válidas");
        assert_eq!(opts.ipc_nodo.as_deref(), Some("127.0.0.1:9000"));
        assert_eq!(opts.ipc_destino, "lux://proc/monitor");
        assert_eq!(opts.ipc_asunto, "ebpf.exec");
        assert_eq!(opts.ipc_clave.as_deref(), Some("mi_clave"));
    }
}
