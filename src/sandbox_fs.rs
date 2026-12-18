//! Sandbox de archivos Zero-TOCTOU para Lux v3.3.0.
//!
//! Protege contra las clases clásicas de vulnerabilidades en Linux y PHP:
//! - Bypass de `open_basedir` (prefijos engañosos, `..`, rutas absolutas).
//! - Inyección de byte nulo (`\0`).
//! - Ataques TOCTOU y enlaces simbólicos en el archivo final, carpetas intermedias o raíz.
//! - Bloqueos DoS por archivos especiales (`mkfifo`/FIFOs, sockets, `/dev/*`).
//! - Fuga de descriptores hacia subprocesos (`O_CLOEXEC` / `F_DUPFD_CLOEXEC`).
//! - Borrado recursivo que sigue enlaces simbólicos hacia fuera del sandbox.

use std::io;
use std::path::{Component, Path, PathBuf};

/// Límite máximo de lectura en memoria por operación (64 MiB) para evitar DoS/OOM.
pub const MAX_LECTURA_BYTES: u64 = 64 * 1024 * 1024;
/// Límite máximo de longitud de ruta en bytes antes de normalizar o dividir componentes.
pub const MAX_RUTA_BYTES: usize = 4096;

pub use crate::ast::{analizar_regla_archivo, PoliticaSymlinks};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoArchivo {
    pub existe: bool,
    pub tipo: &'static str,
    pub tamano: u64,
    pub modificado_ms: u64,
    pub solo_lectura: bool,
}

impl InfoArchivo {
    pub fn inexistente() -> Self {
        Self {
            existe: false,
            tipo: "inexistente",
            tamano: 0,
            modificado_ms: 0,
            solo_lectura: false,
        }
    }
}

#[derive(Debug)]
pub enum ErrorSandbox {
    PermisoDenegado(String),
    Io(io::Error),
}

impl std::fmt::Display for ErrorSandbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ErrorSandbox::PermisoDenegado(msg) => write!(f, "{}", msg),
            ErrorSandbox::Io(err) => write!(f, "{}", err),
        }
    }
}

impl From<io::Error> for ErrorSandbox {
    fn from(err: io::Error) -> Self {
        ErrorSandbox::Io(err)
    }
}

#[derive(Debug)]
enum RutaObjetivo {
    /// Acceso sin lista blanca (`pide archivos` global): conserva O_NOFOLLOW y anti-FIFO.
    SinRestriccion(PathBuf),
    /// Acceso confinado a un directorio base autorizado.
    Confinada {
        base_abs: PathBuf,
        base_relativa_desde_cwd: Option<Vec<std::ffi::OsString>>,
        cwd_canon: PathBuf,
        rel_comps: Vec<std::ffi::OsString>,
        politica: PoliticaSymlinks,
    },
}

fn validar_cadena_ruta(ruta: &str) -> Result<(), ErrorSandbox> {
    if ruta.len() > MAX_RUTA_BYTES {
        return Err(ErrorSandbox::PermisoDenegado(format!(
            "permiso denegado: la ruta excede el límite máximo de {} bytes",
            MAX_RUTA_BYTES
        )));
    }
    if ruta.trim().is_empty() {
        return Err(ErrorSandbox::PermisoDenegado(
            "ruta de archivo vacía".to_string(),
        ));
    }
    if ruta.as_bytes().contains(&0) {
        return Err(ErrorSandbox::PermisoDenegado(
            "permiso denegado: byte nulo detectado en la ruta".to_string(),
        ));
    }
    Ok(())
}

