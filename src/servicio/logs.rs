use super::*;
#[cfg(unix)]
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::io::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

#[cfg(unix)]
pub(super) fn os_str_a_cstring(s: &OsStr, contexto: &Path) -> Result<CString, String> {
    CString::new(s.as_bytes()).map_err(|_| {
        format!(
            "Ruta de log inválida con byte nulo en '{}'",
            contexto.display()
        )
    })
}

#[cfg(unix)]
pub(super) struct GuardiaFlock<'a> {
    fd: BorrowedFd<'a>,
}

#[cfg(unix)]
impl<'a> GuardiaFlock<'a> {
    fn adquirir(fd: &'a OwnedFd) -> Result<Self, String> {
        let bfd = fd.as_fd();
        loop {
            // SAFETY: bfd es un BorrowedFd válido derivado de un OwnedFd abierto.
            let rc = unsafe { libc::flock(bfd.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self { fd: bfd });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!(
                "Error adquiriendo flock para rotación de log: {}",
                err
            ));
        }
    }
}

#[cfg(unix)]
impl Drop for GuardiaFlock<'_> {
    fn drop(&mut self) {
        // SAFETY: self.fd sigue abierto durante toda la vida de GuardiaFlock.
        unsafe {
            let _ = libc::flock(self.fd.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(unix)]
pub(super) fn abrir_dir_contenedor(dir: &Path) -> Result<OwnedFd, String> {
    let c_dir = os_str_a_cstring(dir.as_os_str(), dir)?;
    // SAFETY: c_dir es un CString terminado en NUL vivo durante open(); sin O_CREAT la forma de 2 args es válida.
    let raw = unsafe {
        libc::open(
            c_dir.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(format!(
            "No se pudo abrir directorio de logs '{}': {}",
            dir.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: raw >= 0 recién devuelto por libc::open con propiedad exclusiva.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

#[cfg(unix)]
pub(super) fn verificar_archivo_regular_fd(file: &File, ruta: &Path) -> Result<u64, String> {
    // SAFETY: libc::stat es POD; inicializar a ceros es válido.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: file posee un fd abierto válido y &mut st es un puntero alineado en stack.
    if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
        return Err(format!(
            "No se pudo inspeccionar log '{}': {}",
            ruta.display(),
            std::io::Error::last_os_error()
        ));
    }
    let tipo = st.st_mode & libc::S_IFMT;
    if tipo != libc::S_IFREG {
        return Err(format!(
            "Rechazado log '{}': no es un archivo regular (posible FIFO o tipo especial)",
            ruta.display()
        ));
    }
    Ok(u64::try_from(st.st_size).unwrap_or(0))
}

#[cfg(unix)]
pub(super) fn abrir_archivo_log_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
) -> Result<(File, u64), String> {
    let c_nombre = os_str_a_cstring(nombre, ruta_display)?;
    let flags = libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | libc::O_CREAT
        | libc::O_APPEND
        | libc::O_WRONLY;
    // SAFETY: dir_fd es un OwnedFd de directorio válido y c_nombre es un CString terminado en NUL.
    let raw = unsafe {
        libc::openat(
            dir_fd.as_raw_fd(),
            c_nombre.as_ptr(),
            flags,
            0o644 as libc::c_uint,
        )
    };
    if raw < 0 {
        let err = std::io::Error::last_os_error();
        return Err(match err.raw_os_error() {
            Some(libc::ELOOP) => format!(
                "Rechazado log '{}': es un enlace simbólico (O_NOFOLLOW)",
                ruta_display.display()
            ),
            Some(libc::ENXIO) => format!(
                "Rechazado log '{}': FIFO o dispositivo especial no permitido",
                ruta_display.display()
            ),
            _ => format!("No se pudo abrir log '{}': {}", ruta_display.display(), err),
        });
    }
    // SAFETY: raw >= 0 recién devuelto por libc::openat con propiedad exclusiva.
    let file = unsafe { File::from_raw_fd(raw) };
    let tamano = verificar_archivo_regular_fd(&file, ruta_display)?;
    Ok((file, tamano))
}

#[cfg(unix)]
pub(super) fn validar_entrada_regular_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
) -> Result<bool, String> {
    let c_nombre = os_str_a_cstring(nombre, ruta_display)?;
    // SAFETY: libc::stat es POD; inicializar a ceros es válido.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: dir_fd es un directorio abierto válido, c_nombre es NUL-terminated y &mut st está alineado.
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            c_nombre.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(false);
        }
        return Err(format!(
            "Error inspeccionando '{}' en '{}': {}",
            nombre.to_string_lossy(),
            ruta_display.display(),
            err
        ));
    }
    let tipo = st.st_mode & libc::S_IFMT;
    if tipo == libc::S_IFLNK {
        return Err(format!(
            "Rechazado '{}': enlace simbólico detectado durante rotación",
            nombre.to_string_lossy()
        ));
    }
    if tipo == libc::S_IFIFO {
        return Err(format!(
            "Rechazado '{}': FIFO detectado durante rotación",
            nombre.to_string_lossy()
        ));
    }
    if tipo != libc::S_IFREG {
        return Err(format!(
            "Rechazado '{}': entrada no es archivo regular",
            nombre.to_string_lossy()
        ));
    }
    Ok(true)
}

#[cfg(unix)]
pub(super) fn nombre_respaldo_os(base: &OsStr, indice: usize) -> OsString {
    let mut s = base.to_os_string();
    s.push(format!(".{}", indice));
    s
}

#[cfg(unix)]
pub(super) fn unlink_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
) -> Result<(), String> {
    let c_nombre = os_str_a_cstring(nombre, ruta_display)?;
    // SAFETY: dir_fd es un directorio abierto válido y c_nombre es un CString terminado en NUL.
    let rc = unsafe { libc::unlinkat(dir_fd.as_raw_fd(), c_nombre.as_ptr(), 0) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOENT) {
            return Err(format!(
                "Error eliminando respaldo '{}' en '{}': {}",
                nombre.to_string_lossy(),
                ruta_display.display(),
                err
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn rename_en_dir(
    dir_fd: &OwnedFd,
    origen: &OsStr,
    destino: &OsStr,
    ruta_display: &Path,
) -> Result<(), String> {
    let c_origen = os_str_a_cstring(origen, ruta_display)?;
    let c_destino = os_str_a_cstring(destino, ruta_display)?;
    // SAFETY: dir_fd es válido y c_origen/c_destino son CString terminados en NUL vivos durante renameat().
    let rc = unsafe {
        libc::renameat(
            dir_fd.as_raw_fd(),
            c_origen.as_ptr(),
            dir_fd.as_raw_fd(),
            c_destino.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(format!(
            "Error rotando log '{}' -> '{}': {}",
            origen.to_string_lossy(),
            destino.to_string_lossy(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn rotar_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
    max_respaldos: usize,
) -> Result<(), String> {
    // Validar todos los archivos implicados antes de ejecutar unlinkat/renameat.
    let _ = validar_entrada_regular_en_dir(dir_fd, nombre, ruta_display)?;
    for idx in 1..=max_respaldos {
        let resp = nombre_respaldo_os(nombre, idx);
        let _ = validar_entrada_regular_en_dir(dir_fd, &resp, ruta_display)?;
    }

    if max_respaldos == 0 {
        if validar_entrada_regular_en_dir(dir_fd, nombre, ruta_display)? {
            unlink_en_dir(dir_fd, nombre, ruta_display)?;
        }
        return Ok(());
    }

    let ultimo = nombre_respaldo_os(nombre, max_respaldos);
    if validar_entrada_regular_en_dir(dir_fd, &ultimo, ruta_display)? {
        unlink_en_dir(dir_fd, &ultimo, ruta_display)?;
    }

    for idx in (1..max_respaldos).rev() {
        let origen = nombre_respaldo_os(nombre, idx);
        let destino = nombre_respaldo_os(nombre, idx + 1);
        let _ = validar_entrada_regular_en_dir(dir_fd, &destino, ruta_display)?;
        if validar_entrada_regular_en_dir(dir_fd, &origen, ruta_display)? {
            rename_en_dir(dir_fd, &origen, &destino, ruta_display)?;
        }
    }

    let primero = nombre_respaldo_os(nombre, 1);
    let _ = validar_entrada_regular_en_dir(dir_fd, &primero, ruta_display)?;
    if validar_entrada_regular_en_dir(dir_fd, nombre, ruta_display)? {
        rename_en_dir(dir_fd, nombre, &primero, ruta_display)?;
    }
    Ok(())
}

/// Escritor de logs con rotación automática por tamaño (`ruta`, `.1`, `.2`, ...).
pub struct EscritorLogRotativo {
    ruta: PathBuf,
    max_bytes: u64,
    max_respaldos: usize,
    tamano_actual: u64,
    archivo: Option<File>,
    #[cfg(unix)]
    dir_fd: OwnedFd,
    #[cfg(unix)]
    nombre_archivo: OsString,
}

impl EscritorLogRotativo {
    pub fn nuevo(ruta: PathBuf, max_bytes: u64, max_respaldos: usize) -> Result<Self, String> {
        let nombre_archivo = ruta
            .file_name()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| format!("Ruta de log inválida '{}'", ruta.display()))?
            .to_os_string();

        if let Some(padre) = ruta.parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre).map_err(|e| {
                    format!(
                        "No se pudo crear directorio de logs '{}': {}",
                        padre.display(),
                        e
                    )
                })?;
            }
        }

        #[cfg(unix)]
        {
            let dir_padre = match ruta.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            let dir_fd = abrir_dir_contenedor(dir_padre)?;
            let (archivo, tamano_actual) =
                abrir_archivo_log_en_dir(&dir_fd, &nombre_archivo, &ruta)?;
            Ok(Self {
                ruta,
                max_bytes: max_bytes.max(1),
                max_respaldos,
                tamano_actual,
                archivo: Some(archivo),
                dir_fd,
                nombre_archivo,
            })
        }

        #[cfg(not(unix))]
        {
            let _ = nombre_archivo;
            let tamano_actual = fs::metadata(&ruta).map(|m| m.len()).unwrap_or(0);
            let archivo = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&ruta)
                .map_err(|e| format!("No se pudo abrir log '{}': {}", ruta.display(), e))?;
            Ok(Self {
                ruta,
                max_bytes: max_bytes.max(1),
                max_respaldos,
                tamano_actual,
                archivo: Some(archivo),
            })
        }
    }

    #[cfg(not(unix))]
    fn ruta_respaldo(&self, indice: usize) -> PathBuf {
        PathBuf::from(format!("{}.{}", self.ruta.display(), indice))
    }

    fn rotar(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        {
            let _guard = GuardiaFlock::adquirir(&self.dir_fd)?;
            if let Some(mut f) = self.archivo.take() {
                let _ = f.flush();
            }
            rotar_en_dir(
                &self.dir_fd,
                &self.nombre_archivo,
                &self.ruta,
                self.max_respaldos,
            )?;
            let (nuevo, tamano) =
                abrir_archivo_log_en_dir(&self.dir_fd, &self.nombre_archivo, &self.ruta)?;
            self.archivo = Some(nuevo);
            self.tamano_actual = tamano;
            Ok(())
        }

        #[cfg(not(unix))]
        {
            if let Some(mut f) = self.archivo.take() {
                let _ = f.flush();
            }
            if self.max_respaldos == 0 {
                let _ = fs::remove_file(&self.ruta);
            } else {
                let ultimo = self.ruta_respaldo(self.max_respaldos);
                if ultimo.exists() {
                    let _ = fs::remove_file(&ultimo);
                }
                for idx in (1..self.max_respaldos).rev() {
                    let origen = self.ruta_respaldo(idx);
                    let destino = self.ruta_respaldo(idx + 1);
                    if origen.exists() {
                        fs::rename(&origen, &destino).map_err(|e| {
                            format!(
                                "Error rotando log '{}' -> '{}': {}",
                                origen.display(),
                                destino.display(),
                                e
                            )
                        })?;
                    }
                }
                if self.ruta.exists() {
                    let primero = self.ruta_respaldo(1);
                    fs::rename(&self.ruta, &primero).map_err(|e| {
                        format!(
                            "Error rotando log '{}' -> '{}': {}",
                            self.ruta.display(),
                            primero.display(),
                            e
                        )
                    })?;
                }
            }

            let nuevo = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.ruta)
                .map_err(|e| format!("No se pudo reabrir log '{}': {}", self.ruta.display(), e))?;
            self.archivo = Some(nuevo);
            self.tamano_actual = 0;
            Ok(())
        }
    }

    pub fn escribir_linea(&mut self, linea: &str) -> Result<(), String> {
        let limpia = linea.trim_end_matches(&['\r', '\n'][..]);
        let ts = formatear_timestamp_unix(ahora_unix_seg());
        let formateada = format!("{} {}\n", ts, limpia);
        let bytes = formateada.as_bytes();

        if self.tamano_actual > 0 && self.tamano_actual + (bytes.len() as u64) > self.max_bytes {
            self.rotar()?;
        }

        if self.archivo.is_none() {
            #[cfg(unix)]
            {
                let (f, tamano) =
                    abrir_archivo_log_en_dir(&self.dir_fd, &self.nombre_archivo, &self.ruta)?;
                self.archivo = Some(f);
                self.tamano_actual = tamano;
            }
            #[cfg(not(unix))]
            {
                let f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.ruta)
                    .map_err(|e| {
                        format!("No se pudo abrir log '{}': {}", self.ruta.display(), e)
                    })?;
                self.archivo = Some(f);
            }
        }

        if let Some(ref mut f) = self.archivo {
            f.write_all(bytes)
                .map_err(|e| format!("Error escribiendo log '{}': {}", self.ruta.display(), e))?;
            f.flush()
                .map_err(|e| format!("Error vaciando log '{}': {}", self.ruta.display(), e))?;
            self.tamano_actual = self.tamano_actual.saturating_add(bytes.len() as u64);
        }
        Ok(())
    }
}

pub(super) fn leer_ultimas_lineas_desde_archivo(
    file: &mut File,
    tamano: u64,
    ruta: &Path,
    n: usize,
) -> Result<Vec<String>, String> {
    if n == 0 || tamano == 0 {
        return Ok(Vec::new());
    }

    const CHUNK: u64 = 8192;
    let mut pos = tamano;
    let mut saltos_vistos: usize = 0;
    let mut inicio_corte: u64 = 0;
    let mut buf = vec![0u8; CHUNK as usize];

    while pos > 0 {
        let leer = pos.min(CHUNK) as usize;
        pos -= leer as u64;
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("Error posicionando en log '{}': {}", ruta.display(), e))?;
        file.read_exact(&mut buf[..leer])
            .map_err(|e| format!("Error leyendo log '{}': {}", ruta.display(), e))?;

        let mut encontrado = false;
        for idx in (0..leer).rev() {
            if buf[idx] == b'\n' {
                let offset_abs = pos + idx as u64;
                // Ignorar un salto final al mero final del archivo para no contar línea vacía
                if offset_abs + 1 < tamano {
                    saltos_vistos += 1;
                    if saltos_vistos >= n {
                        inicio_corte = offset_abs + 1;
                        encontrado = true;
                        break;
                    }
                }
            }
        }
        if encontrado {
            break;
        }
    }

    file.seek(SeekFrom::Start(inicio_corte))
        .map_err(|e| format!("Error posicionando en log '{}': {}", ruta.display(), e))?;
    let mut cola = Vec::with_capacity(tamano.saturating_sub(inicio_corte) as usize);
    let restante = tamano.saturating_sub(inicio_corte);
    let mut tomado = file.take(restante);
    tomado
        .read_to_end(&mut cola)
        .map_err(|e| format!("Error leyendo cola de log '{}': {}", ruta.display(), e))?;

    let texto = String::from_utf8_lossy(&cola);
    let mut lineas: Vec<String> = texto.lines().map(|l| l.to_string()).collect();
    if lineas.len() > n {
        let sobrantes = lineas.len() - n;
        lineas.drain(0..sobrantes);
    }
    Ok(lineas)
}

/// Lee eficientemente las últimas `n` líneas de un archivo de log leyendo desde el final.
pub fn leer_ultimas_lineas(ruta: &Path, n: usize) -> Result<Vec<String>, String> {
    if !ruta.is_file() {
        return Err(format!("No existe el archivo de log '{}'", ruta.display()));
    }
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut file = File::open(ruta)
        .map_err(|e| format!("No se pudo abrir log '{}': {}", ruta.display(), e))?;
    let tamano = file
        .metadata()
        .map_err(|e| format!("No se pudo inspeccionar log '{}': {}", ruta.display(), e))?
        .len();
    leer_ultimas_lineas_desde_archivo(&mut file, tamano, ruta, n)
}

#[cfg(unix)]
pub(super) fn identidad_archivo(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
pub(super) fn identidad_archivo(_meta: &fs::Metadata) -> (u64, u64) {
    (0, 0)
}

pub(super) fn escribir_linea_stream(salida: &mut dyn Write, linea: &str) -> Result<bool, String> {
    match writeln!(salida, "{}", linea) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(format!("Error escribiendo logs en streaming: {}", e)),
    }
}

pub(super) fn vaciar_salida_stream(salida: &mut dyn Write) -> Result<bool, String> {
    match salida.flush() {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(format!("Error vaciando salida de logs: {}", e)),
    }
}

pub(super) fn leer_y_emitir_incremental(
    file: &mut File,
    offset: &mut u64,
    pendiente: &mut Vec<u8>,
    ruta_log: &Path,
    salida: &mut dyn Write,
) -> Result<(bool, bool), String> {
    let mut chunk = [0u8; 4096];
    let mut leyo_algo = false;
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|e| format!("Error leyendo log '{}': {}", ruta_log.display(), e))?;
        if n == 0 {
            break;
        }
        leyo_algo = true;
        *offset = offset.saturating_add(n as u64);
        pendiente.extend_from_slice(&chunk[..n]);
        if let Some(pos_ultimo_nl) = pendiente.iter().rposition(|&b| b == b'\n') {
            let bloque: Vec<u8> = pendiente.drain(..=pos_ultimo_nl).collect();
            let sin_salto_final = &bloque[..bloque.len() - 1];
            let texto = String::from_utf8_lossy(sin_salto_final);
            for linea in texto.split('\n') {
                let limpia = linea.trim_end_matches('\r');
                if !escribir_linea_stream(salida, limpia)? {
                    return Ok((leyo_algo, false));
                }
            }
            if !vaciar_salida_stream(salida)? {
                return Ok((leyo_algo, false));
            }
        }
    }
    Ok((leyo_algo, true))
}

