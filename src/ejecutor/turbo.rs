use crate::ast::Capacidades;
use crate::compresion::{
    comprimir_lxz1, descomprimir_lxz1, descomprimir_wasm_si_lxz1, es_lxz1, leer_cabecera_lxz1,
    EstadisticasCompresion, TipoPayloadLxz,
};
use crate::ejecutor::LimitesEjecucion;
use std::io::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};
use wasmtime::{
    Caller, Config, Engine, Linker, Module, OptLevel, Store, StoreLimits, StoreLimitsBuilder, Trap,
};

const MAGIC_LXA1: &[u8; 4] = b"LXA1";
const CABECERA_LXA1_LEN: usize = 12;
const FLAG_LXA1_CONSUME_FUEL: u8 = 0x01;
const MAX_CAPS_LXA1: usize = 1024 * 1024;

struct EstadoTurbo {
    limites: StoreLimits,
    salida_capturada: Option<Vec<u8>>,
}

fn construir_engine_cranelift_con_fuel(consume_fuel: bool) -> Result<Engine, String> {
    let mut cfg = Config::new();
    cfg.cranelift_opt_level(OptLevel::Speed);
    cfg.consume_fuel(consume_fuel);
    Engine::new(&cfg).map_err(|e| format!("Error inicializando motor Cranelift: {}", e))
}

fn construir_limites_turbo(max_memoria_bytes: usize) -> StoreLimits {
    StoreLimitsBuilder::new()
        .memory_size(max_memoria_bytes)
        .instances(4)
        .tables(8)
        .memories(2)
        .build()
}

fn envolver_lxa1(
    aot_bytes: &[u8],
    caps: &Capacidades,
    consume_fuel: bool,
) -> Result<Vec<u8>, String> {
    let permisos_str = caps.serializar_permisos();
    let permisos_bytes = permisos_str.as_bytes();
    if permisos_bytes.len() > MAX_CAPS_LXA1 {
        return Err("Metadatos de capacidades exceden el límite permitido en LXA1".to_string());
    }
    let caps_len = u32::try_from(permisos_bytes.len())
        .map_err(|_| "Longitud de capacidades excede u32 en LXA1".to_string())?;

    let mut salida = Vec::with_capacity(CABECERA_LXA1_LEN + permisos_bytes.len() + aot_bytes.len());
    salida.extend_from_slice(MAGIC_LXA1);
    salida.push(if consume_fuel {
        FLAG_LXA1_CONSUME_FUEL
    } else {
        0
    });
    salida.extend_from_slice(&[0u8; 3]);
    salida.extend_from_slice(&caps_len.to_le_bytes());
    salida.extend_from_slice(permisos_bytes);
    salida.extend_from_slice(aot_bytes);
    Ok(salida)
}

struct SobreLxa1<'a> {
    caps: Capacidades,
    consume_fuel: bool,
    aot_bytes: &'a [u8],
}

fn desenvolver_lxa1(datos: &[u8]) -> Result<Option<SobreLxa1<'_>>, String> {
    if datos.len() < CABECERA_LXA1_LEN || &datos[0..4] != MAGIC_LXA1 {
        return Ok(None);
    }
    let flags = datos[4];
    let consume_fuel = (flags & FLAG_LXA1_CONSUME_FUEL) != 0;
    let mut len_arr = [0u8; 4];
    len_arr.copy_from_slice(&datos[8..12]);
    let caps_len = u32::from_le_bytes(len_arr) as usize;
    if caps_len > MAX_CAPS_LXA1 {
        return Err(
            "Cabecera LXA1 inválida: metadatos de capacidades exceden el máximo".to_string(),
        );
    }
    let inicio_aot = CABECERA_LXA1_LEN
        .checked_add(caps_len)
        .ok_or_else(|| "Desbordamiento leyendo cabecera LXA1".to_string())?;
    if inicio_aot > datos.len() {
        return Err("Contenedor LXA1 truncado: permisos incompletos".to_string());
    }
    let permisos_str = std::str::from_utf8(&datos[CABECERA_LXA1_LEN..inicio_aot])
        .map_err(|_| "Cabecera LXA1 inválida: permisos UTF-8 corruptos".to_string())?;
    let caps = Capacidades::desde_permisos(Some(permisos_str));
    Ok(Some(SobreLxa1 {
        caps,
        consume_fuel,
        aot_bytes: &datos[inicio_aot..],
    }))
}

