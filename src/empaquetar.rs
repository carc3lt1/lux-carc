use crate::ast::Capacidades;
use crate::cripto;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const MAGIC_LUXPACK: &[u8; 8] = b"LUXPACK1";
pub const TRAILER_LEN: usize = 52;
const MAX_WASM_EMBEBIDO: u64 = 128 * 1024 * 1024;
const MAX_CAPS_EMBEBIDO: u32 = 1024 * 1024;

fn calcular_sha256_payload(wasm_bytes: &[u8], caps_bytes: &[u8]) -> [u8; 32] {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(wasm_bytes);
    ctx.update(caps_bytes);
    let digest = ctx.finish();
    let mut salida = [0u8; 32];
    salida.copy_from_slice(digest.as_ref());
    salida
}

fn leer_trailer(file: &mut File, file_len: u64) -> Result<Option<[u8; TRAILER_LEN]>, String> {
    if file_len < TRAILER_LEN as u64 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(file_len - TRAILER_LEN as u64))
        .map_err(|e| format!("Error posicionando lectura en trailer LUXPACK1: {}", e))?;
    let mut trailer = [0u8; TRAILER_LEN];
    file.read_exact(&mut trailer)
        .map_err(|e| format!("Error leyendo trailer LUXPACK1: {}", e))?;
    Ok(Some(trailer))
}

fn construir_trailer(wasm_len: u64, caps_len: u32, sha256: &[u8; 32]) -> [u8; TRAILER_LEN] {
    let mut trailer = [0u8; TRAILER_LEN];
    trailer[0..8].copy_from_slice(&wasm_len.to_le_bytes());
    trailer[8..12].copy_from_slice(&caps_len.to_le_bytes());
    trailer[12..44].copy_from_slice(sha256);
    trailer[44..52].copy_from_slice(MAGIC_LUXPACK);
    trailer
}

/// Detecta en O(1) si `exe` contiene un trailer `LUXPACK1` al final, valida límites
/// y verifica la integridad SHA-256 sobre `wasm_bytes || caps_bytes`.
pub fn detectar_payload_embebido(exe: &Path) -> Result<Option<(Vec<u8>, Capacidades)>, String> {
    let canon_exe = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let mut file = File::open(&canon_exe)
        .map_err(|e| format!("No se pudo abrir ejecutable '{}': {}", exe.display(), e))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("No se pudo consultar tamaño de '{}': {}", exe.display(), e))?
        .len();

    let Some(trailer) = leer_trailer(&mut file, file_len)? else {
        return Ok(None);
    };
    if &trailer[44..52] != MAGIC_LUXPACK {
        return Ok(None);
    }

    let mut wasm_len_arr = [0u8; 8];
    wasm_len_arr.copy_from_slice(&trailer[0..8]);
    let wasm_len = u64::from_le_bytes(wasm_len_arr);

    let mut caps_len_arr = [0u8; 4];
    caps_len_arr.copy_from_slice(&trailer[8..12]);
    let caps_len = u32::from_le_bytes(caps_len_arr);

    let max_payload_area = file_len.checked_sub(TRAILER_LEN as u64).ok_or_else(|| {
        "Integridad comprometida en binario autónomo: tamaño menor al trailer LUXPACK1".to_string()
    })?;
    let total_payload = wasm_len.checked_add(caps_len as u64).ok_or_else(|| {
        "Integridad comprometida: desbordamiento de longitud LUXPACK1".to_string()
    })?;
    if wasm_len == 0
        || wasm_len > MAX_WASM_EMBEBIDO
        || caps_len > MAX_CAPS_EMBEBIDO
        || total_payload > max_payload_area
    {
        return Err(
            "Integridad comprometida en binario autónomo: longitudes de payload LUXPACK1 inválidas"
                .to_string(),
        );
    }

    let offset_payload = max_payload_area.checked_sub(total_payload).ok_or_else(|| {
        "Integridad comprometida en binario autónomo: offset negativo LUXPACK1".to_string()
    })?;
    file.seek(SeekFrom::Start(offset_payload)).map_err(|e| {
        format!(
            "Error buscando payload embebido en '{}': {}",
            exe.display(),
            e
        )
    })?;

    let wasm_len_usize = usize::try_from(wasm_len).map_err(|_| {
        "Integridad comprometida: longitud WASM excede usize de la plataforma".to_string()
    })?;
    let mut wasm_bytes = vec![0u8; wasm_len_usize];
    file.read_exact(&mut wasm_bytes)
        .map_err(|e| format!("Error leyendo payload WASM embebido: {}", e))?;

    let caps_len_usize = usize::try_from(caps_len).map_err(|_| {
        "Integridad comprometida: metadatos de capacidades exceden usize de la plataforma"
            .to_string()
    })?;
    let mut caps_bytes = vec![0u8; caps_len_usize];
    file.read_exact(&mut caps_bytes)
        .map_err(|e| format!("Error leyendo capacidades embebidas: {}", e))?;

    let sha_real = calcular_sha256_payload(&wasm_bytes, &caps_bytes);
    if !cripto::comparar_constante(&sha_real, &trailer[12..44]) {
        return Err(
            "Integridad comprometida: verificación SHA-256 fallida en binario autónomo LUXPACK1"
                .to_string(),
        );
    }

    let caps_str = std::str::from_utf8(&caps_bytes).map_err(|_| {
        "Integridad comprometida: metadatos de capacidades UTF-8 inválidos".to_string()
    })?;
    let caps = Capacidades::desde_permisos(Some(caps_str));
    let wasm_final = if crate::compresion::es_lxz1(&wasm_bytes) {
        crate::compresion::descomprimir_wasm_si_lxz1(&wasm_bytes)?
    } else {
        wasm_bytes
    };
    Ok(Some((wasm_final, caps)))
}

