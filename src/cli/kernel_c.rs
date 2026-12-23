//! Subcomando `lux kernel-c` para transpilar `.lux` a un driver C nativo (`obj-y`) Linux 6.6+.

use std::fs;
use std::path::Path;

use crate::ebpf::capacidades::{EngancheBpf, TipoMapaBpf};
use crate::kernel_c::{compilar_fuente_kernel_c, OpcionesKernelC};

fn mostrar_ayuda() {
    println!("Uso: lux kernel-c <subcomando> [opciones]");
    println!();
    println!("Subcomandos:");
    println!(
        "  inspeccionar <archivo.lux>                 Valida contrato Ring 0 y muestra resumen"
    );
    println!("  compilar <archivo.lux> [opciones]          Genera un driver C nativo (obj-y) para Linux 6.6+");
    println!();
    println!("Opciones de 'compilar':");
    println!("  -o <salida.c>              Ruta del archivo C de salida (por defecto: lux_core.c)");
    println!("  --sin-debugfs              Omitir el nodo 0400 en /sys/kernel/debug/ (silencio total en FS)");
    println!("  --debugfs-nombre <nombre>  Nombre del nodo root-only bajo /sys/kernel/debug/ (defecto: lux_core)");
}

pub(crate) fn ejecutar(args: &[String]) -> Result<(), String> {
    match args.first().map(|s| s.as_str()) {
        None | Some("-h" | "--help" | "ayuda") => {
            mostrar_ayuda();
            Ok(())
        }
        Some("inspeccionar") => cmd_inspeccionar(&args[1..]),
        Some("compilar") => cmd_compilar(&args[1..]),
        Some(otro) => Err(format!(
            "Subcomando desconocido 'lux kernel-c {}'. Usa 'lux kernel-c --help'.",
            otro
        )),
    }
}

fn cmd_inspeccionar(args: &[String]) -> Result<(), String> {
    let ruta = args
        .first()
        .ok_or_else(|| "Uso: lux kernel-c inspeccionar <archivo.lux>".to_string())?;
    let codigo =
        fs::read_to_string(ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;

    let opts = OpcionesKernelC {
        archivo_origen: Some(ruta.clone()),
        ..OpcionesKernelC::default()
    };
    let prog = compilar_fuente_kernel_c(&codigo, &opts)?;

    println!("Archivo:    {}", ruta);
    match &prog.contrato.enganche {
        EngancheBpf::Tracepoint { categoria, evento } => {
            println!("Enganche:   tracepoint nativo ({}/{})", categoria, evento);
        }
        EngancheBpf::Kprobe { simbolo } => {
            println!("Enganche:   kprobe nativo ({})", simbolo);
        }
        EngancheBpf::Xdp { .. } => {}
    }
    println!("Modo:       built-in obj-y (cero printk, cero EXPORT_SYMBOL)");
    println!(
        "Código C:   {} bytes ({} líneas)",
        prog.codigo_c.len(),
        prog.codigo_c.lines().count()
    );
    if prog.contrato.mapas.is_empty() {
        println!("Mapas:      (ninguno)");
    } else {
        println!("Mapas estáticos (.bss):");
        for m in &prog.contrato.mapas {
            let tipo = match m.tipo {
                TipoMapaBpf::Array => "atomic64_t[]",
                TipoMapaBpf::Hash => "hash estático + raw_spinlock_t",
                TipoMapaBpf::RingBuf => "ringbuf",
            };
            println!("  - {} ({}, max={})", m.nombre, tipo, m.max_entries);
        }
    }
    Ok(())
}

fn cmd_compilar(args: &[String]) -> Result<(), String> {
    let mut ruta: Option<String> = None;
    let mut salida: Option<String> = None;
    let mut opts = OpcionesKernelC::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--salida" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "Falta ruta después de -o".to_string())?;
                salida = Some(val.clone());
            }
            "--sin-debugfs" => {
                opts.incluir_debugfs = false;
            }
            "--debugfs-nombre" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "Falta nombre después de --debugfs-nombre".to_string())?;
                opts.nombre_debugfs = val.clone();
            }
            "-h" | "--help" => {
                mostrar_ayuda();
                return Ok(());
            }
            otro if otro.starts_with('-') => {
                return Err(format!("Opción desconocida: {}", otro));
            }
            otro => {
                if ruta.is_some() {
                    return Err(format!("Argumento extra inesperado: {}", otro));
                }
                ruta = Some(otro.to_string());
            }
        }
        i += 1;
    }

    let ruta = ruta.ok_or_else(|| {
        "Uso: lux kernel-c compilar <archivo.lux> [-o lux_core.c] [--sin-debugfs]".to_string()
    })?;
    opts.archivo_origen = Some(ruta.clone());

    let codigo =
        fs::read_to_string(&ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
    let prog = compilar_fuente_kernel_c(&codigo, &opts)?;

    let ruta_salida = salida.unwrap_or_else(|| "lux_core.c".to_string());
    if let Some(padre) = Path::new(&ruta_salida).parent() {
        if !padre.as_os_str().is_empty() {
            fs::create_dir_all(padre)
                .map_err(|e| format!("No se pudo crear '{}': {}", padre.display(), e))?;
        }
    }
    fs::write(&ruta_salida, prog.codigo_c.as_bytes())
        .map_err(|e| format!("No se pudo escribir '{}': {}", ruta_salida, e))?;

    println!(
        "[+] Driver C generado: {} ({} bytes, {} líneas | debugfs={})",
        ruta_salida,
        prog.codigo_c.len(),
        prog.codigo_c.lines().count(),
        if opts.incluir_debugfs {
            format!("/sys/kernel/debug/{}", opts.nombre_debugfs)
        } else {
            "desactivado".to_string()
        }
    );
    Ok(())
}