fn registrar_hostcalls_turbo(
    linker: &mut Linker<EstadoTurbo>,
    caps: &Capacidades,
) -> Result<(), String> {
    if caps.consola {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_write",
                |mut caller: Caller<'_, EstadoTurbo>,
                 _fd: i32,
                 iovs: i32,
                 iovs_len: i32,
                 nwritten: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let mut buf = Vec::new();
                    {
                        let data = mem.data(&caller);
                        let count = iovs_len.max(0) as usize;
                        let Ok(iovs_base) = usize::try_from(iovs) else {
                            return 1;
                        };
                        for i in 0..count {
                            let Some(base) = iovs_base.checked_add(i.saturating_mul(8)) else {
                                break;
                            };
                            if base.saturating_add(8) > data.len() {
                                break;
                            }
                            let ptr = u32::from_le_bytes([
                                data[base],
                                data[base + 1],
                                data[base + 2],
                                data[base + 3],
                            ]) as usize;
                            let len = u32::from_le_bytes([
                                data[base + 4],
                                data[base + 5],
                                data[base + 6],
                                data[base + 7],
                            ]) as usize;
                            if ptr.checked_add(len).is_some_and(|fin| fin <= data.len()) {
                                buf.extend_from_slice(&data[ptr..ptr + len]);
                            }
                        }
                    }
                    let escrito = buf.len() as u32;
                    if let Some(ref mut cap) = caller.data_mut().salida_capturada {
                        cap.extend_from_slice(&buf);
                    } else {
                        let _ = io::stdout().write_all(&buf);
                        let _ = io::stdout().flush();
                    }
                    if let Ok(off) = usize::try_from(nwritten) {
                        let _ = mem.write(&mut caller, off, &escrito.to_le_bytes());
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando consola en Cranelift: {}", e))?;
    }

    if caps.tiempo {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "clock_time_get",
                |mut caller: Caller<'_, EstadoTurbo>,
                 _clock_id: i32,
                 _precision: i64,
                 retptr: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                    if let Ok(off) = usize::try_from(retptr) {
                        let _ = mem.write(&mut caller, off, &nanos.to_le_bytes());
                        0
                    } else {
                        1
                    }
                },
            )
            .map_err(|e| format!("Error enlazando reloj en Cranelift: {}", e))?;
    }

    Ok(())
}

fn verificar_imports_soportados(module: &Module, caps: &Capacidades) -> Result<(), String> {
    for imp in module.imports() {
        let soportado = match (imp.module(), imp.name()) {
            ("wasi_snapshot_preview1", "fd_write") => caps.consola,
            ("wasi_snapshot_preview1", "clock_time_get") => caps.tiempo,
            _ => false,
        };
        if !soportado {
            return Err(format!(
                "Import '{}.{}' no soportado todavía en motor Cranelift turbo (usa wasmi por defecto)",
                imp.module(),
                imp.name()
            ));
        }
    }
    Ok(())
}

/// Compila un módulo WASM (crudo o `LXZ1`) a código máquina nativo Cranelift AOT,
/// enlaza sus capacidades `pide` en un sobre `LXA1` y lo comprime en `LXZ1` con Zstd + SHA-256.
pub fn precompilar_aot_lxz1_con_caps(
    wasm_o_lxz1: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
    nivel_zstd: i32,
) -> Result<(Vec<u8>, EstadisticasCompresion), String> {
    let wasm = descomprimir_wasm_si_lxz1(wasm_o_lxz1)?;
    let consume_fuel = limites.max_combustible > 0;
    let engine = construir_engine_cranelift_con_fuel(consume_fuel)?;
    let aot_bytes = engine
        .precompile_module(&wasm)
        .map_err(|e| format!("Error precompilando módulo con Cranelift AOT: {}", e))?;
    let envuelto = envolver_lxa1(&aot_bytes, caps, consume_fuel)?;
    let contenedor = comprimir_lxz1(&envuelto, TipoPayloadLxz::AotCranelift, nivel_zstd)?;
    let stats = EstadisticasCompresion::calcular(aot_bytes.len(), contenedor.len());
    Ok((contenedor, stats))
}

/// Versión simplificada que precompila sin metadatos extra de capacidades (usa capacidades vacías).
pub fn precompilar_aot_lxz1(
    wasm_o_lxz1: &[u8],
    limites: LimitesEjecucion,
    nivel_zstd: i32,
) -> Result<(Vec<u8>, EstadisticasCompresion), String> {
    precompilar_aot_lxz1_con_caps(wasm_o_lxz1, &Capacidades::default(), limites, nivel_zstd)
}