/// Normaliza una ruta de forma puramente léxica (sin tocar el disco ni seguir symlinks).
fn normalizar_lexico(p: &Path, cwd_canon: &Path) -> PathBuf {
    let mut out = if p.is_absolute() {
        PathBuf::new()
    } else {
        cwd_canon.to_path_buf()
    };
    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn resolver_objetivo(ruta: &str, permitidas: &[String]) -> Result<RutaObjetivo, ErrorSandbox> {
    validar_cadena_ruta(ruta)?;
    if permitidas.is_empty() {
        return Ok(RutaObjetivo::SinRestriccion(PathBuf::from(ruta)));
    }

    let cwd_canon = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|e| {
            ErrorSandbox::PermisoDenegado(format!(
                "permiso denegado: no se pudo resolver el directorio actual: {}",
                e
            ))
        })?;

    let objetivo_abs = normalizar_lexico(Path::new(ruta), &cwd_canon);
    let mut mejor: Option<(usize, u8, RutaObjetivo)> = None;

    for base in permitidas {
        let (politica, base_limpia) = analizar_regla_archivo(base);
        if base_limpia.len() > MAX_RUTA_BYTES {
            return Err(ErrorSandbox::PermisoDenegado(format!(
                "permiso denegado: la ruta de regla permitida excede el límite máximo de {} bytes",
                MAX_RUTA_BYTES
            )));
        }
        if base_limpia.as_bytes().contains(&0) || base_limpia.trim().is_empty() {
            continue;
        }
        let base_path = Path::new(base_limpia);
        let base_abs = normalizar_lexico(base_path, &cwd_canon);

        if let Ok(rel) = objetivo_abs.strip_prefix(&base_abs) {
            let mut rel_comps = Vec::new();
            for comp in rel.components() {
                match comp {
                    Component::Normal(seg) => rel_comps.push(seg.to_os_string()),
                    Component::CurDir => {}
                    _ => {
                        return Err(ErrorSandbox::PermisoDenegado(format!(
                            "permiso denegado: componente inválido en '{}'",
                            ruta
                        )));
                    }
                }
            }

            let base_relativa_desde_cwd = if !base_path.is_absolute() {
                base_abs.strip_prefix(&cwd_canon).ok().map(|r| {
                    r.components()
                        .filter_map(|c| match c {
                            Component::Normal(s) => Some(s.to_os_string()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
            } else {
                None
            };

            let especificidad = base_abs.components().count();
            let prio = match politica {
                PoliticaSymlinks::SoloInternos => 1,
                PoliticaSymlinks::Bloquear => 0,
            };

            let reemplazar = match &mejor {
                None => true,
                Some((mejor_esp, mejor_prio, _)) => {
                    (especificidad, prio) > (*mejor_esp, *mejor_prio)
                }
            };

            if reemplazar {
                mejor = Some((
                    especificidad,
                    prio,
                    RutaObjetivo::Confinada {
                        base_abs,
                        base_relativa_desde_cwd,
                        cwd_canon: cwd_canon.clone(),
                        rel_comps,
                        politica,
                    },
                ));
            }
        }
    }

    if let Some((_, _, obj)) = mejor {
        return Ok(obj);
    }

    Err(ErrorSandbox::PermisoDenegado(format!(
        "permiso denegado: '{}' está fuera de los directorios autorizados ({})",
        ruta,
        permitidas.join(", ")
    )))
}

// ============================ IMPLEMENTACIÓN UNIX ============================

#[cfg(unix)]
mod imp {
    use super::*;
    use std::collections::VecDeque;
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::io::{Read, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::FromRawFd;

    const MAX_SALTOS_SYMLINK: usize = 16;

    pub(super) struct Fd(libc::c_int);

    impl Fd {
        fn raw(&self) -> libc::c_int {
            self.0
        }
        fn into_raw(mut self) -> libc::c_int {
            let fd = self.0;
            self.0 = -1;
            fd
        }
    }

    impl Drop for Fd {
        fn drop(&mut self) {
            if self.0 >= 0 {
                // SAFETY: Fd posee en exclusiva el descriptor abierto (self.0 >= 0) y se cierra una sola vez en Drop.
                unsafe {
                    libc::close(self.0);
                }
            }
        }
    }

    struct DirStream(*mut libc::DIR);

    impl Drop for DirStream {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: DirStream posee en exclusiva el DIR* no nulo devuelto por fdopendir() y se cierra en Drop.
                unsafe {
                    libc::closedir(self.0);
                }
            }
        }
    }

    fn os_a_cstring(s: &OsStr) -> Result<CString, ErrorSandbox> {
        CString::new(s.as_bytes()).map_err(|_| {
            ErrorSandbox::PermisoDenegado(
                "permiso denegado: byte nulo detectado en componente de ruta".to_string(),
            )
        })
    }

    fn comps_a_rel_cstring(comps: &[OsString]) -> Result<CString, ErrorSandbox> {
        if comps.is_empty() {
            return Ok(CString::new(".").unwrap());
        }
        let mut buf = Vec::new();
        for (i, c) in comps.iter().enumerate() {
            if i > 0 {
                buf.push(b'/');
            }
            buf.extend_from_slice(c.as_bytes());
        }
        CString::new(buf).map_err(|_| {
            ErrorSandbox::PermisoDenegado(
                "permiso denegado: byte nulo detectado en la ruta".to_string(),
            )
        })
    }

    fn mapear_error_apertura(err: io::Error, para_escritura: bool) -> ErrorSandbox {
        match err.raw_os_error() {
            Some(libc::ELOOP) | Some(libc::EXDEV) => ErrorSandbox::PermisoDenegado(
                "permiso denegado: enlace simbólico o escape de directorio bloqueado por el kernel"
                    .to_string(),
            ),
            // En Linux, open(FIFO, O_WRONLY | O_NONBLOCK) sin lector devuelve ENXIO al instante.
            Some(libc::ENXIO) if para_escritura => ErrorSandbox::PermisoDenegado(
                "permiso denegado: no se permite escribir en FIFO o dispositivo especial"
                    .to_string(),
            ),
            _ => ErrorSandbox::Io(err),
        }
    }

    /// Intenta usar `openat2(2)` en Linux/Android con `RESOLVE_BENEATH` y `RESOLVE_NO_MAGICLINKS`
    /// (añadiendo `RESOLVE_NO_SYMLINKS` salvo bajo `PoliticaSymlinks::SoloInternos`).
    /// Devuelve `None` si el kernel o seccomp no soporta `openat2`, para activar el respaldo `openat` paso a paso.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn intentar_openat2(
        dirfd: libc::c_int,
        rel_c: &CStr,
        flags: libc::c_int,
        mode: u64,
        para_escritura: bool,
        politica: PoliticaSymlinks,
    ) -> Option<Result<Fd, ErrorSandbox>> {
        #[repr(C)]
        struct OpenHow {
            flags: u64,
            mode: u64,
            resolve: u64,
        }
        const SYS_OPENAT2: libc::c_long = 437;
        const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
        const RESOLVE_NO_SYMLINKS: u64 = 0x04;
        const RESOLVE_BENEATH: u64 = 0x08;

        let resolve = match politica {
            PoliticaSymlinks::Bloquear => {
                RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS
            }
            PoliticaSymlinks::SoloInternos => RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS,
        };

        let how = OpenHow {
            flags: (flags as libc::c_uint) as u64,
            mode,
            resolve,
        };
        // SAFETY: dirfd es un directorio abierto válido, rel_c es CString NUL-terminated,
        // &how apunta a un OpenHow #[repr(C)] válido y size_of::<OpenHow>() coincide con la ABI Linux.
        let res = unsafe {
            libc::syscall(
                SYS_OPENAT2,
                dirfd as libc::c_long,
                rel_c.as_ptr(),
                &how as *const OpenHow,
                std::mem::size_of::<OpenHow>(),
            )
        };
        if res >= 0 {
            return Some(Ok(Fd(res as libc::c_int)));
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::ENOSYS) | Some(libc::EPERM) | Some(libc::EINVAL) => None,
            _ => Some(Err(mapear_error_apertura(err, para_escritura))),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn intentar_openat2(
        _dirfd: libc::c_int,
        _rel_c: &CStr,
        _flags: libc::c_int,
        _mode: u64,
        _para_escritura: bool,
        _politica: PoliticaSymlinks,
    ) -> Option<Result<Fd, ErrorSandbox>> {
        None
    }

    #[allow(dead_code)]
    pub fn backend_kernel() -> &'static str {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if let Ok(cwd) = std::env::current_dir() {
                if let Ok(c_cwd) = os_a_cstring(cwd.as_os_str()) {
                    // SAFETY: c_cwd es un CString terminado en NUL vivo durante open(); sin O_CREAT la forma de 2 args es válida.
                    let dfd = unsafe {
                        libc::open(
                            c_cwd.as_ptr(),
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                        )
                    };
                    if dfd >= 0 {
                        let _guard = Fd(dfd);
                        let dot = CString::new(".").unwrap();
                        if intentar_openat2(
                            dfd,
                            &dot,
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                            0,
                            false,
                            PoliticaSymlinks::Bloquear,
                        )
                        .is_some()
                        {
                            return "openat2(RESOLVE_BENEATH+NO_SYMLINKS+NO_MAGICLINKS)";
                        }
                    }
                }
            }
            "openat(O_DIRECTORY+O_NOFOLLOW+O_CLOEXEC)"
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            "openat(O_DIRECTORY+O_NOFOLLOW+O_CLOEXEC)"
        }
    }

    fn mapear_error_dir(dirfd: libc::c_int, c_name: &CStr, err: io::Error) -> ErrorSandbox {
        if err.raw_os_error() == Some(libc::ENOTDIR) {
            // SAFETY: libc::stat es POD; todo ceros es válido.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: dirfd es un directorio válido (o AT_FDCWD), c_name es CStr NUL-terminated y &mut st está alineado.
            if unsafe { libc::fstatat(dirfd, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) }
                == 0
                && (st.st_mode & libc::S_IFMT) == libc::S_IFLNK
            {
                return ErrorSandbox::PermisoDenegado(
                    "permiso denegado: enlace simbólico de directorio bloqueado por el kernel"
                        .to_string(),
                );
            }
        }
        mapear_error_apertura(err, false)
    }

    fn abrir_dir_absoluto(path: &Path, rechazar_symlink_final: bool) -> Result<Fd, ErrorSandbox> {
        let c = os_a_cstring(path.as_os_str())?;
        let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
        if rechazar_symlink_final {
            flags |= libc::O_NOFOLLOW;
        }
        // SAFETY: c es un CString terminado en NUL vivo durante open(); flags no incluye O_CREAT.
        let fd = unsafe { libc::open(c.as_ptr(), flags) };
        if fd < 0 {
            let err = io::Error::last_os_error();
            return Err(if rechazar_symlink_final {
                mapear_error_dir(libc::AT_FDCWD, &c, err)
            } else {
                mapear_error_apertura(err, false)
            });
        }
        Ok(Fd(fd))
    }

    fn caminar_directorios(base: &Fd, comps: &[OsString], crear: bool) -> Result<Fd, ErrorSandbox> {
        // SAFETY: base es un Fd abierto válido; F_DUPFD_CLOEXEC solo requiere el fd mínimo entero (0).
        let dup = unsafe { libc::fcntl(base.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let mut cur = Fd(dup);
        for seg in comps {
            let c_seg = os_a_cstring(seg.as_os_str())?;
            if crear {
                // SAFETY: cur es un Fd de directorio válido y c_seg es un CString terminado en NUL.
                let rc = unsafe { libc::mkdirat(cur.raw(), c_seg.as_ptr(), 0o755 as libc::mode_t) };
                if rc < 0 {
                    let e = io::Error::last_os_error();
                    if e.raw_os_error() != Some(libc::EEXIST) {
                        return Err(mapear_error_apertura(e, true));
                    }
                }
            }
            // SAFETY: cur es un Fd de directorio válido y c_seg es un CString terminado en NUL; sin O_CREAT.
            let next = unsafe {
                libc::openat(
                    cur.raw(),
                    c_seg.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if next < 0 {
                return Err(mapear_error_dir(
                    cur.raw(),
                    &c_seg,
                    io::Error::last_os_error(),
                ));
            }
            cur = Fd(next);
        }
        Ok(cur)
    }

    /// Abre el `dirfd` anclado a la raíz autorizada, impidiendo que la propia raíz sea un symlink.
    pub(super) fn anclar_base(
        base_abs: &Path,
        base_relativa_desde_cwd: Option<&[OsString]>,
        cwd_canon: &Path,
        crear_base: bool,
    ) -> Result<Fd, ErrorSandbox> {
        if let Some(rel_base) = base_relativa_desde_cwd {
            let cwd_fd = abrir_dir_absoluto(cwd_canon, false)?;
            return caminar_directorios(&cwd_fd, rel_base, crear_base);
        }

        if crear_base {
            // Para una base absoluta que aún no existe, creamos solo los tramos faltantes con mkdirat.
            if let Ok(fd) = abrir_dir_absoluto(base_abs, true) {
                return Ok(fd);
            }
            // Buscar el ancestro existente más cercano
            let mut faltantes: Vec<OsString> = Vec::new();
            let mut cur_path = base_abs.to_path_buf();
            while !cur_path.exists() {
                if let Some(name) = cur_path.file_name() {
                    faltantes.push(name.to_os_string());
                    if !cur_path.pop() {
                        break;
                    }
                } else {
                    break;
                }
            }
            faltantes.reverse();
            let ancestro_fd = abrir_dir_absoluto(&cur_path, false)?;
            return caminar_directorios(&ancestro_fd, &faltantes, true);
        }

        abrir_dir_absoluto(base_abs, true)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ObjetivoManual {
        ArchivoLectura,
        Directorio,
        Existe,
        InfoArchivo,
    }

    enum ResultadoManual {
        Fd(Fd),
        Existe(bool),
        Info(InfoArchivo),
    }

    fn dup_fd_cloexec(fd: &Fd) -> Result<Fd, ErrorSandbox> {
        // SAFETY: fd es un Fd abierto válido; F_DUPFD_CLOEXEC duplica con close-on-exec.
        let dup = unsafe { libc::fcntl(fd.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        Ok(Fd(dup))
    }

    fn leer_symlink_en_dirfd(dirfd: &Fd, c_name: &CStr) -> Result<Vec<u8>, ErrorSandbox> {
        let mut cap = 256usize;
        loop {
            let mut buf = vec![0u8; cap];
            // SAFETY: dirfd es un directorio válido, c_name es CStr NUL-terminated y buf tiene
            // capacidad exactamente buf.len() bytes escribibles por readlinkat().
            let n = unsafe {
                libc::readlinkat(
                    dirfd.raw(),
                    c_name.as_ptr(),
                    buf.as_mut_ptr() as *mut libc::c_char,
                    buf.len(),
                )
            };
            if n < 0 {
                return Err(mapear_error_apertura(io::Error::last_os_error(), false));
            }
            let n = n as usize;
            if n < buf.len() {
                buf.truncate(n);
                return Ok(buf);
            }
            if cap >= 65536 {
                return Err(ErrorSandbox::PermisoDenegado(
                    "permiso denegado: destino de enlace simbólico demasiado largo".to_string(),
                ));
            }
            cap *= 2;
        }
    }

    fn encolar_destino_symlink(
        cola: &mut VecDeque<Vec<u8>>,
        destino: &[u8],
    ) -> Result<(), ErrorSandbox> {
        if destino.starts_with(b"/") {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: enlace simbólico absoluto bloqueado".to_string(),
            ));
        }
        if destino.is_empty() {
            return Err(ErrorSandbox::Io(io::Error::from_raw_os_error(libc::ENOENT)));
        }
        let mut nuevos: Vec<Vec<u8>> = destino
            .split(|&b| b == b'/')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_vec())
            .collect();
        if destino.ends_with(b"/") {
            nuevos.push(b".".to_vec());
        }
        for comp in nuevos.into_iter().rev() {
            cola.push_front(comp);
        }
        Ok(())
    }

    /// Resuelve `rel_comps` desde `base_fd` con `openat` + `readlinkat` manteniendo una pila
    /// de descriptores anclada a `base_fd` (usado como respaldo cuando `openat2` no está disponible).
    fn resolver_en_base_manual(
        base_fd: &Fd,
        rel_comps: &[OsString],
        objetivo: ObjetivoManual,
    ) -> Result<ResultadoManual, ErrorSandbox> {
        let mut pila = vec![dup_fd_cloexec(base_fd)?];
        let mut cola: VecDeque<Vec<u8>> = rel_comps
            .iter()
            .map(|s| s.as_os_str().as_bytes().to_vec())
            .collect();
        let mut saltos: usize = 0;

        while let Some(seg) = cola.pop_front() {
            if seg == b"." {
                continue;
            }
            if seg == b".." {
                if pila.len() <= 1 {
                    return Err(ErrorSandbox::PermisoDenegado(
                        "permiso denegado: intento de escape '..' sobre la base del sandbox"
                            .to_string(),
                    ));
                }
                pila.pop();
                continue;
            }

            let c_seg = CString::new(seg).map_err(|_| {
                ErrorSandbox::PermisoDenegado(
                    "permiso denegado: byte nulo detectado en componente de ruta".to_string(),
                )
            })?;
            let cur = pila.last().unwrap();
            let es_ultimo = cola.is_empty();

            if !es_ultimo || objetivo == ObjetivoManual::Directorio {
                // SAFETY: cur es un Fd de directorio válido y c_seg es un CString terminado en NUL; sin O_CREAT.
                let next = unsafe {
                    libc::openat(
                        cur.raw(),
                        c_seg.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if next >= 0 {
                    pila.push(Fd(next));
                    continue;
                }
                let err = io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(libc::ELOOP) | Some(libc::ENOTDIR)) {
                    // SAFETY: libc::stat es POD; todo ceros es válido.
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    // SAFETY: cur es un Fd de directorio válido, c_seg es NUL-terminated y &mut st está alineado.
                    if unsafe {
                        libc::fstatat(
                            cur.raw(),
                            c_seg.as_ptr(),
                            &mut st,
                            libc::AT_SYMLINK_NOFOLLOW,
                        )
                    } == 0
                        && (st.st_mode & libc::S_IFMT) == libc::S_IFLNK
                    {
                        saltos += 1;
                        if saltos > MAX_SALTOS_SYMLINK {
                            return Err(ErrorSandbox::PermisoDenegado(
                                "permiso denegado: exceso de saltos o ciclo en enlaces simbólicos"
                                    .to_string(),
                            ));
                        }
                        let destino = leer_symlink_en_dirfd(cur, &c_seg)?;
                        encolar_destino_symlink(&mut cola, &destino)?;
                        continue;
                    }
                }
                if matches!(err.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                    match objetivo {
                        ObjetivoManual::Existe => return Ok(ResultadoManual::Existe(false)),
                        ObjetivoManual::InfoArchivo => {
                            return Ok(ResultadoManual::Info(InfoArchivo::inexistente()));
                        }
                        ObjetivoManual::ArchivoLectura | ObjetivoManual::Directorio => {}
                    }
                }
                return Err(mapear_error_dir(cur.raw(), &c_seg, err));
            }

            match objetivo {
                ObjetivoManual::ArchivoLectura => {
                    // SAFETY: cur es un Fd de directorio válido y c_seg es un CString terminado en NUL; sin O_CREAT.
                    let raw = unsafe {
                        libc::openat(
                            cur.raw(),
                            c_seg.as_ptr(),
                            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                        )
                    };
                    if raw >= 0 {
                        let fd = Fd(raw);
                        verificar_archivo_regular(&fd)?;
                        return Ok(ResultadoManual::Fd(fd));
                    }
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::ELOOP) {
                        saltos += 1;
                        if saltos > MAX_SALTOS_SYMLINK {
                            return Err(ErrorSandbox::PermisoDenegado(
                                "permiso denegado: exceso de saltos o ciclo en enlaces simbólicos"
                                    .to_string(),
                            ));
                        }
                        let destino = leer_symlink_en_dirfd(cur, &c_seg)?;
                        encolar_destino_symlink(&mut cola, &destino)?;
                        continue;
                    }
                    return Err(mapear_error_apertura(err, false));
                }
                ObjetivoManual::Existe => {
                    // SAFETY: libc::stat es POD; todo ceros es válido.
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    // SAFETY: cur es un Fd de directorio válido, c_seg es NUL-terminated y &mut st está alineado.
                    if unsafe {
                        libc::fstatat(
                            cur.raw(),
                            c_seg.as_ptr(),
                            &mut st,
                            libc::AT_SYMLINK_NOFOLLOW,
                        )
                    } < 0
                    {
                        let err = io::Error::last_os_error();
                        if matches!(err.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                            return Ok(ResultadoManual::Existe(false));
                        }
                        return Err(mapear_error_apertura(err, false));
                    }
                    if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                        saltos += 1;
                        if saltos > MAX_SALTOS_SYMLINK {
                            return Err(ErrorSandbox::PermisoDenegado(
                                "permiso denegado: exceso de saltos o ciclo en enlaces simbólicos"
                                    .to_string(),
                            ));
                        }
                        let destino = leer_symlink_en_dirfd(cur, &c_seg)?;
                        encolar_destino_symlink(&mut cola, &destino)?;
                        continue;
                    }
                    return Ok(ResultadoManual::Existe(true));
                }
                ObjetivoManual::InfoArchivo => {
                    // SAFETY: libc::stat es POD; todo ceros es válido.
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    // SAFETY: cur es un Fd de directorio válido, c_seg es NUL-terminated y &mut st está alineado.
                    if unsafe {
                        libc::fstatat(
                            cur.raw(),
                            c_seg.as_ptr(),
                            &mut st,
                            libc::AT_SYMLINK_NOFOLLOW,
                        )
                    } < 0
                    {
                        let err = io::Error::last_os_error();
                        if matches!(err.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                            return Ok(ResultadoManual::Info(InfoArchivo::inexistente()));
                        }
                        return Err(mapear_error_apertura(err, false));
                    }
                    if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                        saltos += 1;
                        if saltos > MAX_SALTOS_SYMLINK {
                            return Err(ErrorSandbox::PermisoDenegado(
                                "permiso denegado: exceso de saltos o ciclo en enlaces simbólicos"
                                    .to_string(),
                            ));
                        }
                        let destino = leer_symlink_en_dirfd(cur, &c_seg)?;
                        encolar_destino_symlink(&mut cola, &destino)?;
                        continue;
                    }
                    return Ok(ResultadoManual::Info(stat_a_info(&st)?));
                }
                ObjetivoManual::Directorio => unreachable!(),
            }
        }

        match objetivo {
            ObjetivoManual::ArchivoLectura => {
                let dir_fd = pila.pop().unwrap();
                verificar_archivo_regular(&dir_fd)?;
                Ok(ResultadoManual::Fd(dir_fd))
            }
            ObjetivoManual::Directorio => Ok(ResultadoManual::Fd(pila.pop().unwrap())),
            ObjetivoManual::Existe => Ok(ResultadoManual::Existe(true)),
            ObjetivoManual::InfoArchivo => {
                let dir_fd = pila.pop().unwrap();
                Ok(ResultadoManual::Info(fstat_a_info(&dir_fd)?))
            }
        }
    }

    pub(super) fn abrir_archivo_lectura_manual(
        base_fd: &Fd,
        rel_comps: &[OsString],
    ) -> Result<Fd, ErrorSandbox> {
        if rel_comps.is_empty() {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: la ruta apunta a un directorio, no a un archivo regular"
                    .to_string(),
            ));
        }
        match resolver_en_base_manual(base_fd, rel_comps, ObjetivoManual::ArchivoLectura)? {
            ResultadoManual::Fd(fd) => Ok(fd),
            ResultadoManual::Existe(_) | ResultadoManual::Info(_) => unreachable!(),
        }
    }

    pub(super) fn abrir_dir_manual(
        base_fd: &Fd,
        rel_comps: &[OsString],
    ) -> Result<Fd, ErrorSandbox> {
        if rel_comps.is_empty() {
            return dup_fd_cloexec(base_fd);
        }
        match resolver_en_base_manual(base_fd, rel_comps, ObjetivoManual::Directorio)? {
            ResultadoManual::Fd(fd) => Ok(fd),
            ResultadoManual::Existe(_) | ResultadoManual::Info(_) => unreachable!(),
        }
    }

    pub(super) fn existe_manual(
        base_fd: &Fd,
        rel_comps: &[OsString],
    ) -> Result<bool, ErrorSandbox> {
        if rel_comps.is_empty() {
            return Ok(true);
        }
        match resolver_en_base_manual(base_fd, rel_comps, ObjetivoManual::Existe)? {
            ResultadoManual::Existe(v) => Ok(v),
            ResultadoManual::Fd(_) | ResultadoManual::Info(_) => unreachable!(),
        }
    }

    pub(super) fn info_archivo_manual(
        base_fd: &Fd,
        rel_comps: &[OsString],
    ) -> Result<InfoArchivo, ErrorSandbox> {
        if rel_comps.is_empty() {
            return fstat_a_info(base_fd);
        }
        match resolver_en_base_manual(base_fd, rel_comps, ObjetivoManual::InfoArchivo)? {
            ResultadoManual::Info(info) => Ok(info),
            ResultadoManual::Fd(_) | ResultadoManual::Existe(_) => unreachable!(),
        }
    }

    fn stat_a_info(st: &libc::stat) -> Result<InfoArchivo, ErrorSandbox> {
        let tipo_raw = st.st_mode & libc::S_IFMT;
        let (tipo, tamano) = if tipo_raw == libc::S_IFREG {
            ("archivo", st.st_size.max(0) as u64)
        } else if tipo_raw == libc::S_IFDIR {
            ("carpeta", 0)
        } else if tipo_raw == libc::S_IFLNK {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: enlace simbólico bloqueado".to_string(),
            ));
        } else {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: tipo de archivo especial bloqueado (FIFO, socket o dispositivo)"
                    .to_string(),
            ));
        };

        let secs = st.st_mtime as i128;
        let nsec = st.st_mtime_nsec as i128;
        let modificado_ms = if secs < 0 {
            0
        } else {
            let ms_secs = (secs as u64).saturating_mul(1000);
            let ms_nsec = if nsec > 0 {
                (nsec as u64) / 1_000_000
            } else {
                0
            };
            ms_secs.saturating_add(ms_nsec)
        };
        let solo_lectura = (st.st_mode & 0o222) == 0;

        Ok(InfoArchivo {
            existe: true,
            tipo,
            tamano,
            modificado_ms,
            solo_lectura,
        })
    }

    fn fstat_a_info(fd: &Fd) -> Result<InfoArchivo, ErrorSandbox> {
        // SAFETY: libc::stat es POD; todo ceros es válido.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd es un descriptor abierto válido y &mut st está alineado en stack.
        if unsafe { libc::fstat(fd.raw(), &mut st) } < 0 {
            return Err(mapear_error_apertura(io::Error::last_os_error(), false));
        }
        stat_a_info(&st)
    }

    /// Abre un archivo regular dentro de `base_fd` sin TOCTOU (permitiendo symlinks internos solo en lectura bajo `SoloInternos`).
    fn abrir_archivo_en_base(
        base_fd: &Fd,
        rel_comps: &[OsString],
        flags_base: libc::c_int,
        para_escritura: bool,
        politica: PoliticaSymlinks,
    ) -> Result<Fd, ErrorSandbox> {
        if rel_comps.is_empty() {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: la ruta apunta a un directorio, no a un archivo regular"
                    .to_string(),
            ));
        }

        let politica_efectiva = if para_escritura {
            PoliticaSymlinks::Bloquear
        } else {
            politica
        };

        let mut flags = flags_base | libc::O_CLOEXEC | libc::O_NONBLOCK;
        if politica_efectiva == PoliticaSymlinks::Bloquear {
            flags |= libc::O_NOFOLLOW;
        }
        let mode: u64 = if (flags & libc::O_CREAT) != 0 {
            0o666
        } else {
            0
        };

        let rel_c = comps_a_rel_cstring(rel_comps)?;
        let fd = match intentar_openat2(
            base_fd.raw(),
            &rel_c,
            flags,
            mode,
            para_escritura,
            politica_efectiva,
        ) {
            Some(res) => res?,
            None => match politica_efectiva {
                PoliticaSymlinks::SoloInternos => {
                    return abrir_archivo_lectura_manual(base_fd, rel_comps);
                }
                PoliticaSymlinks::Bloquear => {
                    let (dirs, ultimo) = rel_comps.split_at(rel_comps.len() - 1);
                    let padre = caminar_directorios(base_fd, dirs, false)?;
                    let c_ultimo = os_a_cstring(ultimo[0].as_os_str())?;
                    // SAFETY: padre es un Fd de directorio válido y c_ultimo es un CString terminado en NUL.
                    let raw = unsafe {
                        libc::openat(padre.raw(), c_ultimo.as_ptr(), flags, 0o666 as libc::c_uint)
                    };
                    if raw < 0 {
                        return Err(mapear_error_apertura(
                            io::Error::last_os_error(),
                            para_escritura,
                        ));
                    }
                    Fd(raw)
                }
            },
        };

        verificar_archivo_regular(&fd)?;
        Ok(fd)
    }

    /// Comprueba vía `fstat(fd)` sobre el descriptor ya abierto que se trate de un archivo regular (`S_IFREG`).
    fn verificar_archivo_regular(fd: &Fd) -> Result<libc::stat, ErrorSandbox> {
        // SAFETY: libc::stat es POD; todo ceros es válido.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd es un descriptor abierto válido y &mut st está alineado en stack.
        if unsafe { libc::fstat(fd.raw(), &mut st) } < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: solo se permiten archivos regulares (se rechazó FIFO, socket, dispositivo o directorio)".to_string(),
            ));
        }
        Ok(st)
    }

    pub(super) fn leer_desde_fd(fd: Fd) -> Result<Vec<u8>, ErrorSandbox> {
        let st = verificar_archivo_regular(&fd)?;
        if st.st_size > 0 && (st.st_size as u64) > MAX_LECTURA_BYTES {
            return Err(ErrorSandbox::PermisoDenegado(format!(
                "permiso denegado: el archivo excede el límite seguro de {} bytes",
                MAX_LECTURA_BYTES
            )));
        }
        // SAFETY: fd.into_raw() transfiere la propiedad exclusiva del descriptor abierto válido a File.
        let file = unsafe { std::fs::File::from_raw_fd(fd.into_raw()) };
        let mut buf = Vec::new();
        file.take(MAX_LECTURA_BYTES + 1).read_to_end(&mut buf)?;
        if (buf.len() as u64) > MAX_LECTURA_BYTES {
            return Err(ErrorSandbox::PermisoDenegado(format!(
                "permiso denegado: el archivo excede el límite seguro de {} bytes",
                MAX_LECTURA_BYTES
            )));
        }
        Ok(buf)
    }

    pub(super) fn listar_en_dirfd(dir_fd: &Fd) -> Result<Vec<String>, ErrorSandbox> {
        // SAFETY: dir_fd es un Fd de directorio abierto válido; F_DUPFD_CLOEXEC duplica con close-on-exec.
        let dup = unsafe { libc::fcntl(dir_fd.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        // SAFETY: dup >= 0 es un fd duplicado exclusivo; si fdopendir tiene éxito toma propiedad (cerrado en DirStream::drop).
        let dirp = unsafe { libc::fdopendir(dup) };
        if dirp.is_null() {
            // SAFETY: fdopendir devolvió NULL, por lo que no tomó propiedad de dup y debemos cerrarlo aquí.
            unsafe {
                libc::close(dup);
            }
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let stream = DirStream(dirp);
        let mut nombres = Vec::new();
        loop {
            // SAFETY: stream.0 es un DIR* válido propiedad exclusiva de esta función (sin acceso concurrente).
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                break;
            }
            // SAFETY: entry != NULL y d_name es una cadena C terminada en NUL válida hasta el siguiente readdir/closedir.
            let c_name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let bytes = c_name.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            nombres.push(String::from_utf8_lossy(bytes).into_owned());
        }
        nombres.sort();
        Ok(nombres)
    }

    fn listar_cstrings_en_dirfd(dir_fd: &Fd) -> Result<Vec<CString>, ErrorSandbox> {
        // SAFETY: dir_fd es un Fd de directorio abierto válido; F_DUPFD_CLOEXEC duplica con close-on-exec.
        let dup = unsafe { libc::fcntl(dir_fd.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        // SAFETY: dup >= 0 es un fd duplicado exclusivo; si fdopendir tiene éxito toma propiedad (cerrado en DirStream::drop).
        let dirp = unsafe { libc::fdopendir(dup) };
        if dirp.is_null() {
            // SAFETY: fdopendir devolvió NULL, por lo que no tomó propiedad de dup y debemos cerrarlo aquí.
            unsafe {
                libc::close(dup);
            }
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let stream = DirStream(dirp);
        let mut nombres = Vec::new();
        loop {
            // SAFETY: stream.0 es un DIR* válido propiedad exclusiva de esta función (sin acceso concurrente).
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                break;
            }
            // SAFETY: entry != NULL y d_name es una cadena C terminada en NUL válida hasta el siguiente readdir/closedir.
            let c_name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let bytes = c_name.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            nombres.push(c_name.to_owned());
        }
        Ok(nombres)
    }

    /// Borra un archivo o carpeta recursivamente relativo a `padre_fd` SIN seguir enlaces simbólicos jamás.
    fn borrar_en_dirfd(padre_fd: &Fd, nombre: &CStr) -> Result<(), ErrorSandbox> {
        // SAFETY: libc::stat es POD; todo ceros es válido.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: padre_fd es un directorio válido, nombre es CStr NUL-terminated y &mut st está alineado.
        if unsafe {
            libc::fstatat(
                padre_fd.raw(),
                nombre.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } < 0
        {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }

        if (st.st_mode & libc::S_IFMT) == libc::S_IFDIR {
            // SAFETY: padre_fd es un directorio válido y nombre es CStr NUL-terminated; sin O_CREAT.
            let hijo_raw = unsafe {
                libc::openat(
                    padre_fd.raw(),
                    nombre.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if hijo_raw < 0 {
                return Err(mapear_error_dir(
                    padre_fd.raw(),
                    nombre,
                    io::Error::last_os_error(),
                ));
            }
            let hijo_fd = Fd(hijo_raw);
            let entradas = listar_cstrings_en_dirfd(&hijo_fd)?;
            for ent in entradas {
                borrar_en_dirfd(&hijo_fd, &ent)?;
            }
            drop(hijo_fd);
            // SAFETY: padre_fd es un directorio válido y nombre es CStr NUL-terminated.
            if unsafe { libc::unlinkat(padre_fd.raw(), nombre.as_ptr(), libc::AT_REMOVEDIR) } < 0 {
                return Err(ErrorSandbox::Io(io::Error::last_os_error()));
            }
        } else {
            // Archivo regular, enlace simbólico, FIFO, etc.: borra solo la entrada sin seguir destino.
            // SAFETY: padre_fd es un directorio válido y nombre es CStr NUL-terminated.
            if unsafe { libc::unlinkat(padre_fd.raw(), nombre.as_ptr(), 0) } < 0 {
                return Err(ErrorSandbox::Io(io::Error::last_os_error()));
            }
        }
        Ok(())
    }

    pub fn leer_bytes(ruta: &str, permitidas: &[String]) -> Result<Vec<u8>, ErrorSandbox> {
        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let c = os_a_cstring(p.as_os_str())?;
                // SAFETY: c es un CString terminado en NUL vivo durante open(); sin O_CREAT.
                let raw = unsafe {
                    libc::open(
                        c.as_ptr(),
                        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                    )
                };
                if raw < 0 {
                    return Err(mapear_error_apertura(io::Error::last_os_error(), false));
                }
                leer_desde_fd(Fd(raw))
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica,
            } => {
                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                )?;
                let fd =
                    abrir_archivo_en_base(&base_fd, &rel_comps, libc::O_RDONLY, false, politica)?;
                leer_desde_fd(fd)
            }
        }
    }

    pub fn escribir_bytes(
        ruta: &str,
        datos: &[u8],
        permitidas: &[String],
        modo_agregar: bool,
    ) -> Result<(), ErrorSandbox> {
        let flags_base = if modo_agregar {
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND
        } else {
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC
        };

        let fd = match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let c = os_a_cstring(p.as_os_str())?;
                // SAFETY: c es un CString terminado en NUL vivo durante open() con modo 0o666.
                let raw = unsafe {
                    libc::open(
                        c.as_ptr(),
                        flags_base | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                        0o666 as libc::c_uint,
                    )
                };
                if raw < 0 {
                    return Err(mapear_error_apertura(io::Error::last_os_error(), true));
                }
                let fd = Fd(raw);
                verificar_archivo_regular(&fd)?;
                fd
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica: _,
            } => {
                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                )?;
                abrir_archivo_en_base(
                    &base_fd,
                    &rel_comps,
                    flags_base,
                    true,
                    PoliticaSymlinks::Bloquear,
                )?
            }
        };

        // SAFETY: fd.into_raw() transfiere la propiedad exclusiva del descriptor abierto válido a File.
        let mut file = unsafe { std::fs::File::from_raw_fd(fd.into_raw()) };
        file.write_all(datos)?;
        Ok(())
    }

    pub fn existe(ruta: &str, permitidas: &[String]) -> Result<bool, ErrorSandbox> {
        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let c = os_a_cstring(p.as_os_str())?;
                // SAFETY: libc::stat es POD; todo ceros es válido.
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: AT_FDCWD es válido, c es CString NUL-terminated y &mut st está alineado.
                if unsafe {
                    libc::fstatat(
                        libc::AT_FDCWD,
                        c.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                } < 0
                {
                    let e = io::Error::last_os_error();
                    if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                        return Ok(false);
                    }
                    return Err(mapear_error_apertura(e, false));
                }
                if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                    return Err(ErrorSandbox::PermisoDenegado(
                        "permiso denegado: enlace simbólico bloqueado".to_string(),
                    ));
                }
                Ok(true)
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica,
            } => {
                let base_fd = match anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                ) {
                    Ok(fd) => fd,
                    Err(ErrorSandbox::Io(e))
                        if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) =>
                    {
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                };

                if rel_comps.is_empty() {
                    return Ok(true);
                }

                if politica == PoliticaSymlinks::SoloInternos {
                    #[cfg(any(target_os = "linux", target_os = "android"))]
                    {
                        let rel_c = comps_a_rel_cstring(&rel_comps)?;
                        match intentar_openat2(
                            base_fd.raw(),
                            &rel_c,
                            libc::O_PATH | libc::O_CLOEXEC,
                            0,
                            false,
                            PoliticaSymlinks::SoloInternos,
                        ) {
                            Some(Ok(_fd)) => return Ok(true),
                            Some(Err(ErrorSandbox::Io(ref e)))
                                if matches!(
                                    e.raw_os_error(),
                                    Some(libc::ENOENT) | Some(libc::ENOTDIR)
                                ) =>
                            {
                                return Ok(false);
                            }
                            Some(Err(e)) => return Err(e),
                            None => {}
                        }
                    }
                    return existe_manual(&base_fd, &rel_comps);
                }

                let (dirs, ultimo) = rel_comps.split_at(rel_comps.len() - 1);
                let padre = match caminar_directorios(&base_fd, dirs, false) {
                    Ok(fd) => fd,
                    Err(ErrorSandbox::Io(e))
                        if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) =>
                    {
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                };

                let c_ultimo = os_a_cstring(ultimo[0].as_os_str())?;
                // SAFETY: libc::stat es POD; todo ceros es válido.
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: padre es un Fd de directorio válido, c_ultimo es NUL-terminated y &mut st está alineado.
                if unsafe {
                    libc::fstatat(
                        padre.raw(),
                        c_ultimo.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                } < 0
                {
                    let e = io::Error::last_os_error();
                    if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                        return Ok(false);
                    }
                    return Err(mapear_error_apertura(e, false));
                }
                if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                    return Err(ErrorSandbox::PermisoDenegado(
                        "permiso denegado: enlace simbólico bloqueado".to_string(),
                    ));
                }
                Ok(true)
            }
        }
    }

    pub fn info_archivo(ruta: &str, permitidas: &[String]) -> Result<InfoArchivo, ErrorSandbox> {
        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let c = os_a_cstring(p.as_os_str())?;
                // SAFETY: libc::stat es POD; todo ceros es válido.
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: AT_FDCWD es válido, c es CString NUL-terminated y &mut st está alineado.
                if unsafe {
                    libc::fstatat(
                        libc::AT_FDCWD,
                        c.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                } < 0
                {
                    let e = io::Error::last_os_error();
                    if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                        return Ok(InfoArchivo::inexistente());
                    }
                    return Err(mapear_error_apertura(e, false));
                }
                stat_a_info(&st)
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica,
            } => {
                let base_fd = match anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                ) {
                    Ok(fd) => fd,
                    Err(ErrorSandbox::Io(e))
                        if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) =>
                    {
                        return Ok(InfoArchivo::inexistente());
                    }
                    Err(e) => return Err(e),
                };

                if rel_comps.is_empty() {
                    return fstat_a_info(&base_fd);
                }

                if politica == PoliticaSymlinks::SoloInternos {
                    #[cfg(any(target_os = "linux", target_os = "android"))]
                    {
                        let rel_c = comps_a_rel_cstring(&rel_comps)?;
                        match intentar_openat2(
                            base_fd.raw(),
                            &rel_c,
                            libc::O_PATH | libc::O_CLOEXEC,
                            0,
                            false,
                            PoliticaSymlinks::SoloInternos,
                        ) {
                            Some(Ok(fd)) => return fstat_a_info(&fd),
                            Some(Err(ErrorSandbox::Io(ref e)))
                                if matches!(
                                    e.raw_os_error(),
                                    Some(libc::ENOENT) | Some(libc::ENOTDIR)
                                ) =>
                            {
                                return Ok(InfoArchivo::inexistente());
                            }
                            Some(Err(e)) => return Err(e),
                            None => {}
                        }
                    }
                    return info_archivo_manual(&base_fd, &rel_comps);
                }

                let (dirs, ultimo) = rel_comps.split_at(rel_comps.len() - 1);
                let padre = match caminar_directorios(&base_fd, dirs, false) {
                    Ok(fd) => fd,
                    Err(ErrorSandbox::Io(e))
                        if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) =>
                    {
                        return Ok(InfoArchivo::inexistente());
                    }
                    Err(e) => return Err(e),
                };

                let c_ultimo = os_a_cstring(ultimo[0].as_os_str())?;
                // SAFETY: libc::stat es POD; todo ceros es válido.
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: padre es un Fd de directorio válido, c_ultimo es NUL-terminated y &mut st está alineado.
                if unsafe {
                    libc::fstatat(
                        padre.raw(),
                        c_ultimo.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                } < 0
                {
                    let e = io::Error::last_os_error();
                    if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) {
                        return Ok(InfoArchivo::inexistente());
                    }
                    return Err(mapear_error_apertura(e, false));
                }
                stat_a_info(&st)
            }
        }
    }

    pub fn crear_carpeta(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                std::fs::create_dir_all(p)?;
                Ok(())
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica: _,
            } => {
                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    true,
                )?;
                let _ = caminar_directorios(&base_fd, &rel_comps, true)?;
                Ok(())
            }
        }
    }

    pub fn listar_carpeta(ruta: &str, permitidas: &[String]) -> Result<Vec<String>, ErrorSandbox> {
        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let fd = abrir_dir_absoluto(&p, true)?;
                listar_en_dirfd(&fd)
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica,
            } => {
                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                )?;
                if rel_comps.is_empty() {
                    return listar_en_dirfd(&base_fd);
                }
                let rel_c = comps_a_rel_cstring(&rel_comps)?;
                let dir_fd = match politica {
                    PoliticaSymlinks::Bloquear => {
                        let flags =
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
                        match intentar_openat2(
                            base_fd.raw(),
                            &rel_c,
                            flags,
                            0,
                            false,
                            PoliticaSymlinks::Bloquear,
                        ) {
                            Some(Ok(fd)) => fd,
                            Some(Err(ErrorSandbox::Io(ref e)))
                                if e.raw_os_error() == Some(libc::ENOTDIR) =>
                            {
                                caminar_directorios(&base_fd, &rel_comps, false)?
                            }
                            Some(Err(e)) => return Err(e),
                            None => caminar_directorios(&base_fd, &rel_comps, false)?,
                        }
                    }
                    PoliticaSymlinks::SoloInternos => {
                        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
                        match intentar_openat2(
                            base_fd.raw(),
                            &rel_c,
                            flags,
                            0,
                            false,
                            PoliticaSymlinks::SoloInternos,
                        ) {
                            Some(Ok(fd)) => fd,
                            Some(Err(e)) => return Err(e),
                            None => abrir_dir_manual(&base_fd, &rel_comps)?,
                        }
                    }
                };
                listar_en_dirfd(&dir_fd)
            }
        }
    }

    pub fn borrar(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
        validar_cadena_ruta(ruta)?;
        let cwd_canon = std::env::current_dir()
            .and_then(std::fs::canonicalize)
            .map_err(ErrorSandbox::Io)?;

        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let abs = normalizar_lexico(&p, &cwd_canon);
                if abs == Path::new("/") || abs == cwd_canon {
                    return Err(ErrorSandbox::PermisoDenegado(
                        "permiso denegado: no se permite borrar la raíz del sistema ni el directorio actual".to_string(),
                    ));
                }
                let padre = abs.parent().ok_or_else(|| {
                    ErrorSandbox::PermisoDenegado(
                        "permiso denegado: ruta sin directorio padre".to_string(),
                    )
                })?;
                let hoja = abs.file_name().ok_or_else(|| {
                    ErrorSandbox::PermisoDenegado(
                        "permiso denegado: nombre de objetivo inválido".to_string(),
                    )
                })?;
                let padre_fd = abrir_dir_absoluto(padre, false)?;
                let c_hoja = os_a_cstring(hoja)?;
                borrar_en_dirfd(&padre_fd, &c_hoja)
            }
            RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
                politica: _,
            } => {
                if rel_comps.is_empty() {
                    if base_abs == Path::new("/") || base_abs == cwd_canon {
                        return Err(ErrorSandbox::PermisoDenegado(
                            "permiso denegado: no se permite borrar la raíz del sistema ni el directorio actual".to_string(),
                        ));
                    }
                    let padre_path = base_abs.parent().ok_or_else(|| {
                        ErrorSandbox::PermisoDenegado(
                            "permiso denegado: ruta sin directorio padre".to_string(),
                        )
                    })?;
                    let hoja = base_abs.file_name().ok_or_else(|| {
                        ErrorSandbox::PermisoDenegado(
                            "permiso denegado: nombre de directorio inválido".to_string(),
                        )
                    })?;
                    let padre_fd = if let Some(rel_base) = base_relativa_desde_cwd.as_deref() {
                        if rel_base.is_empty() {
                            return Err(ErrorSandbox::PermisoDenegado(
                                "permiso denegado: no se permite borrar el directorio actual"
                                    .to_string(),
                            ));
                        }
                        let cwd_fd = abrir_dir_absoluto(&cwd_canon, false)?;
                        caminar_directorios(&cwd_fd, &rel_base[..rel_base.len() - 1], false)?
                    } else {
                        abrir_dir_absoluto(padre_path, false)?
                    };
                    let c_hoja = os_a_cstring(hoja)?;
                    // Verificar que el propio directorio raíz no fue reemplazado por un symlink
                    // SAFETY: libc::stat es POD; todo ceros es válido.
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    // SAFETY: padre_fd es un directorio válido, c_hoja es NUL-terminated y &mut st está alineado.
                    if unsafe {
                        libc::fstatat(
                            padre_fd.raw(),
                            c_hoja.as_ptr(),
                            &mut st,
                            libc::AT_SYMLINK_NOFOLLOW,
                        )
                    } == 0
                        && (st.st_mode & libc::S_IFMT) == libc::S_IFLNK
                    {
                        return Err(ErrorSandbox::PermisoDenegado(
                            "permiso denegado: la raíz del sandbox fue reemplazada por un enlace simbólico".to_string(),
                        ));
                    }
                    return borrar_en_dirfd(&padre_fd, &c_hoja);
                }

                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                )?;
                let (dirs, ultimo) = rel_comps.split_at(rel_comps.len() - 1);
                let padre_fd = caminar_directorios(&base_fd, dirs, false)?;
                let c_ultimo = os_a_cstring(ultimo[0].as_os_str())?;
                borrar_en_dirfd(&padre_fd, &c_ultimo)
            }
        }
    }
}