pub(super) fn emitir_pendiente_parcial(
    pendiente: &mut Vec<u8>,
    salida: &mut dyn Write,
) -> Result<bool, String> {
    if pendiente.is_empty() {
        return Ok(true);
    }
    let texto = String::from_utf8_lossy(pendiente);
    let limpia = texto.trim_end_matches(&['\r', '\n'][..]);
    let seguir = escribir_linea_stream(salida, limpia)? && vaciar_salida_stream(salida)?;
    pendiente.clear();
    Ok(seguir)
}

/// Emite las últimas `lineas_iniciales` líneas de `ruta_log` y continúa leyendo
/// incrementalmente nuevas escrituras, soportando truncado y rotación de archivo.
pub fn seguir_logs(
    ruta_log: &Path,
    lineas_iniciales: usize,
    salida: &mut dyn Write,
    bandera_parada: Option<&AtomicBool>,
) -> Result<(), String> {
    if !ruta_log.is_file() {
        return Err(format!(
            "No existe el archivo de log '{}'",
            ruta_log.display()
        ));
    }

    let mut file = File::open(ruta_log)
        .map_err(|e| format!("No se pudo abrir log '{}': {}", ruta_log.display(), e))?;
    let meta = file.metadata().map_err(|e| {
        format!(
            "No se pudo inspeccionar log '{}': {}",
            ruta_log.display(),
            e
        )
    })?;
    let mut offset = meta.len();
    let mut id_actual = identidad_archivo(&meta);

    let iniciales =
        leer_ultimas_lineas_desde_archivo(&mut file, offset, ruta_log, lineas_iniciales)?;
    for l in iniciales {
        if !escribir_linea_stream(salida, &l)? {
            return Ok(());
        }
    }
    if !vaciar_salida_stream(salida)? {
        return Ok(());
    }

    file.seek(SeekFrom::Start(offset)).map_err(|e| {
        format!(
            "Error posicionando al final de '{}': {}",
            ruta_log.display(),
            e
        )
    })?;

    let mut pendiente: Vec<u8> = Vec::new();
    let mut faltaba_en_ruta = false;

    loop {
        if bandera_parada.is_some_and(|b| b.load(Ordering::SeqCst)) {
            break;
        }

        let (leyo_algo, continuar) =
            leer_y_emitir_incremental(&mut file, &mut offset, &mut pendiente, ruta_log, salida)?;
        if !continuar {
            break;
        }

        match fs::metadata(ruta_log) {
            Ok(meta_ruta) => {
                let id_ruta = identidad_archivo(&meta_ruta);
                let cambio_inodo = cfg!(unix) && id_ruta != id_actual;
                let truncado = meta_ruta.len() < offset;

                if cambio_inodo || faltaba_en_ruta {
                    // Drenar cualquier byte remanente del descriptor viejo antes de reabrir el nuevo
                    let (_, cont_drenado) = leer_y_emitir_incremental(
                        &mut file,
                        &mut offset,
                        &mut pendiente,
                        ruta_log,
                        salida,
                    )?;
                    if !cont_drenado || !emitir_pendiente_parcial(&mut pendiente, salida)? {
                        break;
                    }
                    let nuevo_file = File::open(ruta_log).map_err(|e| {
                        format!("No se pudo reabrir log '{}': {}", ruta_log.display(), e)
                    })?;
                    let nueva_meta = nuevo_file.metadata().map_err(|e| {
                        format!(
                            "No se pudo inspeccionar log '{}': {}",
                            ruta_log.display(),
                            e
                        )
                    })?;
                    file = nuevo_file;
                    id_actual = identidad_archivo(&nueva_meta);
                    offset = 0;
                    faltaba_en_ruta = false;
                    continue;
                } else if truncado {
                    if !emitir_pendiente_parcial(&mut pendiente, salida)? {
                        break;
                    }
                    file.seek(SeekFrom::Start(0)).map_err(|e| {
                        format!("Error reposicionando log '{}': {}", ruta_log.display(), e)
                    })?;
                    offset = 0;
                    continue;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (_, cont_drenado) = leer_y_emitir_incremental(
                    &mut file,
                    &mut offset,
                    &mut pendiente,
                    ruta_log,
                    salida,
                )?;
                if !cont_drenado {
                    break;
                }
                faltaba_en_ruta = true;
            }
            Err(_) => {}
        }

        if !leyo_algo {
            thread::sleep(Duration::from_millis(50));
        }
    }

    let _ = emitir_pendiente_parcial(&mut pendiente, salida);
    Ok(())
}