/// Valida integridad SHA-256 de un artefacto `LXZ1` AOT y extrae sus capacidades `pide`.
pub fn inspeccionar_aot_lxz1(contenedor: &[u8]) -> Result<Capacidades, String> {
    let (cab, datos) = descomprimir_lxz1(contenedor)?;
    if cab.tipo != TipoPayloadLxz::AotCranelift {
        return Err(format!(
            "Se esperaba artefacto LXZ1 de tipo AotCranelift, pero contiene {:?}",
            cab.tipo
        ));
    }
    match desenvolver_lxa1(&datos)? {
        Some(sobre) => Ok(sobre.caps),
        None => Err(
            "El artefacto Cranelift AOT no contiene metadatos de capacidades LXA1 verificables"
                .to_string(),
        ),
    }
}

fn cargar_engine_y_modulo(
    payload: &[u8],
    limites: LimitesEjecucion,
) -> Result<(Engine, Module, bool), String> {
    if es_lxz1(payload) {
        let cab = leer_cabecera_lxz1(payload)?;
        match cab.tipo {
            TipoPayloadLxz::Wasm => {
                let (_, wasm) = descomprimir_lxz1(payload)?;
                let consume_fuel = limites.max_combustible > 0;
                let engine = construir_engine_cranelift_con_fuel(consume_fuel)?;
                let module = Module::from_binary(&engine, &wasm)
                    .map_err(|e| format!("Error compilando WASM con Cranelift JIT: {}", e))?;
                Ok((engine, module, consume_fuel))
            }
            TipoPayloadLxz::AotCranelift => {
                let (_, datos) = descomprimir_lxz1(payload)?;
                let (consume_fuel_aot, aot_bytes) = match desenvolver_lxa1(&datos)? {
                    Some(sobre) => (sobre.consume_fuel, sobre.aot_bytes),
                    None => (limites.max_combustible > 0, datos.as_slice()),
                };
                if limites.max_combustible > 0 && !consume_fuel_aot {
                    return Err(
                        "El artefacto AOT fue compilado sin soporte de combustible y no puede ejecutar con --max-pasos activo"
                            .to_string(),
                    );
                }
                let engine = construir_engine_cranelift_con_fuel(consume_fuel_aot)?;
                // SAFETY: `descomprimir_lxz1` ya validó el mágico `LXZ1`, el tipo `AotCranelift`,
                // el tamaño exacto descomprimido y la firma SHA-256 en tiempo constante. Esta ruta
                // solo debe cargar artefactos AOT confiables generados por la misma versión de
                // `wasmtime` y arquitectura del host.
                let module = unsafe { Module::deserialize(&engine, aot_bytes) }
                    .map_err(|e| format!("Error deserializando artefacto Cranelift AOT: {}", e))?;
                Ok((engine, module, consume_fuel_aot))
            }
            TipoPayloadLxz::Generico => Err(
                "El contenedor LXZ1 es de tipo Generico y no es ejecutable en Cranelift"
                    .to_string(),
            ),
        }
    } else {
        let consume_fuel = limites.max_combustible > 0;
        let engine = construir_engine_cranelift_con_fuel(consume_fuel)?;
        let module = Module::from_binary(&engine, payload)
            .map_err(|e| format!("Error compilando módulo WASM con Cranelift JIT: {}", e))?;
        Ok((engine, module, consume_fuel))
    }
}

fn ejecutar_modulo_interno(
    payload: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
    capturar: bool,
) -> Result<Option<String>, String> {
    let (engine, module, consume_fuel) = cargar_engine_y_modulo(payload, limites)?;
    verificar_imports_soportados(&module, caps)?;

    let mut linker = Linker::new(&engine);
    registrar_hostcalls_turbo(&mut linker, caps)?;

    let estado = EstadoTurbo {
        limites: construir_limites_turbo(limites.max_memoria_bytes),
        salida_capturada: capturar.then(Vec::new),
    };
    let mut store = Store::new(&engine, estado);
    store.limiter(|e| &mut e.limites);
    if consume_fuel {
        let fuel = if limites.max_combustible > 0 {
            limites.max_combustible
        } else {
            u64::MAX
        };
        store
            .set_fuel(fuel)
            .map_err(|e| format!("Error configurando combustible en Cranelift: {}", e))?;
    }

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| format!("Error instanciando módulo en Cranelift: {}", e))?;

    let entrada = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .or_else(|_| instance.get_typed_func::<(), ()>(&mut store, "main"))
        .map_err(|e| format!("El módulo no exporta '_start' ni 'main': {}", e))?;

    if let Err(err) = entrada.call(&mut store, ()) {
        if matches!(err.downcast_ref::<Trap>(), Some(Trap::OutOfFuel)) {
            return Err(format!(
                "Límite de pasos agotado en motor Cranelift ({} pasos)",
                limites.max_combustible
            ));
        }
        return Err(format!("Error ejecutando módulo en Cranelift: {}", err));
    }

    if capturar {
        let bytes = store.data_mut().salida_capturada.take().unwrap_or_default();
        let texto = String::from_utf8_lossy(&bytes).into_owned();
        Ok(Some(texto))
    } else {
        Ok(None)
    }
}