// ============================ RESPALDO WINDOWS ============================

#[cfg(not(unix))]
mod imp {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::{Read, Write};

    #[allow(dead_code)]
    pub fn backend_kernel() -> &'static str {
        "windows-strict-lexical"
    }

    fn ruta_final(obj: RutaObjetivo) -> PathBuf {
        match obj {
            RutaObjetivo::SinRestriccion(p) => p,
            RutaObjetivo::Confinada {
                mut base_abs,
                rel_comps,
                ..
            } => {
                for c in rel_comps {
                    base_abs.push(c);
                }
                base_abs
            }
        }
    }

    fn rechazar_symlink(p: &Path) -> Result<(), ErrorSandbox> {
        if let Ok(meta) = fs::symlink_metadata(p) {
            if meta.file_type().is_symlink() {
                return Err(ErrorSandbox::PermisoDenegado(
                    "permiso denegado: enlace simbólico bloqueado".to_string(),
                ));
            }
        }
        Ok(())
    }

    pub fn leer_bytes(ruta: &str, permitidas: &[String]) -> Result<Vec<u8>, ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        rechazar_symlink(&p)?;
        let f = fs::File::open(&p)?;
        let mut buf = Vec::new();
        f.take(MAX_LECTURA_BYTES + 1).read_to_end(&mut buf)?;
        if (buf.len() as u64) > MAX_LECTURA_BYTES {
            return Err(ErrorSandbox::PermisoDenegado(format!(
                "permiso denegado: el archivo excede el límite seguro de {} bytes",
                MAX_LECTURA_BYTES
            )));
        }
        Ok(buf)
    }

    pub fn escribir_bytes(
        ruta: &str,
        datos: &[u8],
        permitidas: &[String],
        modo_agregar: bool,
    ) -> Result<(), ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        rechazar_symlink(&p)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true);
        if modo_agregar {
            opts.append(true);
        } else {
            opts.truncate(true);
        }
        let mut f = opts.open(&p)?;
        f.write_all(datos)?;
        Ok(())
    }

    pub fn existe(ruta: &str, permitidas: &[String]) -> Result<bool, ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        rechazar_symlink(&p)?;
        Ok(p.exists())
    }

    pub fn info_archivo(ruta: &str, permitidas: &[String]) -> Result<InfoArchivo, ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        let meta = match fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(InfoArchivo::inexistente());
            }
            Err(e) => return Err(ErrorSandbox::Io(e)),
        };
        if meta.file_type().is_symlink() {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: enlace simbólico bloqueado".to_string(),
            ));
        }
        let tipo = if meta.is_dir() {
            "carpeta"
        } else if meta.is_file() {
            "archivo"
        } else {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: tipo de archivo especial bloqueado".to_string(),
            ));
        };
        let tamano = if meta.is_dir() { 0 } else { meta.len() };
        let modificado_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        let solo_lectura = meta.permissions().readonly();
        Ok(InfoArchivo {
            existe: true,
            tipo,
            tamano,
            modificado_ms,
            solo_lectura,
        })
    }

    pub fn crear_carpeta(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        fs::create_dir_all(&p)?;
        Ok(())
    }

    pub fn listar_carpeta(ruta: &str, permitidas: &[String]) -> Result<Vec<String>, ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        rechazar_symlink(&p)?;
        let mut nombres = Vec::new();
        for e in fs::read_dir(&p)?.flatten() {
            nombres.push(e.file_name().to_string_lossy().into_owned());
        }
        nombres.sort();
        Ok(nombres)
    }

    pub fn borrar(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
        let p = ruta_final(resolver_objetivo(ruta, permitidas)?);
        if p.parent().is_none() {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: no se permite borrar la raíz".to_string(),
            ));
        }
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.file_type().is_dir() {
                fs::remove_dir_all(&p)?;
            } else {
                fs::remove_file(&p)?;
            }
        } else {
            fs::remove_file(&p)?;
        }
        Ok(())
    }
}

