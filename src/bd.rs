use rusqlite::{params_from_iter, types::ValueRef, Connection};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

const MAX_CONEXIONES_BD: usize = 64;

#[derive(Default)]
pub struct GestorBd {
    siguiente_id: i64,
    conexiones: HashMap<i64, Connection>,
    rutas_abiertas: HashMap<String, i64>,
}

impl GestorBd {
    fn nuevo_id(&mut self) -> i64 {
        self.siguiente_id += 1;
        self.siguiente_id
    }

    pub fn abrir(
        &mut self,
        ruta: &str,
        permitidas: &[String],
        libre: bool,
    ) -> Result<i64, String> {
        if self.conexiones.len() >= MAX_CONEXIONES_BD {
            return Err(format!(
                "límite de conexiones de base de datos abiertas alcanzado ({})",
                MAX_CONEXIONES_BD
            ));
        }

        let ruta_trim = ruta.trim();
        if ruta_trim.is_empty() {
            return Err("ruta de base de datos vacía".to_string());
        }

        let (clave_cache, conn) = if ruta_trim == ":memory:" {
            if !libre && !permitidas.iter().any(|p| p == ":memory:") {
                return Err(
                    "permiso denegado: ':memory:' no está autorizado en 'pide base_datos'"
                        .to_string(),
                );
            }
            if let Some(&id_existente) = self.rutas_abiertas.get(":memory:") {
                if self.conexiones.contains_key(&id_existente) {
                    return Ok(id_existente);
                }
            }
            (
                ":memory:".to_string(),
                Connection::open_in_memory()
                    .map_err(|e| format!("error abriendo SQLite en memoria: {}", e))?,
            )
        } else {
            let destino = validar_ruta_bd(ruta_trim, permitidas, libre)?;
            let clave = destino.to_string_lossy().into_owned();
            if let Some(&id_existente) = self.rutas_abiertas.get(&clave) {
                if self.conexiones.contains_key(&id_existente) {
                    return Ok(id_existente);
                }
            }
            (
                clave,
                Connection::open(&destino).map_err(|e| {
                    format!("error abriendo SQLite en '{}': {}", destino.display(), e)
                })?,
            )
        };

        let _ = conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
        );

