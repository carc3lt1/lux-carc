use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoPlantilla {
    Basico,
    Api,
    Enjambre,
    Edge,
}

impl TipoPlantilla {
    pub fn desde_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "basico" | "básico" | "basic" => Ok(TipoPlantilla::Basico),
            "api" | "servidor" | "web" => Ok(TipoPlantilla::Api),
            "enjambre" | "cluster" | "nodo" => Ok(TipoPlantilla::Enjambre),
            "edge" | "worker" | "cloudflare" | "wasi" => Ok(TipoPlantilla::Edge),
            otro => Err(format!(
                "Plantilla desconocida: '{}'. Opciones válidas: basico, api, enjambre, edge",
                otro
            )),
        }
    }

    pub fn archivo_principal(&self) -> &'static str {
        match self {
            TipoPlantilla::Enjambre => "trabajador.lux",
            TipoPlantilla::Edge => "src/motor.lux",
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
        TipoPlantilla::Edge => format!(
            concat!(
                "// Motor Edge WASM puro (WASI) para Cloudflare Workers: {nombre}\n",
                "// Compila con: ./build.sh   |   Prueba local: echo '{{\"metodo\":\"GET\",\"ruta\":\"/salud\",\"cuerpo\":\"\"}}' | lux ejecutar src/motor.lux\n",
                "\n",
                "pide consola\n",
                "pide teclado\n",
                "\n",
                "sea entrada = leer_todo()\n",
                "sea metodo = json_ruta(entrada, \"metodo\")\n",
                "sea ruta = json_ruta(entrada, \"ruta\")\n",
                "sea cuerpo = json_ruta(entrada, \"cuerpo\")\n",
                "\n",
                "si ruta == \"\" {{\n",
                "    ruta = \"/salud\"\n",
                "}}\n",
                "si metodo == \"\" {{\n",
                "    metodo = \"GET\"\n",
                "}}\n",
                "\n",
                "si ruta == \"/salud\" {{\n",
                "    sea ok: mapa<texto> = {{\n",
                "        \"estado\": \"200\",\n",
                "        \"servicio\": \"{nombre}\",\n",
                "        \"motor\": \"Lux-WASM\",\n",
                "        \"metodo\": metodo\n",
                "    }}\n",
                "    muestra mapa_a_json(ok)\n",
                "}} sino {{\n",
                "    si ruta == \"/eco\" {{\n",
                "        sea eco: mapa<texto> = {{\n",
                "            \"estado\": \"200\",\n",
                "            \"servicio\": \"{nombre}\",\n",
                "            \"metodo\": metodo,\n",
                "            \"recibido\": cuerpo,\n",
                "            \"bytes\": a_texto(longitud(cuerpo))\n",
                "        }}\n",
                "        muestra mapa_a_json(eco)\n",
                "    }} sino {{\n",
                "        sea nf: mapa<texto> = {{\n",
                "            \"estado\": \"404\",\n",
                "            \"error\": \"ruta no encontrada\",\n",
                "            \"ruta\": ruta\n",
                "        }}\n",
                "        muestra mapa_a_json(nf)\n",
                "    }}\n",
                "}}\n"
            ),
            nombre = nombre
        ),
    }
}

fn worker_js_edge() -> &'static str {
    r#"import wasmModule from "../dist/edge.wasm";

async function ejecutarMotorLux(payloadJson) {
  const inputBytes = new TextEncoder().encode(payloadJson);
  let inputPos = 0;
  const chunks = [];
  let memory = null;

  const imports = {
    wasi_snapshot_preview1: {
      fd_read(fd, iovs, iovsLen, nreadPtr) {
        if (fd !== 0 || !memory) return 8;
        const view = new DataView(memory.buffer);
        const mem = new Uint8Array(memory.buffer);
        let total = 0;
        for (let i = 0; i < iovsLen && inputPos < inputBytes.length; i++) {
          const ptr = view.getUint32(iovs + i * 8, true);
          const len = view.getUint32(iovs + i * 8 + 4, true);
          const n = Math.min(len, inputBytes.length - inputPos);
          mem.set(inputBytes.subarray(inputPos, inputPos + n), ptr);
          inputPos += n;
          total += n;
        }
        view.setUint32(nreadPtr, total, true);
        return 0;
      },
      fd_write(fd, iovs, iovsLen, nwrittenPtr) {
        if (!memory) return 8;
        const view = new DataView(memory.buffer);
        let written = 0;
        for (let i = 0; i < iovsLen; i++) {
          const ptr = view.getUint32(iovs + i * 8, true);
          const len = view.getUint32(iovs + i * 8 + 4, true);
          if (fd === 1 || fd === 2) {
            chunks.push(new Uint8Array(memory.buffer.slice(ptr, ptr + len)));
          }
          written += len;
        }
        view.setUint32(nwrittenPtr, written, true);
        return 0;
      },
    },
  };

  const instance = await WebAssembly.instantiate(wasmModule, imports);
  memory = instance.exports.memory;
  instance.exports._start();

  const totalLen = chunks.reduce((acc, c) => acc + c.length, 0);
  const out = new Uint8Array(totalLen);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.length;
  }
  return new TextDecoder().decode(out).trim();
}