// ============================ API PÚBLICA ============================

#[allow(dead_code)]
pub fn backend_kernel() -> &'static str {
    imp::backend_kernel()
}

pub fn leer_bytes(ruta: &str, permitidas: &[String]) -> Result<Vec<u8>, ErrorSandbox> {
    imp::leer_bytes(ruta, permitidas)
}

pub fn leer_texto(ruta: &str, permitidas: &[String]) -> Result<String, ErrorSandbox> {
    let bytes = imp::leer_bytes(ruta, permitidas)?;
    String::from_utf8(bytes)
        .map_err(|e| ErrorSandbox::Io(io::Error::new(io::ErrorKind::InvalidData, e)))
}

pub fn escribir_bytes(ruta: &str, datos: &[u8], permitidas: &[String]) -> Result<(), ErrorSandbox> {
    imp::escribir_bytes(ruta, datos, permitidas, false)
}

pub fn agregar_bytes(ruta: &str, datos: &[u8], permitidas: &[String]) -> Result<(), ErrorSandbox> {
    imp::escribir_bytes(ruta, datos, permitidas, true)
}

pub fn existe(ruta: &str, permitidas: &[String]) -> Result<bool, ErrorSandbox> {
    imp::existe(ruta, permitidas)
}

pub fn info_archivo(ruta: &str, permitidas: &[String]) -> Result<InfoArchivo, ErrorSandbox> {
    imp::info_archivo(ruta, permitidas)
}