/// Empaqueta `stub_exe` + `wasm_bytes` + `caps` + trailer `LUXPACK1` (52 bytes) en `salida`,
/// escribiendo de forma atómica y aplicando permisos de ejecución (`0o755` en Unix).
pub fn empaquetar_ejecutable(
    stub_exe: &Path,
    wasm_bytes: &[u8],
    caps: &Capacidades,
    salida: &Path,
) -> Result<usize, String> {
    empaquetar_ejecutable_interno(stub_exe, wasm_bytes, caps, salida, false)
}

#[allow(dead_code)]
pub fn empaquetar_ejecutable_comprimido(
    stub_exe: &Path,
    wasm_bytes: &[u8],
    caps: &Capacidades,
    salida: &Path,
    nivel: i32,
) -> Result<(usize, crate::compresion::EstadisticasCompresion), String> {
    if wasm_bytes.len() < 8 || &wasm_bytes[0..4] != b"\0asm" {
        return Err(
            "El payload a empaquetar no corresponde a un módulo WebAssembly válido (\\0asm)"
                .to_string(),
        );
    }
    let comprimido = crate::compresion::comprimir_lxz1(
        wasm_bytes,
        crate::compresion::TipoPayloadLxz::Wasm,
        nivel,
    )?;
    let stats =
        crate::compresion::EstadisticasCompresion::calcular(wasm_bytes.len(), comprimido.len());
    let total = empaquetar_ejecutable_interno(stub_exe, &comprimido, caps, salida, true)?;
    Ok((total, stats))
}