export default {
  async fetch(request) {
    const url = new URL(request.url);
    const cuerpo = request.method === "GET" || request.method === "HEAD"
      ? ""
      : await request.text();

    const entrada = JSON.stringify({
      metodo: request.method,
      ruta: url.pathname,
      cuerpo,
    });

    const salida = await ejecutarMotorLux(entrada);
    let status = 200;
    try {
      const parsed = JSON.parse(salida);
      if (parsed && parsed.estado) {
        const n = Number(parsed.estado);
        if (Number.isInteger(n) && n >= 100 && n <= 599) status = n;
      }
    } catch {
      // Responder texto plano si el motor no devolvió JSON
    }

    return new Response(salida, {
      status,
      headers: {
        "content-type": "application/json; charset=utf-8",
        "x-powered-by": "Lux-WASM",
      },
    });
  },
};
"#
}

fn wrangler_toml_edge(nombre: &str) -> String {
    format!(
        r#"name = "{nombre}"
main = "src/worker.js"
compatibility_date = "2026-01-01"
"#
    )
}

fn build_sh_edge() -> &'static str {
    r#"#!/usr/bin/env bash
set -euo pipefail

mkdir -p dist
lux compilar src/motor.lux -o dist/edge.wasm
lux auditar dist/edge.wasm
echo "Listo: dist/edge.wasm compilado y auditado."
"#
}

fn deploy_yml_edge(nombre: &str) -> String {
    format!(
        r#"name: Deploy {nombre}

on:
  push:
    branches: [main]
  workflow_dispatch:

jobs:
  deploy:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Descargar Lux
        run: |
          curl -fsSL "https://github.com/carc3lt1/lux-carc/releases/latest/download/lux-linux-x86_64" -o ./lux
          chmod +x ./lux
          ./lux --version

      - name: Compilar y auditar motor WASM
        run: |
          mkdir -p dist
          ./lux compilar src/motor.lux -o dist/edge.wasm
          ./lux auditar dist/edge.wasm

      - name: Desplegar en Cloudflare Workers
        uses: cloudflare/wrangler-action@v3
        with:
          apiToken: ${{{{ secrets.CLOUDFLARE_API_TOKEN }}}}
          accountId: ${{{{ secrets.CLOUDFLARE_ACCOUNT_ID }}}}
"#
    )
}

fn permisos_plantilla(tipo: TipoPlantilla) -> &'static [&'static str] {
    match tipo {
        TipoPlantilla::Basico => &["consola"],
        TipoPlantilla::Api => &["consola", "estado", "cripto", "base_datos"],
        TipoPlantilla::Enjambre => &["consola", "estado", "cripto"],
        TipoPlantilla::Edge => &["consola", "teclado"],
    }
}

fn salida_plantilla(tipo: TipoPlantilla, nombre: &str) -> String {
    match tipo {
        TipoPlantilla::Edge => "dist/edge.wasm".to_string(),
        _ => format!("{}.wasm", nombre),
    }
}

pub fn manifiesto_proyecto(tipo: TipoPlantilla, nombre: &str) -> String {
    let permisos: Vec<String> = permisos_plantilla(tipo)
        .iter()
        .map(|p| format!("\"{}\"", p))
        .collect();
    format!(
        concat!(
            "[proyecto]\n",
            "nombre = \"{nombre}\"\n",
            "version = \"0.1.0\"\n",
            "entrada = \"{entrada}\"\n",
            "salida = \"{salida}\"\n\n",
            "[limites]\n",
            "max_memoria_mb = 64\n",
            "max_combustible = 500_000_000\n\n",
            "[seguridad]\n",
            "permisos_permitidos = [{permisos}]\n"
        ),
        nombre = nombre,
        entrada = tipo.archivo_principal(),
        salida = salida_plantilla(tipo, nombre),
        permisos = permisos.join(", "),
    )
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
        TipoPlantilla::Edge => format!(
            concat!(
                "# {nombre}\n\n",
                "Cloudflare Worker impulsado por **[Lux](https://github.com/carc3lt1/lux-carc)** compilado a WebAssembly WASI puro (`dist/edge.wasm`).\n\n",
                "## Prueba local\n\n",
                "```bash\n",
                "echo '{{\"metodo\":\"GET\",\"ruta\":\"/salud\",\"cuerpo\":\"\"}}' | lux ejecutar src/motor.lux\n",
                "```\n\n",
                "## Compilar y auditar WASM\n\n",
                "```bash\n",
                "bash build.sh\n",
                "```\n\n",
                "## Despliegue automático\n\n",
                "Configura los secretos `CLOUDFLARE_API_TOKEN` y `CLOUDFLARE_ACCOUNT_ID` en GitHub Actions o ejecuta `npx wrangler deploy`.\n"
            ),
            nombre = nombre
        ),
    }
}

