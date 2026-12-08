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
    },
}

fn validar_cadena_ruta(ruta: &str) -> Result<(), ErrorSandbox> {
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

    for base in permitidas {
        if base.as_bytes().contains(&0) || base.trim().is_empty() {
            continue;
        }
        let base_path = Path::new(base);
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

            return Ok(RutaObjetivo::Confinada {
                base_abs,
                base_relativa_desde_cwd,
                cwd_canon,
                rel_comps,
            });
        }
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
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::io::{Read, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::FromRawFd;

    struct Fd(libc::c_int);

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

    /// Intenta usar `openat2(2)` en Linux/Android con `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS`.
    /// Devuelve `None` si el kernel o seccomp no soporta `openat2`, para activar el respaldo `openat` paso a paso.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn intentar_openat2(
        dirfd: libc::c_int,
        rel_c: &CStr,
        flags: libc::c_int,
        mode: u64,
        para_escritura: bool,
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

        let how = OpenHow {
            flags: (flags as libc::c_uint) as u64,
            mode,
            resolve: RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS,
        };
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
    ) -> Option<Result<Fd, ErrorSandbox>> {
        None
    }

#[allow(dead_code)]
pub fn backend_kernel() -> &'static str {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if let Ok(cwd) = std::env::current_dir() {
                if let Ok(c_cwd) = os_a_cstring(cwd.as_os_str()) {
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
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe {
                libc::fstatat(dirfd, c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
            } == 0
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
        let dup = unsafe { libc::fcntl(base.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let mut cur = Fd(dup);
        for seg in comps {
            let c_seg = os_a_cstring(seg.as_os_str())?;
            if crear {
                let rc = unsafe { libc::mkdirat(cur.raw(), c_seg.as_ptr(), 0o755 as libc::mode_t) };
                if rc < 0 {
                    let e = io::Error::last_os_error();
                    if e.raw_os_error() != Some(libc::EEXIST) {
                        return Err(mapear_error_apertura(e, true));
                    }
                }
            }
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
    fn anclar_base(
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

    /// Abre un archivo regular dentro de `base_fd` sin TOCTOU ni symlinks.
    fn abrir_archivo_en_base(
        base_fd: &Fd,
        rel_comps: &[OsString],
        flags_base: libc::c_int,
        para_escritura: bool,
    ) -> Result<Fd, ErrorSandbox> {
        if rel_comps.is_empty() {
            return Err(ErrorSandbox::PermisoDenegado(
                "permiso denegado: la ruta apunta a un directorio, no a un archivo regular"
                    .to_string(),
            ));
        }

        let flags = flags_base | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        let mode: u64 = if (flags & libc::O_CREAT) != 0 {
            0o666
        } else {
            0
        };

        let rel_c = comps_a_rel_cstring(rel_comps)?;
        let fd = match intentar_openat2(base_fd.raw(), &rel_c, flags, mode, para_escritura) {
            Some(res) => res?,
            None => {
                let (dirs, ultimo) = rel_comps.split_at(rel_comps.len() - 1);
                let padre = caminar_directorios(base_fd, dirs, false)?;
                let c_ultimo = os_a_cstring(ultimo[0].as_os_str())?;
                let raw = unsafe {
                    libc::openat(
                        padre.raw(),
                        c_ultimo.as_ptr(),
                        flags,
                        0o666 as libc::c_uint,
                    )
                };
                if raw < 0 {
                    return Err(mapear_error_apertura(
                        io::Error::last_os_error(),
                        para_escritura,
                    ));
                }
                Fd(raw)
            }
        };

        verificar_archivo_regular(&fd)?;
        Ok(fd)
    }

    /// Comprueba vía `fstat(fd)` sobre el descriptor ya abierto que se trate de un archivo regular (`S_IFREG`).
    fn verificar_archivo_regular(fd: &Fd) -> Result<libc::stat, ErrorSandbox> {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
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

    fn leer_desde_fd(fd: Fd) -> Result<Vec<u8>, ErrorSandbox> {
        let st = verificar_archivo_regular(&fd)?;
        if st.st_size > 0 && (st.st_size as u64) > MAX_LECTURA_BYTES {
            return Err(ErrorSandbox::PermisoDenegado(format!(
                "permiso denegado: el archivo excede el límite seguro de {} bytes",
                MAX_LECTURA_BYTES
            )));
        }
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

    fn listar_en_dirfd(dir_fd: &Fd) -> Result<Vec<String>, ErrorSandbox> {
        let dup = unsafe { libc::fcntl(dir_fd.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let dirp = unsafe { libc::fdopendir(dup) };
        if dirp.is_null() {
            unsafe {
                libc::close(dup);
            }
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let stream = DirStream(dirp);
        let mut nombres = Vec::new();
        loop {
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                break;
            }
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
        let dup = unsafe { libc::fcntl(dir_fd.raw(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let dirp = unsafe { libc::fdopendir(dup) };
        if dirp.is_null() {
            unsafe {
                libc::close(dup);
            }
            return Err(ErrorSandbox::Io(io::Error::last_os_error()));
        }
        let stream = DirStream(dirp);
        let mut nombres = Vec::new();
        loop {
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                break;
            }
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
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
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
            if unsafe { libc::unlinkat(padre_fd.raw(), nombre.as_ptr(), libc::AT_REMOVEDIR) } < 0 {
                return Err(ErrorSandbox::Io(io::Error::last_os_error()));
            }
        } else {
            // Archivo regular, enlace simbólico, FIFO, etc.: borra solo la entrada sin seguir destino.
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
            } => {
                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                )?;
                let fd = abrir_archivo_en_base(&base_fd, &rel_comps, libc::O_RDONLY, false)?;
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
            } => {
                let base_fd = anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                )?;
                abrir_archivo_en_base(&base_fd, &rel_comps, flags_base, true)?
            }
        };

        let mut file = unsafe { std::fs::File::from_raw_fd(fd.into_raw()) };
        file.write_all(datos)?;
        Ok(())
    }

    pub fn existe(ruta: &str, permitidas: &[String]) -> Result<bool, ErrorSandbox> {
        match resolver_objetivo(ruta, permitidas)? {
            RutaObjetivo::SinRestriccion(p) => {
                let c = os_a_cstring(p.as_os_str())?;
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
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
            } => {
                let base_fd = match anclar_base(
                    &base_abs,
                    base_relativa_desde_cwd.as_deref(),
                    &cwd_canon,
                    false,
                ) {
                    Ok(fd) => fd,
                    Err(ErrorSandbox::Io(e))
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::ENOENT) | Some(libc::ENOTDIR)
                        ) =>
                    {
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                };

                if rel_comps.is_empty() {
                    return Ok(true);
                }

                let (dirs, ultimo) = rel_comps.split_at(rel_comps.len() - 1);
                let padre = match caminar_directorios(&base_fd, dirs, false) {
                    Ok(fd) => fd,
                    Err(ErrorSandbox::Io(e))
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::ENOENT) | Some(libc::ENOTDIR)
                        ) =>
                    {
                        return Ok(false);
                    }
                    Err(e) => return Err(e),
                };

                let c_ultimo = os_a_cstring(ultimo[0].as_os_str())?;
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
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
                let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
                let dir_fd = match intentar_openat2(base_fd.raw(), &rel_c, flags, 0, false) {
                    Some(Ok(fd)) => fd,
                    Some(Err(ErrorSandbox::Io(ref e)))
                        if e.raw_os_error() == Some(libc::ENOTDIR) =>
                    {
                        caminar_directorios(&base_fd, &rel_comps, false)?
                    }
                    Some(Err(e)) => return Err(e),
                    None => caminar_directorios(&base_fd, &rel_comps, false)?,
                };
                listar_en_dirfd(&dir_fd)
            }
        }
    }

    pub fn borrar(ruta: &str, permitidas: &[String]) -> Result<(), ErrorSandbox> {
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
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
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

pub fn escribir_bytes(
    ruta: &str,
    datos: &[u8],
    permitidas: &[String],
) -> Result<(), ErrorSandbox> {
    imp::escribir_bytes(ruta, datos, permitidas, false)
}

pub fn agregar_bytes(
    ruta: &str,
    datos: &[u8],
    permitidas: &[String],
) -> Result<(), ErrorSandbox> {
    imp::escribir_bytes(ruta, datos, permitidas, true)
}

pub fn existe(ruta: &str, permitidas: &[String]) -> Result<bool, ErrorSandbox> {
    imp::existe(ruta, permitidas)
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
        let base = std::env::temp_dir().join(format!(
            "lux_v33_sfs_{}_{}",
            etiqueta,
            std::process::id()
        ));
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
        assert_eq!(listar_carpeta(&sub_s, &permitidas).unwrap(), vec!["datos.txt"]);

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
            leer_texto(&caja_falsa.join("secreto.txt").to_string_lossy(), &perm_falso),
            Err(ErrorSandbox::PermisoDenegado(_))
        ));

        assert_eq!(fs::read_to_string(externo.join("secreto.txt")).unwrap(), "NO_TOCAR");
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
}
