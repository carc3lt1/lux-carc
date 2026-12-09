use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ast::Capacidades;
use crate::lxp::GestorLuxNet;

pub struct EstadoSidecar {
    luxnet: Arc<GestorLuxNet>,
}

impl EstadoSidecar {
    pub fn nuevo() -> Self {
        Self {
            luxnet: GestorLuxNet::por_defecto(),
        }
    }

    pub fn procesar_linea(&self, linea: &str) -> String {
        let pet = match parsear_peticion_ndjson(linea) {
            Some(p) => p,
            None => {
                return "{\"id\":null,\"ok\":false,\"error\":\"Petición JSON inválida en lux puente\"}"
                    .to_string();
            }
        };

        let id_json = pet
            .id
            .as_deref()
            .map(escapar_json)
            .unwrap_or_else(|| "null".to_string());

        match pet.accion.as_str() {
            "ping" => format!(
                "{{\"id\":{},\"ok\":true,\"version\":{},\"luxnet_id\":{}}}",
                id_json,
                escapar_json(env!("CARGO_PKG_VERSION")),
                escapar_json(&self.luxnet.mi_id())
            ),
            "luxnet_id" => format!(
                "{{\"id\":{},\"ok\":true,\"luxnet_id\":{}}}",
                id_json,
                escapar_json(&self.luxnet.mi_id())
            ),
            "auditar" => match resolver_codigo_peticion(&pet) {
                Ok(codigo) => match crate::compilar_fuente(&codigo) {
                    Ok((wasm, caps)) => {
                        let perms = caps.serializar_permisos();
                        let riesgo = nivel_riesgo_caps(&caps);
                        format!(
                            "{{\"id\":{},\"ok\":true,\"permisos\":{},\"riesgo\":{},\"bytes_wasm\":{}}}",
                            id_json,
                            escapar_json(&perms),
                            escapar_json(riesgo),
                            wasm.len()
                        )
                    }
                    Err(e) => respuesta_error(&id_json, &e),
                },
                Err(e) => respuesta_error(&id_json, &e),
            },
            "ejecutar" => match resolver_codigo_peticion(&pet) {
                Ok(codigo) => match crate::compilar_fuente(&codigo) {
                    Ok((wasm, caps)) => {
                        let perms = caps.serializar_permisos();
                        match crate::ejecutor::ejecutar_wasm_capturado(
                            &wasm,
                            &caps,
                            pet.args,
                            &pet.entrada,
                        ) {
                            Ok(salida) => format!(
                                "{{\"id\":{},\"ok\":true,\"salida\":{},\"permisos\":{}}}",
                                id_json,
                                escapar_json(&salida),
                                escapar_json(&perms)
                            ),
                            Err(e) => respuesta_error(&id_json, &e),
                        }
                    }
                    Err(e) => respuesta_error(&id_json, &e),
                },
                Err(e) => respuesta_error(&id_json, &e),
            },
            "luxnet_enviar" => {
                if pet.destino.trim().is_empty() {
                    return respuesta_error(
                        &id_json,
                        "Falta el campo 'destino' para luxnet_enviar",
                    );
                }
                let timeout = if pet.timeout_ms == 0 {
                    5000
                } else {
                    pet.timeout_ms
                };
                let verbo = if pet.verbo.trim().is_empty() {
                    "ENVIAR"
                } else {
                    pet.verbo.trim()
                };
                let ruta = if pet.ruta.trim().is_empty() {
                    "/"
                } else {
                    pet.ruta.trim()
                };
                let tipo = if pet.tipo.trim().is_empty() {
                    "text/plain"
                } else {
                    pet.tipo.trim()
                };

                match self.luxnet.conectar(&pet.destino, timeout) {
                    Ok(conn_id) => {
                        let res = self
                            .luxnet
                            .enviar_peticion(
                                conn_id,
                                verbo,
                                1,
                                ruta,
                                tipo,
                                pet.cuerpo.into_bytes(),
                            )
                            .and_then(|()| self.luxnet.recibir_respuesta(conn_id, timeout));
                        self.luxnet.cerrar(conn_id);

                        match res {
                            Ok(Some((par, resp))) => {
                                let cuerpo_txt =
                                    String::from_utf8_lossy(&resp.cuerpo).to_string();
                                let estado_txt = format!("{:?}", resp.estado);
                                format!(
                                    "{{\"id\":{},\"ok\":true,\"par\":{},\"estado\":{},\"tipo\":{},\"cuerpo\":{}}}",
                                    id_json,
                                    escapar_json(&par),
                                    escapar_json(&estado_txt),
                                    escapar_json(&resp.tipo_contenido),
                                    escapar_json(&cuerpo_txt)
                                )
                            }
                            Ok(None) => respuesta_error(
                                &id_json,
                                "Tiempo de espera agotado recibiendo respuesta LXP/1",
                            ),
                            Err(e) => respuesta_error(&id_json, &e),
                        }
                    }
                    Err(e) => respuesta_error(&id_json, &e),
                }
            }
            otra => respuesta_error(
                &id_json,
                &format!("Acción desconocida en lux puente: '{}'", otra),
            ),
        }
    }
}