pub fn crear_proyecto(
    nombre: &str,
    tipo: TipoPlantilla,
    forzar: bool,
) -> Result<Vec<PathBuf>, String> {
    validar_nombre_proyecto(nombre)?;
    crear_proyecto_en(Path::new(nombre), nombre, tipo, forzar)
}

pub fn crear_proyecto_en(
    raiz: &Path,
    nombre: &str,
    tipo: TipoPlantilla,
    forzar: bool,
) -> Result<Vec<PathBuf>, String> {
    validar_nombre_proyecto(nombre)?;
    if raiz.exists() && !forzar {
        return Err(format!(
            "El directorio '{}' ya existe (usa --forzar para sobrescribir)",
            raiz.display()
        ));
    }
    fs::create_dir_all(raiz)
        .map_err(|e| format!("No se pudo crear directorio '{}': {}", raiz.display(), e))?;

    let archivo_lux = raiz.join(tipo.archivo_principal());
    if let Some(padre) = archivo_lux.parent() {
        fs::create_dir_all(padre)
            .map_err(|e| format!("No se pudo crear directorio '{}': {}", padre.display(), e))?;
    }
    let archivo_readme = raiz.join("README.md");
    let archivo_manifiesto = raiz.join("lux.toml");
    let archivo_gitignore = raiz.join(".gitignore");

    fs::write(&archivo_lux, codigo_principal(tipo, nombre))
        .map_err(|e| format!("No se pudo escribir '{}': {}", archivo_lux.display(), e))?;
    fs::write(&archivo_readme, readme_proyecto(tipo, nombre))
        .map_err(|e| format!("No se pudo escribir '{}': {}", archivo_readme.display(), e))?;
    fs::write(&archivo_manifiesto, manifiesto_proyecto(tipo, nombre)).map_err(|e| {
        format!(
            "No se pudo escribir '{}': {}",
            archivo_manifiesto.display(),
            e
        )
    })?;

    let mut creados = vec![
        archivo_lux,
        archivo_manifiesto,
        archivo_readme,
        archivo_gitignore.clone(),
    ];

    if tipo == TipoPlantilla::Edge {
        fs::write(
            &archivo_gitignore,
            "dist/\n*.wasm\n*.luxrec\n*.bak\n.wrangler/\n",
        )
        .map_err(|e| {
            format!(
                "No se pudo escribir '{}': {}",
                archivo_gitignore.display(),
                e
            )
        })?;

        let worker = raiz.join("src/worker.js");
        let wrangler = raiz.join("wrangler.toml");
        let build_sh = raiz.join("build.sh");
        let workflow = raiz.join(".github/workflows/deploy.yml");
        if let Some(p) = workflow.parent() {
            fs::create_dir_all(p)
                .map_err(|e| format!("No se pudo crear directorio '{}': {}", p.display(), e))?;
        }

        fs::write(&worker, worker_js_edge())
            .map_err(|e| format!("No se pudo escribir '{}': {}", worker.display(), e))?;
        fs::write(&wrangler, wrangler_toml_edge(nombre))
            .map_err(|e| format!("No se pudo escribir '{}': {}", wrangler.display(), e))?;
        fs::write(&build_sh, build_sh_edge())
            .map_err(|e| format!("No se pudo escribir '{}': {}", build_sh.display(), e))?;
        fs::write(&workflow, deploy_yml_edge(nombre))
            .map_err(|e| format!("No se pudo escribir '{}': {}", workflow.display(), e))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&build_sh, fs::Permissions::from_mode(0o755));
        }

        creados.push(worker);
        creados.push(wrangler);
        creados.push(build_sh);
        creados.push(workflow);
    } else {
        fs::write(&archivo_gitignore, "*.wasm\n*.luxrec\n*.bak\n").map_err(|e| {
            format!(
                "No se pudo escribir '{}': {}",
                archivo_gitignore.display(),
                e
            )
        })?;
    }

    Ok(creados)
}
