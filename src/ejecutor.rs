use crate::ast::Capacidades;
use crate::red::GestorRed;
use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasmi::{Caller, Config, Engine, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

#[derive(Debug, Clone, Copy)]
pub struct LimitesEjecucion {
    pub max_memoria_bytes: usize,
    pub max_combustible: u64,
}

impl Default for LimitesEjecucion {
    fn default() -> Self {
        Self {
            max_memoria_bytes: 64 * 1024 * 1024, // 64 MiB
            max_combustible: 500_000_000,         // 500M instrucciones WASM
        }
    }
}

impl LimitesEjecucion {
    pub fn desde_entorno() -> Self {
        let mut lim = Self::default();
        if let Ok(v) = env::var("LUX_MAX_MEMORIA_MB") {
            if let Ok(mb) = v.trim().parse::<usize>() {
                lim.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
            }
        }
        if let Ok(v) = env::var("LUX_MAX_PASOS") {
            if let Ok(pasos) = v.trim().parse::<u64>() {
                lim.max_combustible = pasos;
            }
        }
        lim
    }
}

fn construir_limites_store(max_memoria_bytes: usize) -> StoreLimits {
    let mut builder = StoreLimitsBuilder::new();
    if max_memoria_bytes > 0 {
        builder = builder.memory_size(max_memoria_bytes);
    }
    builder.tables(16).instances(16).build()
}

struct EstadoHost {
    args: Vec<String>,
    rutas_archivos: Vec<String>,
    comandos_sistema: Vec<String>,
    vars_entorno: Vec<String>,
    destinos_red: Vec<String>,
    red: GestorRed,
    rutas_base_datos: Vec<String>,
    base_datos_libre: bool,
    bd: crate::bd::GestorBd,
    salida_capturada: Option<Vec<u8>>,
    entrada_simulada: Option<(Vec<u8>, usize)>,
    limites: StoreLimits,
    max_combustible: u64,
}

#[allow(dead_code)]
pub fn ejecutar_wasm(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
) -> Result<(), String> {
    ejecutar_wasm_con_limites(wasm_bytes, caps, args, LimitesEjecucion::desde_entorno())
}

pub fn ejecutar_wasm_con_limites(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    limites: LimitesEjecucion,
) -> Result<(), String> {
    let estado = EstadoHost {
        args,
        rutas_archivos: caps.rutas_archivos.clone(),
        comandos_sistema: caps.comandos_sistema.clone(),
        vars_entorno: caps.vars_entorno.clone(),
        destinos_red: caps.destinos_red.clone(),
        red: GestorRed::default(),
        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        salida_capturada: None,
        entrada_simulada: None,
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
    };
    let _ = ejecutar_interno(wasm_bytes, caps, estado, limites)?;
    Ok(())
}

#[cfg(test)]
pub fn ejecutar_wasm_capturado(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
) -> Result<String, String> {
    ejecutar_wasm_capturado_con_limites(wasm_bytes, caps, args, entrada, LimitesEjecucion::default())
}

pub fn ejecutar_wasm_capturado_con_limites(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
    limites: LimitesEjecucion,
) -> Result<String, String> {
    let estado = EstadoHost {
        args,
        rutas_archivos: caps.rutas_archivos.clone(),
        comandos_sistema: caps.comandos_sistema.clone(),
        vars_entorno: caps.vars_entorno.clone(),
        destinos_red: caps.destinos_red.clone(),
        red: GestorRed::default(),
        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        salida_capturada: Some(Vec::new()),
        entrada_simulada: Some((entrada.as_bytes().to_vec(), 0)),
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
    };
    let out = ejecutar_interno(wasm_bytes, caps, estado, limites)?;
    Ok(String::from_utf8_lossy(&out).to_string())
}

fn ejecutar_interno(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    estado: EstadoHost,
    limites: LimitesEjecucion,
) -> Result<Vec<u8>, String> {
    let mut config = Config::default();
    if limites.max_combustible > 0 {
        config.consume_fuel(true);
    }
    let engine = Engine::new(&config);
    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| format!("Error al cargar módulo WASM: {}", e))?;
    let mut store = Store::new(&engine, estado);
    store.limiter(|estado| &mut estado.limites);
    if limites.max_combustible > 0 {
        store
            .set_fuel(limites.max_combustible)
            .map_err(|e| format!("Error configurando combustible WASM: {}", e))?;
    }
    let mut linker = <Linker<EstadoHost>>::new(&engine);

    // ---- WASI: consola (fd_write) ----
    if caps.consola {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_write",
                |mut caller: Caller<'_, EstadoHost>,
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
                        for i in 0..iovs_len.max(0) as usize {
                            let base = iovs as usize + i * 8;
                            if base + 8 > data.len() {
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
                            if ptr + len <= data.len() {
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
                    let _ = mem.write(&mut caller, nwritten as usize, &escrito.to_le_bytes());
                    0
                },
            )
            .map_err(|e| format!("Error enlazando consola: {}", e))?;
    }

    // ---- WASI: teclado (fd_read) ----
    if caps.teclado {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_read",
                |mut caller: Caller<'_, EstadoHost>,
                 _fd: i32,
                 iovs: i32,
                 iovs_len: i32,
                 nread: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let mut destinos = Vec::new();
                    {
                        let data = mem.data(&caller);
                        for i in 0..iovs_len.max(0) as usize {
                            let base = iovs as usize + i * 8;
                            if base + 8 > data.len() {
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
                            destinos.push((ptr, len));
                        }
                    }

                    let mut total = 0usize;
                    for (ptr, len) in destinos {
                        if len == 0 {
                            continue;
                        }
                        let mut temp = vec![0u8; len];
                        let leidos = if let Some((ref datos, ref mut pos)) =
                            caller.data_mut().entrada_simulada
                        {
                            let disp = datos.len().saturating_sub(*pos);
                            let n = disp.min(len);
                            temp[..n].copy_from_slice(&datos[*pos..*pos + n]);
                            *pos += n;
                            n
                        } else {
                            io::stdin().read(&mut temp).unwrap_or(0)
                        };
                        if leidos > 0 {
                            let _ = mem.write(&mut caller, ptr, &temp[..leidos]);
                            total += leidos;
                        }
                        if leidos < len {
                            break;
                        }
                    }

                    let _ = mem.write(&mut caller, nread as usize, &(total as u32).to_le_bytes());
                    0
                },
            )
            .map_err(|e| format!("Error enlazando teclado: {}", e))?;
    }

    // ---- LUX HOST: archivos ----
    if caps.archivos {
        linker
            .func_wrap(
                "lux",
                "leer_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    match fs::read_to_string(&ruta_segura) {
                        Ok(contenido) => escribir_texto_wasm(&mut caller, &contenido),
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al leer archivo '{}': {}", ruta, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando leer_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    if fs::write(&ruta_segura, cont).is_ok() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "agregar_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let ok = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&ruta_segura)
                        .and_then(|mut f| f.write_all(cont.as_bytes()))
                        .is_ok();
                    if ok {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando agregar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "existe_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    if ruta_segura.exists() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando existe_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "borrar_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let ok = if ruta_segura.is_dir() {
                        fs::remove_dir_all(&ruta_segura).is_ok()
                    } else {
                        fs::remove_file(&ruta_segura).is_ok()
                    };
                    if ok {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando borrar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "crear_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    if fs::create_dir_all(&ruta_segura).is_ok() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando crear_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "listar_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match fs::read_dir(&ruta_segura) {
                        Ok(entradas) => {
                            let mut nombres = Vec::new();
                            for e in entradas.flatten() {
                                nombres.push(e.file_name().to_string_lossy().to_string());
                            }
                            nombres.sort();
                            escribir_lista_textos_wasm(&mut caller, &nombres)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al listar carpeta '{}': {}", ruta, e),
                            );
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando listar_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "leer_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    match fs::read(&ruta_segura) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al leer bytes de '{}': {}", ruta, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando leer_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, datos_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let permitidas = caller.data().rutas_archivos.clone();
                    let ruta_segura = match validar_ruta_archivo(&ruta, &permitidas) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    if fs::write(&ruta_segura, datos).is_ok() {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_bytes: {}", e))?;
    }

    // ---- LUX HOST: sistema ----
    if caps.sistema {
        linker
            .func_wrap(
                "lux",
                "ejecutar_comando",
                |mut caller: Caller<'_, EstadoHost>, prog_ptr: i32, args_ptr: i32| -> i32 {
                    let prog = leer_texto_wasm(&caller, prog_ptr);
                    let permitidos = caller.data().comandos_sistema.clone();
                    if !permitidos.is_empty() && !permitidos.iter().any(|c| c == &prog) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: comando '{}' no autorizado por 'pide sistema'",
                                prog
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    match Command::new(&prog).args(&args).output() {
                        Ok(out) => {
                            let salida = if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            };
                            escribir_texto_wasm(&mut caller, &salida)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al ejecutar comando '{}': {}", prog, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_comando: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ejecutar_shell",
                |mut caller: Caller<'_, EstadoHost>, cmd_ptr: i32| -> i32 {
                    if !caller.data().comandos_sistema.is_empty() {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'ejecutar_shell' no está permitido con 'pide sistema' restringido",
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let cmd = leer_texto_wasm(&caller, cmd_ptr);
                    let res = if cfg!(target_os = "windows") {
                        Command::new("cmd").args(["/C", &cmd]).output()
                    } else {
                        Command::new("sh").args(["-c", &cmd]).output()
                    };
                    match res {
                        Ok(out) => {
                            let salida = if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            };
                            escribir_texto_wasm(&mut caller, &salida)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al ejecutar shell: {}", e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_shell: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "argumentos",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    let args = caller.data().args.clone();
                    escribir_lista_textos_wasm(&mut caller, &args)
                },
            )
            .map_err(|e| format!("Error enlazando argumentos: {}", e))?;
    }

    // ---- LUX HOST: entorno ----
    if caps.entorno {
        linker
            .func_wrap(
                "lux",
                "var_entorno",
                |mut caller: Caller<'_, EstadoHost>, nombre_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let permitidas = caller.data().vars_entorno.clone();
                    if !permitidas.is_empty() && !permitidas.iter().any(|v| v == &nombre) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: variable de entorno '{}' no autorizada por 'pide entorno'",
                                nombre
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let val = env::var(&nombre).unwrap_or_default();
                    escribir_texto_wasm(&mut caller, &val)
                },
            )
            .map_err(|e| format!("Error enlazando var_entorno: {}", e))?;
    }

    // ---- LUX HOST: tiempo ----
    if caps.tiempo {
        linker
            .func_wrap(
                "lux",
                "ahora_ms",
                |_caller: Caller<'_, EstadoHost>| -> i64 {
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0)
                },
            )
            .map_err(|e| format!("Error enlazando ahora_ms: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "dormir",
                |_caller: Caller<'_, EstadoHost>, ms: i64| {
                    if ms > 0 {
                        thread::sleep(Duration::from_millis(ms as u64));
                    }
                },
            )
            .map_err(|e| format!("Error enlazando dormir: {}", e))?;
    }

    // ---- LUX HOST: base_datos (SQLite embebido) ----
    if caps.base_datos {
        linker
            .func_wrap(
                "lux",
                "db_abrir",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i64 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = caller.data().rutas_base_datos.clone();
                    let libre = caller.data().base_datos_libre;
                    match caller.data_mut().bd.abrir(&ruta, &permitidas, libre) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_abrir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i64 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.ejecutar(db_id, &sql, &params) {
                        Ok(n) => n,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.consultar(db_id, &sql, &params) {
                        Ok(json) => escribir_texto_wasm(&mut caller, &json),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar_uno",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.consultar_uno(db_id, &sql, &params) {
                        Ok(fila) => {
                            let pares: Vec<(&str, &str)> =
                                fila.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar_uno: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ultimo_id",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| -> i64 {
                    match caller.data().bd.ultimo_id(db_id) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ultimo_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_iniciar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    if let Err(e) = caller.data_mut().bd.iniciar(db_id) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_iniciar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_confirmar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    if let Err(e) = caller.data_mut().bd.confirmar(db_id) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_confirmar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_revertir",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    if let Err(e) = caller.data_mut().bd.revertir(db_id) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_revertir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_cerrar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    caller.data_mut().bd.cerrar(db_id);
                },
            )
            .map_err(|e| format!("Error enlazando db_cerrar: {}", e))?;
    }

    // ---- LUX HOST: cripto (ring) ----
    if caps.cripto {
        linker
            .func_wrap(
                "lux",
                "sha256",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "sha256_bytes",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&caller, clave_ptr);
                    let msg = leer_bytes_wasm(&caller, msg_ptr);
                    let hex = crate::cripto::hmac_sha256_hex(&clave, &msg);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256_bytes",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&caller, clave_ptr);
                    let msg = leer_bytes_wasm(&caller, msg_ptr);
                    let mac = crate::cripto::hmac_sha256_bytes(&clave, &msg);
                    escribir_bytes_wasm(&mut caller, &mac)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::hex_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hex_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::hex_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando hex_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let b64 = crate::cripto::base64_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::base64_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let b64 = crate::cripto::base64url_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64url_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::base64url_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64url_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "aleatorio_bytes",
                |mut caller: Caller<'_, EstadoHost>, n: i64| -> i32 {
                    match crate::cripto::aleatorio_bytes(n) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando aleatorio_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "uuid_v4",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    match crate::cripto::uuid_v4() {
                        Ok(u) => escribir_texto_wasm(&mut caller, &u),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando uuid_v4: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "comparar_constante",
                |caller: Caller<'_, EstadoHost>, a_ptr: i32, b_ptr: i32| -> i32 {
                    let a = leer_bytes_wasm(&caller, a_ptr);
                    let b = leer_bytes_wasm(&caller, b_ptr);
                    if crate::cripto::comparar_constante(&a, &b) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando comparar_constante: {}", e))?;
    }

    // ---- LUX HOST: red (WebSockets RFC 6455) ----
    if caps.red {
        linker
            .func_wrap(
                "lux",
                "ws_conectar",
                |mut caller: Caller<'_, EstadoHost>, url_ptr: i32| -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.conectar(&url, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ = wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_enviar",
                |mut caller: Caller<'_, EstadoHost>, id: i64, msg_ptr: i32| {
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    if let Err(e) = caller.data_mut().red.enviar_texto(id, &msg) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_recibir",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().red.recibir_texto(id) {
                        Ok(msg) => escribir_texto_wasm(&mut caller, &msg),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_enviar_bytes",
                |mut caller: Caller<'_, EstadoHost>, id: i64, datos_ptr: i32| {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    if let Err(e) = caller.data_mut().red.enviar_bytes(id, &datos) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_enviar_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_recibir_bytes",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().red.recibir_bytes(id) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_recibir_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando ws_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.tcp_escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.tcp_puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.tcp_aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ = wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_conectar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.tcp_conectar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_leer",
                |mut caller: Caller<'_, EstadoHost>, id: i64, max: i64| -> i32 {
                    match caller.data_mut().red.tcp_leer(id, max) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_leer: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_escribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, datos_ptr: i32| -> i64 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    match caller.data_mut().red.tcp_escribir(id, &datos) {
                        Ok(n) => n,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_escribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_timeout",
                |mut caller: Caller<'_, EstadoHost>, id: i64, seg: i64| {
                    if let Err(e) = caller.data_mut().red.tcp_timeout(id, seg) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.tcp_cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando tcp_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_puente",
                |mut caller: Caller<'_, EstadoHost>, id_a: i64, id_b: i64| {
                    if let Err(e) = caller.data_mut().red.tcp_puente(id_a, id_b) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_puente: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_puente_tcp",
                |mut caller: Caller<'_, EstadoHost>, id_ws: i64, id_tcp: i64| {
                    if let Err(e) = caller.data_mut().red.ws_puente_tcp(id_ws, id_tcp) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_puente_tcp: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tls_conectar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.tls_conectar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tls_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tls_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.tls_aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ = wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tls_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_obtener",
                |mut caller: Caller<'_, EstadoHost>, url_ptr: i32| -> i32 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.http_obtener(&url, &permitidos) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_obtener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller
                        .data_mut()
                        .red
                        .http_enviar(&metodo, &url, &cabeceras, &cuerpo, &permitidos)
                    {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = caller.data().destinos_red.clone();
                    match caller.data_mut().red.http_escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.http_puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    match caller.data_mut().red.http_aceptar(srv_id) {
                        Ok(req) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ = wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("id", &req.id),
                                    ("metodo", &req.metodo),
                                    ("ruta", &req.ruta),
                                    ("consulta", &req.consulta),
                                    ("cabeceras", &req.cabeceras_json),
                                    ("cuerpo", &req.cuerpo),
                                    ("ip", &req.ip),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_responder",
                |mut caller: Caller<'_, EstadoHost>,
                 id_ptr: i32,
                 estado: i64,
                 cab_ptr: i32,
                 cuerpo_ptr: i32| {
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    if let Err(e) = caller
                        .data_mut()
                        .red
                        .http_responder(&id, estado, &cabeceras, &cuerpo)
                    {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_responder: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.http_cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando http_cerrar: {}", e))?;

        if caps.archivos {
            linker
                .func_wrap(
                    "lux",
                    "https_escuchar",
                    |mut caller: Caller<'_, EstadoHost>,
                     dir_ptr: i32,
                     cert_ptr: i32,
                     clave_ptr: i32|
                     -> i64 {
                        let dir = leer_texto_wasm(&caller, dir_ptr);
                        let cert = leer_texto_wasm(&caller, cert_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        let permitidos = caller.data().destinos_red.clone();
                        let rutas = caller.data().rutas_archivos.clone();

                        let cert_path = match validar_ruta_archivo(&cert, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let clave_path = match validar_ruta_archivo(&clave, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        match caller.data_mut().red.https_escuchar(
                            &dir,
                            &cert_path,
                            &clave_path,
                            &permitidos,
                        ) {
                            Ok(id) => id,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                -1
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando https_escuchar: {}", e))?;
            linker
                .func_wrap(
                    "lux",
                    "tls_escuchar",
                    |mut caller: Caller<'_, EstadoHost>,
                     dir_ptr: i32,
                     cert_ptr: i32,
                     clave_ptr: i32|
                     -> i64 {
                        let dir = leer_texto_wasm(&caller, dir_ptr);
                        let cert = leer_texto_wasm(&caller, cert_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        let permitidos = caller.data().destinos_red.clone();
                        let rutas = caller.data().rutas_archivos.clone();

                        let cert_path = match validar_ruta_archivo(&cert, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let clave_path = match validar_ruta_archivo(&clave, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        match caller.data_mut().red.tls_escuchar(
                            &dir,
                            &cert_path,
                            &clave_path,
                            &permitidos,
                        ) {
                            Ok(id) => id,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                -1
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando tls_escuchar: {}", e))?;
        }
    }

    let instance = linker
        .instantiate_and_start(&mut store, &module)
        .map_err(|e| format!("Error al instanciar/iniciar WASM (¿permiso faltante?): {}", e))?;

    let start = instance
        .get_typed_func::<(), ()>(&store, "_start")
        .map_err(|e| format!("El módulo WASM no exporta '_start': {}", e))?;

    if let Err(e) = start.call(&mut store, ()) {
        if let Some(msg) = leer_error_no_capturado(&store, &instance) {
            return Err(format!("Error no capturado: {}", msg));
        }
        let detalle = e.to_string();
        if limites.max_combustible > 0 && detalle.to_lowercase().contains("fuel") {
            return Err(format!(
                "Límite de ejecución excedido: se agotó el combustible ({} pasos WASM)",
                limites.max_combustible
            ));
        }
        return Err(format!("Error en tiempo de ejecución: {}", detalle));
    }

    Ok(store.data().salida_capturada.clone().unwrap_or_default())
}

// ======================== SANDBOX DE RUTAS Y ERRORES ========================

fn resolver_ruta_segura(p: &Path) -> Result<PathBuf, String> {
    let cwd = env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|e| format!("no se pudo resolver el directorio actual: {}", e))?;
    let mut cur = if p.is_absolute() { PathBuf::new() } else { cwd };

    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => cur.push(pre.as_os_str()),
            Component::RootDir => cur.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(canon) = fs::canonicalize(&cur) {
                    cur = canon;
                }
                cur.pop();
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if let Ok(meta) = fs::symlink_metadata(&cur) {
                    if meta.file_type().is_symlink() {
                        cur = fs::canonicalize(&cur).map_err(|_| {
                            format!(
                                "permiso denegado: enlace simbólico roto o inaccesible '{}'",
                                p.display()
                            )
                        })?;
                    } else if let Ok(canon) = fs::canonicalize(&cur) {
                        cur = canon;
                    }
                }
            }
        }
    }
    Ok(cur)
}

fn validar_ruta_archivo(ruta: &str, permitidas: &[String]) -> Result<PathBuf, String> {
    if ruta.trim().is_empty() {
        return Err("ruta de archivo vacía".to_string());
    }
    if permitidas.is_empty() {
        return Ok(PathBuf::from(ruta));
    }
    let objetivo = resolver_ruta_segura(Path::new(ruta))?;
    for base in permitidas {
        let base_resuelta = resolver_ruta_segura(Path::new(base))?;
        if objetivo.starts_with(&base_resuelta) {
            return Ok(objetivo);
        }
    }
    Err(format!(
        "permiso denegado: '{}' está fuera de los directorios autorizados ({})",
        ruta,
        permitidas.join(", ")
    ))
}

fn lanzar_error_host(caller: &mut Caller<'_, EstadoHost>, msg: &str) {
    let msg_ptr = escribir_texto_wasm(caller, msg);
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = mem.write(
            &mut *caller,
            ADDR_ERR_MSG as usize,
            &(msg_ptr as u32).to_le_bytes(),
        );
        let _ = mem.write(&mut *caller, ADDR_ERR_FLAG as usize, &1u32.to_le_bytes());
    }
}

fn leer_error_no_capturado(store: &Store<EstadoHost>, instance: &Instance) -> Option<String> {
    let mem = instance.get_memory(store, "memory")?;
    let data = mem.data(store);
    let f = ADDR_ERR_FLAG as usize;
    let m = ADDR_ERR_MSG as usize;
    if m + 4 > data.len() {
        return None;
    }
    let flag = u32::from_le_bytes([data[f], data[f + 1], data[f + 2], data[f + 3]]);
    if flag == 0 {
        return None;
    }
    let ptr = u32::from_le_bytes([data[m], data[m + 1], data[m + 2], data[m + 3]]) as usize;
    if ptr + 4 > data.len() {
        return None;
    }
    let len = u32::from_le_bytes([data[ptr], data[ptr + 1], data[ptr + 2], data[ptr + 3]]) as usize;
    if ptr + 4 + len > data.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&data[ptr + 4..ptr + 4 + len]).to_string())
}

// ======================== PUENTE DE MEMORIA LUX <-> RUST ========================

fn leer_texto_wasm(caller: &Caller<'_, EstadoHost>, ptr: i32) -> String {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return String::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return String::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return String::new();
    }
    String::from_utf8_lossy(&data[p + 4..p + 4 + len]).to_string()
}

fn escribir_texto_wasm(caller: &mut Caller<'_, EstadoHost>, s: &str) -> i32 {
    escribir_bytes_wasm(caller, s.as_bytes())
}

fn leer_bytes_wasm(caller: &Caller<'_, EstadoHost>, ptr: i32) -> Vec<u8> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return Vec::new();
    }
    data[p + 4..p + 4 + len].to_vec()
}

fn escribir_bytes_wasm(caller: &mut Caller<'_, EstadoHost>, bytes: &[u8]) -> i32 {
    let total = 4 + bytes.len() as i32;
    let Ok(alloc) = caller
        .get_export("__lux_alloc")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return ADDR_EMPTY_STR;
    };
    let Ok(ptr) = alloc.call(&mut *caller, total) else {
        return ADDR_EMPTY_STR;
    };
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = mem.write(
            &mut *caller,
            ptr as usize,
            &(bytes.len() as u32).to_le_bytes(),
        );
        let _ = mem.write(&mut *caller, (ptr + 4) as usize, bytes);
    }
    ptr
}

fn leer_lista_textos_wasm(caller: &Caller<'_, EstadoHost>, hdr: i32) -> Vec<String> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(caller);
    let h = hdr as usize;
    if h + 12 > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[h], data[h + 1], data[h + 2], data[h + 3]]) as usize;
    let data_ptr =
        u32::from_le_bytes([data[h + 8], data[h + 9], data[h + 10], data[h + 11]]) as usize;
    let mut ptrs = Vec::with_capacity(len);
    for i in 0..len {
        let off = data_ptr + i * 8;
        if off + 8 > data.len() {
            break;
        }
        let val = u64::from_le_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]);
        ptrs.push(val as i32);
    }
    ptrs.into_iter()
        .map(|p| leer_texto_wasm(caller, p))
        .collect()
}

fn escribir_lista_textos_wasm(caller: &mut Caller<'_, EstadoHost>, items: &[String]) -> i32 {
    let init_cap = std::cmp::max(4, items.len() as i32);
    let Ok(list_new) = caller
        .get_export("__lux_list_new")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(list_push) = caller
        .get_export("__lux_list_push")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<(i32, i64), ()>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(hdr) = list_new.call(&mut *caller, init_cap) else {
        return 0;
    };
    for item in items {
        let s_ptr = escribir_texto_wasm(caller, item);
        let _ = list_push.call(&mut *caller, (hdr, (s_ptr as u32) as i64));
    }
    hdr
}

fn leer_mapa_textos_wasm(caller: &Caller<'_, EstadoHost>, hdr_ptr: i32) -> Vec<(String, String)> {
    let mut pares = Vec::new();
    if hdr_ptr <= 0 {
        return pares;
    }
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return pares;
    };
    let data = mem.data(caller);
    let p = hdr_ptr as usize;
    if p + 20 > data.len() {
        return pares;
    }
    let cap = u32::from_le_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]]) as usize;
    let keys_ptr =
        u32::from_le_bytes([data[p + 8], data[p + 9], data[p + 10], data[p + 11]]) as usize;
    let vals_ptr =
        u32::from_le_bytes([data[p + 12], data[p + 13], data[p + 14], data[p + 15]]) as usize;

    if cap == 0 || cap > 65_536 {
        return pares;
    }
    if keys_ptr.saturating_add(cap * 4) > data.len()
        || vals_ptr.saturating_add(cap * 8) > data.len()
    {
        return pares;
    }

    let mut ptrs = Vec::new();
    for i in 0..cap {
        let kp = keys_ptr + i * 4;
        let k_ptr = i32::from_le_bytes([data[kp], data[kp + 1], data[kp + 2], data[kp + 3]]);
        if k_ptr != 0 && k_ptr != 1 {
            let vp = vals_ptr + i * 8;
            let v_raw = i64::from_le_bytes([
                data[vp],
                data[vp + 1],
                data[vp + 2],
                data[vp + 3],
                data[vp + 4],
                data[vp + 5],
                data[vp + 6],
                data[vp + 7],
            ]);
            ptrs.push((k_ptr, (v_raw as u32) as i32));
        }
    }

    for (k_ptr, v_ptr) in ptrs {
        let k = leer_texto_wasm(caller, k_ptr);
        let v = leer_texto_wasm(caller, v_ptr);
        pares.push((k, v));
    }
    pares
}

fn escribir_mapa_textos_wasm(
    caller: &mut Caller<'_, EstadoHost>,
    pares: &[(&str, &str)],
) -> i32 {
    let init_cap = std::cmp::max(8, (pares.len() * 2) as i32);
    let Ok(map_new) = caller
        .get_export("__lux_map_new")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(map_set) = caller
        .get_export("__lux_map_set")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<(i32, i32, i64), ()>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(hdr) = map_new.call(&mut *caller, init_cap) else {
        return 0;
    };
    for (k, v) in pares {
        let k_ptr = escribir_texto_wasm(caller, k);
        let v_ptr = escribir_texto_wasm(caller, v);
        let _ = map_set.call(&mut *caller, (hdr, k_ptr, (v_ptr as u32) as i64));
    }
    hdr
}