pub fn crear_carpeta(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
    imp::crear_carpeta(ruta, permitidas)
}

pub fn listar_carpeta(ruta: &str, permitidas: &[String]) -> Result<Vec<String>, ErrorSandbox> {
    imp::listar_carpeta(ruta, permitidas)
}

pub fn borrar(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
    imp::borrar(ruta, permitidas)
}

// ============================ PRUEBAS OFENSIVAS ============================

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir_prueba(etiqueta: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("lux_v33_sfs_{}_{}", etiqueta, std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::canonicalize(&base).unwrap()
    }

    #[test]
    fn test_v33_crud_basico_dentro_del_sandbox() {
        eprintln!("[sandbox_fs] backend activo: {}", backend_kernel());
        let raiz = dir_prueba("crud");
        let caja = raiz.join("mi_caja");
        let permitidas = vec![caja.to_string_lossy().into_owned()];

        let caja_s = caja.to_string_lossy().into_owned();
        let sub_s = caja.join("sub").to_string_lossy().into_owned();
        let arch_s = caja.join("sub/datos.txt").to_string_lossy().into_owned();

        assert!(!existe(&caja_s, &permitidas).unwrap());
        crear_carpeta(&sub_s, &permitidas).unwrap();
        assert!(existe(&caja_s, &permitidas).unwrap());
        assert!(existe(&sub_s, &permitidas).unwrap());

        escribir_bytes(&arch_s, b"hola ", &permitidas).unwrap();
        agregar_bytes(&arch_s, b"lux v3.3", &permitidas).unwrap();
        assert_eq!(leer_texto(&arch_s, &permitidas).unwrap(), "hola lux v3.3");
        assert_eq!(
            listar_carpeta(&sub_s, &permitidas).unwrap(),
            vec!["datos.txt"]
        );

        borrar(&arch_s, &permitidas).unwrap();
        assert!(!existe(&arch_s, &permitidas).unwrap());

        borrar(&caja_s, &permitidas).unwrap();
        assert!(!existe(&caja_s, &permitidas).unwrap());
        let _ = fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v33_bloquea_traversal_y_prefijo_enganoso_php() {
        let raiz = dir_prueba("prefijo");
        let app = raiz.join("app");
        let app_secreto = raiz.join("app_secreto");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&app_secreto).unwrap();
        fs::write(app_secreto.join("clave.txt"), "TOP_SECRET").unwrap();

        let permitidas = vec![app.to_string_lossy().into_owned()];

        // Clásico bypass de open_basedir en PHP: prefijo de texto compartido
        let ataque_prefijo = app_secreto.join("clave.txt").to_string_lossy().into_owned();
        assert!(matches!(
            leer_texto(&ataque_prefijo, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(m)) if m.starts_with("permiso denegado:")
        ));

        // Traversal clásico con ..
        let ataque_rel = format!("{}/../app_secreto/clave.txt", app.display());
        assert!(matches!(
            leer_texto(&ataque_rel, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(m)) if m.starts_with("permiso denegado:")
        ));

        let _ = fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v33_bloquea_null_byte_injection() {
        let raiz = dir_prueba("nullbyte");
        let permitidas = vec![raiz.to_string_lossy().into_owned()];
        let ruta_mala = format!("{}/hola.txt\0.jpg", raiz.display());

        assert!(matches!(
            leer_texto(&ruta_mala, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            escribir_bytes(&ruta_mala, b"x", &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            existe(&ruta_mala, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v33_bloquea_symlink_final_intermedio_y_raiz() {
        use std::os::unix::fs::symlink;

        let raiz = dir_prueba("symlinks");
        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        fs::create_dir_all(&caja).unwrap();
        fs::create_dir_all(&externo).unwrap();
        fs::write(externo.join("secreto.txt"), "NO_TOCAR").unwrap();

        let permitidas = vec![caja.to_string_lossy().into_owned()];

        // 1) Symlink en archivo final
        let link_arch = caja.join("link.txt");
        symlink(externo.join("secreto.txt"), &link_arch).unwrap();
        assert!(matches!(
            leer_texto(&link_arch.to_string_lossy(), &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            escribir_bytes(&link_arch.to_string_lossy(), b"pwn", &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            existe(&link_arch.to_string_lossy(), &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // 2) Symlink en directorio intermedio (ataque TOCTOU de subcarpeta)
        let link_dir = caja.join("puente");
        symlink(&externo, &link_dir).unwrap();
        let objetivo_intermedio = link_dir.join("secreto.txt").to_string_lossy().into_owned();
        assert!(matches!(
            leer_texto(&objetivo_intermedio, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            listar_carpeta(&link_dir.to_string_lossy(), &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // 3) Symlink en la propia raíz del sandbox
        let caja_falsa = raiz.join("caja_falsa");
        symlink(&externo, &caja_falsa).unwrap();
        let perm_falso = vec![caja_falsa.to_string_lossy().into_owned()];
        assert!(matches!(
            leer_texto(
                &caja_falsa.join("secreto.txt").to_string_lossy(),
                &perm_falso
            ),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        assert_eq!(
            fs::read_to_string(externo.join("secreto.txt")).unwrap(),
            "NO_TOCAR"
        );
        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v33_bloquea_fifo_named_pipe_sin_colgarse() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let raiz = dir_prueba("fifo");
        let fifo = raiz.join("trampa.pipe");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
        let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) };
        assert_eq!(rc, 0, "mkfifo debería crear la tubería de prueba");

        let permitidas = vec![raiz.to_string_lossy().into_owned()];
        let fifo_s = fifo.to_string_lossy().into_owned();

        // Ninguna de las dos llamadas debe bloquearse ni permitir lectura/escritura
        assert!(matches!(
            leer_texto(&fifo_s, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            escribir_bytes(&fifo_s, b"hola", &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v33_borrado_recursivo_no_sigue_symlinks_externos() {
        use std::os::unix::fs::symlink;

        let raiz = dir_prueba("unlinkat");
        let caja = raiz.join("caja");
        let externo = raiz.join("externo_intocable");
        fs::create_dir_all(caja.join("dentro")).unwrap();
        fs::create_dir_all(&externo).unwrap();
        fs::write(caja.join("dentro/a.txt"), "ok").unwrap();
        fs::write(externo.join("importante.txt"), "INTACTO").unwrap();

        // Plantar enlace simbólico hacia la carpeta externa dentro del sandbox
        symlink(&externo, caja.join("dentro/trampa_externa")).unwrap();

        let permitidas = vec![caja.to_string_lossy().into_owned()];
        borrar(&caja.to_string_lossy(), &permitidas).unwrap();

        assert!(!caja.exists(), "la carpeta del sandbox debió borrarse");
        assert_eq!(
            fs::read_to_string(externo.join("importante.txt")).unwrap(),
            "INTACTO",
            "el borrado recursivo jamás debe tocar archivos detrás de un symlink"
        );
        let _ = fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v33_prohibe_borrar_raiz_o_cwd() {
        assert!(matches!(
            borrar("/", &[]),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            borrar(".", &[]),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
    }

    #[test]
    fn test_v42_analizar_regla_archivo_y_especificidad() {
        assert_eq!(
            analizar_regla_archivo("enlaces:./datos"),
            (PoliticaSymlinks::SoloInternos, "./datos")
        );
        assert_eq!(
            analizar_regla_archivo("./datos"),
            (PoliticaSymlinks::Bloquear, "./datos")
        );
        assert_eq!(
            analizar_regla_archivo("enlaces:"),
            (PoliticaSymlinks::SoloInternos, "")
        );

        let raiz = dir_prueba("especificidad");
        let caja = raiz.join("caja");
        let estricto = caja.join("estricto");
        let permisivo = caja.join("permisivo");
        fs::create_dir_all(&estricto).unwrap();
        fs::create_dir_all(&permisivo).unwrap();

        // 1) Más específica (estricto sin enlaces) prevalece sobre enlaces:caja
        let reglas1 = vec![
            format!("enlaces:{}", caja.display()),
            estricto.to_string_lossy().into_owned(),
        ];
        match resolver_objetivo(&estricto.join("a.txt").to_string_lossy(), &reglas1).unwrap() {
            RutaObjetivo::Confinada { politica, .. } => {
                assert_eq!(politica, PoliticaSymlinks::Bloquear);
            }
            _ => panic!("esperaba Confinada"),
        }

        // 2) Más específica (enlaces:permisivo) prevalece sobre caja sin enlaces
        let reglas2 = vec![
            caja.to_string_lossy().into_owned(),
            format!("enlaces:{}", permisivo.display()),
        ];
        match resolver_objetivo(&permisivo.join("a.txt").to_string_lossy(), &reglas2).unwrap() {
            RutaObjetivo::Confinada { politica, .. } => {
                assert_eq!(politica, PoliticaSymlinks::SoloInternos);
            }
            _ => panic!("esperaba Confinada"),
        }

        // 3) Empate exacto prioriza SoloInternos
        let reglas3 = vec![
            caja.to_string_lossy().into_owned(),
            format!("enlaces:{}", caja.display()),
        ];
        match resolver_objetivo(&caja.join("a.txt").to_string_lossy(), &reglas3).unwrap() {
            RutaObjetivo::Confinada { politica, .. } => {
                assert_eq!(politica, PoliticaSymlinks::SoloInternos);
            }
            _ => panic!("esperaba Confinada"),
        }

        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_enlaces_internos_lectura_inspeccion_y_bloqueos() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let raiz = dir_prueba("v42_enlaces");
        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        let sub = caja.join("sub");
        let sub2 = sub.join("anidado");
        fs::create_dir_all(&sub2).unwrap();
        fs::create_dir_all(&externo).unwrap();

        fs::write(sub.join("real.txt"), "contenido interno").unwrap();
        fs::write(sub2.join("profundo.txt"), "cadena ok").unwrap();
        fs::write(externo.join("secreto.txt"), "SECRETO_EXTERNO").unwrap();

        // 1) Symlink relativo a archivo interno
        let link_rel = caja.join("alias.txt");
        symlink("sub/real.txt", &link_rel).unwrap();

        // 2) Symlink de directorio intermedio + cadena de symlinks
        let link_dir = caja.join("acceso_sub");
        symlink("sub", &link_dir).unwrap();
        let link_dir2 = caja.join("cadena_dir");
        symlink("acceso_sub/anidado", &link_dir2).unwrap();
        let link_cadena_arch = caja.join("cadena_arch.txt");
        symlink("cadena_dir/profundo.txt", &link_cadena_arch).unwrap();

        // 3) Enlace interno roto
        let link_roto = caja.join("roto.txt");
        symlink("sub/no_existe.txt", &link_roto).unwrap();

        // 4) Escape ../ (archivo y directorio, directo y desde subcarpeta)
        let link_escape_arch = caja.join("escape_arch.txt");
        symlink("../externo/secreto.txt", &link_escape_arch).unwrap();
        let link_escape_dir = caja.join("escape_dir");
        symlink("../externo", &link_escape_dir).unwrap();
        let link_escape_anidado = sub.join("escape_doble.txt");
        symlink("../../externo/secreto.txt", &link_escape_anidado).unwrap();

        // 5) Symlink absoluto (externo e interno)
        let link_abs_ext = caja.join("abs_ext.txt");
        symlink(externo.join("secreto.txt"), &link_abs_ext).unwrap();
        let link_abs_int = caja.join("abs_int.txt");
        symlink(sub.join("real.txt"), &link_abs_int).unwrap();

        // 6) Ciclo de symlinks
        let ciclo_a = caja.join("ciclo_a");
        let ciclo_b = caja.join("ciclo_b");
        symlink("ciclo_b", &ciclo_a).unwrap();
        symlink("ciclo_a", &ciclo_b).unwrap();

        // 7) FIFO por symlink interno
        let fifo = sub.join("tubo.pipe");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );
        let link_fifo = caja.join("link_fifo.pipe");
        symlink("sub/tubo.pipe", &link_fifo).unwrap();

        // --- Sin prefijo "enlaces:": bloqueo total incluso para symlinks internos ---
        let perm_estricto = vec![caja.to_string_lossy().into_owned()];
        assert!(matches!(
            leer_texto(&link_rel.to_string_lossy(), &perm_estricto),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            existe(&link_rel.to_string_lossy(), &perm_estricto),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            listar_carpeta(&link_dir.to_string_lossy(), &perm_estricto),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            escribir_bytes(&link_rel.to_string_lossy(), b"no", &perm_estricto),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // --- Con prefijo "enlaces:": solo lectura e inspección ---
        let perm_enlaces = vec![format!("enlaces:{}", caja.display())];

        // Lecturas válidas
        assert_eq!(
            leer_texto(&link_rel.to_string_lossy(), &perm_enlaces).unwrap(),
            "contenido interno"
        );
        assert_eq!(
            leer_bytes(&link_rel.to_string_lossy(), &perm_enlaces).unwrap(),
            b"contenido interno"
        );
        assert_eq!(
            leer_texto(&link_dir.join("real.txt").to_string_lossy(), &perm_enlaces).unwrap(),
            "contenido interno"
        );
        assert_eq!(
            leer_texto(&link_cadena_arch.to_string_lossy(), &perm_enlaces).unwrap(),
            "cadena ok"
        );

        // listar_carpeta en symlink interno y cadena
        let mut listado = listar_carpeta(&link_dir.to_string_lossy(), &perm_enlaces).unwrap();
        listado.sort();
        assert_eq!(
            listado,
            vec!["anidado", "escape_doble.txt", "real.txt", "tubo.pipe"]
        );
        assert_eq!(
            listar_carpeta(&link_dir2.to_string_lossy(), &perm_enlaces).unwrap(),
            vec!["profundo.txt"]
        );

        // existe válido y roto; leer roto -> Err(Io(_))
        assert!(existe(&link_rel.to_string_lossy(), &perm_enlaces).unwrap());
        assert!(existe(&link_cadena_arch.to_string_lossy(), &perm_enlaces).unwrap());
        assert!(!existe(&link_roto.to_string_lossy(), &perm_enlaces).unwrap());
        assert!(matches!(
            leer_texto(&link_roto.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::Io(_))
        ));
        assert!(matches!(
            leer_bytes(&link_roto.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::Io(_))
        ));

        // Bloqueo de escape ../
        assert!(matches!(
            leer_texto(&link_escape_arch.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            leer_texto(
                &link_escape_dir.join("secreto.txt").to_string_lossy(),
                &perm_enlaces
            ),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            listar_carpeta(&link_escape_dir.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            existe(&link_escape_arch.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            leer_texto(&link_escape_anidado.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // Bloqueo de symlink absoluto (externo e interno)
        assert!(matches!(
            leer_texto(&link_abs_ext.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            leer_texto(&link_abs_int.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            existe(&link_abs_int.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // Bloqueo de ciclo de symlinks
        assert!(matches!(
            leer_texto(&ciclo_a.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            listar_carpeta(&ciclo_a.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            existe(&ciclo_a.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // Bloqueo de FIFO por symlink interno (sin colgarse)
        assert!(matches!(
            leer_texto(&link_fifo.to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // Bloqueo estricto de escritura, agregado y creación de carpeta a través de symlinks internos
        assert!(matches!(
            escribir_bytes(&link_rel.to_string_lossy(), b"pwn", &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            agregar_bytes(&link_rel.to_string_lossy(), b"pwn", &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            escribir_bytes(
                &link_dir.join("nuevo.txt").to_string_lossy(),
                b"pwn",
                &perm_enlaces
            ),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            crear_carpeta(&link_dir.join("nueva_sub").to_string_lossy(), &perm_enlaces),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert_eq!(
            fs::read_to_string(sub.join("real.txt")).unwrap(),
            "contenido interno"
        );

        // borrar elimina solo el enlace sin tocar el objetivo
        borrar(&link_rel.to_string_lossy(), &perm_enlaces).unwrap();
        assert!(fs::symlink_metadata(&link_rel).is_err());
        assert_eq!(
            fs::read_to_string(sub.join("real.txt")).unwrap(),
            "contenido interno"
        );

        borrar(&link_dir.to_string_lossy(), &perm_enlaces).unwrap();
        assert!(fs::symlink_metadata(&link_dir).is_err());
        assert!(sub.join("real.txt").exists());

        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_respaldo_manual_openat_readlinkat_paridad() {
        use std::ffi::{CString, OsString};
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let raiz = dir_prueba("v42_manual");
        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        let sub = caja.join("sub");
        let sub2 = sub.join("deep");
        fs::create_dir_all(&sub2).unwrap();
        fs::create_dir_all(&externo).unwrap();

        fs::write(sub.join("real.txt"), "manual ok").unwrap();
        fs::write(sub2.join("hoja.txt"), "hoja manual").unwrap();
        fs::write(externo.join("secreto.txt"), "NO").unwrap();

        symlink("sub/real.txt", caja.join("alias.txt")).unwrap();
        symlink("sub/", caja.join("dir_slash")).unwrap();
        symlink("sub/real.txt/", caja.join("arch_slash")).unwrap();
        symlink("dir_slash/deep", caja.join("cadena")).unwrap();
        symlink("cadena/hoja.txt", caja.join("alias_cadena.txt")).unwrap();
        symlink("sub/faltante.txt", caja.join("roto.txt")).unwrap();
        symlink("../externo/secreto.txt", caja.join("escape.txt")).unwrap();
        symlink("../../externo/secreto.txt", sub.join("escape2.txt")).unwrap();
        symlink(sub.join("real.txt"), caja.join("abs_int.txt")).unwrap();
        symlink(externo.join("secreto.txt"), caja.join("abs_ext.txt")).unwrap();

        // Cadena de 17 saltos (> MAX_SALTOS_SYMLINK = 16)
        symlink("sub/real.txt", caja.join("s0")).unwrap();
        for i in 1..=17 {
            symlink(format!("s{}", i - 1), caja.join(format!("s{}", i))).unwrap();
        }

        // FIFO interno
        let fifo = sub.join("pipe.fifo");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );
        symlink("sub/pipe.fifo", caja.join("link_fifo")).unwrap();

        let cwd_canon = fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let base_fd = imp::anclar_base(&caja, None, &cwd_canon, false).unwrap();

        let comps =
            |partes: &[&str]| -> Vec<OsString> { partes.iter().map(OsString::from).collect() };

        // Lectura archivo por symlink, cadena y límite exacto de 16 saltos (s15 = 16 saltos: s15->...->s0->real.txt)
        let fd_alias = imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["alias.txt"])).unwrap();
        assert_eq!(imp::leer_desde_fd(fd_alias).unwrap(), b"manual ok");

        let fd_cadena =
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["alias_cadena.txt"])).unwrap();
        assert_eq!(imp::leer_desde_fd(fd_cadena).unwrap(), b"hoja manual");

        let fd_16 = imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["s15"])).unwrap();
        assert_eq!(imp::leer_desde_fd(fd_16).unwrap(), b"manual ok");

        // 17 saltos (> 16) debe fallar con PermisoDenegado
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["s16"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            imp::existe_manual(&base_fd, &comps(&["s16"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // Destino terminado en '/' exige directorio
        let fd_dir = imp::abrir_dir_manual(&base_fd, &comps(&["dir_slash"])).unwrap();
        assert!(imp::listar_en_dirfd(&fd_dir)
            .unwrap()
            .contains(&"real.txt".to_string()));
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["dir_slash"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["arch_slash"])),
            Err(ErrorSandbox::Io(_))
        ));
        assert!(!imp::existe_manual(&base_fd, &comps(&["arch_slash"])).unwrap());

        // Enlace roto: existe -> false, leer -> Err(Io)
        assert!(!imp::existe_manual(&base_fd, &comps(&["roto.txt"])).unwrap());
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["roto.txt"])),
            Err(ErrorSandbox::Io(_))
        ));

        // Escapes .. sobre base, absolutos (interno/externo) y FIFO bloqueados
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["escape.txt"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["sub", "escape2.txt"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["abs_int.txt"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["abs_ext.txt"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            imp::abrir_archivo_lectura_manual(&base_fd, &comps(&["link_fifo"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(imp::existe_manual(&base_fd, &comps(&["link_fifo"])).unwrap());

        let _ = fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v42_info_archivo_basico_y_global() {
        let raiz = dir_prueba("v42_info_basico");
        let caja = raiz.join("caja");
        let sub = caja.join("sub");
        let fuera = raiz.join("fuera");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&fuera).unwrap();

        let arch = sub.join("datos.bin");
        fs::write(&arch, b"hola mundo!").unwrap();
        let arch_fuera = fuera.join("secreto.txt");
        fs::write(&arch_fuera, b"NO").unwrap();

        let permitidas = vec![caja.to_string_lossy().into_owned()];

        // 1) Archivo regular
        let info_arch = info_archivo(&arch.to_string_lossy(), &permitidas).unwrap();
        assert!(info_arch.existe);
        assert_eq!(info_arch.tipo, "archivo");
        assert_eq!(info_arch.tamano, 11);
        assert!(info_arch.modificado_ms > 0);
        assert!(!info_arch.solo_lectura);

        // 2) solo_lectura con chmod 0o444 (en Unix) / readonly
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&arch, fs::Permissions::from_mode(0o444)).unwrap();
        }
        #[cfg(not(unix))]
        {
            let mut perms = fs::metadata(&arch).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&arch, perms).unwrap();
        }
        let info_ro = info_archivo(&arch.to_string_lossy(), &permitidas).unwrap();
        assert!(info_ro.existe);
        assert_eq!(info_ro.tipo, "archivo");
        assert_eq!(info_ro.tamano, 11);
        assert!(info_ro.solo_lectura);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&arch, fs::Permissions::from_mode(0o644)).unwrap();
        }

        // 3) Carpeta (subcarpeta y base rel_comps.is_empty())
        let info_sub = info_archivo(&sub.to_string_lossy(), &permitidas).unwrap();
        assert!(info_sub.existe);
        assert_eq!(info_sub.tipo, "carpeta");
        assert_eq!(info_sub.tamano, 0);
        assert!(info_sub.modificado_ms > 0);

        let info_base = info_archivo(&caja.to_string_lossy(), &permitidas).unwrap();
        assert!(info_base.existe);
        assert_eq!(info_base.tipo, "carpeta");
        assert_eq!(info_base.tamano, 0);

        // 4) Inexistente (directo y bajo carpeta inexistente)
        let info_no =
            info_archivo(&sub.join("no_existe.txt").to_string_lossy(), &permitidas).unwrap();
        assert_eq!(info_no, InfoArchivo::inexistente());
        assert!(!info_no.existe);
        assert_eq!(info_no.tipo, "inexistente");
        assert_eq!(info_no.tamano, 0);
        assert_eq!(info_no.modificado_ms, 0);
        assert!(!info_no.solo_lectura);

        let info_no_dir =
            info_archivo(&caja.join("fantasma/a.txt").to_string_lossy(), &permitidas).unwrap();
        assert_eq!(info_no_dir, InfoArchivo::inexistente());

        // 5) Fuera del sandbox bloqueado
        assert!(matches!(
            info_archivo(&arch_fuera.to_string_lossy(), &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // 6) Modo global (SinRestriccion): archivo, carpeta, inexistente
        let info_glob = info_archivo(&arch.to_string_lossy(), &[]).unwrap();
        assert!(info_glob.existe);
        assert_eq!(info_glob.tipo, "archivo");
        assert_eq!(info_glob.tamano, 11);
        let info_glob_dir = info_archivo(&sub.to_string_lossy(), &[]).unwrap();
        assert!(info_glob_dir.existe);
        assert_eq!(info_glob_dir.tipo, "carpeta");
        assert_eq!(info_glob_dir.tamano, 0);
        assert_eq!(
            info_archivo(&sub.join("no.txt").to_string_lossy(), &[]).unwrap(),
            InfoArchivo::inexistente()
        );

        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_info_archivo_symlinks_fifo_y_bloqueos() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{symlink, PermissionsExt};

        let raiz = dir_prueba("v42_info_unix");
        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        let sub = caja.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&externo).unwrap();

        let real = sub.join("real.txt");
        fs::write(&real, b"contenido-17bytes").unwrap();
        fs::write(externo.join("secreto.txt"), b"SECRETO").unwrap();

        let link_arch = caja.join("alias.txt");
        let link_dir = caja.join("sub_link");
        let link_roto = caja.join("roto.txt");
        let link_escape = caja.join("escape.txt");
        let link_abs = caja.join("abs.txt");
        let ciclo_a = caja.join("ciclo_a");
        let ciclo_b = caja.join("ciclo_b");

        symlink("sub/real.txt", &link_arch).unwrap();
        symlink("sub", &link_dir).unwrap();
        symlink("sub/faltante.txt", &link_roto).unwrap();
        symlink("../externo/secreto.txt", &link_escape).unwrap();
        symlink(sub.join("real.txt"), &link_abs).unwrap();
        symlink("ciclo_b", &ciclo_a).unwrap();
        symlink("ciclo_a", &ciclo_b).unwrap();

        let fifo = sub.join("tubo.pipe");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );
        let link_fifo = caja.join("link_fifo.pipe");
        symlink("sub/tubo.pipe", &link_fifo).unwrap();

        // Bloqueo sin "enlaces:" y en modo global (&[])
        let perm_estricto = vec![caja.to_string_lossy().into_owned()];
        for ruta in [&link_arch, &link_dir, &fifo] {
            assert!(matches!(
                info_archivo(&ruta.to_string_lossy(), &perm_estricto),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                info_archivo(&ruta.to_string_lossy(), &[]),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
        }

        // Con "enlaces:"
        let perm_enlaces = vec![format!("enlaces:{}", caja.display())];

        // Symlink interno a archivo
        let info_link_arch = info_archivo(&link_arch.to_string_lossy(), &perm_enlaces).unwrap();
        assert!(info_link_arch.existe);
        assert_eq!(info_link_arch.tipo, "archivo");
        assert_eq!(info_link_arch.tamano, 17);
        assert!(info_link_arch.modificado_ms > 0);
        assert!(!info_link_arch.solo_lectura);

        fs::set_permissions(&real, fs::Permissions::from_mode(0o444)).unwrap();
        let info_link_ro = info_archivo(&link_arch.to_string_lossy(), &perm_enlaces).unwrap();
        assert!(info_link_ro.solo_lectura);
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();

        // Symlink interno a carpeta
        let info_link_dir = info_archivo(&link_dir.to_string_lossy(), &perm_enlaces).unwrap();
        assert!(info_link_dir.existe);
        assert_eq!(info_link_dir.tipo, "carpeta");
        assert_eq!(info_link_dir.tamano, 0);
        assert!(info_link_dir.modificado_ms > 0);

        // Enlace interno roto -> inexistente
        let info_roto = info_archivo(&link_roto.to_string_lossy(), &perm_enlaces).unwrap();
        assert_eq!(info_roto, InfoArchivo::inexistente());

        // Escape ../, absoluto, ciclo, FIFO directo y FIFO vía symlink interno -> PermisoDenegado
        for bloqueado in [&link_escape, &link_abs, &ciclo_a, &fifo, &link_fifo] {
            assert!(
                matches!(
                    info_archivo(&bloqueado.to_string_lossy(), &perm_enlaces),
                    Err(ErrorSandbox::PermisoDenegado(_))
                ),
                "debería bloquear {:?}",
                bloqueado
            );
        }

        let _ = fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_info_archivo_respaldo_manual_openat_readlinkat() {
        use std::ffi::{CString, OsString};
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{symlink, PermissionsExt};

        let raiz = dir_prueba("v42_info_manual");
        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        let sub = caja.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&externo).unwrap();

        let real = sub.join("real.txt");
        fs::write(&real, b"manual-info-123").unwrap();
        fs::write(externo.join("secreto.txt"), b"NO").unwrap();

        symlink("sub/real.txt", caja.join("alias.txt")).unwrap();
        symlink("sub/", caja.join("dir_slash")).unwrap();
        symlink("sub/real.txt/", caja.join("arch_slash")).unwrap();
        symlink("sub/faltante.txt", caja.join("roto.txt")).unwrap();
        symlink("../externo/secreto.txt", caja.join("escape.txt")).unwrap();
        symlink("../../externo/secreto.txt", sub.join("escape2.txt")).unwrap();
        symlink(sub.join("real.txt"), caja.join("abs_int.txt")).unwrap();

        // Cadena de 16 y 17 saltos (> MAX_SALTOS_SYMLINK = 16)
        symlink("sub/real.txt", caja.join("s0")).unwrap();
        for i in 1..=17 {
            symlink(format!("s{}", i - 1), caja.join(format!("s{}", i))).unwrap();
        }

        // Ciclo
        symlink("ciclo_b", caja.join("ciclo_a")).unwrap();
        symlink("ciclo_a", caja.join("ciclo_b")).unwrap();

        // FIFO directo y vía symlink
        let fifo = sub.join("pipe.fifo");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );
        symlink("sub/pipe.fifo", caja.join("link_fifo")).unwrap();

        let cwd_canon = fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let base_fd = imp::anclar_base(&caja, None, &cwd_canon, false).unwrap();
        let perm_enlaces = vec![format!("enlaces:{}", caja.display())];

        let comps =
            |partes: &[&str]| -> Vec<OsString> { partes.iter().map(OsString::from).collect() };

        // Paridad archivo regular, carpeta y raíz vacía
        let m_base = imp::info_archivo_manual(&base_fd, &[]).unwrap();
        assert_eq!(
            m_base,
            info_archivo(&caja.to_string_lossy(), &perm_enlaces).unwrap()
        );
        assert_eq!(m_base.tipo, "carpeta");
        assert_eq!(m_base.tamano, 0);

        let m_alias = imp::info_archivo_manual(&base_fd, &comps(&["alias.txt"])).unwrap();
        assert_eq!(
            m_alias,
            info_archivo(&caja.join("alias.txt").to_string_lossy(), &perm_enlaces).unwrap()
        );
        assert_eq!(m_alias.tipo, "archivo");
        assert_eq!(m_alias.tamano, 15);
        assert!(m_alias.modificado_ms > 0);
        assert!(!m_alias.solo_lectura);

        fs::set_permissions(&real, fs::Permissions::from_mode(0o444)).unwrap();
        let m_ro = imp::info_archivo_manual(&base_fd, &comps(&["alias.txt"])).unwrap();
        assert!(m_ro.solo_lectura);
        assert_eq!(
            m_ro,
            info_archivo(&caja.join("alias.txt").to_string_lossy(), &perm_enlaces).unwrap()
        );
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();

        let m_dir = imp::info_archivo_manual(&base_fd, &comps(&["dir_slash"])).unwrap();
        assert_eq!(m_dir.tipo, "carpeta");
        assert_eq!(m_dir.tamano, 0);
        assert_eq!(
            m_dir,
            info_archivo(&caja.join("dir_slash").to_string_lossy(), &perm_enlaces).unwrap()
        );

        // 16 saltos ok, 17 saltos (> MAX_SALTOS_SYMLINK = 16) bloqueado
        let m_16 = imp::info_archivo_manual(&base_fd, &comps(&["s15"])).unwrap();
        assert_eq!(m_16.tipo, "archivo");
        assert_eq!(m_16.tamano, 15);
        assert!(matches!(
            imp::info_archivo_manual(&base_fd, &comps(&["s16"])),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        // Enlace roto y rutas inexistentes -> InfoArchivo::inexistente()
        assert_eq!(
            imp::info_archivo_manual(&base_fd, &comps(&["roto.txt"])).unwrap(),
            InfoArchivo::inexistente()
        );
        assert_eq!(
            imp::info_archivo_manual(&base_fd, &comps(&["arch_slash"])).unwrap(),
            InfoArchivo::inexistente()
        );
        assert_eq!(
            imp::info_archivo_manual(&base_fd, &comps(&["no_existe"])).unwrap(),
            InfoArchivo::inexistente()
        );

        // Bloqueos: escape .., absoluto, ciclo, FIFO directo y vía symlink
        for caso in [
            vec!["escape.txt"],
            vec!["sub", "escape2.txt"],
            vec!["abs_int.txt"],
            vec!["ciclo_a"],
            vec!["sub", "pipe.fifo"],
            vec!["link_fifo"],
        ] {
            assert!(
                matches!(
                    imp::info_archivo_manual(&base_fd, &comps(&caso)),
                    Err(ErrorSandbox::PermisoDenegado(_))
                ),
                "respaldo manual debía bloquear {:?}",
                caso
            );
        }

        let _ = fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v473_rechaza_rutas_mayores_a_max_ruta_bytes() {
        assert_eq!(MAX_RUTA_BYTES, 4096);

        let raiz = dir_prueba("v473_max_ruta");
        let caja = raiz.join("caja");
        fs::create_dir_all(&caja).unwrap();
        let permitidas = vec![caja.to_string_lossy().into_owned()];

        let en_limite = "a".repeat(MAX_RUTA_BYTES);
        assert!(validar_cadena_ruta(&en_limite).is_ok());

        let excedida = "a".repeat(MAX_RUTA_BYTES + 1);
        assert!(matches!(
            validar_cadena_ruta(&excedida),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            resolver_objetivo(&excedida, &permitidas),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));
        assert!(matches!(
            resolver_objetivo(&excedida, &[]),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        let regla_excedida = vec![format!("/{}", "b".repeat(MAX_RUTA_BYTES))];
        assert!(matches!(
            resolver_objetivo("ok.txt", &regla_excedida),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        let ruta_larga_en_caja =
            format!("{}/{}", caja.to_string_lossy(), "c".repeat(MAX_RUTA_BYTES));
        assert!(ruta_larga_en_caja.len() > MAX_RUTA_BYTES);

        for ruta_caso in [&excedida, &ruta_larga_en_caja] {
            assert!(matches!(
                leer_bytes(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                leer_texto(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                escribir_bytes(ruta_caso, b"x", &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                agregar_bytes(ruta_caso, b"x", &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                existe(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                info_archivo(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                crear_carpeta(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                listar_carpeta(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
            assert!(matches!(
                borrar(ruta_caso, &permitidas),
                Err(ErrorSandbox::PermisoDenegado(_))
            ));
        }

        let _ = fs::remove_dir_all(&raiz);
    }
}