        let id = self.nuevo_id();
        self.conexiones.insert(id, conn);
        self.rutas_abiertas.insert(clave_cache, id);
        Ok(id)
    }

    pub fn ejecutar(&mut self, id: i64, sql: &str, params: &[String]) -> Result<i64, String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        let afectadas = conn
            .execute(sql, params_from_iter(params.iter()))
            .map_err(|e| format!("error SQL en db_ejecutar: {}", e))?;
        Ok(afectadas as i64)
    }

    pub fn consultar(&mut self, id: i64, sql: &str, params: &[String]) -> Result<String, String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| format!("error preparando consulta SQL: {}", e))?;
        let columnas: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(|c| c.to_string())
            .collect();

        let mut filas = stmt
            .query(params_from_iter(params.iter()))
            .map_err(|e| format!("error ejecutando consulta SQL: {}", e))?;

        let mut out = String::from("[");
        let mut primera_fila = true;

        while let Some(fila) = filas
            .next()
            .map_err(|e| format!("error leyendo fila SQL: {}", e))?
        {
            if !primera_fila {
                out.push(',');
            }
            primera_fila = false;
            out.push('{');
            for (i, col) in columnas.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('"');
                out.push_str(&escapar_json_bd(col));
                out.push_str("\":");
                match fila
                    .get_ref(i)
                    .map_err(|e| format!("error leyendo columna '{}': {}", col, e))?
                {
                    ValueRef::Null => out.push_str("null"),
                    ValueRef::Integer(n) => out.push_str(&n.to_string()),
                    ValueRef::Real(f) => {
                        if f.is_finite() {
                            out.push_str(&f.to_string());
                        } else {
                            out.push_str("null");
                        }
                    }
                    ValueRef::Text(b) => {
                        let s = String::from_utf8_lossy(b);
                        out.push('"');
                        out.push_str(&escapar_json_bd(&s));
                        out.push('"');
                    }
                    ValueRef::Blob(b) => {
                        out.push('"');
                        for byte in b {
                            out.push_str(&format!("{:02x}", byte));
                        }
                        out.push('"');
                    }
                }
            }
            out.push('}');
        }
        out.push(']');
        Ok(out)
    }

    pub fn consultar_uno(
        &mut self,
        id: i64,
        sql: &str,
        params: &[String],
    ) -> Result<Vec<(String, String)>, String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| format!("error preparando consulta SQL: {}", e))?;
        let columnas: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(|c| c.to_string())
            .collect();

        let mut filas = stmt
            .query(params_from_iter(params.iter()))
            .map_err(|e| format!("error ejecutando consulta SQL: {}", e))?;

        let Some(fila) = filas
            .next()
            .map_err(|e| format!("error leyendo fila SQL: {}", e))?
        else {
            return Ok(Vec::new());
        };

        let mut mapa = Vec::with_capacity(columnas.len());
        for (i, col) in columnas.into_iter().enumerate() {
            let val = match fila
                .get_ref(i)
                .map_err(|e| format!("error leyendo columna '{}': {}", col, e))?
            {
                ValueRef::Null => String::new(),
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(f) => {
                    if f.is_finite() {
                        f.to_string()
                    } else {
                        String::new()
                    }
                }
                ValueRef::Text(b) => String::from_utf8_lossy(b).into_owned(),
                ValueRef::Blob(b) => {
                    let mut hex = String::with_capacity(b.len() * 2);
                    for byte in b {
                        hex.push_str(&format!("{:02x}", byte));
                    }
                    hex
                }
            };
            mapa.push((col, val));
        }
        Ok(mapa)
    }

    pub fn ultimo_id(&self, id: i64) -> Result<i64, String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn iniciar(&mut self, id: i64) -> Result<(), String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| format!("error iniciando transacción SQL: {}", e))
    }

    pub fn confirmar(&mut self, id: i64) -> Result<(), String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        conn.execute_batch("COMMIT;")
            .map_err(|e| format!("error confirmando transacción SQL: {}", e))
    }

    pub fn revertir(&mut self, id: i64) -> Result<(), String> {
        let conn = self
            .conexiones
            .get(&id)
            .ok_or_else(|| format!("conexión de base de datos {} no existe", id))?;
        conn.execute_batch("ROLLBACK;")
            .map_err(|e| format!("error revirtiendo transacción SQL: {}", e))
    }

    pub fn cerrar(&mut self, id: i64) {
        let _ = self.conexiones.remove(&id);
        self.rutas_abiertas.retain(|_, v| *v != id);
    }
}

fn validar_ruta_bd(ruta: &str, permitidas: &[String], libre: bool) -> Result<PathBuf, String> {
    if libre {
        return Ok(PathBuf::from(ruta));
    }
    let objetivo = normalizar_ruta(Path::new(ruta))?;
    for base in permitidas {
        if base == ":memory:" {
            continue;
        }
        let base_norm = normalizar_ruta(Path::new(base))?;
        if objetivo == base_norm || objetivo.starts_with(&base_norm) {
            return Ok(objetivo);
        }
    }
    Err(format!(
        "permiso denegado: '{}' está fuera de las rutas autorizadas en 'pide base_datos' ({})",
        ruta,
        permitidas.join(", ")
    ))
}

fn normalizar_ruta(p: &Path) -> Result<PathBuf, String> {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("error obteniendo directorio actual: {}", e))?
            .join(p)
    };
    let mut res = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                res.pop();
            }
            c => res.push(c.as_os_str()),
        }
    }
    Ok(res)
}

fn escapar_json_bd(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_memoria_parametrizado_y_anti_inyeccion() {
        let mut bd = GestorBd::default();
        let permitidas = vec![":memory:".to_string()];
        let id = bd.abrir(":memory:", &permitidas, false).unwrap();

        bd.ejecutar(
            id,
            "CREATE TABLE usuarios (id INTEGER PRIMARY KEY, nombre TEXT NOT NULL)",
            &[],
        )
        .unwrap();

        let n = bd
            .ejecutar(
                id,
                "INSERT INTO usuarios (nombre) VALUES (?)",
                &["' OR '1'='1".to_string()],
            )
            .unwrap();
        assert_eq!(n, 1);

        let json = bd
            .consultar(
                id,
                "SELECT id, nombre FROM usuarios WHERE nombre = ?",
                &["' OR '1'='1".to_string()],
            )
            .unwrap();
        assert_eq!(json, r#"[{"id":1,"nombre":"' OR '1'='1"}]"#);

        assert!(bd.abrir("./otra.db", &permitidas, false).is_err());
        bd.cerrar(id);
    }
}