pub fn ejecutar_turbo(
    payload: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
) -> Result<(), String> {
    ejecutar_modulo_interno(payload, caps, limites, false)?;
    Ok(())
}

pub fn ejecutar_turbo_capturado(
    payload: &[u8],
    caps: &Capacidades,
    limites: LimitesEjecucion,
) -> Result<String, String> {
    Ok(ejecutar_modulo_interno(payload, caps, limites, true)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compilar_fuente;
    use crate::compresion::NIVEL_ZSTD_DEFECTO;
    use crate::ejecutor::ejecutar_wasm_capturado_con_limites;
    use std::time::Instant;

    #[test]
    fn test_turbo_cranelift_vs_wasmi_y_aot_zstd() {
        let codigo = r#"
pide consola
funcion suma_pesada(n: entero) -> entero {
    sea acc = 0
    sea i = 1
    mientras i <= n {
        acc = (acc + (i * 31) ^ (i * 17)) % 1000000007
        i += 1
    }
    retorna acc
}
muestra suma_pesada(400000)
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar programa Lux");
        let limites = LimitesEjecucion {
            max_memoria_bytes: 32 * 1024 * 1024,
            max_combustible: 500_000_000,
        };

        let t_wasmi = Instant::now();
        let out_wasmi = ejecutar_wasm_capturado_con_limites(&wasm, &caps, vec![], "", limites)
            .expect("wasmi debe ejecutar");
        let dt_wasmi = t_wasmi.elapsed();

        let t_jit = Instant::now();
        let out_jit =
            ejecutar_turbo_capturado(&wasm, &caps, limites).expect("Cranelift JIT debe ejecutar");
        let dt_jit = t_jit.elapsed();

        let (aot_lxz1, stats_aot) =
            precompilar_aot_lxz1_con_caps(&wasm, &caps, limites, NIVEL_ZSTD_DEFECTO)
                .expect("debe precompilar AOT y comprimir con Zstd");
        let caps_rec = inspeccionar_aot_lxz1(&aot_lxz1).expect("debe extraer capacidades LXA1");
        assert_eq!(caps_rec, caps);

        let t_aot = Instant::now();
        let out_aot = ejecutar_turbo_capturado(&aot_lxz1, &caps_rec, limites)
            .expect("Cranelift AOT+Zstd debe ejecutar");
        let dt_aot = t_aot.elapsed();

        assert_eq!(out_wasmi, out_jit);
        assert_eq!(out_wasmi, out_aot);

        let speedup_aot = dt_wasmi.as_secs_f64() / dt_aot.as_secs_f64().max(1e-9);
        println!(
            "[BENCH Lux 400k iter] wasmi={:.2}ms | Cranelift JIT={:.2}ms | Cranelift AOT+Zstd={:.2}ms (speedup AOT: {:.1}x)",
            dt_wasmi.as_secs_f64() * 1000.0,
            dt_jit.as_secs_f64() * 1000.0,
            dt_aot.as_secs_f64() * 1000.0,
            speedup_aot
        );
        println!(
            "[AOT+Zstd] WASM={} B | Cranelift AOT crudo={} B -> LXZ1={} B (ahorro AOT {:.1}%)",
            wasm.len(),
            stats_aot.bytes_originales,
            stats_aot.bytes_comprimidos,
            stats_aot.ahorro_porcentaje
        );
    }

    #[test]
    fn test_turbo_respeta_combustible_y_rechaza_aot_corrupto() {
        let codigo = r#"
pide consola
sea i = 0
mientras i >= 0 {
    i += 1
}
muestra i
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar bucle infinito");
        let limites = LimitesEjecucion {
            max_memoria_bytes: 16 * 1024 * 1024,
            max_combustible: 50_000,
        };
        let err = ejecutar_turbo_capturado(&wasm, &caps, limites).unwrap_err();
        assert!(err.contains("Límite de pasos agotado"), "{}", err);

        let (mut aot_lxz1, _) = precompilar_aot_lxz1(&wasm, limites, 3).unwrap();
        let idx = aot_lxz1.len() - 1;
        aot_lxz1[idx] ^= 0x5A;
        let err_corr = ejecutar_turbo_capturado(&aot_lxz1, &caps, limites).unwrap_err();
        assert!(
            err_corr.contains("SHA-256")
                || err_corr.contains("Zstd")
                || err_corr.contains("Integridad"),
            "{}",
            err_corr
        );
    }
}