fn nivel_riesgo_caps(caps: &Capacidades) -> &'static str {
    if caps.archivos_libre
        || caps.sistema_libre
        || caps.entorno_libre
        || caps.red_libre
        || caps.base_datos_libre
        || caps.kernel_libre
        || caps.luxnet_libre
        || caps.puente_libre
        || caps.docker_libre
    {
        "ALTO"
    } else if caps.archivos
        || caps.sistema
        || caps.entorno
        || caps.red
        || caps.base_datos
        || caps.kernel
        || caps.luxnet
        || caps.puente
        || caps.docker
    {
        "MEDIO"
    } else {
        "BAJO"
    }
}

fn resolver_codigo_peticion(pet: &PeticionSidecar) -> Result<String, String> {
    if !pet.codigo.is_empty() {
        return Ok(pet.codigo.clone());
    }
    if !pet.archivo.trim().is_empty() {
        return fs::read_to_string(pet.archivo.trim())
            .map_err(|e| format!("No se pudo leer '{}': {}", pet.archivo.trim(), e));
    }
    Err("Debes proporcionar 'codigo' o 'archivo'".to_string())
}

fn respuesta_error(id_json: &str, msg: &str) -> String {
    format!(
        "{{\"id\":{},\"ok\":false,\"error\":{}}}",
        id_json,
        escapar_json(msg)
    )
}

pub fn ejecutar_sidecar_stdio() -> Result<(), String> {
    let estado = EstadoSidecar::nuevo();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for linea_res in stdin.lock().lines() {
        let linea = linea_res.map_err(|e| format!("Error leyendo stdin del sidecar: {}", e))?;
        if linea.trim().is_empty() {
            continue;
        }
        let resp = estado.procesar_linea(&linea);
        writeln!(out, "{}", resp)
            .and_then(|()| out.flush())
            .map_err(|e| format!("Error escribiendo stdout del sidecar: {}", e))?;
    }
    Ok(())
}

