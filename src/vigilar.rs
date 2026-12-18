use crate::{ast, diagnostico, ejecutor, manifiesto, parser, sanar, servicio};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const DEFAULT_ESPERA_MS: u64 = 250;
pub const DEFAULT_INTERVALO_MS: u64 = 200;
pub const DEFAULT_GRACIA_APAGADO_MS: u64 = 1_500;
pub const DEFAULT_MAX_SANACIONES: usize = 3;
pub const DEFAULT_COOLDOWN_SEG: u64 = 5;

#[cfg(unix)]
static SENAL_TERMINAR: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn manejador_terminar(_sig: libc::c_int) {
    SENAL_TERMINAR.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
struct GuardiaSenales {
    prev_int: libc::sigaction,
    prev_term: libc::sigaction,
}

#[cfg(unix)]
impl GuardiaSenales {
    fn instalar() -> Result<Self, String> {
        SENAL_TERMINAR.store(false, Ordering::SeqCst);
        // SAFETY: libc::sigaction es POD (zeroed seguro), manejador_terminar es async-signal-safe
        // y prev_int/prev_term son punteros válidos en stack restaurados en Drop.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = manejador_terminar as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = libc::SA_RESTART;

            let mut prev_int: libc::sigaction = std::mem::zeroed();
            let mut prev_term: libc::sigaction = std::mem::zeroed();

            if libc::sigaction(libc::SIGINT, &sa, &mut prev_int) != 0 {
                return Err(format!(
                    "No se pudo instalar manejador SIGINT: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if libc::sigaction(libc::SIGTERM, &sa, &mut prev_term) != 0 {
                let _ = libc::sigaction(libc::SIGINT, &prev_int, std::ptr::null_mut());
                return Err(format!(
                    "No se pudo instalar manejador SIGTERM: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self {
                prev_int,
                prev_term,
            })
        }
    }
}

#[cfg(unix)]
impl Drop for GuardiaSenales {
    fn drop(&mut self) {
        // SAFETY: prev_int y prev_term fueron inicializados por sigaction() en instalar();
        // null_mut() es válido para oldact según POSIX.
        unsafe {
            let _ = libc::sigaction(libc::SIGINT, &self.prev_int, std::ptr::null_mut());
            let _ = libc::sigaction(libc::SIGTERM, &self.prev_term, std::ptr::null_mut());
        }
    }
}

#[cfg(not(unix))]
struct GuardiaSenales;

#[cfg(not(unix))]
impl GuardiaSenales {
    fn instalar() -> Result<Self, String> {
        Ok(Self)
    }
}

fn senal_terminar_activa() -> bool {
    #[cfg(unix)]
    {
        SENAL_TERMINAR.load(Ordering::SeqCst)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn debe_terminar(bandera_externa: Option<&AtomicBool>) -> bool {
    senal_terminar_activa() || bandera_externa.is_some_and(|b| b.load(Ordering::SeqCst))
}

#[cfg(unix)]
fn aislar_grupo_proceso(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn aislar_grupo_proceso(_cmd: &mut Command) {}

#[cfg(unix)]
fn enviar_senal_proceso(pid: u32, sig: libc::c_int, grupo: bool) {
    if let Ok(pid_t) = libc::pid_t::try_from(pid) {
        if pid_t > 0 {
            // SAFETY: pid_t > 0 evita kill(0) y kill(-1); POSIX define kill(-pid_t, sig) para el grupo.
            unsafe {
                if grupo {
                    let rc = libc::kill(-pid_t, sig);
                    if rc != 0 {
                        let _ = libc::kill(pid_t, sig);
                    }
                } else {
                    let _ = libc::kill(pid_t, sig);
                }
            }
        }
    }
}

pub fn detener_proceso_hijo(child: &mut Child, gracia_ms: u64) {
    #[cfg(unix)]
    {
        if matches!(child.try_wait(), Ok(None)) {
            let pid = child.id();
            enviar_senal_proceso(pid, libc::SIGTERM, true);
            let limite = Instant::now() + Duration::from_millis(gracia_ms);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => {
                        if Instant::now() >= limite {
                            enviar_senal_proceso(pid, libc::SIGKILL, true);
                            enviar_senal_proceso(pid, libc::SIGKILL, false);
                            let _ = child.wait();
                            return;
                        }
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => return,
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = gracia_ms;
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct GuardiaProcesoActivo {
    child: Option<Child>,
}

impl GuardiaProcesoActivo {
    fn vacio() -> Self {
        Self { child: None }
    }

    fn reemplazar(&mut self, nuevo: Child) {
        self.detener();
        self.child = Some(nuevo);
    }

    fn detener(&mut self) {
        if let Some(mut c) = self.child.take() {
            detener_proceso_hijo(&mut c, DEFAULT_GRACIA_APAGADO_MS);
        }
    }

    fn recolectar_si_termino(&mut self) -> Option<ExitStatus> {
        let c = self.child.as_mut()?;
        match c.try_wait() {
            Ok(Some(st)) => {
                self.child = None;
                Some(st)
            }
            _ => None,
        }
    }
}

impl Drop for GuardiaProcesoActivo {
    fn drop(&mut self) {
        self.detener();
    }
}

#[derive(Debug, Clone)]
pub enum ModoVigilar {
    HotSwap {
        archivo: String,
        prog_args: Vec<String>,
        limites: ejecutor::LimitesEjecucion,
        auto_sanar: bool,
        max_sanaciones: usize,
        cooldown_seg: u64,
        cfg_sanar: sanar::ConfigSanar,
    },
    Reiniciar {
        archivo: String,
        prog_args: Vec<String>,
    },
    Probar {
        ruta: String,
        filtro: Option<String>,
    },
    Servicio {
        manifiesto: Option<String>,
        perfil: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ConfigVigilar {
    pub modo: ModoVigilar,
    pub espera_ms: u64,
    pub intervalo_ms: u64,
    pub limpiar: bool,
    pub bandera_parada: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone)]
pub enum AccionCliVigilar {
    Ayuda,
    Ejecutar(Box<ConfigVigilar>),
}

pub fn mostrar_ayuda_vigilar() {
    println!(
        "Uso:\n\
           lux vigilar <archivo.lux> [--auto-sanar] [--espera-ms N] [--intervalo-ms N] [--limpiar] [args...]\n\
           lux vigilar --reiniciar <archivo.lux> [--espera-ms N] [--intervalo-ms N] [--limpiar] [-- <args>...]\n\
           lux vigilar --probar [ruta] [--filtro <txt>] [--espera-ms N] [--intervalo-ms N] [--limpiar]\n\
           lux vigilar --servicio [--manifiesto <lux.toml>] [--perfil <nombre>] [--espera-ms N] [--intervalo-ms N] [--limpiar]\n\n\
         Modos:\n\
           (por defecto)       Hot-Swap en proceso (preserva EstadoHost, recarga_pendiente() y sockets)\n\
           --reiniciar         Reinicio completo por subproceso con aislamiento de grupo de procesos Unix\n\
           --probar            Ejecuta 'lux probar' al inicio y ante cambios en archivos .lux\n\
           --servicio          Vigila lux.toml, .env y .lux; verifica y recarga servicios en verde\n\n\
         Opciones comunes:\n\
           --espera-ms <N>     Tiempo de debounce tras cambios en ms (por defecto: {})\n\
           --intervalo-ms <N>  Intervalo de sondeo en ms (por defecto: {})\n\
           --limpiar           Limpia la pantalla ANSI antes de cada ciclo (solo si stdout es TTY)\n\n\
         Opciones de Hot-Swap / Inmunidad:\n\
           --auto-sanar        Activa auto-sanación verificada con Caja Negra ante fallos en caliente\n\
           --max-sanaciones N  Máximo de auto-sanaciones (por defecto: {})\n\
           --cooldown <seg>    Enfriamiento entre auto-sanaciones en segundos (por defecto: {})\n\
           --endpoint <url>    Endpoint OpenAI-compatible para --auto-sanar\n\
           --modelo <nombre>   Modelo LLM para --auto-sanar\n\
           --api-key <valor>   Clave API para --auto-sanar\n\
           --intentos <N>      Máximo de intentos por fallo para --auto-sanar\n\
           --max-memoria <MB>  Límite de memoria WASM en MB\n\
           --max-pasos <N>     Límite de combustible WASM (alias: --max-combustible)\n\n\
         Opciones específicas:\n\
           --filtro <txt>      Filtra pruebas 'prueba_*' (solo junto con --probar)\n\
           --manifiesto <ruta> Ruta a lux.toml (solo junto con --servicio)\n\
           --perfil <nombre>   Perfil de lux.toml a verificar (solo junto con --servicio)",
        DEFAULT_ESPERA_MS, DEFAULT_INTERVALO_MS, DEFAULT_MAX_SANACIONES, DEFAULT_COOLDOWN_SEG
    );
}

fn leer_valor_opcion(args: &[String], idx: usize, opcion: &str) -> Result<String, String> {
    args.get(idx + 1)
        .cloned()
        .ok_or_else(|| format!("Falta el valor tras {}", opcion))
}

fn parsear_u64_opcion(args: &[String], idx: usize, opcion: &str) -> Result<u64, String> {
    let val = leer_valor_opcion(args, idx, opcion)?;
    val.parse::<u64>()
        .map_err(|_| format!("Valor inválido para {}: '{}'", opcion, val))
}

fn parsear_usize_opcion(args: &[String], idx: usize, opcion: &str) -> Result<usize, String> {
    let val = leer_valor_opcion(args, idx, opcion)?;
    val.parse::<usize>()
        .map_err(|_| format!("Valor inválido para {}: '{}'", opcion, val))
}

pub fn parsear_args_vigilar(args: &[String]) -> Result<AccionCliVigilar, String> {
    let mut modo_reiniciar = false;
    let mut modo_probar = false;
    let mut modo_servicio = false;

    let mut espera_ms = DEFAULT_ESPERA_MS;
    let mut intervalo_ms = DEFAULT_INTERVALO_MS;
    let mut limpiar = false;

    let mut filtro: Option<String> = None;
    let mut manifiesto: Option<String> = None;
    let mut perfil: Option<String> = None;

    let mut auto_sanar = false;
    let mut uso_opciones_sanar = false;
    let mut uso_limites_wasm = false;
    let mut max_sanaciones: usize = DEFAULT_MAX_SANACIONES;
    let mut cooldown_seg: u64 = DEFAULT_COOLDOWN_SEG;
    let mut cfg_sanar = sanar::ConfigSanar::default();
    let mut limites = ejecutor::LimitesEjecucion::desde_entorno();

    let mut posicionales: Vec<String> = Vec::new();
    let mut prog_args_tras_guion: Vec<String> = Vec::new();
    let mut vio_doble_guion = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => return Ok(AccionCliVigilar::Ayuda),
            "--reiniciar" => {
                modo_reiniciar = true;
                i += 1;
            }
            "--probar" => {
                modo_probar = true;
                i += 1;
            }
            "--servicio" => {
                modo_servicio = true;
                i += 1;
            }
            "--limpiar" => {
                limpiar = true;
                i += 1;
            }
            "--espera-ms" => {
                espera_ms = parsear_u64_opcion(args, i, "--espera-ms")?;
                i += 2;
            }
            "--intervalo-ms" => {
                intervalo_ms = parsear_u64_opcion(args, i, "--intervalo-ms")?;
                if intervalo_ms == 0 {
                    return Err("--intervalo-ms debe ser mayor que 0".to_string());
                }
                i += 2;
            }
            "--filtro" | "-f" => {
                filtro = Some(leer_valor_opcion(args, i, "--filtro")?);
                i += 2;
            }
            "--manifiesto" => {
                manifiesto = Some(leer_valor_opcion(args, i, "--manifiesto")?);
                i += 2;
            }
            "--perfil" => {
                perfil = Some(leer_valor_opcion(args, i, "--perfil")?);
                i += 2;
            }
            "--auto-sanar" => {
                auto_sanar = true;
                uso_opciones_sanar = true;
                i += 1;
            }
            "--max-sanaciones" => {
                max_sanaciones = parsear_usize_opcion(args, i, "--max-sanaciones")?;
                uso_opciones_sanar = true;
                i += 2;
            }
            "--cooldown" => {
                cooldown_seg = parsear_u64_opcion(args, i, "--cooldown")?;
                uso_opciones_sanar = true;
                i += 2;
            }
            "--endpoint" => {
                cfg_sanar.endpoint = leer_valor_opcion(args, i, "--endpoint")?;
                uso_opciones_sanar = true;
                i += 2;
            }
            "--modelo" => {
                cfg_sanar.modelo = leer_valor_opcion(args, i, "--modelo")?;
                uso_opciones_sanar = true;
                i += 2;
            }
            "--api-key" => {
                cfg_sanar.api_key = Some(leer_valor_opcion(args, i, "--api-key")?);
                uso_opciones_sanar = true;
                i += 2;
            }
            "--intentos" => {
                cfg_sanar.max_intentos = parsear_usize_opcion(args, i, "--intentos")?;
                uso_opciones_sanar = true;
                i += 2;
            }
            "--max-memoria" => {
                let val = leer_valor_opcion(args, i, "--max-memoria")?;
                let mb = ejecutor::parsear_max_memoria_mb(&val, "--max-memoria")?;
                limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                uso_limites_wasm = true;
                i += 2;
            }
            "--max-pasos" | "--max-combustible" => {
                let val = leer_valor_opcion(args, i, "--max-pasos")?;
                limites.max_combustible = ejecutor::parsear_max_pasos(&val, "--max-pasos")?;
                uso_limites_wasm = true;
                i += 2;
            }
            "--" => {
                vio_doble_guion = true;
                prog_args_tras_guion = args[i + 1..].to_vec();
                break;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opción desconocida para 'lux vigilar': '{}'", arg));
            }
            arg => {
                posicionales.push(arg.to_string());
                i += 1;
            }
        }
    }

    let modos_activos =
        usize::from(modo_reiniciar) + usize::from(modo_probar) + usize::from(modo_servicio);
    if modos_activos > 1 {
        return Err(
            "No se pueden combinar '--reiniciar', '--probar' y '--servicio' al mismo tiempo"
                .to_string(),
        );
    }

    let modo = if modo_probar {
        if uso_opciones_sanar || uso_limites_wasm {
            return Err(
                "Las opciones de Hot-Swap/Inmunidad (--auto-sanar, --max-memoria, etc.) no son válidas junto con '--probar'"
                    .to_string(),
            );
        }
        if manifiesto.is_some() || perfil.is_some() {
            return Err(
                "'--manifiesto' y '--perfil' solo son válidos junto con '--servicio'".to_string(),
            );
        }
        if vio_doble_guion {
            return Err("'-- <args>' no es válido junto con '--probar'".to_string());
        }
        if posicionales.len() > 1 {
            return Err(format!(
                "Argumento posicional inesperado en 'lux vigilar --probar': '{}'",
                posicionales[1]
            ));
        }
        ModoVigilar::Probar {
            ruta: posicionales
                .into_iter()
                .next()
                .unwrap_or_else(|| ".".to_string()),
            filtro,
        }
    } else if modo_servicio {
        if uso_opciones_sanar || uso_limites_wasm {
            return Err(
                "Las opciones de Hot-Swap/Inmunidad (--auto-sanar, --max-memoria, etc.) no son válidas junto con '--servicio'"
                    .to_string(),
            );
        }
        if filtro.is_some() {
            return Err("'--filtro' solo es válido junto con '--probar'".to_string());
        }
        if vio_doble_guion {
            return Err("'-- <args>' no es válido junto con '--servicio'".to_string());
        }
        if !posicionales.is_empty() {
            return Err(format!(
                "El modo '--servicio' no acepta archivo posicional ('{}'); usa '--manifiesto <ruta>'",
                posicionales[0]
            ));
        }
        ModoVigilar::Servicio { manifiesto, perfil }
    } else if modo_reiniciar {
        if uso_opciones_sanar || uso_limites_wasm {
            return Err(
                "No se pueden combinar '--reiniciar' con '--auto-sanar' u opciones de Hot-Swap en proceso"
                    .to_string(),
            );
        }
        if filtro.is_some() {
            return Err("'--filtro' solo es válido junto con '--probar'".to_string());
        }
        if manifiesto.is_some() || perfil.is_some() {
            return Err(
                "'--manifiesto' y '--perfil' solo son válidos junto con '--servicio'".to_string(),
            );
        }
        if posicionales.is_empty() {
            return Err(
                "Indica un archivo .lux tras '--reiniciar' (ej: lux vigilar --reiniciar app.lux)"
                    .to_string(),
            );
        }
        if posicionales.len() > 1 {
            return Err(format!(
                "Argumento inesperado '{}' en '--reiniciar' (usa '-- <args...>' para pasar argumentos al programa)",
                posicionales[1]
            ));
        }
        ModoVigilar::Reiniciar {
            archivo: posicionales.into_iter().next().unwrap(),
            prog_args: prog_args_tras_guion,
        }
    } else {
        if filtro.is_some() {
            return Err("'--filtro' solo es válido junto con '--probar'".to_string());
        }
        if manifiesto.is_some() || perfil.is_some() {
            return Err(
                "'--manifiesto' y '--perfil' solo son válidos junto con '--servicio'".to_string(),
            );
        }
        if posicionales.is_empty() {
            return Err(
                "Indica un archivo .lux para vigilar (ej: lux vigilar [--auto-sanar] servidor.lux) o usa --reiniciar / --probar / --servicio"
                    .to_string(),
            );
        }
        let mut iter = posicionales.into_iter();
        let archivo = iter.next().unwrap();
        let mut prog_args: Vec<String> = iter.collect();
        prog_args.extend(prog_args_tras_guion);
        cfg_sanar.limites = limites;
        ModoVigilar::HotSwap {
            archivo,
            prog_args,
            limites,
            auto_sanar,
            max_sanaciones,
            cooldown_seg,
            cfg_sanar,
        }
    };

    Ok(AccionCliVigilar::Ejecutar(Box::new(ConfigVigilar {
        modo,
        espera_ms,
        intervalo_ms,
        limpiar,
        bandera_parada: None,
    })))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetadatoArchivo {
    pub tamano: u64,
    pub mtime_ns: u128,
}

pub type Instantanea = BTreeMap<PathBuf, MetadatoArchivo>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoCambio {
    Creado,
    Modificado,
    Eliminado,
}

impl TipoCambio {
    fn etiqueta(self) -> &'static str {
        match self {
            Self::Creado => "creado",
            Self::Modificado => "modificado",
            Self::Eliminado => "eliminado",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CambioArchivo {
    pub ruta: PathBuf,
    pub tipo: TipoCambio,
}

pub fn debe_ignorar_componente_dir(nombre: &str) -> bool {
    matches!(nombre, ".git" | "target" | ".lux" | "node_modules")
}

pub fn debe_ignorar_archivo(nombre: &str) -> bool {
    if nombre.ends_with('~') {
        return true;
    }
    let lower = nombre.to_ascii_lowercase();
    lower.ends_with(".wasm")
        || lower.ends_with(".luxrec")
        || lower.ends_with(".swp")
        || lower.ends_with(".tmp")
}

pub fn debe_ignorar_ruta(ruta: &Path) -> bool {
    for comp in ruta.components() {
        if let Component::Normal(seg) = comp {
            if debe_ignorar_componente_dir(&seg.to_string_lossy()) {
                return true;
            }
        }
    }
    ruta.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(debe_ignorar_archivo)
}

fn normalizar_lexica(ruta: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in ruta.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_) | Component::ParentDir)
                ) {
                    out.pop();
                } else if !out.is_absolute() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn resolver_desde_base(base: &Path, ruta: &Path) -> PathBuf {
    if ruta.is_absolute() {
        normalizar_lexica(ruta)
    } else {
        normalizar_lexica(&base.join(ruta))
    }
}

fn es_archivo_lux(ruta: &Path) -> bool {
    ruta.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lux"))
}

pub fn recolectar_rutas_en_directorio(dir: &Path, filtro_ext: Option<&str>) -> Vec<PathBuf> {
    let mut out = BTreeSet::new();
    recolectar_dir_rec(dir, filtro_ext, &mut out);
    out.into_iter().collect()
}

fn recolectar_dir_rec(dir: &Path, filtro_ext: Option<&str>, out: &mut BTreeSet<PathBuf>) {
    let Ok(entradas) = fs::read_dir(dir) else {
        return;
    };
    for entrada in entradas.flatten() {
        let path = entrada.path();
        let nombre = entrada.file_name();
        let nombre_str = nombre.to_string_lossy();
        let Ok(ft) = entrada.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if debe_ignorar_componente_dir(&nombre_str) {
                continue;
            }
            recolectar_dir_rec(&path, filtro_ext, out);
        } else if ft.is_file() || (ft.is_symlink() && path.is_file()) {
            if debe_ignorar_archivo(&nombre_str) {
                continue;
            }
            if let Some(ext) = filtro_ext {
                let coincide = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext));
                if !coincide {
                    continue;
                }
            }
            out.insert(normalizar_lexica(&path));
        }
    }
}

fn descubrir_dependencias_lux(entrada: &Path, conocidas: &[PathBuf]) -> Vec<PathBuf> {
    let mut descubiertas = BTreeSet::new();
    let mut visitadas = HashSet::new();
    let mut cola = vec![normalizar_lexica(entrada)];

    while let Some(actual) = cola.pop() {
        if !visitadas.insert(actual.clone()) {
            continue;
        }
        let Ok(codigo) = fs::read_to_string(&actual) else {
            continue;
        };
        let Ok(prog) = parser::parsear(&codigo) else {
            continue;
        };
        let dir_base = actual
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        for sent in prog.sentencias {
            if let ast::Sentencia::Importar { ruta, .. } = sent {
                let dep = resolver_desde_base(dir_base, Path::new(&ruta));
                if !debe_ignorar_ruta(&dep) {
                    descubiertas.insert(dep.clone());
                    cola.push(dep);
                }
            }
        }
    }

    if descubiertas.is_empty() && !conocidas.is_empty() {
        return conocidas.to_vec();
    }
    for p in conocidas {
        if p.exists() && !debe_ignorar_ruta(p) {
            descubiertas.insert(p.clone());
        }
    }
    descubiertas.into_iter().collect()
}

pub fn tomar_instantanea(rutas: &[PathBuf]) -> Instantanea {
    let mut snap = Instantanea::new();
    for ruta in rutas {
        if let Ok(meta) = fs::metadata(ruta) {
            if meta.is_file() {
                let mtime_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                snap.insert(
                    ruta.clone(),
                    MetadatoArchivo {
                        tamano: meta.len(),
                        mtime_ns,
                    },
                );
            }
        }
    }
    snap
}

pub fn comparar_instantaneas(anterior: &Instantanea, actual: &Instantanea) -> Vec<CambioArchivo> {
    let mut cambios = Vec::new();
    for (ruta, meta_ant) in anterior {
        match actual.get(ruta) {
            None => cambios.push(CambioArchivo {
                ruta: ruta.clone(),
                tipo: TipoCambio::Eliminado,
            }),
            Some(meta_act) if meta_act != meta_ant => cambios.push(CambioArchivo {
                ruta: ruta.clone(),
                tipo: TipoCambio::Modificado,
            }),
            Some(_) => {}
        }
    }
    for ruta in actual.keys() {
        if !anterior.contains_key(ruta) {
            cambios.push(CambioArchivo {
                ruta: ruta.clone(),
                tipo: TipoCambio::Creado,
            });
        }
    }
    cambios.sort_by(|a, b| a.ruta.cmp(&b.ruta));
    cambios
}

pub fn formatear_resumen_cambios(cambios: &[CambioArchivo], base: Option<&Path>) -> String {
    if cambios.is_empty() {
        return "Sin cambios".to_string();
    }
    let mostrar_ruta = |p: &Path| -> String {
        if let Some(b) = base {
            if let Ok(rel) = p.strip_prefix(b) {
                if !rel.as_os_str().is_empty() {
                    return rel.display().to_string();
                }
            }
        }
        p.file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| p.display().to_string())
    };
    let mut partes = Vec::new();
    for c in cambios.iter().take(3) {
        partes.push(format!("{} {}", c.tipo.etiqueta(), mostrar_ruta(&c.ruta)));
    }
    if cambios.len() > 3 {
        format!(
            "Cambio detectado: {} (+{} más)",
            partes.join(", "),
            cambios.len() - 3
        )
    } else {
        format!("Cambio detectado: {}", partes.join(", "))
    }
}

#[derive(Debug, Clone)]
pub struct Debouncer {
    espera: Duration,
    pendientes: BTreeMap<PathBuf, TipoCambio>,
    ultimo_cambio_en: Option<Instant>,
}

impl Debouncer {
    pub fn nuevo(espera: Duration) -> Self {
        Self {
            espera,
            pendientes: BTreeMap::new(),
            ultimo_cambio_en: None,
        }
    }

    pub fn registrar(&mut self, cambios: Vec<CambioArchivo>, ahora: Instant) {
        if cambios.is_empty() {
            return;
        }
        for c in cambios {
            let combinado = match (self.pendientes.get(&c.ruta).copied(), c.tipo) {
                (Some(TipoCambio::Creado), TipoCambio::Modificado) => Some(TipoCambio::Creado),
                (Some(TipoCambio::Creado), TipoCambio::Eliminado) => None,
                (Some(TipoCambio::Eliminado), TipoCambio::Creado) => Some(TipoCambio::Modificado),
                (_, nuevo) => Some(nuevo),
            };
            if let Some(tipo) = combinado {
                self.pendientes.insert(c.ruta, tipo);
            } else {
                self.pendientes.remove(&c.ruta);
            }
        }
        if self.pendientes.is_empty() {
            self.ultimo_cambio_en = None;
        } else {
            self.ultimo_cambio_en = Some(ahora);
        }
    }

    pub fn listo(&self, ahora: Instant) -> bool {
        !self.pendientes.is_empty()
            && self
                .ultimo_cambio_en
                .is_some_and(|t| ahora.saturating_duration_since(t) >= self.espera)
    }

    pub fn tomar_cambios(&mut self, ahora: Instant) -> Option<Vec<CambioArchivo>> {
        if !self.listo(ahora) {
            return None;
        }
        self.ultimo_cambio_en = None;
        let out = std::mem::take(&mut self.pendientes)
            .into_iter()
            .map(|(ruta, tipo)| CambioArchivo { ruta, tipo })
            .collect();
        Some(out)
    }

    pub fn tiempo_restante(&self, ahora: Instant) -> Option<Duration> {
        let t = self.ultimo_cambio_en?;
        if self.pendientes.is_empty() {
            return None;
        }
        let transcurrido = ahora.saturating_duration_since(t);
        Some(self.espera.saturating_sub(transcurrido))
    }
}

fn limpiar_pantalla_si_tty() {
    if std::io::stdout().is_terminal() && !matches!(env::var("TERM").ok().as_deref(), Some("dumb"))
    {
        print!("\x1b[2J\x1b[H");
        let _ = std::io::stdout().flush();
    }
}

fn esperar_con_parada(
    duracion: Duration,
    bandera_externa: Option<&AtomicBool>,
    bandera_hilo: Option<&AtomicBool>,
) {
    let fin = Instant::now() + duracion;
    while !debe_terminar(bandera_externa) && !bandera_hilo.is_some_and(|b| b.load(Ordering::SeqCst))
    {
        let ahora = Instant::now();
        if ahora >= fin {
            break;
        }
        let chunk = (fin - ahora).min(Duration::from_millis(25));
        thread::sleep(chunk);
    }
}

fn calcular_espera_ciclo(intervalo: Duration, debouncer: &Debouncer) -> Duration {
    match debouncer.tiempo_restante(Instant::now()) {
        Some(rest) if rest > Duration::ZERO => intervalo.min(rest),
        Some(_) => Duration::from_millis(1),
        None => intervalo,
    }
}

fn resolver_rutas_base_archivo(archivo: &str) -> Result<(PathBuf, PathBuf), String> {
    let ruta_orig = Path::new(archivo);
    if !ruta_orig.exists() {
        return Err(format!("No existe el archivo '{}'", archivo));
    }
    if !ruta_orig.is_file() {
        return Err(format!("'{}' no es un archivo regular", archivo));
    }
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cwd_canon = fs::canonicalize(&cwd).unwrap_or(cwd);
    let archivo_abs =
        fs::canonicalize(ruta_orig).unwrap_or_else(|_| resolver_desde_base(&cwd_canon, ruta_orig));
    let dir_base = archivo_abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(cwd_canon.as_path())
        .to_path_buf();
    Ok((archivo_abs, dir_base))
}

fn rutas_modo_archivo(
    archivo_abs: &Path,
    dir_base: &Path,
    deps_previas: &mut Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut conjunto: BTreeSet<PathBuf> = recolectar_rutas_en_directorio(dir_base, Some("lux"))
        .into_iter()
        .collect();
    if !debe_ignorar_ruta(archivo_abs) {
        conjunto.insert(archivo_abs.to_path_buf());
    }
    let deps = descubrir_dependencias_lux(archivo_abs, deps_previas);
    *deps_previas = deps.clone();
    for d in deps {
        conjunto.insert(d);
    }
    conjunto.into_iter().collect()
}

struct ConfigHotSwap<'a> {
    entrada: &'a str,
    prog_args: Vec<String>,
    limites: ejecutor::LimitesEjecucion,
    auto_sanar: bool,
    max_sanaciones: usize,
    cooldown_seg: u64,
    cfg_sanar: &'a sanar::ConfigSanar,
}

fn ejecutar_modo_hotswap(hs: ConfigHotSwap<'_>, cfg: &ConfigVigilar) -> Result<(), String> {
    let (archivo_abs, dir_base) = resolver_rutas_base_archivo(hs.entrada)?;
    let (mut wasm_actual, mut caps_actual) = crate::compilar_desde_archivo(hs.entrada)?;
    let caps_base_inmutable = caps_actual.clone();

    let mut deps_init = Vec::new();
    let rutas_init = rutas_modo_archivo(&archivo_abs, &dir_base, &mut deps_init);
    let snap_compartida = Arc::new(Mutex::new(tomar_instantanea(&rutas_init)));

    let mut sesion = ejecutor::SesionHotSwap::nueva(&caps_actual, hs.prog_args, hs.limites, false);
    let senal = sesion.senal_recarga();
    let terminar_hilo = Arc::new(AtomicBool::new(false));
    type BytecodePendiente = Arc<Mutex<Option<(Vec<u8>, ast::Capacidades)>>>;
    let pendiente: BytecodePendiente = Arc::new(Mutex::new(None));

    let ruta_watch = hs.entrada.to_string();
    let archivo_abs_watch = archivo_abs.clone();
    let dir_base_watch = dir_base.clone();
    let senal_watch = Arc::clone(&senal);
    let terminar_watch = Arc::clone(&terminar_hilo);
    let pendiente_watch = Arc::clone(&pendiente);
    let snap_watch = Arc::clone(&snap_compartida);
    let bandera_watch = cfg.bandera_parada.clone();
    let espera_ms = cfg.espera_ms;
    let intervalo = Duration::from_millis(cfg.intervalo_ms);

    let vigia = thread::spawn(move || {
        let mut deps_previas = deps_init;
        let mut debouncer = Debouncer::nuevo(Duration::from_millis(espera_ms));
        while !terminar_watch.load(Ordering::SeqCst) {
            if debe_terminar(bandera_watch.as_deref()) {
                senal_watch.store(true, Ordering::SeqCst);
                break;
            }

            let rutas = rutas_modo_archivo(&archivo_abs_watch, &dir_base_watch, &mut deps_previas);
            let nuevo_snap = tomar_instantanea(&rutas);
            let cambios = {
                let Ok(mut guard_snap) = snap_watch.lock() else {
                    break;
                };
                let diff = comparar_instantaneas(&guard_snap, &nuevo_snap);
                *guard_snap = nuevo_snap;
                diff
            };

            let ahora = Instant::now();
            debouncer.registrar(cambios, ahora);

            if let Some(pendientes) = debouncer.tomar_cambios(ahora) {
                eprintln!(
                    "\n[Vigilar] {}",
                    formatear_resumen_cambios(&pendientes, Some(&dir_base_watch))
                );
                match crate::compilar_desde_archivo(&ruta_watch) {
                    Ok((nuevo_wasm, nuevas_caps)) => {
                        if let Ok(mut guard) = pendiente_watch.lock() {
                            *guard = Some((nuevo_wasm, nuevas_caps));
                        }
                        senal_watch.store(true, Ordering::SeqCst);
                    }
                    Err(e) => {
                        diagnostico::imprimir_error_stderr(&e);
                        eprintln!(
                            "[Hot-Swap] Error compilando '{}' (se mantiene la versión activa sin caídas).",
                            ruta_watch
                        );
                    }
                }
            }

            esperar_con_parada(
                calcular_espera_ciclo(intervalo, &debouncer),
                bandera_watch.as_deref(),
                Some(&terminar_watch),
            );
        }
    });

    let mut version: u64 = 1;
    let mut sanaciones_realizadas: usize = 0;
    let mut ultima_sanacion: Option<Instant> = None;
    let bandera = cfg.bandera_parada.as_deref();

    if cfg.limpiar {
        limpiar_pantalla_si_tty();
    }
    if hs.auto_sanar {
        eprintln!(
            "[Inmunidad] Vigilando '{}' v{} con auto-sanación activa (modelo: {}, máx. {} sanaciones, cooldown {}s)...",
            hs.entrada, version, hs.cfg_sanar.modelo, hs.max_sanaciones, hs.cooldown_seg
        );
    } else {
        eprintln!(
            "[Hot-Swap] Ejecutando '{}' v{} (guarda cambios para actualizar en caliente)...",
            hs.entrada, version
        );
    }

    let base_path = Path::new(hs.entrada);
    let resultado = loop {
        if debe_terminar(bandera) {
            break Ok(());
        }
        match sesion.ejecutar_ciclo_con_caja_negra(
            hs.entrada,
            &wasm_actual,
            &caps_actual,
            hs.auto_sanar,
        )? {
            ejecutor::ResultadoCicloHotSwap::RecargaSolicitada => {
                if debe_terminar(bandera) {
                    break Ok(());
                }
                if let Ok(mut guard) = pendiente.lock() {
                    if let Some((nuevo_wasm, nuevas_caps)) = guard.take() {
                        if cfg.limpiar {
                            limpiar_pantalla_si_tty();
                        }
                        wasm_actual = nuevo_wasm;
                        caps_actual = nuevas_caps;
                        version += 1;
                        eprintln!(
                            "[Hot-Swap] Actualizado en caliente a v{} (sockets, SQLite y estado preservados).",
                            version
                        );
                    }
                }
            }
            ejecutor::ResultadoCicloHotSwap::Terminado => break Ok(()),
            ejecutor::ResultadoCicloHotSwap::Fallo { error, grabacion } => {
                if !hs.auto_sanar {
                    break Err(error);
                }
                if sanaciones_realizadas >= hs.max_sanaciones {
                    break Err(format!(
                        "[Inmunidad] Cortacircuitos activado ({}/{} sanaciones). Último fallo: {}",
                        sanaciones_realizadas, hs.max_sanaciones, error
                    ));
                }
                if let Some(prev) = ultima_sanacion {
                    let transcurrido = prev.elapsed();
                    let min_espera = Duration::from_secs(hs.cooldown_seg);
                    if transcurrido < min_espera {
                        let restante = min_espera - transcurrido;
                        eprintln!(
                            "[Inmunidad] Cooldown activo ({:.1}s) antes de iniciar auto-sanación...",
                            restante.as_secs_f32()
                        );
                        esperar_con_parada(restante, bandera, None);
                        if debe_terminar(bandera) {
                            break Ok(());
                        }
                    }
                }

                let Some(mut grab) = grabacion else {
                    break Err(format!(
                        "[Inmunidad] Sin grabación de Caja Negra disponible tras fallo: {}",
                        error
                    ));
                };
                grab.caps = caps_base_inmutable.clone();

                let n_crash = sanaciones_realizadas + 1;
                let ruta_crash = format!("{}.crash_{}.luxrec", hs.entrada, n_crash);
                if let Err(e) = grab.guardar_archivo(Path::new(&ruta_crash)) {
                    eprintln!(
                        "[Inmunidad] Aviso: no se pudo guardar '{}': {}",
                        ruta_crash, e
                    );
                } else {
                    eprintln!(
                        "\n[Inmunidad] Crash #{} capturado en '{}': {}",
                        n_crash, ruta_crash, error
                    );
                }

                let codigo_actual = match fs::read_to_string(hs.entrada) {
                    Ok(c) => c,
                    Err(e) => break Err(format!("No se pudo leer '{}': {}", hs.entrada, e)),
                };

                eprintln!(
                    "[Inmunidad] Iniciando auto-sanación verificada (3 candados + Replay offline)..."
                );
                match sanar::sanar_con_proveedor(
                    &codigo_actual,
                    &grab,
                    hs.cfg_sanar.max_intentos,
                    hs.limites,
                    |src| crate::compilar_candidato_en_directorio(base_path, src),
                    |sys, usr| sanar::consultar_llm_http(hs.cfg_sanar, sys, usr),
                ) {
                    Ok(res) => {
                        let bak =
                            sanar::aplicar_parche_con_respaldo(base_path, &res.codigo_parcheado)?;
                        let (nuevo_wasm, nuevas_caps) = crate::compilar_desde_archivo(hs.entrada)?;
                        wasm_actual = nuevo_wasm;
                        caps_actual = nuevas_caps;
                        if let Ok(mut guard_snap) = snap_compartida.lock() {
                            let mut d_tmp = Vec::new();
                            let rutas_act = rutas_modo_archivo(&archivo_abs, &dir_base, &mut d_tmp);
                            *guard_snap = tomar_instantanea(&rutas_act);
                        }
                        if let Ok(mut guard) = pendiente.lock() {
                            *guard = None;
                        }
                        version += 1;
                        sanaciones_realizadas += 1;
                        ultima_sanacion = Some(Instant::now());
                        eprintln!(
                            "[Inmunidad] Auto-sanado en intento {} -> v{} (respaldo '{}', sockets/SQLite/estado preservados).\n--- Diff aplicado ---\n{}",
                            res.intentos_usados,
                            version,
                            bak.display(),
                            res.diff
                        );
                    }
                    Err(e) => {
                        break Err(format!(
                            "[Inmunidad] No se pudo auto-sanar el crash #{}: {}",
                            n_crash, e
                        ));
                    }
                }
            }
        }
    };

    terminar_hilo.store(true, Ordering::SeqCst);
    let _ = vigia.join();
    if debe_terminar(bandera) {
        eprintln!("[Vigilar] Detenido limpiamente.");
    }
    resultado
}

fn ejecutar_hijo_esperando(
    cmd: &mut Command,
    guardia: &mut GuardiaProcesoActivo,
    bandera: Option<&AtomicBool>,
) -> Result<Option<ExitStatus>, String> {
    aislar_grupo_proceso(cmd);
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("No se pudo lanzar subproceso: {}", e))?;
    guardia.reemplazar(child);

    loop {
        if debe_terminar(bandera) {
            guardia.detener();
            return Ok(None);
        }
        if let Some(status) = guardia.recolectar_si_termino() {
            return Ok(Some(status));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn lanzar_ejecucion_subproceso(
    exe: &Path,
    archivo: &str,
    prog_args: &[String],
    guardia: &mut GuardiaProcesoActivo,
) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.arg("ejecutar").arg(archivo).args(prog_args);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    aislar_grupo_proceso(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("No se pudo lanzar 'lux ejecutar {}': {}", archivo, e))?;
    guardia.reemplazar(child);
    Ok(())
}

fn compilar_y_lanzar_subproceso(
    exe: &Path,
    archivo: &str,
    prog_args: &[String],
    guardia: &mut GuardiaProcesoActivo,
) {
    match crate::compilar_desde_archivo(archivo) {
        Ok(_) => {
            if let Err(e) = lanzar_ejecucion_subproceso(exe, archivo, prog_args, guardia) {
                diagnostico::imprimir_error_stderr(&e);
            }
        }
        Err(err_diag) => {
            diagnostico::imprimir_error_stderr(&err_diag);
        }
    }
}

fn ejecutar_modo_reiniciar(
    exe: &Path,
    archivo: &str,
    prog_args: &[String],
    cfg: &ConfigVigilar,
) -> Result<(), String> {
    let (archivo_abs, dir_base) = resolver_rutas_base_archivo(archivo)?;

    let mut deps_previas = Vec::new();
    let rutas_init = rutas_modo_archivo(&archivo_abs, &dir_base, &mut deps_previas);
    let mut snap_actual = tomar_instantanea(&rutas_init);
    let mut debouncer = Debouncer::nuevo(Duration::from_millis(cfg.espera_ms));
    let intervalo = Duration::from_millis(cfg.intervalo_ms);
    let mut guardia_hijo = GuardiaProcesoActivo::vacio();
    let bandera = cfg.bandera_parada.as_deref();

    if cfg.limpiar {
        limpiar_pantalla_si_tty();
    }
    eprintln!(
        "[Vigilar] Modo reinicio por subproceso sobre '{}' (espera: {} ms)...",
        archivo, cfg.espera_ms
    );
    compilar_y_lanzar_subproceso(exe, archivo, prog_args, &mut guardia_hijo);

    while !debe_terminar(bandera) {
        let _ = guardia_hijo.recolectar_si_termino();

        let rutas = rutas_modo_archivo(&archivo_abs, &dir_base, &mut deps_previas);
        let nuevo_snap = tomar_instantanea(&rutas);
        let cambios = comparar_instantaneas(&snap_actual, &nuevo_snap);
        snap_actual = nuevo_snap;

        let ahora = Instant::now();
        debouncer.registrar(cambios, ahora);

        if let Some(pendientes) = debouncer.tomar_cambios(ahora) {
            if cfg.limpiar {
                limpiar_pantalla_si_tty();
            }
            eprintln!(
                "[Vigilar] {}",
                formatear_resumen_cambios(&pendientes, Some(&dir_base))
            );
            compilar_y_lanzar_subproceso(exe, archivo, prog_args, &mut guardia_hijo);
        }

        esperar_con_parada(calcular_espera_ciclo(intervalo, &debouncer), bandera, None);
    }

    guardia_hijo.detener();
    eprintln!("[Vigilar] Detenido limpiamente.");
    Ok(())
}

fn rutas_modo_probar(
    objetivo_abs: &Path,
    es_archivo: bool,
    deps_previas: &mut Vec<PathBuf>,
) -> Vec<PathBuf> {
    if es_archivo {
        let mut conjunto = BTreeSet::new();
        if !debe_ignorar_ruta(objetivo_abs) {
            conjunto.insert(objetivo_abs.to_path_buf());
        }
        let deps = descubrir_dependencias_lux(objetivo_abs, deps_previas);
        *deps_previas = deps.clone();
        for d in deps {
            conjunto.insert(d);
        }
        conjunto.into_iter().collect()
    } else {
        recolectar_rutas_en_directorio(objetivo_abs, Some("lux"))
    }
}

fn correr_lux_probar(
    exe: &Path,
    ruta: &str,
    filtro: Option<&str>,
    guardia: &mut GuardiaProcesoActivo,
    bandera: Option<&AtomicBool>,
) {
    let mut cmd = Command::new(exe);
    cmd.arg("probar").arg(ruta);
    if let Some(f) = filtro {
        cmd.arg("--filtro").arg(f);
    }
    match ejecutar_hijo_esperando(&mut cmd, guardia, bandera) {
        Ok(Some(st)) => {
            if st.success() {
                eprintln!("[Vigilar] Pruebas en verde.");
            } else {
                eprintln!("[Vigilar] Pruebas con fallos (esperando cambios...).");
            }
        }
        Ok(None) => {}
        Err(e) => diagnostico::imprimir_error_stderr(&e),
    }
}

fn ejecutar_modo_probar(
    exe: &Path,
    ruta: &str,
    filtro: Option<&str>,
    cfg: &ConfigVigilar,
) -> Result<(), String> {
    let p = Path::new(ruta);
    if !p.exists() {
        return Err(format!("No existe la ruta '{}'", ruta));
    }
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cwd_canon = fs::canonicalize(&cwd).unwrap_or(cwd);
    let objetivo_abs = fs::canonicalize(p).unwrap_or_else(|_| resolver_desde_base(&cwd_canon, p));
    let es_archivo = objetivo_abs.is_file();
    let dir_base = if es_archivo {
        objetivo_abs
            .parent()
            .unwrap_or(cwd_canon.as_path())
            .to_path_buf()
    } else {
        objetivo_abs.clone()
    };

    let mut deps_previas = Vec::new();
    let rutas_init = rutas_modo_probar(&objetivo_abs, es_archivo, &mut deps_previas);
    let mut snap_actual = tomar_instantanea(&rutas_init);
    let mut debouncer = Debouncer::nuevo(Duration::from_millis(cfg.espera_ms));
    let intervalo = Duration::from_millis(cfg.intervalo_ms);
    let mut guardia_hijo = GuardiaProcesoActivo::vacio();
    let bandera = cfg.bandera_parada.as_deref();

    if cfg.limpiar {
        limpiar_pantalla_si_tty();
    }
    eprintln!(
        "[Vigilar] Modo pruebas vivas sobre '{}' (espera: {} ms)...",
        ruta, cfg.espera_ms
    );
    correr_lux_probar(exe, ruta, filtro, &mut guardia_hijo, bandera);

    while !debe_terminar(bandera) {
        let rutas = rutas_modo_probar(&objetivo_abs, es_archivo, &mut deps_previas);
        let nuevo_snap = tomar_instantanea(&rutas);
        let cambios = comparar_instantaneas(&snap_actual, &nuevo_snap);
        snap_actual = nuevo_snap;

        let ahora = Instant::now();
        debouncer.registrar(cambios, ahora);

        if let Some(pendientes) = debouncer.tomar_cambios(ahora) {
            if cfg.limpiar {
                limpiar_pantalla_si_tty();
            }
            eprintln!(
                "[Vigilar] {}",
                formatear_resumen_cambios(&pendientes, Some(&dir_base))
            );
            correr_lux_probar(exe, ruta, filtro, &mut guardia_hijo, bandera);
        }

        esperar_con_parada(calcular_espera_ciclo(intervalo, &debouncer), bandera, None);
    }

    guardia_hijo.detener();
    eprintln!("[Vigilar] Detenido limpiamente.");
    Ok(())
}

fn rutas_modo_servicio(
    ruta_man_abs: &Path,
    raiz_proyecto: &Path,
    perfil: Option<&str>,
    rutas_conocidas: &mut Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut conjunto = BTreeSet::new();
    conjunto.insert(normalizar_lexica(ruta_man_abs));

    let env_raiz = normalizar_lexica(&raiz_proyecto.join(".env"));
    if env_raiz.is_file() {
        conjunto.insert(env_raiz);
    }

    for p in recolectar_rutas_en_directorio(raiz_proyecto, Some("lux")) {
        conjunto.insert(p);
    }

    if let Ok((man, man_abs)) = manifiesto::cargar_manifiesto_desde_archivo(ruta_man_abs) {
        let mut entradas_lux = Vec::new();
        if let Ok(cfg) = manifiesto::resolver_proyecto(&man, &man_abs, perfil) {
            if let Some(env_p) = cfg.env_archivo {
                conjunto.insert(normalizar_lexica(&env_p));
            }
            if es_archivo_lux(&cfg.entrada) {
                let ent_norm = normalizar_lexica(&cfg.entrada);
                conjunto.insert(ent_norm.clone());
                entradas_lux.push(ent_norm);
            }
        }
        if let Some(ref rel) = man.proyecto.env_archivo {
            if let Ok(p) = manifiesto::resolver_ruta_segura(raiz_proyecto, rel, "env_archivo") {
                conjunto.insert(normalizar_lexica(&p));
            }
        }
        for srv in &man.servicios {
            if let Some(ref rel_env) = srv.env_archivo {
                if let Ok(p) =
                    manifiesto::resolver_ruta_segura(raiz_proyecto, rel_env, "servicio.env_archivo")
                {
                    conjunto.insert(normalizar_lexica(&p));
                }
            }
            if let Ok(ent) =
                manifiesto::resolver_ruta_segura(raiz_proyecto, &srv.entrada, "servicio.entrada")
            {
                if es_archivo_lux(&ent) {
                    let ent_norm = normalizar_lexica(&ent);
                    conjunto.insert(ent_norm.clone());
                    entradas_lux.push(ent_norm);
                }
            }
        }
        for ent in entradas_lux {
            for dep in descubrir_dependencias_lux(&ent, &[]) {
                conjunto.insert(dep);
            }
        }
        *rutas_conocidas = conjunto.iter().cloned().collect();
    } else {
        for p in rutas_conocidas.iter() {
            conjunto.insert(p.clone());
        }
    }

    conjunto.into_iter().collect()
}

fn verificar_antes_de_recargar(ruta_man: &Path, perfil: Option<&str>) -> Result<(), String> {
    let (man, ruta_man_abs) = manifiesto::cargar_manifiesto_desde_archivo(ruta_man)?;
    let cfg = manifiesto::resolver_proyecto(&man, &ruta_man_abs, perfil)?;

    let (_wasm, caps) = crate::compilar_desde_archivo(&cfg.entrada.to_string_lossy())?;
    manifiesto::validar_permisos_contra_politica(&caps, cfg.permisos_permitidos.as_deref())?;

    if !man.servicios.is_empty() {
        let servicios = servicio::resolver_servicios_manifiesto(&man, &ruta_man_abs, &[])?;
        for srv in &servicios {
            if srv.es_wasm_directo {
                let bytes = fs::read(&srv.entrada).map_err(|e| {
                    format!(
                        "No se pudo leer el módulo WASM '{}' del servicio '{}': {}",
                        srv.entrada.display(),
                        srv.nombre,
                        e
                    )
                })?;
                let rep = crate::inspeccionar_wasm(&bytes)?;
                let srv_caps = crate::permisos_a_capacidades(rep.permisos_lux.as_deref());
                manifiesto::validar_permisos_contra_politica(
                    &srv_caps,
                    srv.permisos_permitidos.as_deref(),
                )?;
            } else if srv.entrada != cfg.entrada
                || srv.permisos_permitidos != cfg.permisos_permitidos
            {
                let (_srv_wasm, srv_caps) =
                    crate::compilar_desde_archivo(&srv.entrada.to_string_lossy())?;
                manifiesto::validar_permisos_contra_politica(
                    &srv_caps,
                    srv.permisos_permitidos.as_deref(),
                )?;
            }
        }
    }
    Ok(())
}

fn ejecutar_modo_servicio(
    exe: &Path,
    manifiesto_cli: Option<&str>,
    perfil: Option<&str>,
    cfg: &ConfigVigilar,
) -> Result<(), String> {
    let ruta_man = match manifiesto_cli {
        Some(r) => {
            let p = PathBuf::from(r);
            if !p.is_file() {
                return Err(format!("No se encontró el archivo de manifiesto '{}'", r));
            }
            p
        }
        None => manifiesto::buscar_manifiesto(Path::new(".")).ok_or_else(|| {
            "No se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)"
                .to_string()
        })?,
    };

    let (man_init, ruta_man_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man)?;
    let _ = manifiesto::resolver_proyecto(&man_init, &ruta_man_abs, perfil)?;
    let raiz_proyecto = ruta_man_abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let mut rutas_conocidas = Vec::new();
    let rutas_init =
        rutas_modo_servicio(&ruta_man_abs, &raiz_proyecto, perfil, &mut rutas_conocidas);
    let mut snap_actual = tomar_instantanea(&rutas_init);
    let mut debouncer = Debouncer::nuevo(Duration::from_millis(cfg.espera_ms));
    let intervalo = Duration::from_millis(cfg.intervalo_ms);
    let mut guardia_hijo = GuardiaProcesoActivo::vacio();
    let bandera = cfg.bandera_parada.as_deref();

    if cfg.limpiar {
        limpiar_pantalla_si_tty();
    }
    eprintln!(
        "[Vigilar] Modo servicio seguro sobre '{}' (perfil: {}, espera: {} ms)...",
        ruta_man_abs.display(),
        perfil.unwrap_or("por_defecto"),
        cfg.espera_ms
    );

    while !debe_terminar(bandera) {
        let rutas =
            rutas_modo_servicio(&ruta_man_abs, &raiz_proyecto, perfil, &mut rutas_conocidas);
        let nuevo_snap = tomar_instantanea(&rutas);
        let cambios = comparar_instantaneas(&snap_actual, &nuevo_snap);
        snap_actual = nuevo_snap;

        let ahora = Instant::now();
        debouncer.registrar(cambios, ahora);

        if let Some(pendientes) = debouncer.tomar_cambios(ahora) {
            if cfg.limpiar {
                limpiar_pantalla_si_tty();
            }
            eprintln!(
                "[Vigilar] {}",
                formatear_resumen_cambios(&pendientes, Some(&raiz_proyecto))
            );
            match verificar_antes_de_recargar(&ruta_man_abs, perfil) {
                Ok(()) => {
                    let mut cmd = Command::new(exe);
                    cmd.args(["servicio", "recargar", "--manifiesto"])
                        .arg(&ruta_man_abs);
                    match ejecutar_hijo_esperando(&mut cmd, &mut guardia_hijo, bandera) {
                        Ok(Some(st)) if st.success() => {
                            eprintln!("[Vigilar] Verificación OK; servicios recargados.");
                        }
                        Ok(Some(_)) => {
                            eprintln!(
                                "[Vigilar] Verificación OK, pero falló 'lux servicio recargar' (se sigue vigilando)."
                            );
                        }
                        Ok(None) => {}
                        Err(e) => diagnostico::imprimir_error_stderr(&e),
                    }
                }
                Err(err_diag) => {
                    diagnostico::imprimir_error_stderr(&err_diag);
                    eprintln!(
                        "[Vigilar] Verificación fallida; los servicios vivos no se modificaron."
                    );
                }
            }
        }

        esperar_con_parada(calcular_espera_ciclo(intervalo, &debouncer), bandera, None);
    }

    guardia_hijo.detener();
    eprintln!("[Vigilar] Detenido limpiamente.");
    Ok(())
}

pub fn ejecutar_vigilar(cfg: ConfigVigilar) -> Result<(), String> {
    let _guardia_senales = GuardiaSenales::instalar()?;

    match &cfg.modo {
        ModoVigilar::HotSwap {
            archivo,
            prog_args,
            limites,
            auto_sanar,
            max_sanaciones,
            cooldown_seg,
            cfg_sanar,
        } => ejecutar_modo_hotswap(
            ConfigHotSwap {
                entrada: archivo,
                prog_args: prog_args.clone(),
                limites: *limites,
                auto_sanar: *auto_sanar,
                max_sanaciones: *max_sanaciones,
                cooldown_seg: *cooldown_seg,
                cfg_sanar,
            },
            &cfg,
        ),
        ModoVigilar::Reiniciar { archivo, prog_args } => {
            let exe = env::current_exe()
                .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?;
            ejecutar_modo_reiniciar(&exe, archivo, prog_args, &cfg)
        }
        ModoVigilar::Probar { ruta, filtro } => {
            let exe = env::current_exe()
                .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?;
            ejecutar_modo_probar(&exe, ruta, filtro.as_deref(), &cfg)
        }
        ModoVigilar::Servicio { manifiesto, perfil } => {
            let exe = env::current_exe()
                .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?;
            ejecutar_modo_servicio(&exe, manifiesto.as_deref(), perfil.as_deref(), &cfg)
        }
    }
}

pub fn ejecutar_cli_vigilar(args: &[String]) -> Result<(), String> {
    match parsear_args_vigilar(args)? {
        AccionCliVigilar::Ayuda => {
            mostrar_ayuda_vigilar();
            Ok(())
        }
        AccionCliVigilar::Ejecutar(cfg) => ejecutar_vigilar(*cfg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(arr: &[&str]) -> Vec<String> {
        arr.iter().map(|x| (*x).to_string()).collect()
    }

    fn dir_temp_unit(nombre: &str) -> PathBuf {
        let ts = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = env::temp_dir().join(format!(
            "lux_vigilar_unit_{}_{}_{}",
            nombre,
            std::process::id(),
            ts
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn unit_instantaneas_detecta_creacion_modificacion_y_borrado() {
        let mut ant = Instantanea::new();
        ant.insert(
            PathBuf::from("a.lux"),
            MetadatoArchivo {
                tamano: 10,
                mtime_ns: 100,
            },
        );
        ant.insert(
            PathBuf::from("b.lux"),
            MetadatoArchivo {
                tamano: 20,
                mtime_ns: 200,
            },
        );

        let mut act = Instantanea::new();
        act.insert(
            PathBuf::from("a.lux"),
            MetadatoArchivo {
                tamano: 15,
                mtime_ns: 150,
            },
        );
        act.insert(
            PathBuf::from("c.lux"),
            MetadatoArchivo {
                tamano: 30,
                mtime_ns: 300,
            },
        );

        let cambios = comparar_instantaneas(&ant, &act);
        assert_eq!(
            cambios,
            vec![
                CambioArchivo {
                    ruta: PathBuf::from("a.lux"),
                    tipo: TipoCambio::Modificado
                },
                CambioArchivo {
                    ruta: PathBuf::from("b.lux"),
                    tipo: TipoCambio::Eliminado
                },
                CambioArchivo {
                    ruta: PathBuf::from("c.lux"),
                    tipo: TipoCambio::Creado
                },
            ]
        );

        let tmp = dir_temp_unit("snap");
        let f1 = tmp.join("uno.lux");
        let f2 = tmp.join("dos.lux");
        fs::write(&f1, "muestra 1\n").unwrap();
        let s1 = tomar_instantanea(&[f1.clone(), f2.clone()]);
        assert_eq!(s1.len(), 1);

        fs::write(&f1, "muestra 123456\n").unwrap();
        fs::write(&f2, "muestra 2\n").unwrap();
        let s2 = tomar_instantanea(&[f1.clone(), f2.clone()]);
        let c_12 = comparar_instantaneas(&s1, &s2);
        assert_eq!(c_12.len(), 2);
        assert!(c_12
            .iter()
            .any(|c| c.ruta == f1 && c.tipo == TipoCambio::Modificado));
        assert!(c_12
            .iter()
            .any(|c| c.ruta == f2 && c.tipo == TipoCambio::Creado));

        fs::remove_file(&f2).unwrap();
        let s3 = tomar_instantanea(&[f1.clone(), f2.clone()]);
        let c_23 = comparar_instantaneas(&s2, &s3);
        assert_eq!(
            c_23,
            vec![CambioArchivo {
                ruta: f2,
                tipo: TipoCambio::Eliminado
            }]
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_filtrado_rutas_ignoradas() {
        for ignorada in [
            ".git/HEAD",
            "src/.git/objects/ab",
            "target/debug/lux",
            ".lux/servicios/estado.json",
            "node_modules/pkg/index.js",
            "dist/salida.wasm",
            "fallo.luxrec",
            ".main.lux.swp",
            "borrador.tmp",
            "main.lux~",
        ] {
            assert!(
                debe_ignorar_ruta(Path::new(ignorada)),
                "debía ignorarse: {}",
                ignorada
            );
        }

        for permitida in [
            "main.lux",
            "src/lib/util.lux",
            "lux.toml",
            ".env",
            "config/.env.prod",
        ] {
            assert!(
                !debe_ignorar_ruta(Path::new(permitida)),
                "no debía ignorarse: {}",
                permitida
            );
        }

        let tmp = dir_temp_unit("filtro");
        fs::create_dir_all(tmp.join(".git")).unwrap();
        fs::create_dir_all(tmp.join("target")).unwrap();
        fs::create_dir_all(tmp.join(".lux")).unwrap();
        fs::create_dir_all(tmp.join("node_modules")).unwrap();
        fs::create_dir_all(tmp.join("src")).unwrap();

        fs::write(tmp.join(".git/x.lux"), "").unwrap();
        fs::write(tmp.join("target/x.lux"), "").unwrap();
        fs::write(tmp.join(".lux/x.lux"), "").unwrap();
        fs::write(tmp.join("node_modules/x.lux"), "").unwrap();
        fs::write(tmp.join("a.wasm"), "").unwrap();
        fs::write(tmp.join("a.luxrec"), "").unwrap();
        fs::write(tmp.join("a.swp"), "").unwrap();
        fs::write(tmp.join("a.tmp"), "").unwrap();
        fs::write(tmp.join("a.lux~"), "").unwrap();
        fs::write(tmp.join("src/app.lux"), "pide consola\n").unwrap();

        let recolectados = recolectar_rutas_en_directorio(&tmp, Some("lux"));
        assert_eq!(
            recolectados,
            vec![normalizar_lexica(&tmp.join("src/app.lux"))]
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_debouncer_agrupa_y_reinicia_ventana() {
        let mut deb = Debouncer::nuevo(Duration::from_millis(250));
        let t0 = Instant::now();

        deb.registrar(
            vec![CambioArchivo {
                ruta: PathBuf::from("a.lux"),
                tipo: TipoCambio::Modificado,
            }],
            t0,
        );
        assert!(!deb.listo(t0 + Duration::from_millis(200)));

        deb.registrar(
            vec![CambioArchivo {
                ruta: PathBuf::from("b.lux"),
                tipo: TipoCambio::Creado,
            }],
            t0 + Duration::from_millis(200),
        );
        assert!(!deb.listo(t0 + Duration::from_millis(400)));
        assert!(deb.tomar_cambios(t0 + Duration::from_millis(400)).is_none());

        let disparados = deb
            .tomar_cambios(t0 + Duration::from_millis(450))
            .expect("debía disparar");
        assert_eq!(
            disparados,
            vec![
                CambioArchivo {
                    ruta: PathBuf::from("a.lux"),
                    tipo: TipoCambio::Modificado
                },
                CambioArchivo {
                    ruta: PathBuf::from("b.lux"),
                    tipo: TipoCambio::Creado
                },
            ]
        );
        assert!(!deb.listo(t0 + Duration::from_millis(500)));

        let mut deb_cero = Debouncer::nuevo(Duration::ZERO);
        deb_cero.registrar(
            vec![CambioArchivo {
                ruta: PathBuf::from("c.lux"),
                tipo: TipoCambio::Eliminado,
            }],
            t0,
        );
        assert!(deb_cero.tomar_cambios(t0).is_some());
    }

    #[test]
    fn unit_parseo_y_validacion_modos_retrocompatibles() {
        // 1. Hot-Swap por defecto (con args retrocompatibles y opciones nuevas)
        match parsear_args_vigilar(&s(&["servidor.lux", "8080"])).unwrap() {
            AccionCliVigilar::Ejecutar(cfg) => {
                assert_eq!(cfg.espera_ms, DEFAULT_ESPERA_MS);
                assert_eq!(cfg.intervalo_ms, DEFAULT_INTERVALO_MS);
                assert!(!cfg.limpiar);
                match cfg.modo {
                    ModoVigilar::HotSwap {
                        archivo,
                        prog_args,
                        auto_sanar,
                        ..
                    } => {
                        assert_eq!(archivo, "servidor.lux");
                        assert_eq!(prog_args, s(&["8080"]));
                        assert!(!auto_sanar);
                    }
                    otro => panic!("se esperaba HotSwap, llegó {:?}", otro),
                }
            }
            AccionCliVigilar::Ayuda => panic!("no debía ser ayuda"),
        }

        // 1b. Hot-Swap + --auto-sanar y todas las banderas de Inmunidad
        match parsear_args_vigilar(&s(&[
            "--auto-sanar",
            "--max-sanaciones",
            "5",
            "--cooldown",
            "2",
            "--endpoint",
            "http://127.0.0.1:8080/v1",
            "--modelo",
            "lux-coder",
            "--api-key",
            "sk-123",
            "--intentos",
            "6",
            "--max-memoria",
            "64",
            "--max-combustible",
            "500000",
            "--espera-ms",
            "120",
            "--intervalo-ms",
            "90",
            "--limpiar",
            "app.lux",
            "--",
            "--flag-app",
        ]))
        .unwrap()
        {
            AccionCliVigilar::Ejecutar(cfg) => {
                assert_eq!(cfg.espera_ms, 120);
                assert_eq!(cfg.intervalo_ms, 90);
                assert!(cfg.limpiar);
                match cfg.modo {
                    ModoVigilar::HotSwap {
                        archivo,
                        prog_args,
                        limites,
                        auto_sanar,
                        max_sanaciones,
                        cooldown_seg,
                        cfg_sanar,
                    } => {
                        assert_eq!(archivo, "app.lux");
                        assert_eq!(prog_args, s(&["--flag-app"]));
                        assert!(auto_sanar);
                        assert_eq!(max_sanaciones, 5);
                        assert_eq!(cooldown_seg, 2);
                        assert_eq!(cfg_sanar.endpoint, "http://127.0.0.1:8080/v1");
                        assert_eq!(cfg_sanar.modelo, "lux-coder");
                        assert_eq!(cfg_sanar.api_key.as_deref(), Some("sk-123"));
                        assert_eq!(cfg_sanar.max_intentos, 6);
                        assert_eq!(limites.max_memoria_bytes, 64 * 1024 * 1024);
                        assert_eq!(limites.max_combustible, 500_000);
                    }
                    otro => panic!("se esperaba HotSwap, llegó {:?}", otro),
                }
            }
            AccionCliVigilar::Ayuda => panic!("no debía ser ayuda"),
        }

        // 2. --reiniciar (subproceso)
        match parsear_args_vigilar(&s(&[
            "--reiniciar",
            "daemon.lux",
            "--espera-ms",
            "100",
            "--intervalo-ms",
            "80",
            "--limpiar",
            "--",
            "--puerto",
            "9090",
        ]))
        .unwrap()
        {
            AccionCliVigilar::Ejecutar(cfg) => {
                assert_eq!(cfg.espera_ms, 100);
                assert_eq!(cfg.intervalo_ms, 80);
                assert!(cfg.limpiar);
                match cfg.modo {
                    ModoVigilar::Reiniciar { archivo, prog_args } => {
                        assert_eq!(archivo, "daemon.lux");
                        assert_eq!(prog_args, s(&["--puerto", "9090"]));
                    }
                    otro => panic!("se esperaba Reiniciar, llegó {:?}", otro),
                }
            }
            AccionCliVigilar::Ayuda => panic!("no debía ser ayuda"),
        }

        // 3. --probar
        match parsear_args_vigilar(&s(&[
            "--probar",
            "tests_lux",
            "--filtro",
            "auth",
            "--limpiar",
        ]))
        .unwrap()
        {
            AccionCliVigilar::Ejecutar(cfg) => {
                assert!(cfg.limpiar);
                match cfg.modo {
                    ModoVigilar::Probar { ruta, filtro } => {
                        assert_eq!(ruta, "tests_lux");
                        assert_eq!(filtro.as_deref(), Some("auth"));
                    }
                    otro => panic!("se esperaba Probar, llegó {:?}", otro),
                }
            }
            AccionCliVigilar::Ayuda => panic!("no debía ser ayuda"),
        }

        // 4. --servicio
        match parsear_args_vigilar(&s(&[
            "--servicio",
            "--manifiesto",
            "proj/lux.toml",
            "--perfil",
            "prod",
            "--espera-ms",
            "300",
        ]))
        .unwrap()
        {
            AccionCliVigilar::Ejecutar(cfg) => {
                assert_eq!(cfg.espera_ms, 300);
                match cfg.modo {
                    ModoVigilar::Servicio { manifiesto, perfil } => {
                        assert_eq!(manifiesto.as_deref(), Some("proj/lux.toml"));
                        assert_eq!(perfil.as_deref(), Some("prod"));
                    }
                    otro => panic!("se esperaba Servicio, llegó {:?}", otro),
                }
            }
            AccionCliVigilar::Ayuda => panic!("no debía ser ayuda"),
        }

        // Ayuda
        assert!(matches!(
            parsear_args_vigilar(&s(&["--ayuda"])).unwrap(),
            AccionCliVigilar::Ayuda
        ));

        // Combinaciones inválidas y errores claros
        assert!(parsear_args_vigilar(&s(&["--probar", "--servicio"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--reiniciar", "--probar", "a.lux"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--reiniciar", "--servicio", "a.lux"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--reiniciar", "--auto-sanar", "a.lux"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--reiniciar", "a.lux", "extra"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--reiniciar"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--probar", "--auto-sanar"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--servicio", "--auto-sanar"])).is_err());
        assert!(parsear_args_vigilar(&s(&["app.lux", "--filtro", "x"])).is_err());
        assert!(parsear_args_vigilar(&s(&["app.lux", "--perfil", "prod"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--servicio", "app.lux"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--servicio", "--filtro", "a"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--probar", "a.lux", "b.lux"])).is_err());
        assert!(parsear_args_vigilar(&s(&["--desconocido"])).is_err());
        assert!(parsear_args_vigilar(&s(&["app.lux", "--intervalo-ms", "0"])).is_err());
        assert!(parsear_args_vigilar(&s(&[])).is_err());
    }
}
