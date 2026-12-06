use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoPlantilla {
    Basico,
    Api,
    Enjambre,
}

impl TipoPlantilla {
    pub fn desde_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "basico" | "básico" | "basic" => Ok(TipoPlantilla::Basico),
            "api" | "servidor" | "web" => Ok(TipoPlantilla::Api),
            "enjambre" | "cluster" | "nodo" => Ok(TipoPlantilla::Enjambre),
            otro => Err(format!(
                "Plantilla desconocida: '{}'. Opciones válidas: basico, api, enjambre",
                otro
            )),
        }
    }

    pub fn archivo_principal(&self) -> &'static str {
        match self {
            TipoPlantilla::Enjambre => "trabajador.lux",
            _ => "main.lux",
        }
    }
}

pub fn validar_nombre_proyecto(nombre: &str) -> Result<(), String> {
    if nombre.trim().is_empty() {
        return Err("El nombre del proyecto no puede estar vacío".to_string());
    }
    if nombre.contains("..") || nombre.contains('/') || nombre.contains('\\') {
        return Err(format!("Nombre de proyecto inválido: '{}'", nombre));
    }
    if !nombre
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "Usa solo letras, números, '-' o '_' en el nombre del proyecto: '{}'",
            nombre
        ));
    }
    Ok(())
}

pub fn codigo_principal(tipo: TipoPlantilla, nombre: &str) -> String {
    match tipo {
        TipoPlantilla::Basico => format!(
            concat!(
                "// Proyecto Lux: {nombre}\n",
                "// Ejecuta con: lux ejecutar main.lux\n",
                "\n",
                "pide consola\n",
                "\n",
                "sea proyecto = \"{nombre}\"\n",
                "muestra \"Hola desde ${{proyecto}} en Lux\"\n"
            ),
            nombre = nombre
        ),
        TipoPlantilla::Api => format!(
            concat!(
                "// Servicio Lux con estado persistente y SQLite embebido: {nombre}\n",
                "// Ejecuta con Hot-Swap e inmunidad: lux vigilar --auto-sanar main.lux\n",
                "\n",
                "pide consola\n",
                "pide estado\n",
                "pide cripto\n",
                "pide base_datos \":memory:\"\n",
                "\n",
                "sea db = db_abrir(\":memory:\")\n",
                "db_ejecutar(db, \"CREATE TABLE IF NOT EXISTS eventos (id TEXT, detalle TEXT)\", [])\n",
                "\n",
                "si no estado_existe(\"arranques\") {{\n",
                "    estado_guardar(\"arranques\", \"1\")\n",
                "}} sino {{\n",
                "    sea n = a_entero(estado_leer(\"arranques\")) + 1\n",
                "    estado_guardar(\"arranques\", a_texto(n))\n",
                "}}\n",
                "\n",
                "sea req_id = uuid_v4()\n",
                "db_ejecutar(db, \"INSERT INTO eventos (id, detalle) VALUES (?, ?)\", [req_id, \"inicio\"])\n",
                "muestra \"[{nombre}] Servicio listo (arranque #${{estado_leer(\"arranques\")}}, id=${{req_id}})\"\n"
            ),
            nombre = nombre
        ),
        TipoPlantilla::Enjambre => format!(
            concat!(
                "// Trabajador preparado para Hot-Swap / Enjambre: {nombre}\n",
                "// Ejecuta con: lux ejecutar trabajador.lux\n",
                "\n",
                "pide consola\n",
                "pide estado\n",
                "pide cripto\n",
                "\n",
                "si no estado_existe(\"tarea_id\") {{\n",
                "    estado_guardar(\"tarea_id\", uuid_v4())\n",
                "}}\n",
                "\n",
                "sea tarea = estado_leer(\"tarea_id\")\n",
                "muestra \"[{nombre}] Trabajador activo con tarea=${{tarea}}\"\n"
            ),
            nombre = nombre
        ),
    }
}

fn readme_proyecto(tipo: TipoPlantilla, nombre: &str) -> String {
    let archivo = tipo.archivo_principal();
    match tipo {
        TipoPlantilla::Basico => format!(
            "# {nombre}\n\nProyecto creado con `lux nuevo`.\n\n```bash\nlux ejecutar {archivo}\nlux formatear {archivo}\n```\n"
        ),
        TipoPlantilla::Api => format!(
            "# {nombre}\n\nServicio Lux con SQLite embebido y `pide estado`.\n\n```bash\nlux vigilar {archivo}\nlux vigilar --auto-sanar {archivo}\n```\n"
        ),
        TipoPlantilla::Enjambre => format!(
            "# {nombre}\n\nTrabajador Lux con `pide estado` listo para migración en Enjambre.\n\n```bash\nlux ejecutar {archivo}\nlux grabar --salida fallo.luxrec {archivo}\n```\n"
        ),
    }
}

pub fn crear_proyecto(
    nombre: &str,
    tipo: TipoPlantilla,
    forzar: bool,
) -> Result<Vec<PathBuf>, String> {
    validar_nombre_proyecto(nombre)?;
    let raiz = Path::new(nombre);
    if raiz.exists() && !forzar {
        return Err(format!(
            "El directorio '{}' ya existe (usa --forzar para sobrescribir)",
            nombre
        ));
    }
    fs::create_dir_all(raiz)
        .map_err(|e| format!("No se pudo crear directorio '{}': {}", nombre, e))?;

    let archivo_lux = raiz.join(tipo.archivo_principal());
    let archivo_readme = raiz.join("README.md");
    let archivo_gitignore = raiz.join(".gitignore");

    fs::write(&archivo_lux, codigo_principal(tipo, nombre))
        .map_err(|e| format!("No se pudo escribir '{}': {}", archivo_lux.display(), e))?;
    fs::write(&archivo_readme, readme_proyecto(tipo, nombre))
        .map_err(|e| format!("No se pudo escribir '{}': {}", archivo_readme.display(), e))?;
    fs::write(&archivo_gitignore, "*.wasm\n*.luxrec\n*.bak\n")
        .map_err(|e| format!("No se pudo escribir '{}': {}", archivo_gitignore.display(), e))?;

    Ok(vec![archivo_lux, archivo_readme, archivo_gitignore])
}