pub fn ejecutar_sidecar_socket(ruta_sock: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixListener;
        let _ = fs::remove_file(ruta_sock);
        let listener = UnixListener::bind(ruta_sock)
            .map_err(|e| format!("No se pudo abrir socket '{}': {}", ruta_sock, e))?;
        let estado = Arc::new(EstadoSidecar::nuevo());
        eprintln!(
            "lux puente (sidecar NDJSON) escuchando en unix://{}",
            ruta_sock
        );
        for conn in listener.incoming() {
            match conn {
                Ok(stream) => {
                    let est = Arc::clone(&estado);
                    std::thread::spawn(move || {
                        let Ok(mut writer) = stream.try_clone() else {
                            return;
                        };
                        let reader = BufReader::new(stream);
                        for linea in reader.lines().map_while(Result::ok) {
                            if linea.trim().is_empty() {
                                continue;
                            }
                            let resp = est.procesar_linea(&linea);
                            if writeln!(writer, "{}", resp).is_err() || writer.flush().is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(e) => eprintln!("Error aceptando conexión en sidecar: {}", e),
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = ruta_sock;
        Err("El modo --socket requiere una plataforma Unix".to_string())
    }
}

// ==================== PARSER NDJSON AUTOCONTENIDO ====================

#[derive(Default)]
struct PeticionSidecar {
    id: Option<String>,
    accion: String,
    codigo: String,
    archivo: String,
    entrada: String,
    args: Vec<String>,
    destino: String,
    verbo: String,
    ruta: String,
    tipo: String,
    cuerpo: String,
    timeout_ms: u64,
}

fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn saltar_espacios(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
}

fn leer_cadena(s: &str, i: &mut usize) -> Option<String> {
    let b = s.as_bytes();
    if *i >= b.len() || b[*i] != b'"' {
        return None;
    }
    *i += 1;
    let mut out = String::new();
    while *i < b.len() {
        let ch = s[*i..].chars().next()?;
        *i += ch.len_utf8();
        if ch == '"' {
            return Some(out);
        }
        if ch == '\\' {
            let esc = s[*i..].chars().next()?;
            *i += esc.len_utf8();
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                'u' => {
                    if *i + 4 > b.len() {
                        return None;
                    }
                    let hex = &s[*i..*i + 4];
                    *i += 4;
                    if let Some(c) = u32::from_str_radix(hex, 16)
                        .ok()
                        .and_then(char::from_u32)
                    {
                        out.push(c);
                    }
                }
                otro => out.push(otro),
            }
        } else {
            out.push(ch);
        }
    }
    None
}

fn leer_lista_cadenas(s: &str, i: &mut usize) -> Option<Vec<String>> {
    let b = s.as_bytes();
    saltar_espacios(b, i);
    if *i >= b.len() || b[*i] != b'[' {
        return None;
    }
    *i += 1;
    let mut lista = Vec::new();
    loop {
        saltar_espacios(b, i);
        if *i >= b.len() {
            return None;
        }
        if b[*i] == b']' {
            *i += 1;
            return Some(lista);
        }
        let item = leer_cadena(s, i)?;
        lista.push(item);
        saltar_espacios(b, i);
        if *i < b.len() && b[*i] == b',' {
            *i += 1;
        } else if *i < b.len() && b[*i] == b']' {
            *i += 1;
            return Some(lista);
        } else {
            return None;
        }
    }
}

fn leer_valor_primitivo(s: &str, i: &mut usize) -> Option<String> {
    let b = s.as_bytes();
    saltar_espacios(b, i);
    if *i >= b.len() {
        return None;
    }
    if b[*i] == b'"' {
        return leer_cadena(s, i);
    }
    let inicio = *i;
    if b[*i] == b'{' || b[*i] == b'[' {
        let mut prof = 0usize;
        let mut en_str = false;
        let mut esc = false;
        while *i < b.len() {
            let ch = b[*i];
            *i += 1;
            if en_str {
                if esc {
                    esc = false;
                } else if ch == b'\\' {
                    esc = true;
                } else if ch == b'"' {
                    en_str = false;
                }
            } else {
                match ch {
                    b'"' => en_str = true,
                    b'{' | b'[' => prof += 1,
                    b'}' | b']' => {
                        prof = prof.saturating_sub(1);
                        if prof == 0 {
                            return Some(s[inicio..*i].to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        return None;
    }
    while *i < b.len() && !matches!(b[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
    Some(s[inicio..*i].to_string())
}

fn parsear_peticion_ndjson(linea: &str) -> Option<PeticionSidecar> {
    let s = linea.trim();
    let b = s.as_bytes();
    let mut i = 0usize;
    saltar_espacios(b, &mut i);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    let mut pet = PeticionSidecar::default();

    loop {
        saltar_espacios(b, &mut i);
        if i >= b.len() || b[i] == b'}' {
            break;
        }
        let clave = leer_cadena(s, &mut i)?;
        saltar_espacios(b, &mut i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i += 1;
        saltar_espacios(b, &mut i);

        if clave == "args" && i < b.len() && b[i] == b'[' {
            pet.args = leer_lista_cadenas(s, &mut i)?;
        } else {
            let val = leer_valor_primitivo(s, &mut i)?;
            match clave.as_str() {
                "id" if val != "null" => pet.id = Some(val),
                "accion" => pet.accion = val,
                "codigo" => pet.codigo = val,
                "archivo" => pet.archivo = val,
                "entrada" => pet.entrada = val,
                "destino" => pet.destino = val,
                "verbo" => pet.verbo = val,
                "ruta" => pet.ruta = val,
                "tipo" => pet.tipo = val,
                "cuerpo" => pet.cuerpo = val,
                "timeout_ms" => pet.timeout_ms = val.parse().unwrap_or(0),
                _ => {}
            }
        }

        saltar_espacios(b, &mut i);
        if i < b.len() && b[i] == b',' {
            i += 1;
        } else {
            break;
        }
    }

    if pet.accion.is_empty() {
        return None;
    }
    Some(pet)
}

// ==================== GENERADOR DE SDKS INVERSOS (0 DEPENDENCIAS) ====================

pub fn generar_sdks(objetivo: &str, dir_salida: &Path) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(dir_salida).map_err(|e| {
        format!(
            "No se pudo crear el directorio '{}': {}",
            dir_salida.display(),
            e
        )
    })?;

    let norm = objetivo.trim().to_ascii_lowercase();
    let targets: Vec<&str> = match norm.as_str() {
        "python" | "py" => vec!["python"],
        "php" => vec!["php"],
        "bash" | "sh" => vec!["bash"],
        "java" => vec!["java"],
        "todos" | "all" | "" => vec!["python", "php", "bash", "java"],
        otro => {
            return Err(format!(
                "SDK desconocido '{}'. Usa: python, php, bash, java o todos",
                otro
            ));
        }
    };

    let mut generados = Vec::new();
    for t in targets {
        match t {
            "python" => {
                let ruta = dir_salida.join("lux.py");
                fs::write(&ruta, SDK_PYTHON)
                    .map_err(|e| format!("Error escribiendo lux.py: {}", e))?;
                generados.push(ruta);
            }
            "php" => {
                let ruta = dir_salida.join("Lux.php");
                fs::write(&ruta, SDK_PHP)
                    .map_err(|e| format!("Error escribiendo Lux.php: {}", e))?;
                generados.push(ruta);
            }
            "bash" => {
                let ruta = dir_salida.join("lux.sh");
                fs::write(&ruta, SDK_BASH)
                    .map_err(|e| format!("Error escribiendo lux.sh: {}", e))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&ruta, fs::Permissions::from_mode(0o755));
                }
                generados.push(ruta);
            }
            "java" => {
                let ruta = dir_salida.join("Lux.java");
                fs::write(&ruta, SDK_JAVA)
                    .map_err(|e| format!("Error escribiendo Lux.java: {}", e))?;
                generados.push(ruta);
            }
            _ => {}
        }
    }
    Ok(generados)
}

const SDK_PYTHON: &str = r#"#!/usr/bin/env python3
"""Conector oficial de cero dependencias para invocar Lux desde Python (lux puente)."""

import json
import os
import subprocess


class ClienteLux:
    def __init__(self, binario=None):
        self.binario = binario or os.environ.get("LUX_BIN", "lux")
        self._seq = 0
        self._proc = subprocess.Popen(
            [self.binario, "puente"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )

    def _llamar(self, payload):
        self._seq += 1
        req = dict(payload)
        req["id"] = str(self._seq)
        self._proc.stdin.write(json.dumps(req, ensure_ascii=False) + "\n")
        self._proc.stdin.flush()
        linea = self._proc.stdout.readline()
        if not linea:
            err = self._proc.stderr.read() if self._proc.stderr else ""
            raise RuntimeError(f"El sidecar lux puente cerró la conexión: {err}")
        return json.loads(linea)

    def ping(self):
        return self._llamar({"accion": "ping"})

    def auditar(self, codigo=None, archivo=None):
        req = {"accion": "auditar"}
        if codigo is not None:
            req["codigo"] = codigo
        if archivo is not None:
            req["archivo"] = archivo
        return self._llamar(req)

    def ejecutar(self, codigo=None, archivo=None, entrada="", args=None):
        req = {"accion": "ejecutar", "entrada": entrada, "args": args or []}
        if codigo is not None:
            req["codigo"] = codigo
        if archivo is not None:
            req["archivo"] = archivo
        return self._llamar(req)

    def luxnet_id(self):
        return self._llamar({"accion": "luxnet_id"})

    def luxnet_enviar(self, destino, cuerpo, ruta="/", verbo="ENVIAR", tipo="text/plain", timeout_ms=5000):
        return self._llamar({
            "accion": "luxnet_enviar",
            "destino": destino,
            "verbo": verbo,
            "ruta": ruta,
            "tipo": tipo,
            "cuerpo": cuerpo,
            "timeout_ms": int(timeout_ms),
        })

    def cerrar(self):
        if self._proc and self._proc.poll() is None:
            try:
                self._proc.stdin.close()
            except OSError:
                pass
            self._proc.wait(timeout=2)

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        self.cerrar()


if __name__ == "__main__":
    with ClienteLux() as lux:
        res = lux.ejecutar(codigo='pide consola\nmuestra "PYTHON_OK:" + a_texto(20 + 22)\n')
        print(res.get("salida", "").strip())
"#;

const SDK_PHP: &str = r#"<?php
/**
 * Conector oficial de cero dependencias para invocar Lux desde PHP (lux puente).
 */
class ClienteLux {
    private $proc;
    private $pipes = [];
    private int $seq = 0;

    public function __construct(?string $binario = null) {
        $bin = $binario ?: (getenv('LUX_BIN') ?: 'lux');
        $spec = [
            0 => ['pipe', 'r'],
            1 => ['pipe', 'w'],
            2 => ['pipe', 'w'],
        ];
        $this->proc = proc_open([$bin, 'puente'], $spec, $this->pipes);
        if (!is_resource($this->proc)) {
            throw new RuntimeException("No se pudo iniciar '$bin puente'");
        }
    }

    private function llamar(array $payload): array {
        $this->seq++;
        $payload['id'] = (string)$this->seq;
        fwrite($this->pipes[0], json_encode($payload, JSON_UNESCAPED_UNICODE) . "\n");
        fflush($this->pipes[0]);
        $linea = fgets($this->pipes[1]);
        if ($linea === false) {
            throw new RuntimeException("El sidecar lux puente cerró la conexión");
        }
        return json_decode($linea, true) ?: ['ok' => false, 'error' => 'JSON inválido'];
    }

    public function ping(): array {
        return $this->llamar(['accion' => 'ping']);
    }

    public function auditar(?string $codigo = null, ?string $archivo = null): array {
        $req = ['accion' => 'auditar'];
        if ($codigo !== null) { $req['codigo'] = $codigo; }
        if ($archivo !== null) { $req['archivo'] = $archivo; }
        return $this->llamar($req);
    }

    public function ejecutar(?string $codigo = null, ?string $archivo = null, string $entrada = '', array $args = []): array {
        $req = ['accion' => 'ejecutar', 'entrada' => $entrada, 'args' => $args];
        if ($codigo !== null) { $req['codigo'] = $codigo; }
        if ($archivo !== null) { $req['archivo'] = $archivo; }
        return $this->llamar($req);
    }

    public function luxnetId(): array {
        return $this->llamar(['accion' => 'luxnet_id']);
    }

    public function luxnetEnviar(string $destino, string $cuerpo, string $ruta = '/', string $verbo = 'ENVIAR', string $tipo = 'text/plain', int $timeoutMs = 5000): array {
        return $this->llamar([
            'accion' => 'luxnet_enviar',
            'destino' => $destino,
            'verbo' => $verbo,
            'ruta' => $ruta,
            'tipo' => $tipo,
            'cuerpo' => $cuerpo,
            'timeout_ms' => $timeoutMs,
        ]);
    }

    public function cerrar(): void {
        if (is_resource($this->proc)) {
            foreach ($this->pipes as $p) {
                if (is_resource($p)) { fclose($p); }
            }
            proc_close($this->proc);
            $this->proc = null;
        }
    }

    public function __destruct() {
        $this->cerrar();
    }
}

if (PHP_SAPI === 'cli' && realpath($_SERVER['SCRIPT_FILENAME'] ?? '') === realpath(__FILE__)) {
    $lux = new ClienteLux();
    $res = $lux->ejecutar("pide consola\nmuestra \"PHP_OK:\" + a_texto(21 * 2)\n");
    echo trim($res['salida'] ?? '') . PHP_EOL;
    $lux->cerrar();
}
"#;

const SDK_BASH: &str = r#"#!/usr/bin/env bash
# Conector oficial de cero dependencias para invocar Lux desde Bash (lux puente).
set -euo pipefail

if [ -z "${LUX_BIN:-}" ]; then
  LUX_BIN="lux"
fi

lux_json_escapar() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  s="${s//$'\n'/\\n}"
  s="${s//$'\r'/\\r}"
  s="${s//$'\t'/\\t}"
  printf '"%s"' "$s"
}

lux_puente_llamar() {
  printf '%s\n' "$1" | "$LUX_BIN" puente
}

lux_ping() {
  lux_puente_llamar '{"id":"1","accion":"ping"}'
}

lux_auditar_archivo() {
  local archivo_json
  archivo_json="$(lux_json_escapar "$1")"
  lux_puente_llamar "{\"id\":\"1\",\"accion\":\"auditar\",\"archivo\":$archivo_json}"
}

lux_ejecutar_codigo() {
  local codigo_json entrada_json
  codigo_json="$(lux_json_escapar "$1")"
  entrada_json="$(lux_json_escapar "${2:-}")"
  lux_puente_llamar "{\"id\":\"1\",\"accion\":\"ejecutar\",\"codigo\":$codigo_json,\"entrada\":$entrada_json}"
}

lux_luxnet_enviar() {
  local dest_json cuerpo_json ruta_json
  dest_json="$(lux_json_escapar "$1")"
  cuerpo_json="$(lux_json_escapar "$2")"
  ruta_json="$(lux_json_escapar "${3:-/}")"
  lux_puente_llamar "{\"id\":\"1\",\"accion\":\"luxnet_enviar\",\"destino\":$dest_json,\"ruta\":$ruta_json,\"cuerpo\":$cuerpo_json}"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  lux_ejecutar_codigo $'pide consola\nmuestra "BASH_OK:" + a_texto(40 + 2)\n'
fi
"#;

const SDK_JAVA: &str = r#"import java.io.*;
import java.nio.charset.StandardCharsets;

/**
 * Conector oficial de cero dependencias para invocar Lux desde Java (lux puente).
 * Compatible con ejecucion directa: java Lux.java
 */
public class Lux implements AutoCloseable {
    private final Process proc;
    private final BufferedWriter tx;
    private final BufferedReader rx;
    private long seq = 0;

    public Lux() throws IOException {
        this(System.getenv("LUX_BIN") != null && !System.getenv("LUX_BIN").isEmpty()
                ? System.getenv("LUX_BIN")
                : "lux");
    }

    public Lux(String binario) throws IOException {
        ProcessBuilder pb = new ProcessBuilder(binario, "puente");
        this.proc = pb.start();
        this.tx = new BufferedWriter(new OutputStreamWriter(proc.getOutputStream(), StandardCharsets.UTF_8));
        this.rx = new BufferedReader(new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8));
    }

    private static String escapar(String s) {
        if (s == null) return "\"\"";
        StringBuilder sb = new StringBuilder(s.length() + 2);
        sb.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"': sb.append("\\\""); break;
                case '\\': sb.append("\\\\"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default: sb.append(c);
            }
        }
        sb.append('"');
        return sb.toString();
    }

    private synchronized String llamar(String cuerpoJsonSinLlaves) throws IOException {
        seq++;
        String linea = "{\"id\":\"" + seq + "\"," + cuerpoJsonSinLlaves + "}";
        tx.write(linea);
        tx.newLine();
        tx.flush();
        String resp = rx.readLine();
        if (resp == null) {
            throw new IOException("El sidecar lux puente cerro la conexion");
        }
        return resp;
    }

    public String ping() throws IOException {
        return llamar("\"accion\":\"ping\"");
    }

    public String auditarCodigo(String codigo) throws IOException {
        return llamar("\"accion\":\"auditar\",\"codigo\":" + escapar(codigo));
    }

    public String ejecutarCodigo(String codigo, String entrada) throws IOException {
        return llamar("\"accion\":\"ejecutar\",\"codigo\":" + escapar(codigo) + ",\"entrada\":" + escapar(entrada));
    }

    public String luxnetId() throws IOException {
        return llamar("\"accion\":\"luxnet_id\"");
    }

    public String luxnetEnviar(String destino, String cuerpo, String ruta) throws IOException {
        return llamar("\"accion\":\"luxnet_enviar\",\"destino\":" + escapar(destino)
                + ",\"ruta\":" + escapar(ruta)
                + ",\"cuerpo\":" + escapar(cuerpo));
    }

    @Override
    public void close() throws IOException {
        try { tx.close(); } catch (IOException ignored) {}
        try { rx.close(); } catch (IOException ignored) {}
        proc.destroy();
    }

    public static void main(String[] args) throws Exception {
        try (Lux lux = new Lux()) {
            String resp = lux.ejecutarCodigo("pide consola\nmuestra \"JAVA_OK:\" + a_texto(6 * 7)\n", "");
            System.out.println(resp);
        }
    }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v40_sidecar_protocolo_ndjson_y_luxnet() {
        let est = EstadoSidecar::nuevo();

        let r_ping = est.procesar_linea(r#"{"id":"p1","accion":"ping"}"#);
        assert!(r_ping.contains(r#""ok":true"#));
        assert!(r_ping.contains(r#""luxnet_id":"@"#));

        let r_aud = est.procesar_linea(
            r#"{"id":"a1","accion":"auditar","codigo":"pide consola\npide puente \"python3\"\nmuestra \"ok\"\n"}"#,
        );
        assert!(r_aud.contains(r#""ok":true"#));
        assert!(r_aud.contains("puente(python3)"));
        assert!(r_aud.contains(r#""riesgo":"MEDIO""#));

        let r_ej = est.procesar_linea(
            r#"{"id":"e1","accion":"ejecutar","codigo":"pide consola\nmuestra \"SIDECAR:\" + a_texto(21*2)\n"}"#,
        );
        assert!(r_ej.contains(r#""ok":true"#));
        assert!(r_ej.contains("SIDECAR:42"));

        let gestor_srv = GestorLuxNet::por_defecto();
        let srv = gestor_srv.escuchar("127.0.0.1:0").unwrap();
        let puerto = gestor_srv.puerto(srv).unwrap();
        let gestor_bg = Arc::clone(&gestor_srv);
        let h = std::thread::spawn(move || {
            let conn = gestor_bg.aceptar(srv, 3000).unwrap();
            let (_, pet) = gestor_bg.recibir_peticion(conn, 3000).unwrap().unwrap();
            let eco = format!("ECO:{}", String::from_utf8_lossy(&pet.cuerpo));
            gestor_bg
                .responder(conn, pet.id_flujo, 20, "text/plain", eco.into_bytes())
                .unwrap();
            gestor_bg.cerrar(conn);
            gestor_bg.cerrar(srv);
        });

        let req_lxp = format!(
            r#"{{"id":"n1","accion":"luxnet_enviar","destino":"127.0.0.1:{}","ruta":"/eco","cuerpo":"DESDE_SDK"}}"#,
            puerto
        );
        let r_lxp = est.procesar_linea(&req_lxp);
        h.join().unwrap();
        assert!(r_lxp.contains(r#""ok":true"#));
        assert!(r_lxp.contains("ECO:DESDE_SDK"));
    }

    #[test]
    fn test_v40_sidecar_generar_sdks_poliglotas() {
        let dir = std::env::temp_dir().join(format!("lux_sdk_v40_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let archivos = generar_sdks("todos", &dir).unwrap();
        assert_eq!(archivos.len(), 4);
        assert!(dir.join("lux.py").is_file());
        assert!(dir.join("Lux.php").is_file());
        assert!(dir.join("lux.sh").is_file());
        assert!(dir.join("Lux.java").is_file());

        assert!(fs::read_to_string(dir.join("lux.py"))
            .unwrap()
            .contains("class ClienteLux"));
        assert!(fs::read_to_string(dir.join("Lux.php"))
            .unwrap()
            .contains("class ClienteLux"));
        assert!(fs::read_to_string(dir.join("lux.sh"))
            .unwrap()
            .contains("lux_ejecutar_codigo"));
        assert!(fs::read_to_string(dir.join("Lux.java"))
            .unwrap()
            .contains("public class Lux"));

        let _ = fs::remove_dir_all(&dir);
    }
}