fn empaquetar_ejecutable_interno(
    stub_exe: &Path,
    wasm_bytes: &[u8],
    caps: &Capacidades,
    salida: &Path,
    permitir_lxz1: bool,
) -> Result<usize, String> {
    let valido = if permitir_lxz1 {
        crate::compresion::es_lxz1(wasm_bytes)
            || (wasm_bytes.len() >= 8 && &wasm_bytes[0..4] == b"\0asm")
    } else {
        wasm_bytes.len() >= 8 && &wasm_bytes[0..4] == b"\0asm"
    };
    if !valido {
        return Err(
            "El payload a empaquetar no corresponde a un módulo WebAssembly válido (\\0asm)"
                .to_string(),
        );
    }
    let wasm_len = wasm_bytes.len() as u64;
    if wasm_len > MAX_WASM_EMBEBIDO {
        return Err(format!(
            "El módulo WASM ({} bytes) excede el máximo embebible ({} bytes)",
            wasm_len, MAX_WASM_EMBEBIDO
        ));
    }

    let caps_str = caps.serializar_permisos();
    let caps_bytes = caps_str.as_bytes();
    let caps_len = u32::try_from(caps_bytes.len())
        .map_err(|_| "Las capacidades serializadas exceden u32".to_string())?;
    if caps_len > MAX_CAPS_EMBEBIDO {
        return Err("Metadatos de capacidades exceden el máximo permitido".to_string());
    }

    if let (Ok(canon_stub), Ok(canon_out)) = (fs::canonicalize(stub_exe), fs::canonicalize(salida))
    {
        if canon_stub == canon_out {
            return Err(format!(
                "La salida '{}' no puede sobrescribir al ejecutable base '{}'",
                salida.display(),
                stub_exe.display()
            ));
        }
    }

    let stub_resuelto = fs::canonicalize(stub_exe).unwrap_or_else(|_| stub_exe.to_path_buf());
    let mut stub_file = File::open(&stub_resuelto).map_err(|e| {
        format!(
            "No se pudo abrir ejecutable base '{}': {}",
            stub_exe.display(),
            e
        )
    })?;
    let stub_len = stub_file
        .metadata()
        .map_err(|e| {
            format!(
                "No se pudo leer metadatos de '{}': {}",
                stub_exe.display(),
                e
            )
        })?
        .len();

    if let Some(tail) = leer_trailer(&mut stub_file, stub_len)? {
        if &tail[44..52] == MAGIC_LUXPACK {
            return Err(
                "El ejecutable base ya contiene un trailer LUXPACK1 y no puede re-empaquetarse"
                    .to_string(),
            );
        }
    }
    stub_file
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("Error rebobinando '{}': {}", stub_exe.display(), e))?;

    let sha256 = calcular_sha256_payload(wasm_bytes, caps_bytes);
    let trailer = construir_trailer(wasm_len, caps_len, &sha256);

    let padre = salida
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(padre)
        .map_err(|e| format!("No se pudo crear directorio '{}': {}", padre.display(), e))?;

    let nombre = salida
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app_lux");
    let tmp = padre.join(format!(".{}.tmp.{}", nombre, std::process::id()));

    let total_u64 = stub_len
        .checked_add(wasm_len)
        .and_then(|v| v.checked_add(caps_len as u64))
        .and_then(|v| v.checked_add(TRAILER_LEN as u64))
        .ok_or_else(|| "Desbordamiento calculando tamaño total del binario".to_string())?;
    let total_usize = usize::try_from(total_u64)
        .map_err(|_| "El binario resultante excede usize de la plataforma".to_string())?;

    let resultado_escritura = (|| -> Result<(), String> {
        let archivo_tmp = File::create(&tmp).map_err(|e| {
            format!(
                "No se pudo crear archivo temporal '{}': {}",
                tmp.display(),
                e
            )
        })?;
        let mut writer = BufWriter::new(archivo_tmp);
        std::io::copy(&mut stub_file, &mut writer)
            .map_err(|e| format!("Error copiando stub '{}': {}", stub_exe.display(), e))?;
        writer
            .write_all(wasm_bytes)
            .map_err(|e| format!("Error escribiendo payload WASM: {}", e))?;
        writer
            .write_all(caps_bytes)
            .map_err(|e| format!("Error escribiendo capacidades: {}", e))?;
        writer
            .write_all(&trailer)
            .map_err(|e| format!("Error escribiendo trailer LUXPACK1: {}", e))?;
        writer
            .flush()
            .map_err(|e| format!("Error vaciando buffer temporal '{}': {}", tmp.display(), e))?;
        drop(writer);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).map_err(|e| {
                format!(
                    "No se pudieron aplicar permisos 0o755 a '{}': {}",
                    tmp.display(),
                    e
                )
            })?;
        }

        fs::rename(&tmp, salida).map_err(|e| {
            format!(
                "No se pudo finalizar binario autónomo '{}': {}",
                salida.display(),
                e
            )
        })?;
        Ok(())
    })();

    if let Err(e) = resultado_escritura {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    Ok(total_usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compilar_fuente;

    #[test]
    fn test_v500_empaquetar_roundtrip_integridad_y_rechazo_reempaquetado() {
        let tmp = std::env::temp_dir().join(format!("lux_v500_pack_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let stub = tmp.join("stub_bin");
        let stub_bytes = b"#!/bin/sh\necho STUB_NO_USADO\n";
        fs::write(&stub, stub_bytes).unwrap();
        assert!(detectar_payload_embebido(&stub).unwrap().is_none());

        let (wasm, caps) =
            compilar_fuente("pide consola\npide sistema\nsea a = argumentos()\nmuestra a[0]\n")
                .expect("debe compilar");
        assert!(caps.consola && caps.sistema);

        let empaquetado = tmp.join("sub").join("mi_app");
        let total = empaquetar_ejecutable(&stub, &wasm, &caps, &empaquetado)
            .expect("debe empaquetar ejecutable autónomo");
        let caps_len = caps.serializar_permisos().len();
        assert_eq!(
            total,
            stub_bytes.len() + wasm.len() + caps_len + TRAILER_LEN
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&empaquetado).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode & 0o111,
                0o111,
                "debe tener bit de ejecución (mode={:o})",
                mode
            );
        }

        // Debe detectar y reconstruir exactamente el WASM y capacidades
        let (wasm_rec, caps_rec) = detectar_payload_embebido(&empaquetado)
            .unwrap()
            .expect("debe detectar payload LUXPACK1");
        assert_eq!(wasm_rec, wasm);
        assert_eq!(caps_rec, caps);

        // No permitir re-empaquetar un binario que ya tiene LUXPACK1
        let err_repack =
            empaquetar_ejecutable(&empaquetado, &wasm, &caps, &tmp.join("otro")).unwrap_err();
        assert!(err_repack.contains("LUXPACK1"), "{}", err_repack);

        // Alterar 1 byte del payload debe disparar fallo de integridad SHA-256
        let corrupto = tmp.join("mi_app_corrupto");
        let mut bytes_corr = fs::read(&empaquetado).unwrap();
        let pos_payload = stub_bytes.len() + 2;
        bytes_corr[pos_payload] ^= 0xFF;
        fs::write(&corrupto, &bytes_corr).unwrap();
        let err_sha = detectar_payload_embebido(&corrupto).unwrap_err();
        assert!(err_sha.contains("Integridad comprometida"), "{}", err_sha);

        // Alterar 1 byte de wasm_len en el trailer debe rechazarse limpiamente antes de alocar
        let corrupto_len = tmp.join("mi_app_len_mal");
        let mut bytes_len = fs::read(&empaquetado).unwrap();
        let idx_len = bytes_len.len() - TRAILER_LEN + 3;
        bytes_len[idx_len] ^= 0x80;
        fs::write(&corrupto_len, &bytes_len).unwrap();
        let err_len = detectar_payload_embebido(&corrupto_len).unwrap_err();
        assert!(err_len.contains("Integridad comprometida"), "{}", err_len);

        // Probar symlink hacia binario LUXPACK1 y overflow/underflow en trailer
        #[cfg(unix)]
        {
            let link_pack = tmp.join("link_mi_app");
            std::os::unix::fs::symlink(&empaquetado, &link_pack).unwrap();
            let (w_link, c_link) = detectar_payload_embebido(&link_pack)
                .unwrap()
                .expect("symlink a binario LUXPACK1 debe resolver payload");
            assert_eq!(w_link, wasm);
            assert_eq!(c_link, caps);
        }

        let overflow_trailer = tmp.join("overflow_trailer");
        let mut bytes_ovf = stub_bytes.to_vec();
        bytes_ovf.extend_from_slice(&u64::MAX.to_le_bytes());
        bytes_ovf.extend_from_slice(&u32::MAX.to_le_bytes());
        bytes_ovf.extend_from_slice(&[0u8; 32]);
        bytes_ovf.extend_from_slice(MAGIC_LUXPACK);
        fs::write(&overflow_trailer, &bytes_ovf).unwrap();
        let err_ovf = detectar_payload_embebido(&overflow_trailer).unwrap_err();
        assert!(
            err_ovf.contains("desbordamiento") || err_ovf.contains("Integridad"),
            "{}",
            err_ovf
        );

        let err_no_wasm =
            empaquetar_ejecutable(&stub, b"NOT_WASM", &caps, &tmp.join("mal_wasm")).unwrap_err();
        assert!(err_no_wasm.contains("WebAssembly"), "{}", err_no_wasm);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_luxpack_con_compresion_lxz1_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("lux_pack_zstd_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let stub = tmp.join("stub_bin");
        fs::write(&stub, b"#!/bin/sh\necho STUB\n").unwrap();

        let (wasm, caps) =
            compilar_fuente("pide consola\nsea s = 0\npara i en 1..=20 { s += i }\nmuestra s\n")
                .expect("debe compilar");
        let sin_comp = tmp.join("app_cruda");
        let con_comp = tmp.join("app_zstd");

        let total_crudo = empaquetar_ejecutable(&stub, &wasm, &caps, &sin_comp).unwrap();
        let (total_comp, stats) = empaquetar_ejecutable_comprimido(
            &stub,
            &wasm,
            &caps,
            &con_comp,
            crate::compresion::NIVEL_ZSTD_DEFECTO,
        )
        .unwrap();
        println!(
            "[LUXPACK1+Zstd] crudo={} B -> comprimido={} B (payload ahorro {:.1}%)",
            total_crudo, total_comp, stats.ahorro_porcentaje
        );
        assert!(total_comp < total_crudo);

        let (wasm_rec, caps_rec) = detectar_payload_embebido(&con_comp)
            .unwrap()
            .expect("debe detectar LUXPACK1 comprimido");
        assert_eq!(wasm_rec, wasm);
        assert_eq!(caps_rec, caps);

        let _ = fs::remove_dir_all(&tmp);
    }
}
