<p align="center">
  <img src="https://raw.githubusercontent.com/carc3lt1/lux-carc/main/assets/logo.svg" alt="Lux Logo" width="220" />
</p>

<h1 align="center">Lux</h1>

<p align="center">
  <a href="https://github.com/carc3lt1/lux-carc/actions/workflows/ci.yml"><img src="https://github.com/carc3lt1/lux-carc/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://crates.io/crates/lux-compiler"><img src="https://img.shields.io/badge/version-v5.7.0-informational.svg" alt="Lux v5.7.0" /></a>
  <a href="https://marketplace.visualstudio.com/items?itemName=CARC3LT.lux-wasm"><img src="https://img.shields.io/badge/VS%20Code-v5.7.0-007ACC?logo=visual-studio-code&logoColor=white" alt="VS Code Marketplace" /></a>
  <a href="https://open-vsx.org/extension/CARC3LT/lux-wasm"><img src="https://img.shields.io/badge/Open%20VSX-v5.7.0-A60EE5?logo=eclipseide&logoColor=white" alt="Open VSX" /></a>
  <a href="https://github.com/carc3lt1/lux-carc/actions/workflows/ci.yml"><img src="https://img.shields.io/badge/pruebas-485%20en%20verde-brightgreen.svg" alt="485 pruebas en verde" /></a>
  <a href="https://crates.io/crates/lux-compiler"><img src="https://img.shields.io/crates/v/lux-compiler.svg" alt="Crates.io" /></a>
  <a href="https://lux.carc3lt.com/"><img src="https://img.shields.io/badge/playground-en%20vivo-f0b429.svg" alt="Lux Playground" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT" /></a>
</p>

**Lux** es un lenguaje de programación con sintaxis en español que compila directamente a **WebAssembly (WASM)** nativo con seguridad basada en capacidades explícitas (`pide`).

Cada binario `.wasm` generado por Lux es auditable antes de ejecutarse: si un programa no declara `pide`, se compila como una **caja cerrada pura con 0 imports del sistema operativo** y sus permisos quedan incrustados en la sección personalizada `lux.permisos` (junto con la firma `lux.firma` del compilador).

---

⚡ **Pruébalo en el navegador:** [Lux Playground (100 % WebAssembly)](https://lux.carc3lt.com/) — compila código `.lux`, ejecuta en sandbox y audita `lux.permisos` e imports reales sin instalar nada.

📖 **Referencia del lenguaje:** consulta el [Diccionario completo de sintaxis y funciones nativas (`SINTAXIS.md`)](https://github.com/carc3lt1/lux-carc/blob/main/SINTAXIS.md).

## Instalación rápida

### Desde crates.io (recomendado)

```bash
cargo install lux-compiler
```

### Instalador automático (Debian, Ubuntu, Raspberry Pi OS y Termux)

```bash
curl -fsSL https://lux.carc3lt.com/instalar.sh | bash
```

### Debian, Ubuntu y Raspberry Pi OS (`apt`)

```bash
curl -fsSL https://lux.carc3lt.com/apt/lux-archive-keyring.gpg | sudo tee /usr/share/keyrings/lux-archive-keyring.gpg >/dev/null
echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/lux-archive-keyring.gpg] https://lux.carc3lt.com/apt stable main" | sudo tee /etc/apt/sources.list.d/lux.list >/dev/null
sudo apt update && sudo apt install -y lux
```

### Termux en Android (`pkg`)

```bash
mkdir -p "$PREFIX/share/keyrings" "$PREFIX/etc/apt/sources.list.d"
curl -fsSL https://lux.carc3lt.com/termux/lux-archive-keyring.gpg -o "$PREFIX/share/keyrings/lux-archive-keyring.gpg"
echo "deb [arch=$(dpkg --print-architecture) signed-by=$PREFIX/share/keyrings/lux-archive-keyring.gpg] https://lux.carc3lt.com/termux stable main" > "$PREFIX/etc/apt/sources.list.d/lux.list"
pkg update && pkg install -y lux-carc
```

> **Verificación fuera de banda de la llave GPG del repositorio APT/Termux (`lux-archive-keyring.gpg`):**
> - **Huella GPG (`Lux APT Repository`):** `572D B35F C0EF 34FC E6EF 81C2 A081 4A59 0D9F 4B0E`
> - **SHA-256:** `bb201cdb74ead22fcf7f6722174944205c2474bf9aa752547b814d5e171e0a30`
>
> Puedes verificarlo tras descargar el keyring con `sha256sum /usr/share/keyrings/lux-archive-keyring.gpg` o `gpg --show-keys --with-fingerprint /usr/share/keyrings/lux-archive-keyring.gpg`.

### Binarios precompilados


Descarga el binario para tu plataforma desde [Releases en GitHub](https://github.com/carc3lt1/lux-carc/releases).

### Desde el código fuente

```bash
git clone https://github.com/carc3lt1/lux-carc.git
cd lux-carc
cargo build --release
```

---

## Características principales (v5.7.0)

* **Ergonomía del lenguaje y Playground interactivo (`v5.7.0`):** `pide` agrupado en una línea (`pide consola, teclado`), `muestra` con múltiples argumentos, lectura directa con mensaje (`leer("...")`, `leer_entero("...")`, `leer_decimal("...")`), operador tubería `|>`, sugerencias amigables en errores del verificador, consola `stdin` inline con eco y cajón de **Sintaxis rápida** en `lux.carc3lt.com`.

* **Paridad 100 % en Motor Cranelift (`--turbo` / `--aot` `LXZ1`, `v5.6.0`):**
  * **179/179 hostcalls portados con paridad verificada `wasmi` ↔ Cranelift JIT ↔ AOT `LXZ1`:** `base_datos` (SQLite), `red` (62 hostcalls HTTP/HTTPS/TCP/TLS/WS/MQTT/Edge en `turbo_red.rs`), `estado` (18 hostcalls KV/colas/DLQ/Prometheus/enjambre en `turbo_estado.rs`), `kernel` (24 hostcalls microkernel/IPC/memoria compartida en `turbo_kernel.rs`), `luxnet` (17 hostcalls LXP/1 y salas en `turbo_luxnet.rs`), y `puente`, `docker` y `cronos` (16 hostcalls en `turbo_integracion.rs`).
  * **Validación E2E y seguridad *fail-closed*:** 13 suites dedicadas confirman salida idéntica entre los tres modos y revocación estricta de capacidades antes de instanciar.
  * **Rendimiento real en ARM64 (`--release --features turbo`, proceso completo con fuel activo):** en 4M–15M iteraciones, Cranelift JIT alcanza `1.4x`–`1.7x` y AOT `LXZ1` alcanza `1.8x`–`1.9x` frente a `wasmi` (`109.7 ms` vs `204.8 ms` en 15M iteraciones), ganando desde el arranque en cargas cortas (`1.2x` en 400k iteraciones).
  * **CLI sincronizado:** `lux --help` documenta `--turbo`, `--zstd`, `--aot`, `--nivel <1-19>` y soporte de artefactos `.lxz` en `construir`, `ejecutar`, `auditar` e `inspeccionar`.
* **Motor Cranelift JIT/AOT (`--turbo` / `--aot`), Contenedores `LXZ1` (Zstd) y `mimalloc` (`v5.5.0`):**
  * **Compresión `LXZ1` con Zstd y SHA-256 (`src/compresion.rs`):** comprime artefactos `.wasm`, código máquina precompilado Cranelift (`LXA1`, hasta ~98 % de ahorro) y binarios autónomos `LUXPACK1` con verificación de integridad SHA-256 y protección anti-bomba de descompresión (`--zstd`).
  * **Motor Cranelift nativo (`--features turbo`, `src/ejecutor/turbo.rs`):** ejecución JIT (`--turbo`) y precompilación AOT (`--aot`, aceleraciones de ~400x–670x en bucles intensivos frente a `wasmi`) con paridad de ABI, combustible, sandbox *fail-closed* y hostcalls activos para `consola`, `teclado`, `archivos` (`sandbox_fs`), `sistema` (argumentos, lista blanca de comandos y shell), `entorno`, `tiempo` (`ahora_ms`, `dormir`) y `cripto` (`ring`).
  * **Auditoría transparente de `LXZ1`:** `lux inspeccionar` y `lux auditar` inspeccionan contenedores `LXZ1` (WASM o Cranelift AOT `LXA1`), verificando SHA-256 y permisos `lux.permisos` antes de ejecutar.
  * **Asignador global `mimalloc` por defecto en `cli`:** acelera la compilación concurrente en targets nativos manteniendo el perfil `--no-default-features --features playground` (WebAssembly) completamente libre de `mimalloc`.
* **Métodos en `estructura`, Alias de Módulos y Ergonomía Unicode (`v5.4.0`):** métodos con receptor `yo` (implícito y explícito), importaciones con alias (`importar "mod.lux" como m`) y tipos calificados `m.Tipo`, identificadores Unicode en español (`ñ` y tildes), comentarios de bloque `/* ... */`, rangos inclusivos `..=`, asignación compuesta (`+=`, `-=`, `*=`, `/=`, `%=`) y comas finales.

* **Lux Espectro-NFC Anti-Replay (`v5.3.0`):** pases acústicos de proximidad tipo NFC (`lux espectro nfc`) en dos perfiles —**Rápido** de 32 B / 1 gota (~0.64 s en `ultra-turbo`, HMAC-SHA256 + contador monótono) para puertas/bóvedas y **Abierto** de 96 B / 3 gotas (~1.75 s, Ed25519 + `dest_id` + `tx_hash` + nonces persistentes) para pagos—, con receptor continuo de baja latencia (~180 ms) y almacén atómico `flock + fsync`.
* **Lux Cronos — Motor de Multiversos y Backtracking Determinista (`v5.2.0`):** nueva capacidad `pide cronos` (`cronos_elegir`, `cronos_exigir`, `cronos_puntuar`, `cronos_universo`) y subcomando `lux cronos` (modos `primero`, `mejor`, `todos`, `--json`, poda instantánea por *trap* WASM y aislamiento puro sin efectos secundarios).
* **Corrector Levenshtein en CLI (`v5.1.1`):** sugerencias automáticas `¿Quisiste decir '...'?` ante errores de escritura en subcomandos principales, subcomandos de `lux espectro`, perfiles acústicos y banderas, junto a `SINTAXIS.md` sincronizado.

* **Lux Espectro v4.1 — Capa Física Acústica (`v5.1.0`):** transmisión y ejecución de cápsulas `.wasm` y telemetría por sonido sin red ni Bluetooth con 5 perfiles (`ultra-turbo` OFDM π/4-DQPSK, `ultra` DBPSK, `ultra-largo`, `audible` y `piezo` Ping-Pong M-FSK), RLNC GF(256) con sobrecarga 0 %, compresión LZSS, streaming en vivo por `stdin` (`lux espectro escuchar-vivo`) y verificación Ed25519 (`--exigir-firma`, `--clave-publica`) antes de entrar al sandbox.

* **Diccionario LSP, Auditoría en vivo y Hardening (`v5.0.5`):** módulo opcional `diccionario` (230 entradas) con autocompletado contextual, snippets y `signatureHelp`, conversión exacta UTF-8/UTF-16, auditoría en vivo con sugerencias Levenshtein y Quick-Fixes en VS Code, 0 `unwrap()` en el frontend, idempotencia verificada en 37 ejemplos e instalador automático `instalar.sh`.
* **Producción, IDE y Hardening (`v5.0.4`, 0 dependencias nuevas):**
  * **Extensión oficial de VS Code (`editors/vscode/`, `.vsix` en Releases):** cliente LSP JSON-RPC nativo sin `node_modules`, gramática TextMate alineada al 100 % con `src/lux.pest`, snippets y comandos integrados.
  * **Hardening anti-dump (`src/boveda.rs`):** `RLIMIT_CORE = 0`, `PR_SET_DUMPABLE = 0` en Linux/Android, `mlock` + `MADV_DONTDUMP` con conteo por página en `BufferSecreto` y limpieza volátil antes de `munlock`.
  * **Benchmarks reproducibles ARM64 (`benchmarks/correr_benchmarks.py`):** medidor nativo en C con `wait4` (`10.87 ms` en frío y `6.92 MiB` RSS en `.wasm`).
* **Plataforma v5.0.0 — Edge sin JS, Hot-Swap atómico, Binarios Autónomos, Dependencias Acotadas y Optimizador AST (`v5.0.0`, 0 dependencias nuevas):**
  * **Puente Edge ESM (`--target edge`, `src/edge.rs`):** genera automáticamente `<stem>.mjs` para Cloudflare Workers, Deno y Node.js.
  * **Hot-Swap atómico (`kernel_recargar`, `src/kernel.rs`):** actualiza procesos vivos preservando IPC FIFO, handles y memoria, con rollback.
  * **Binarios autónomos (`lux empaquetar`, `LUXPACK1`):** empaquetado de programas `.lux` o `.wasm` con verificación SHA-256.
  * **Dependencias acotadas (`[dependencias.<alias>]`, `src/cargador.rs`):** permisos explícitos, verificación SHA-256 y confinamiento de importaciones.
  * **Optimizador AST (`src/optimizador.rs`):** constant folding, eliminación de ramas muertas y DCE.
* **Consolidación y Blindaje de Fronteras de Confianza (`v4.7.1`, 0 dependencias nuevas):**
  * **Bloque A (Runtime, Capacidades y Red):** límites de memoria y combustible *fail-closed* (rechazo de `0` en CLI/`lux.toml`/entorno), validación cruzada de imports WASM contra `lux.permisos` + guardias de capacidad en el host (*no-bypass*), y *DNS pinning* centralizado anti-SSRF/DNS-rebinding (incluyendo IPv4-mapped IPv6, NAT64, ULA, link-local, zonas `%` y redirecciones HTTP) en HTTP, WebSocket, TCP/TLS, MQTT y Enjambre.
  * **Bloque B (Resistencia, CI y Transparencia):** mapas WASM endurecidos contra HashDoS (semilla por instancia, mezcla no lineal + finalizador `fmix32`, factor de carga 50 % y re-semillado adaptativo manteniendo 0 imports), fuzzing determinista de parsers (`src/fuzz_parsers.rs`) con lectura incremental anti-OOM (`<= 64 KiB`), `wasmtime` fijado por versión + SHA-256 con paridad diferencial `diff -u` en CI y modelo de amenazas en [`SECURITY.md`](SECURITY.md).
* **Bóveda Binaria `.luxb` (π-AEAD) y Desbloqueo Remoto en RAM (`v4.7.0`, 0 dependencias nuevas):**
  * **Bloque A (Núcleo Criptográfico `.luxb`):** formato binario *Encrypt-then-Sign* (`LUX\xCF\x80\x01`) con constantes verificables de π (`PI_DOMINIO_64`, validadas con BBP), cifrado autenticado ChaCha20-Poly1305 con *padding* a bloques de 4 KiB, firma Ed25519 previa al descifrado, modos `Llave256` (HKDF-SHA256) y `FrasePbkdf2` (600,000 iteraciones) y limpieza volátil en RAM mediante `BufferSecreto` RAII (`src/boveda.rs`).
  * **Bloque B (CLI, `lux.toml` y `lux servicio`):** subcomandos `lux boveda generar-llave|sellar|inspeccionar`, soporte `--blindar` en `compilar`/`construir`, archivos llave endurecidos `0600` con `O_NOFOLLOW`, auditoría de `permisos_aad` sin descifrar y liberación inmediata de `BufferSecreto` tras compilar el módulo en `wasmi` (`src/main.rs`, `src/ejecutor.rs`, `src/manifiesto.rs`, `src/servicio.rs`).
  * **Bloque C (Desbloqueo Remoto en RAM por LXP/2):** servidor `lux boveda servir` y cliente `--llave-remota` sobre LXP/2 (X25519 PFS + Ed25519 mutuo y soporte opcional de relay) con política *deny-by-default*, vinculación a huella SHA-256, protección anti-MITM (`--servidor-pub`) y validación local de firma y permisos previa a cualquier conexión de red (`src/boveda_remota.rs`).
* **Aislamiento Híbrido, Blindaje Concurrente y Red Soberana (`v4.6.0`, 0 dependencias nuevas):**
  * **Bloque A (Aislamiento Híbrido):** rotación de logs anti-TOCTOU con `openat(O_NOFOLLOW|O_NONBLOCK)`, `fstat`, `flock` y `renameat` sobre descriptor de directorio (`src/servicio.rs`); puente políglota endurecido con `setpgid` + limpieza del árbol hijo, `PR_SET_NO_NEW_PRIVS`, `setrlimit` y aislamiento opcional por namespaces (`src/puente.rs`); integridad verificable SHA-256 y `ultimo_escritor_pid` en memoria compartida `lux://mem/*` (`src/kernel.rs`).
  * **Bloque B (Blindaje Concurrente IPC):** detección atómica de ciclos RPC directos y transitivos con guardias RAII, propagación de *deadlines* jerárquicos en cadenas `A → B → C` y *circuit breaker* con penalización controlada de *fuel* (`src/kernel.rs`, `src/ejecutor.rs`).
  * **Bloque C (Red e IoT Soberana):** relay ciego con tope de túneles concurrentes RAII (`MAX_TUNELES_ACTIVOS`), timeouts finitos y contrapresión en buffers de 16 KiB (`src/relay.rs`); control de flujo por créditos `LXP/2` con degradación automática a `LXP/1` (`src/lxp.rs`); lectura fragmentada resiliente y soporte opcional de MQTT 5.0 *User Properties* (`0x26`) manteniendo 3.1.1 por defecto (`src/mqtt.rs`).
* **Servicios 24/7, Firma Automática y Utilidades CLI (`v4.5.0`, 0 dependencias nuevas):**
  * **1. Periodo de gracia y estado limpio (`lux servicio`):** nuevo campo `gracia_inicio_ms` en `[[servicio]]` para servicios de arranque lento antes de contabilizar fallos de *healthcheck* (`salud_url`, `salud_tcp`, `salud_latido`), y limpieza automática de `ultimo_error` al recuperarse.
  * **2. Cliente HTTP estructurado (`http_peticion`):** nueva función nativa `http_peticion(metodo, url, cabeceras, cuerpo [, timeout_ms]) -> mapa<texto>` que devuelve resultado estructurado (`ok`, `estado`, `cuerpo`, `error`) sin abortar procesos continuos ante *timeouts* o fallos de red, preservando `pide red` y protección anti-SSRF.
  * **3. Sellado criptográfico Ed25519 automático (`lux.sello`):** claves `[seguridad]` en `lux.toml` (`firmar`, `clave_firma`, `autor_firma`, `requerir_sello`), *overrides* en `lux construir` (`--firmar|--sin-firma`, `--clave`, `--autor`) y soporte CI/CD vía `LUX_FIRMAR`, `LUX_CLAVE_FIRMA` y `LUX_AUTOR_FIRMA`.
  * **4. Herramientas nativas de desarrollo (`lux buscar`, `lux parchar`, `src/herramientas.rs`):** búsqueda recursiva con filtros `--ext`, `-C`, `--contar`, `--json` y lectura de rangos `--lineas ini:fin`, más reemplazo estricto y atómico con vista previa compacta `--simular` y soporte multilínea sin dependencias externas.

* **Experiencia de Desarrollo, Daemons Resilientes y Expresividad (`v4.4.0`, 0 dependencias nuevas):**
  * **1. Diagnósticos visuales y sugerencias (`src/diagnostico.rs`):** errores de compilación y *traps* WASM con archivo, línea/columna, recorte de código alineado en Unicode y tabulaciones, subrayado (`^`), soporte `NO_COLOR`/`CLICOLOR` y sugerencias `"¿quisiste decir '...'?"` mediante distancia de Levenshtein sobre identificadores, funciones nativas, campos de estructuras y capacidades `pide`.
  * **2. Vigilancia unificada (`lux vigilar`, `src/vigilar.rs`):** comando único con cuatro modos: Hot-Swap por defecto (`--auto-sanar`), reinicio completo por subproceso Unix aislado (`--reiniciar`), batería continua de pruebas (`--probar`) y vigilancia de manifiestos/servicios con verificación previa antes de recargar (`--servicio`), con *debouncing* determinista de cero dependencias.
  * **3. Daemons no-HTTP y logs en vivo (`lux servicio`):** nuevos campos en `[[servicio]]` para `salud_tcp`, `salud_latido` con `latido_ttl_ms` (15 000 ms por defecto), `depende_de` con ordenamiento topológico determinista de arranque (y apagado en orden inverso) más `espera_dependencia_ms`, y seguimiento en vivo `lux servicio logs <nombre> --seguir | -f` resistente a truncado y rotación `.log` -> `.log.1`.
  * **4. Interpolación de texto `"${expr}"`:** soporte nativo dentro de cadenas con comillas dobles para `texto`, `entero`, `decimal` y `booleano` (incluyendo expresiones compuestas, escapes `\${` y `$` literal), desazucarado directo a primitivas WASM existentes sin alterar la ABI y con round-trip idempotente en `lux formatear`.
  * **5. Resiliencia MQTT 3.1.1 (`mqtt_conectar_opciones`, `mqtt_reconectar`):** soporte de Last Will & Testament (`lwt_topico`, `lwt_mensaje`, `lwt_qos`, `lwt_retenido`), `sesion_limpia`, keepalive automático (`PINGREQ`/`PINGRESP` al 75% de `keepalive_seg` dentro de `mqtt_recibir`) y reconexión con revalidación `pide red` y re-suscripción automática de tópicos activos.

* **Plataforma Operativa y Conectividad IoT (`v4.3.0`, 0 dependencias nuevas):**
  * **1. Cliente MQTT 3.1.1 nativo (`mqtt_*`):** transporte TCP y TLS 1.2/1.3 (`mqtt://`, `mqtts://`, `tls://`, `host:puerto`) con cola interna acotada, soporte QoS 0/1, bandera retenido y validación anti-SSRF bajo `pide red`.
  * **2. Manifiesto declarativo `lux.toml`:** compilación y ejecución reproducible con `lux construir`, perfiles `[perfil.*]`, políticas de capacidades `[seguridad].permisos_permitidos`, límites `[limites]` y `.env` / `[entorno]` aislado sin contaminar el proceso padre.
  * **3. Supervisor nativo de servicios (`lux servicio`):** subcomandos `iniciar | estado | detener | reiniciar | recargar | logs` sobre `[[servicio]]` con *backoff* exponencial, *healthchecks* HTTP, rotación de logs, recarga en caliente (`SIGHUP`) y `--segundo-plano`.
  * **4. REPL interactivo y evaluación rápida (`lux repl`):** evaluación en línea (`-e`), detección multilínea (`{}`, `()`, `[]`, `/* ... */`), meta-comandos `:tipo`, `:pide`, `:cargar`, `:guardar` y *rollback* atómico ante errores.

* **Resiliencia Políglota y Sandbox de Archivos Zero-TOCTOU (`v4.2.0`, 0 dependencias nuevas):**
  * **Resiliencia en Puente Políglota (`puente`):** auto-recuperación de *workers* NDJSON con *backoff* exponencial cancelable, política opcional en `puente_lanzar` (`"si_falla"` por defecto, `"nunca"` o `"siempre"`) y observabilidad con `puente_estado(uri)`.
  * **Symlinks internos opt-in (`sandbox_fs`):** prefijo `pide archivos "enlaces:<ruta>"` para seguir *symlinks* relativos internos solo en lectura e inspección con paridad Zero-TOCTOU entre `openat2` (`RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS`) y respaldo manual `openat + readlinkat`, preservando herencia de menor privilegio.
  * **Inspección Zero-TOCTOU (`info_archivo`):** nueva función nativa `info_archivo(ruta) -> mapa<texto>` (`existe`, `tipo`, `tamano`, `modificado_ms`, `solo_lectura`) compatible con `enlaces:<ruta>` y protección anti-FIFO.

* **Autonomía de Red y JSON Unicode (`v4.1.0`, 0 dependencias nuevas):**
  * Decodificación Unicode completa (`\uXXXX` y pares sustitutos UTF-16 hacia UTF-8 de 1–4 bytes) en el parser JSON WASM puro (`json_ruta`, `json_a_mapa`, `json_a_lista`).
  * Parámetro opcional `timeout_ms` en `http_enviar(metodo, url, cabeceras, cuerpo, timeout_ms)` manteniendo 30 000 ms por defecto y compatibilidad ABI con cápsulas previas.

* **Ecosistema Políglota y Contenedores OCI (`v4.0.0`, 0 dependencias nuevas):**
  * **Puente políglota auditable (`pide puente`):** lista blanca estricta por binario (`python3`, `php`, `bash`, `java`), ejecución directa sin *shell* con entorno depurado y *workers* persistentes NDJSON conectados al microkernel `NucleoLux` (`puente_disponible`, `puente_ejecutar`, `puente_lanzar`, `puente_llamar`, `puente_detener`).
  * **Docker Engine API y empaquetado OCI (`pide docker`):** lista blanca por imagen OCI, cliente HTTP/1.1 nativo sobre socket Unix local o TCP remoto (`docker_ping`, `docker_listar`, `docker_ejecutar`, `docker_logs`, `docker_detener`) y generador `lux empaquetar --docker` (`Dockerfile` multi-etapa no-root + etiquetas `lux.permisos`).
  * **Sidecar inverso (`lux puente`) y SDKs cero dependencias:** servidor NDJSON por `stdin`/`stdout` o `--socket` Unix y generador `lux puente --sdk <python|php|bash|java|todos>` (`lux.py`, `Lux.php`, `lux.sh`, `Lux.java`) para ejecutar módulos `.lux` y enviar mensajes cifrados por `LuxNet` desde lenguajes externos.

* **Ecosistema LuxNet soberano (`v3.6`, protocolo `LXP/1`, 0 dependencias nuevas):**
  * **Identidad Ed25519 y DNS soberano local (`lux identidad` / `lux libreta`):** cada nodo genera su par de claves Ed25519 (`@<clave_hex>`, PKCS#8 `0600`), negocia sesiones con *Perfect Forward Secrecy* (`X25519` + `HKDF-SHA256` + `ChaCha20-Poly1305` anti-*replay*) y resuelve nombres firmados `*.lux` (`.luxdns`) con protección anti-suplantación y anti-*rollback*.
  * **Protocolo binario `LXP/1` (`src/lxp.rs`):** transporte binario multiplexado por `id_flujo` sobre sesión cifrada con verbos nativos `OBTENER`, `ENVIAR`, `SUSCRIBIR` (eventos en vivo) e `INVOCAR` (RPC).
  * **Relay ciego E2E para atravesar NAT (`lux relay`, `LUXRLY01`):** empareja nodos detrás de NAT (como Termux) mediante desafío firmado Ed25519 y reenvío ciego de bytes sin acceso a claves de sesión, soportando endpoints transparentes `relay://host:puerto`.
  * **Sitios `text/lux` y Cápsulas WASM auditadas (`lux publicar` / `lux navegar`):** compila archivos `.lux` al vuelo y antes de ejecutar cualquier `.wasm` remoto audita `lux.permisos` y `lux.firma`, bloqueando capacidades sensibles hasta aprobación explícita (`[s/N]` o `--confiar`).
* **Microkernel Incrustado con direccionamiento propio (`v3.5`, `lux://`):**
  * **Direccionamiento lógico estilo Plan 9 (`lux://` y `@pid`):** espacios canónicos `lux://proc/*`, `lux://mem/*`, `lux://servicio/*`, `lux://sistema/*` y `lux://red/*`, con tabla de montajes/alias para *hot-swap* transparente y protección anti-ciclos (`kernel_montar`, `kernel_desmontar`).
  * **Procesos WASM hijos y Supervisor automático (`wasmi`):** aislamiento real por proceso con cuota independiente de combustible (*fuel*), atenuación estricta de capacidades (ningún hijo puede escalar permisos del padre) y políticas de reinicio (`nunca`, `si_falla`, `siempre`) con *crash-loop breaker* (`kernel_mi_pid`, `kernel_lanzar`, `kernel_detener`).
  * **Bus IPC/RPC, Memoria Compartida y `/proc` virtual:** buzón asíncrono acotado con *backpressure* (`kernel_enviar`, `kernel_recibir`), RPC síncrono correlacionado con protección anti-deadlock al morir o reiniciarse el destino (`kernel_llamar`, `kernel_responder`), segmentos `lux://mem/*` con permisos granulares por PID y reclamo automático (`kernel_mem_crear`, `kernel_mem_otorgar`, `kernel_mem_escribir`, `kernel_mem_leer`, `kernel_mem_liberar`) e introspección JSON en vivo (`kernel_inspeccionar`).
  * **Puente Remoto Cifrado (`lux://red/<host:puerto>/*`):** enrutamiento transparente de mensajes y RPC hacia otros nodos Lux con cifrado autenticado **ChaCha20-Poly1305 (AEAD)** y ventana anti-*replay* de 60 s, protegido bajo doble candado `pide kernel` + `pide red` (`ejemplos/v35_microkernel.lux`).

* **Plataforma Edge Autónoma (`v2.6 – v3.0`, 0 dependencias externas nuevas):**
  * **Firewall WASM / eBPF-Light (`v2.6`):** filtrado de conexiones TCP/HTTP en instancias WASM aisladas antes del bucle de aplicación, con baneo temporal automático por IP y métricas en vivo (`ejemplos/v26_firewall.lux`).
  * **Workers HTTP Multi-Núcleo (`v2.7`):** pool concurrente de workers WASM aislados (`http_servir_con`, `http_servir_detener`) con memoria independiente por hilo y drenado limpio (`ejemplos/v27_workers.lux`).
  * **Edge Router L7 con SNI Passthrough y Circuit Breaker (`v2.8`):** enrutamiento programable en WASM, inspección de TLS ClientHello SNI sin descifrar y disyuntor automático ante fallos de *upstream* (`ejemplos/v28_enrutador.lux`).
  * **Edge KV Atómico y Caché HTTP Zero-WASM (`v2.9`):** almacén clave-valor *thread-safe* compartido entre workers con TTL, evicción LRU y operaciones atómicas (`kv_incrementar`, `kv_cas`), más caché HTTP en RAM que responde `GET`/`HEAD` vigentes (`X-Lux-Cache: HIT`) sin despertar `wasmi` (`ejemplos/v29_cache_edge.lux`).
  * **Colas Asíncronas (DLQ), Tareas Cron WASM y Observabilidad (`v3.0`):** colas acotadas con *backpressure*, reintentos exponenciales y *Dead Letter Queue* inspeccionable en JSON (`cola_crear`, `cola_enviar`, `cola_consumir_con`, `cola_dlq_leer`), cron aislado con presupuesto de combustible (`tarea_cada`, `tarea_detener`), exportación nativa **Prometheus** (`metricas_prometheus`, formato `lux_*`) y envío de trazas **OTLP/HTTP JSON** (`traza_otlp_enviar`) (`ejemplos/v30_plataforma_edge.lux`).

* **Seguridad por capacidades (`pide`) y sandbox granular:**
  * `pide consola`, `pide teclado`, `pide tiempo`, `pide cronos`, `pide cripto`, `pide estado`
  * `pide kernel "lux://proc/*"` — habilita el microkernel con control granular por dirección `lux://...`, `@pid` o comodín de prefijo (con soporte en `lux auditar`, `lux.permisos` y *Quick Fix* en `lux lsp`).
  * `pide archivos "./datos"` — restringe acceso a rutas autorizadas con protección anti *path-traversal* y validación de *symlinks*.
  * `pide sistema "git"` — lista blanca por comando (bloquea `ejecutar_shell` cuando el permiso está restringido).
  * `pide red "api.github.com:443"` — restringe conexiones salientes, redirecciones HTTP y puertos de escucha por `host:puerto`.
  * `pide base_datos "app.db"` (o `":memory:"`) — SQLite embebido nativo con consultas preparadas (`db_abrir`, `db_ejecutar`, `db_consultar`, `db_cerrar`).
* **TLS 1.2/1.3 nativo sin OpenSSL (`rustls` + `ring` + `webpki-roots`):**
  * **Cliente y servidor TLS (`tls_conectar`, `tls_escuchar`, `tls_aceptar`):** terminación TLS nativa con certificados raíz embebidos en el binario estático y doble candado de capacidades (`pide red` para el puerto y `pide archivos` para los archivos PEM). Compatible directamente con `tcp_leer`, `tcp_escribir`, `tcp_timeout`, `tcp_cerrar`, `tcp_puente` y `ws_puente_tcp`.
  * **WebSockets `ws://` y `wss://` (RFC 6455):** cliente y servidor integrados (`ws_escuchar`, `ws_puerto`, `ws_aceptar`, `ws_conectar`, `ws_enviar`, `ws_recibir`, `ws_enviar_bytes`, `ws_recibir_bytes`, `ws_cerrar`), con soporte nativo para `wss://` y *timeouts* en *handshake* (5 s) y lectura/escritura (30 s / 15 s).
* **HTTP/HTTPS cliente y servidor nativo (`pide red`) + Criptografía (`pide cripto`):**
  * Cliente `http_obtener(url)` y `http_enviar(metodo, url, cabeceras, cuerpo)` devolviendo un `mapa<texto>` con `"estado"`, `"cuerpo"`, `"cabeceras"` (JSON) y `"url_final"`, con soporte REST completo, `Transfer-Encoding: chunked`, hasta 5 redirecciones validadas contra `pide red` (protección anti-SSRF) y limpieza automática de `Authorization` y `Cookie` al cambiar de origen.
  * Primitivas de servidor HTTP (`http_servidor`, `http_aceptar`, `http_responder`) preservadas durante recargas en caliente, más criptografía nativa sobre `ring` (`uuid_v4`, `sha256`, `hmac_sha256`, firma y verificación de tokens).
* **Sockets TCP crudos y puentes concurrentes 24/7 (`pide red`):** primitivas de bajo nivel (`tcp_escuchar`, `tcp_puerto`, `tcp_aceptar`, `tcp_conectar`, `tcp_leer`, `tcp_escribir`, `tcp_timeout`, `tcp_cerrar`) y reenvío bidireccional en el host Rust (`tcp_puente`, `ws_puente_tcp`) para túneles HTTP-101, TLS y proxies WebSocket sin copias por WASM (hasta 512 puentes simultáneos y recarga automática de combustible en `tcp_aceptar`, `ws_aceptar` y `tls_aceptar`).
* **Caja Negra WASM, Hot-Swapping y Enjambre (v2.0):**
  * **Caja Negra determinista (`lux grabar` / `lux rebobinar`):** captura ejecuciones reales (incluso fallos) en un archivo `.luxrec` para inspeccionarlas y reproducirlas 100% offline, paso a paso (`--hasta-evento`).
  * **Hot-Swapping en caliente (`lux vigilar`):** recompila y reemplaza el binario WASM al guardar, preservando el estado en memoria del host (`pide estado`: `estado_guardar`, `estado_leer`, `estado_existe`, `estado_borrar`) y los sockets activos.
  * **Enjambre / State Migration (`lux nodo` / `lux migrar` / `enjambre_migrar`):** transfiere el módulo WASM y el estado persistente vivo entre nodos remotos con firma HMAC-SHA256.
* **Auto-curación e inmunidad en vivo (v2.1 – v2.2):**
  * **Auto-curación determinista (`lux sanar`):** evalúa parches contra una grabación `.luxrec` con un **triple candado de verificación**: compilación y tipado limpios, auditoría de capacidades (bloquea escaladas de privilegios ocultas) y reproducción determinista de la Caja Negra para verificar que el fallo desapareció.
  * **Inmunidad en vivo (`lux vigilar --auto-sanar`):** combina vigilancia Hot-Swap con auto-curación automática ante fallos en caliente.
* **Ecosistema de desarrollo integrado (v2.3 – v2.5, 0 dependencias externas):**
  * **Scaffolding (`lux nuevo`):** genera proyectos listos en formato canónico con plantillas `basico`, `api` (SQLite + `pide estado`) y `enjambre`.
  * **Formateador canónico (`lux formatear`):** determinista e idempotente, respeta comentarios e interpolaciones `${...}`, con modos `--verificar` (CI), `--stdout` y `--sangria`.
  * **Servidor LSP integrado (`lux lsp`):** JSON-RPC 2.0 sobre `stdin`/`stdout` para Neovim, VS Code y Helix con diagnósticos en tiempo real (`publishDiagnostics`), formateo (`formatting`), documentación (`hover`), *Quick Fixes* de capacidades y autocompletado (`completion`).
  * **Pruebas unitarias aisladas (`lux probar`) y aserciones nativas:** descubre `*_prueba.lux`, `*_test.lux` o funciones `funcion prueba_*()` y corre cada prueba en su propia instancia WASM limpia con `afirmar(...)`, `afirmar_igual(...)`, `--filtro`, `--json` y `--grabar-fallos` (genera `.luxrec` automático al fallar).
* **Runtime WebAssembly puro (0 imports del SO):**
  * **JSON nativo:** `json_a_mapa`, `json_a_lista`, `json_ruta` (navegación por rutas como `"usuario.roles.0"`), `mapa_a_json`, `lista_a_json`.
  * **Batería de texto UTF-8 e interpolación:** `"Hola ${nombre}"`, `contiene_texto`, `empieza_con`, `termina_con`, `recortar`, `a_mayusculas`, `a_minusculas`, `subcadena`, `reemplazar`, `dividir`, `unir`.
  * **Mapas $O(1)$:** `mapa<T>` implementado como tabla hash con semilla por instancia, avalancha `fmix32`, factor de carga al 50 %, re-semillado adaptativo anti-HashDoS, *tombstones* y *rehash* automático.
  * **Arena de memoria determinística:** `memoria_marca()`, `memoria_usada()` y `memoria_restaurar(marca)` para reciclar memoria temporal en servidores y bucles largos con 0 fugas de RAM y sin GC.
* **Sistema de tipos y control completo:** `entero`, `decimal`, `booleano`, `texto`, `bytes`, `lista<T>`, `mapa<T>`, `estructura`, `fijo` (constantes inmutables), `coincidir` (*pattern matching*), `importar` multiarchivo, operadores de bits y manejo de excepciones (`intentar / capturar / lanzar`) conectado tanto al runtime WASM como a errores del host.
* **Ejecución en cualquier lugar:** motor integrado sobre `wasmi`, generación de binarios `.wasm` estándar y exportación a HTML autocontenido (`lux web`).

---

## Ejemplos reales

### 1. Cliente HTTPS nativo con sandbox estricto (`ejemplos/v17_cliente_https.lux`)

```lux
pide consola
pide red "api.github.com:443"

sea cabeceras: mapa<texto> = {
    "Accept": "application/vnd.github+json",
    "User-Agent": "Lux-v2.5"
}

sea resp = http_enviar("GET", "https://api.github.com/repos/carc3lt1/lux-carc", cabeceras, "")
muestra "Estado HTTP : " + resp["estado"]
muestra "Repositorio : " + json_ruta(resp["cuerpo"], "full_name")
muestra "Descripción : " + json_ruta(resp["cuerpo"], "description")
muestra "Estrellas   : " + json_ruta(resp["cuerpo"], "stargazers_count")
```

### 2. Servidor WebSocket con JSON y Arena de memoria

Probado en producción comunicando un cliente Lux en **Android (Termux / ARM64)** con un servidor Lux en **Debian (VPS / x86_64)** (consulta también `ejemplos/v17_tunel_tls.lux` para terminación TLS nativa):

```lux
pide consola
pide red "127.0.0.1:8080"

sea srv = ws_escuchar("127.0.0.1:8080")
muestra "Servidor Lux v2.5 [CARC3LT] escuchando en ws://127.0.0.1:" + ws_puerto(srv)

mientras verdadero {
    sea marca_srv = memoria_marca()
    intentar {
        sea cli = ws_aceptar(srv)
        muestra "Cliente conectado (id=" + cli + ")"

        sea activo = verdadero
        mientras activo {
            sea marca = memoria_marca()
            intentar {
                sea msg = recortar(ws_recibir(cli))
                sea resp: mapa<texto> = {}
                resp["eco"] = a_mayusculas(msg)
                resp["servidor"] = "Lux v2.5"
                resp["firma"] = "CARC3LT"
                ws_enviar(cli, mapa_a_json(resp))
            } capturar err {
                muestra "Cliente desconectado: " + err
                activo = falso
            }
            memoria_restaurar(marca)
        }
        ws_cerrar(cli)
    } capturar err_srv {
        muestra "Conexión rechazada o expirada: " + err_srv
    }
    memoria_restaurar(marca_srv)
}
```

### 3. Caja Negra WASM, Auto-curación e Inmunidad en vivo

```bash
# 1. Graba la ejecución real (incluso si el programa falla)
lux grabar --salida fallo.luxrec ejemplos/v20_caja_negra.lux

# 2. Inspecciona y reproduce el fallo 100% offline (o detente antes del fallo)
lux rebobinar fallo.luxrec
lux rebobinar --hasta-evento 2 fallo.luxrec

# 3. Auto-curación con triple candado (tipado + capacidades + replay determinista)
lux sanar fallo.luxrec --fuente app.lux --parche app_parche.lux

# 4. Hot-Swapping con inmunidad automática en vivo
lux vigilar --auto-sanar app.lux
```

### 4. State Migration / Enjambre entre nodos (`ejemplos/v20_enjambre.lux`)

```bash
# Nodo receptor (VPS B)
lux nodo --escuchar 0.0.0.0:9000 --secreto mi_clave_compartida

# Nodo origen (VPS A): envía memoria WASM + estado firmado con HMAC-SHA256
lux ejecutar ejemplos/v20_enjambre.lux

# O directamente desde el CLI:
lux migrar ejemplos/v20_enjambre.lux --destino 127.0.0.1:9000 --secreto mi_clave_compartida
```

### 5. Pruebas unitarias aisladas en WASM (`lux probar` + `afirmar` / `afirmar_igual`)

```lux
pide estado

funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}

funcion prueba_suma() {
    afirmar(sumar(2, 3) == 5, "la suma debe dar 5")
    afirmar_igual(sumar(10, 20), 30)
}

funcion prueba_estado_aislado() {
    // Cada función prueba_*() corre en una instancia WASM independiente
    afirmar(no estado_existe("clave"), "el estado debe arrancar vacío")
    estado_guardar("clave", "ok")
    afirmar_igual(estado_leer("clave"), "ok")
}
```

```bash
lux probar
lux probar calc_prueba.lux --filtro suma
lux probar --json --grabar-fallos
```

### 6. Proyectos, formateo y servidor LSP (`lux nuevo`, `lux formatear`, `lux lsp`)

```bash
# Crear proyecto nuevo (plantillas: basico, api, enjambre)
lux nuevo mi_api --plantilla api
cd mi_api && lux ejecutar main.lux

# Formateo canónico y verificación en CI
lux formatear main.lux
lux formatear --verificar .

# Servidor LSP sobre stdio (Neovim / VS Code / Helix)
lux lsp
```

Configuración mínima para **Neovim** (Lua):

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = "lux",
  callback = function()
    vim.lsp.start({
      name = "lux-lsp",
      cmd = { "lux", "lsp" },
      root_dir = vim.fs.dirname(vim.fs.find({ ".git", "main.lux" }, { upward = true })[1]),
    })
  end,
})
```

### 7. Auditoría de fuentes y binarios WASM

```bash
lux auditar ejemplos/v17_cliente_https.lux
lux compilar ejemplos/puro.lux puro.wasm
lux inspeccionar puro.wasm
```

```text
=== Auditoría de seguridad WASM: puro.wasm ===
Tamaño: 19907 bytes
Firma del compilador: CARC3LT
Metadatos lux.permisos: ninguno (caja cerrada pura)
Imports reales del SO: NINGUNO (100% caja cerrada)
Exports (4):
  - memory (memoria)
  - _start (funcion)
  - fibonacci (funcion)
  - factorial (funcion)
```

---

### 8. Plataforma Edge Autónoma y Observabilidad (`ejemplos/v30_plataforma_edge.lux`)

Combina workers multi-núcleo, caché HTTP Zero-WASM, colas asíncronas con DLQ, tareas Cron y métricas Prometheus en un único archivo:

```bash
lux ejecutar ejemplos/v30_plataforma_edge.lux
curl -X POST -d '{"evento":"compra","monto":45}' http://127.0.0.1:8080/evento
curl http://127.0.0.1:8080/metrics
```

**Rendimiento medido (`--release`, 4 workers, 12 clientes concurrentes sin *Keep-Alive* en ARM64):**

| Escenario | Rendimiento | Latencia p50 | Latencia p95 |
| :--- | :---: | :---: | :---: |
| WASM + Edge KV (`GET /miss`) | 654 req/s | 17.39 ms | 24.83 ms |
| Caché HTTP Zero-WASM (`GET /hit`) | 847 req/s (**1.30x**) | 13.02 ms | 23.18 ms |
| Encolado HTTP → Cola (`POST /cola`) | 1,111 req/s | 10.31 ms | 14.83 ms |
| Drenado 400 mensajes (4 consumidores WASM) | ~1,096 msg/s | — | 365 ms total |

---

### 9. Microkernel incrustado `lux://` (`ejemplos/v35_microkernel.lux`)

Orquesta procesos WASM hijos con cuota de combustible, memoria compartida acotada, tabla de montajes estilo Plan 9, RPC síncrono e introspección `/proc` virtual:

```lux
pide consola
pide kernel

// 1. Segmento de memoria compartida acotado en lux://mem/*
kernel_mem_crear("lux://mem/config", 32)
fijo VERSION_MEM = kernel_mem_escribir("lux://mem/config", 0, a_bytes("LUX-MK-3.5"))

// 2. Lanzar un proceso hijo WASM aislado con cuota de fuel y supervisión 'si_falla'
fijo CODIGO_WORKER = "pide kernel\nsea req = kernel_recibir(3000)\nsi contiene(req, \"asunto\") {\n    sea banner = a_texto(kernel_mem_leer(\"lux://mem/config\", 0, 10))\n    kernel_responder(a_entero(req[\"corr_id\"]), banner + \" -> \" + req[\"carga\"] + \" (@\" + a_texto(kernel_mi_pid()) + \")\")\n}\n"
fijo PID_WORKER = kernel_lanzar("lux://proc/worker", CODIGO_WORKER, 5000000, "si_falla")

// 3. Otorgar solo lectura sobre lux://mem/config y montar alias lógico estilo Plan 9
kernel_mem_otorgar("lux://mem/config", PID_WORKER, falso)
kernel_montar("lux://servicio/activo", "lux://proc/worker")

// 4. RPC síncrono sobre el alias lógico + introspección /proc virtual
sea respuesta = kernel_llamar("lux://servicio/activo", "saludar", "Hola Microkernel", 3000)
muestra "PID raíz     : @" + a_texto(kernel_mi_pid())
muestra "PID worker   : @" + a_texto(PID_WORKER)
muestra "Mem versión  : " + a_texto(VERSION_MEM)
muestra "Respuesta RPC: " + respuesta
muestra "Resumen /proc: " + kernel_inspeccionar("lux://sistema/resumen")
```

```bash
lux auditar ejemplos/v35_microkernel.lux
lux ejecutar ejemplos/v35_microkernel.lux
```

**Nativas del Microkernel (`pide kernel`, 15 funciones):**

| Grupo | Funciones |
| :--- | :--- |
| **Procesos y supervisión** | `kernel_mi_pid()`, `kernel_lanzar(dir, codigo_o_ruta, max_fuel, politica)`, `kernel_detener(destino)` |
| **Montajes Plan 9** | `kernel_montar(alias, destino)`, `kernel_desmontar(alias)` |
| **IPC y RPC** | `kernel_enviar(destino, asunto, carga)`, `kernel_recibir(timeout_ms)`, `kernel_llamar(destino, asunto, carga, timeout_ms)`, `kernel_responder(corr_id, carga)` |
| **Memoria compartida** | `kernel_mem_crear(dir, tamano)`, `kernel_mem_otorgar(dir, pid, escritura)`, `kernel_mem_escribir(dir, offset, datos)`, `kernel_mem_leer(dir, offset, longitud)`, `kernel_mem_liberar(dir)` |
| **Introspección `/proc`** | `kernel_inspeccionar(dir)` (`lux://sistema/procesos`, `montajes`, `memoria`, `eventos`, `resumen`) |

Para enrutamiento entre nodos (`lux://red/<host:puerto>/<ruta>`), el programa declara `pide kernel` junto con `pide red "<host:puerto>"` y comparte la clave en `LUX_KERNEL_CLAVE` (o `LUX_ENJAMBRE_CLAVE`) sobre transporte cifrado **ChaCha20-Poly1305**.

---

### 10. Ecosistema LuxNet soberano y cápsulas WASM (`ejemplos/v36_luxnet/`)

Publica un sitio y cápsulas `.lux` compiladas al vuelo incluso detrás de NAT usando tu propio *relay* ciego:

```bash
# 1. Inicia un relay ciego (por ejemplo en un VPS o en local)
lux relay --escuchar 127.0.0.1:9555

# 2. Publica el sitio de ejemplo detrás de NAT con nombre soberano firmado
lux publicar ejemplos/v36_luxnet --relay 127.0.0.1:9555 --nombre demo.lux

# 3. Navega la página text/lux y ejecuta la cápsula WASM tras auditar lux.permisos
lux navegar lux://demo.lux/
lux navegar lux://demo.lux/hola
```

### 11. Flujos v4.3.0: MQTT 3.1.1, Manifiesto `lux.toml`, Supervisor y REPL

**Cliente MQTT 3.1.1 (`ejemplos/v43_mqtt_telemetria.lux`):**

```lux
pide consola
pide red "127.0.0.1:1883"

sea cli = mqtt_conectar("mqtt://127.0.0.1:1883", "lux-telemetria-v43", "", "")
mqtt_suscribir(cli, "sensores/sala1/#", 1)
mqtt_publicar_opciones(cli, "sensores/sala1/temperatura", "{\"sensor\":\"dht22\",\"valor\":23.5}", 1, verdadero)

sea crudo = mqtt_recibir(cli, 1000)
si crudo != "" {
    sea paquete = json_a_mapa(crudo)
    muestra "Sensor=" + json_ruta(paquete["mensaje"], "sensor")
}
mqtt_ping(cli)
mqtt_cerrar(cli)
```

```bash
lux auditar ejemplos/v43_mqtt_telemetria.lux
lux compilar ejemplos/v43_mqtt_telemetria.lux /tmp/v43_mqtt_telemetria.wasm
```

**Manifiesto declarativo `lux.toml` y Supervisor (`ejemplos/v43_proyecto_servicios/`):**

```bash
# Validar compilación y política [seguridad].permisos_permitidos sin escribir artefactos
lux construir --verificar --manifiesto ejemplos/v43_proyecto_servicios/lux.toml
lux construir --manifiesto ejemplos/v43_proyecto_servicios/lux.toml --perfil prod

# Ejecutar el proyecto desde el manifiesto (con entorno aislado)
lux ejecutar --manifiesto ejemplos/v43_proyecto_servicios/lux.toml --perfil prod

# Supervisar los servicios [[servicio]] (api + worker) en segundo plano
lux servicio iniciar --manifiesto ejemplos/v43_proyecto_servicios/lux.toml --segundo-plano
lux servicio estado --manifiesto ejemplos/v43_proyecto_servicios/lux.toml
lux servicio logs api --lineas 20 --manifiesto ejemplos/v43_proyecto_servicios/lux.toml
lux servicio recargar --manifiesto ejemplos/v43_proyecto_servicios/lux.toml
lux servicio detener --manifiesto ejemplos/v43_proyecto_servicios/lux.toml
```

**REPL interactivo y evaluación rápida (`lux repl`):**

```bash
# Evaluación rápida de una expresión
lux repl -e "21 * 2"

# Sesión interactiva con multilínea, inspección de tipos, capacidades y rollback
lux repl
```

```text
lux> sea base = 10
lux> funcion doble(n: entero) -> entero {
...     retorna n * 2
... }
lux> doble(base)
20
lux> :tipo [base, doble(base)]
lista<entero>
lux> :pide tiempo
Capacidad agregada: tiempo
lux> :guardar sesion_demo.lux
Guardado en 'sesion_demo.lux'
lux> :salir
```

### 12. Flujos v4.4.0: Daemons no-HTTP, Interpolación `"${expr}"`, Vigilancia y MQTT Resiliente

**Interpolación `"${expr}"` y cliente MQTT con LWT + reconexión (`ejemplos/v44_daemon_resiliente/`):**

```lux
pide consola
pide red "127.0.0.1"

sea nodo = "gw-norte-01"
sea topico_lwt = "estado/${nodo}/conexion"
sea opciones = "{\"keepalive_seg\":15,\"sesion_limpia\":false,\"lwt_topico\":\"${topico_lwt}\",\"lwt_mensaje\":\"desconectado\",\"lwt_qos\":1,\"lwt_retenido\":true}"

sea id = mqtt_conectar_opciones("mqtt://127.0.0.1:1883", "pub-${nodo}", "", "", opciones)
mqtt_suscribir(id, "comandos/${nodo}/#", 1)

intentar {
    sea msg = mqtt_recibir(id, 5000)
    muestra "[${nodo}] recibido: ${msg}"
} capturar _err {
    si mqtt_reconectar(id) {
        muestra "[${nodo}] reconectado con suscripciones restauradas"
    }
}
```

```bash
# Validar sintaxis, formato canónico y política de seguridad del proyecto multi-servicio v4.4.0
lux formatear --verificar ejemplos/v44_daemon_resiliente
lux construir --verificar --manifiesto ejemplos/v44_daemon_resiliente/lux.toml
lux construir --verificar --manifiesto ejemplos/v44_daemon_resiliente/lux.toml --perfil prod

# Vigilar cambios en servicios/código, supervisar orden topológico y seguir logs en vivo
lux vigilar --servicio --manifiesto ejemplos/v44_daemon_resiliente/lux.toml
lux servicio iniciar --manifiesto ejemplos/v44_daemon_resiliente/lux.toml --segundo-plano
lux servicio logs publicador --lineas 20 --seguir --manifiesto ejemplos/v44_daemon_resiliente/lux.toml
lux servicio detener --manifiesto ejemplos/v44_daemon_resiliente/lux.toml

# Otros modos de vigilancia unificada y evaluación rápida con interpolación
lux vigilar --reiniciar ejemplos/v43_proyecto_servicios/worker.lux
lux vigilar --probar .
lux repl -e '"v4.4: ${20 + 22} \${literal}"'
```

### 13. Bóveda Binaria `.luxb` (π-AEAD) y Desbloqueo Remoto en RAM (`v4.7.0`)

**Flujo offline (cifrado AEAD, firma Ed25519 y auditoría sin llave):**

```bash
# 1. Generar llave de 256 bits con permisos 0600 (O_NOFOLLOW)
lux boveda generar-llave -o boveda.key

# 2. Compilar y blindar un .lux directamente en bóveda .luxb
lux compilar app.lux --blindar --llave-archivo boveda.key --autor "CARC3LT" -o app.luxb
# (También puedes sellar un .wasm ya existente: lux boveda sellar app.wasm -o app.luxb --llave-archivo boveda.key)

# 3. Verificar firma Ed25519 y auditar permisos_aad en JSON sin descifrar ni usar la llave
lux verificar app.luxb
lux auditar app.luxb --json

# 4. Ejecutar en sandbox WASM (el BufferSecreto se zeroiza tras compilar en wasmi)
lux correr app.luxb --llave-archivo boveda.key
```

**Flujo remoto en RAM por LXP/2 (sin llave en disco en el nodo consumidor):**

```bash
# 1. En el servidor de bóveda: servir la llave en RAM vinculada a la huella de app.luxb y lista blanca de nodos
lux identidad crear --archivo srv_boveda.key
lux boveda servir --escuchar 127.0.0.1:7443 --llave-archivo boveda.key --boveda app.luxb --permitir <@pub_nodo_hex> --clave srv_boveda.key

# 2. En el nodo autorizado (valida firma y permisos localmente antes de abrir conexión LXP/2):
lux correr app.luxb --llave-remota 127.0.0.1:7443 --servidor-pub <@pub_srv_hex> --identidad-nodo nodo.key
# O usando relay ciego:
# lux correr app.luxb --llave-remota 127.0.0.1:7443 --servidor-pub <@pub_srv_hex> --identidad-nodo nodo.key --relay-boveda 127.0.0.1:9555
```

---
## Comandos del CLI

| Comando | Descripción |
| :--- | :--- |
| `lux construir [--manifiesto <ruta>] [--perfil <nombre>] [--salida <ruta>] [--verificar] [--firmar\|--sin-firma] [--blindar] [--llave-archivo <ruta>\|--llave-env <VAR>\|--frase-env <VAR>] [--clave <ruta>] [--autor <texto>]` | Compila, valida y opcionalmente firma (`.wasm`) o blinda (`.luxb`) un proyecto según `lux.toml` |
| `lux boveda generar-llave [-o <ruta>] \| sellar <app.wasm> -o <app.luxb> ... \| inspeccionar <app.luxb> \| servir [--escuchar <h:p>] [--relay <h:p>] --llave-archivo <ruta> (--permitir <@hex\|ruta>)+ ...` | Gestiona llaves `0600`, sella/inspecciona bóvedas `.luxb` y sirve llaves en RAM por LXP/2 |
| `lux buscar <patron> [rutas...] [--ext rs,lux] [-C N] [--contar] [--json] \| --lineas <ini:fin> <archivo>` | Busca texto en el proyecto ignorando ruido o lee rangos de líneas |
| `lux parchar <archivo> --buscar <txt> --reemplazar <txt> [--esperado N\|--todos] [--simular]` | Reemplazo estricto y atómico con vista previa compacta y soporte multilínea |
| `lux servicio <iniciar\|estado\|detener\|reiniciar\|recargar\|logs> [opciones]` | Supervisor nativo con dependencias topológicas, `gracia_inicio_ms`, salud HTTP/TCP/latido, rotación anti-TOCTOU, soporte `.luxb` y `logs -f` |
| `lux vigilar [--auto-sanar\|--reiniciar\|--probar\|--servicio] <objetivo>` | Vigilante unificado: Hot-Swap, subproceso Unix aislado, tests continuos o recarga de servicios |
| `lux repl [-e "<codigo>"] [--manifiesto <ruta>] [--perfil <nombre>] [--pide <cap>]` | REPL interactivo con detección multilínea y evaluación rápida |
| `lux ejecutar\|correr [--manifiesto <ruta>] [--perfil <nombre>] [--exigir-firma] [--clave-publica <@hex\|ruta>] [--llave-archivo <ruta>\|--llave-env <VAR>\|--frase-env <VAR>\|--llave-remota <h:p> --servidor-pub <@hex\|ruta> [--identidad-nodo <key>] [--relay-boveda <h:p>]] [archivo.lux\|.wasm\|.luxb] [args...]` | Compila (si es `.lux`) o descifra en RAM (`.luxb`) y ejecuta en sandbox WASM (archivo o `lux.toml`) |
| `lux compilar <archivo.lux> [salida] [-o <salida>] [--firmar] [--blindar] [--llave-archivo <ruta>\|--llave-env <VAR>\|--frase-env <VAR>] [--clave ruta] [--autor texto]` | Compila a WebAssembly nativo (`.wasm`) o bóveda binaria cifrada (`.luxb`) |
| `lux firmar\|verificar <archivo.wasm\|.luxb> [opciones]` | Firma criptográficamente o verifica sello Ed25519 e integridad SHA-256 (`lux.sello` o cabecera `.luxb`) |
| `lux nuevo <nombre> [--plantilla tipo]` | Crea un proyecto nuevo (`basico`, `api`, `enjambre`, `edge`) en formato canónico |
| `lux formatear [ruta] [--verificar] [--stdout]` | Formatea código `.lux` de forma determinista e idempotente (incluyendo `${expr}`) |
| `lux probar [ruta] [--filtro txt] [--json] [--grabar-fallos]` | Ejecuta pruebas en sandbox y funciones `prueba_*()` aisladas en WASM |
| `lux lsp` | Inicia el servidor de lenguaje LSP (JSON-RPC 2.0 sobre `stdin`/`stdout`) |
| `lux grabar [--salida fallo.luxrec] <archivo.lux>` | Graba una ejecución real en formato Caja Negra |
| `lux rebobinar [--hasta-evento N] <archivo.luxrec>` | Reproduce y depura una Caja Negra 100% offline |
| `lux sanar <archivo.luxrec> [opciones]` | Valida y aplica auto-curación con triple candado de verificación |
| `lux nodo --escuchar <host:puerto> --secreto <clave>` | Inicia un nodo receptor de migraciones en Enjambre |
| `lux migrar <archivo.lux> --destino <host:puerto>` | Migra módulo WASM y estado persistente firmado con HMAC-SHA256 |
| `lux auditar <archivo.lux\|.wasm\|.luxb\|.lxz1> [--json]` | Evalúa nivel de riesgo, permisos `pide`/`permisos_aad` y firma sin descifrar ni ejecutar |
| `lux web <archivo.lux>` | Compila y genera un `index.html` autocontenido para navegador |
| `lux inspeccionar <archivo.wasm\|.luxb\|.lxz1>` | Audita firma, permisos `lux.permisos`/cabecera `.luxb`, imports reales y exports |
| `lux espectro emitir\|pulso [opciones] (-o <f.wav>\|--stdout)` | Modula cápsulas `.wasm`, datos o telemetría a audio (OFDM/M-FSK + RLNC GF(256)) |
| `lux espectro escuchar\|escuchar-vivo [opciones] [--exigir-firma] [--ejecutar]` | Decodifica WAV o PCM en vivo por `stdin`, verifica Ed25519 y ejecuta en sandbox |
| `lux --version` | Muestra la versión instalada del compilador |
| `lux ayuda` | Muestra la ayuda del compilador |

### Ejecutar la batería de pruebas

El compilador incluye **485 pruebas automáticas** (451 unitarias y de integración en `src/` —incluyendo pruebas adversariales `v4.7.1` y 6 suites de fuzzing determinista en `src/fuzz_parsers.rs`— más 3 pruebas E2E en `tests/boveda_e2e.rs`, 2 en `tests/diagnostico_e2e.rs`, 1 en `tests/empaquetar_e2e.rs`, 4 en `tests/repl_e2e.rs`, 11 en `tests/servicio_e2e.rs` 4 en `tests/vigilar_e2e.rs`, 4 en `tests/espectro_e2e.rs` y 5 en `tests/cronos_e2e.rs`) que cubren tipos, constantes `fijo`, sandbox granular, JSON/texto en WASM puro, tabla hash, arena de memoria, WebSocket/WSS, TLS 1.2/1.3, cliente HTTP/HTTPS anti-SSRF, SQLite embebido, Caja Negra, Hot-Swap, Enjambre, auto-curación (`lux sanar`), `lux formatear`, `lux nuevo`, `lux lsp`, `lux probar`, Firewall WASM (`v2.6`), Workers Multi-Núcleo (`v2.7`), Edge Router con SNI y Circuit Breaker (`v2.8`), Edge KV/Caché Zero-WASM (`v2.9`), Colas con DLQ, Cron WASM y Prometheus/OTLP (`v3.0`), el Microkernel incrustado `lux://` con procesos WASM supervisados, memoria compartida y puente remoto cifrado ChaCha20-Poly1305 (`v3.5`), el ecosistema LuxNet (`v3.6`) con identidad Ed25519, handshake X25519 PFS, protocolo binario `LXP/1`, relay ciego `LUXRLY01` y cápsulas WASM auditadas, visor LVNC/1 TrueColor multi-cliente (`v3.7`/`v3.8`), el ecosistema políglota + Docker OCI + sidecar NDJSON (`v4.0.0`), resiliencia políglota + sandbox Zero-TOCTOU (`v4.2.0`), la plataforma operativa de `v4.3.0` (`src/mqtt.rs`, `src/manifiesto.rs`, `src/servicio.rs`, `src/repl.rs`) y las mejoras de `v4.4.0`: diagnósticos visuales Unicode + Levenshtein (`src/diagnostico.rs`), `lux vigilar` unificado (`src/vigilar.rs`), daemons no-HTTP (`salud_tcp`, `salud_latido`, `depende_de`) + `logs --seguir` (`src/servicio.rs`), interpolación `"${expr}"` y resiliencia MQTT 3.1.1 (LWT, keepalive automático y `mqtt_reconectar`) y las novedades de `v4.5.0`: `gracia_inicio_ms`, cliente estructurado `http_peticion`, firma Ed25519 automática (`lux.sello`) y utilidades CLI `lux buscar` / `lux parchar` (`src/herramientas.rs`), junto al endurecimiento integral de `v4.6.0` (rotación anti-TOCTOU, puente aislado Unix, integridad SHA-256 en `lux://mem/*`, ciclos/deadlines/circuit breaker RPC, contrapresión en relay/LXP/2 y MQTT 5.0 *User Properties*) la Bóveda Binaria `.luxb` de `v4.7.0` (`src/boveda.rs`, `src/boveda_remota.rs`, `tests/boveda_e2e.rs`) Lux Espectro v4.1 + corrector Levenshtein CLI de `v5.1.0 – v5.1.1` (`src/espectro/`, `tests/espectro_e2e.rs`) **Lux Cronos** de `v5.2.0` (`src/cronos.rs`, `tests/cronos_e2e.rs`) y **Lux Espectro-NFC anti-replay** de `v5.3.0` (`src/espectro/nfc.rs`, `src/espectro/cli_nfc.rs`):

```bash
cargo test -- --test-threads=4
```

---

## Arquitectura

* **Parser, verificador y diagnósticos (`v4.4.0`):** gramática en `pest`, resolución de módulos, verificador estático con sugerencias Levenshtein y renderizador visual Unicode de errores y *traps* (`src/lux.pest`, `src/parser.rs`, `src/cargador.rs`, `src/verificador.rs`, `src/diagnostico.rs`).
* **Generador WASM:** emisión directa de bytecode WebAssembly con `wasm-encoder`, desazucarado de interpolación `"${expr}"`, runtime embebido y aserciones (`src/codegen.rs`, `src/runtime*.rs`).
* **Bóveda Binaria `.luxb` y Entrega Remota en RAM (`v4.7.0`):** formato `.luxb` *Encrypt-then-Sign* (`LUX\xCF\x80\x01`), constantes `PI_DOMINIO_64`, ChaCha20-Poly1305 + Ed25519, *padding* a 4 KiB, archivos llave `0600` y zeroizado RAII `BufferSecreto` (`src/boveda.rs`), más servidor/cliente `ServidorBovedaLxp` y `solicitar_llave_remota_lxp` sobre LXP/2 con política *deny-by-default* y validación local previa a la red (`src/boveda_remota.rs`).
* **Motor de ejecución, red y datos (`v4.6.0 – v4.7.0`):** host seguro sobre `wasmi` (incluyendo ejecución directa desde `WasmDescifrado` zeroizado), SQLite embebido y capa de red nativa sobre `rustls` (`ring` + `webpki-roots`) para TCP, TLS 1.2/1.3, WebSockets `ws://`/`wss://`, HTTP/HTTPS (`http_peticion`) y cliente MQTT 3.1.1 / opcional MQTT 5.0 *User Properties* (`0x26`) con lectura fragmentada resiliente, LWT, keepalive y `mqtt_reconectar` (`src/ejecutor.rs`, `src/red.rs`, `src/mqtt.rs`, `src/bd.rs`).
* **Manifiestos, Supervisor, Vigilar y REPL (`v4.3.0 – v4.7.0`):** parser TOML con `permisos_bloqueados`, dependencias topológicas `depende_de`, `salud_tcp`/`salud_latido`/`gracia_inicio_ms`, firma Ed25519 y credenciales locales/remotas de bóveda (`src/manifiesto.rs`), supervisor de procesos con *healthchecks*, rotación de logs anti-TOCTOU (`openat(O_NOFOLLOW)`, `flock`, `renameat`), soporte `.luxb` y streaming `--seguir | -f` (`src/servicio.rs`), vigilante unificado (`src/vigilar.rs`) y REPL interactivo (`src/repl.rs`).
* **Microkernel incrustado (`v3.5 – v4.6.0`):** direccionamiento lógico `lux://`, tabla de montajes, detección atómica de ciclos RPC, *deadlines* jerárquicos, *circuit breaker* con penalización de *fuel*, memoria compartida acotada con integridad SHA-256 + `ultimo_escritor_pid` y `/proc` virtual (`src/kernel.rs`), supervisor de procesos WASM en `src/ejecutor.rs` y puente remoto cifrado `LUXKIPC01` en `src/enjambre.rs`.
* **Ecosistema Políglota, Docker OCI y Sidecar (`v4.0.0 – v4.6.0`):** puente de runtimes externos endurecido en Unix (`setpgid`, `PR_SET_NO_NEW_PRIVS`, `setrlimit`, namespaces opcionales) y *workers* NDJSON sobre `NucleoLux` (`src/puente.rs`), cliente HTTP/Unix del Docker Engine API y empaquetador OCI (`src/docker.rs`), y servidor *sidecar* `lux puente` con generador de SDKs cero dependencias (`src/sidecar.rs`).
* **Ecosistema LuxNet soberano (`v3.6 – v4.7.0`):** identidad Ed25519, handshake X25519 PFS y libreta `.luxdns` (`src/luxnet.rs`), protocolo binario multiplexado `LXP/2` (control de flujo por créditos retrocompatible con `LXP/1` y estado `Prohibido = 43`, `src/lxp.rs`), *relay* ciego `LUXRLY01` con tope RAII de túneles y contrapresión en buffers de 16 KiB (`src/relay.rs`), y publicador/navegador de cápsulas WASM auditadas (`src/capsula.rs`).
* **Resiliencia y distribución:** Caja Negra determinista, auto-curación con triple candado y migración de estado en Enjambre (`src/caja_negra.rs`, `src/sanar.rs`, `src/enjambre.rs`).
* **Plataforma Edge Autónoma (`v2.6 – v3.0`):** Firewall WASM (`src/firewall.rs`), pool de workers multi-núcleo (`src/workers.rs`), Edge Router L7/SNI con Circuit Breaker (`src/enrutador.rs`), Edge KV atómico y caché HTTP Zero-WASM (`src/cache.rs`), colas asíncronas con DLQ y tareas Cron (`src/colas.rs`) y observabilidad Prometheus/OTLP (`src/observabilidad.rs`).
* **Herramientas de desarrollo:** formateador canónico, generador de proyectos, servidor LSP JSON-RPC y ejecutor de pruebas aislado y utilidades CLI `lux buscar`/`lux parchar` (`src/formateador.rs`, `src/plantillas.rs`, `src/lsp.rs`, `src/probador.rs`, `src/herramientas.rs`).

## Extensión oficial para VS Code

El repositorio incluye una extensión oficial autocontenida en `editors/vscode/` (cero `node_modules`) que conecta directamente con `lux lsp` vía JSON-RPC sobre `stdio`:

* **Sintaxis y snippets:** gramática TextMate alineada al 100 % con `src/lux.pest` (32 palabras clave, 15 capacidades de `pide`, interpolación `${...}`) y plantillas rápidas (`luxmain`, `pide`, `fn`, `est`, `si`, `coincidir`, `para`, `intentar`).
* **LSP nativo:** diagnósticos en vivo, quick-fixes (`Agregar 'pide ...'`), hover, autocompletado, ir a definición, símbolos y formateo automático.
* **Comandos integrados:** `Lux: Ejecutar`, `Lux: Compilar`, `Lux: Auditar permisos WASM` y `Lux: Reiniciar LSP`.

Instalación desde el `.vsix` incluido en cada GitHub Release o empaquetado localmente:

```bash
python3 editors/vscode/empaquetar_vsix.py
code --install-extension CARC3LT.lux-wasm
```

## Hardening anti-dump (bóveda `.luxb` y secretos en RAM)

Al operar con llaves o bóvedas cifradas `.luxb`, el compilador y el runtime activan protecciones a nivel de proceso y de memoria virtual:

* **Proceso no dumpeable:** `RLIMIT_CORE = 0` en Unix y `PR_SET_DUMPABLE = 0` en Linux/Android (evita volcados de núcleo y adjunción `ptrace` no privilegiada).
* **Páginas protegidas (`BufferSecreto`):** bloqueo en RAM con `mlock` y exclusión de volcados con `MADV_DONTDUMP` usando conteo de referencias por página, evitando que dos secretos en la misma página se desprotejan entre sí.
* **Limpieza garantizada en `Drop`:** sobrescritura volátil (`write_volatile`) + barrera `compiler_fence(SeqCst)` antes de liberar con `munlock`.

## Benchmarks reproducibles

Mediciones reales tomadas en **Android (aarch64)** (mediana de 7 corridas tras calentamiento, usando medidor nativo en C (fork + execvp + wait4) para aislar el RSS de cada proceso):

* **Binario `lux` (`release`, `opt-level = "z"`, `lto = "thin"`, `strip = true`):** `6.17 MiB` (6465992 bytes) con `wasmi`, `rustls`, `ring` y `rusqlite` empotrados.
* **Tamaño de artefactos `.wasm` generados:** `hola.wasm` = **293 B** (10.39 ms) · `fib.wasm` = **663 B** (11.73 ms) · `suma.wasm` = **642 B** (11.11 ms).

| Runtime | Arranque frío (`hola`) | RAM pico (`hola`) | `fib(25)` | Bucle 1M (`suma`) | RAM pico (cómputo) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lux (`.wasm` precompilado) | 10.87 ms | 6.92 MiB | 34.92 ms | 35.91 ms | 7.04 MiB |
| Lux (compilar + ejecutar `.lux`) | 11.46 ms | 7.41 MiB | 36.76 ms | 36.98 ms | 7.54 MiB |
| Python 3.14.10 | 40.97 ms | 11.29 MiB | 52.89 ms | 351.61 ms | 11.29 MiB |
| Node.js v24.23.0 | 247.56 ms | 45.54 MiB | 227.54 ms | 261.39 ms | 51.03 MiB |

Para reproducir estas métricas en tu propia máquina:

```bash
cargo build --release --locked
python3 benchmarks/correr_benchmarks.py
```

## Verificación criptográfica y procedencia oficial

El código fuente de Lux es abierto bajo licencia MIT, pero **solo los binarios y artefactos que pasen verificación criptográfica** contra la identidad oficial de `CARC3LT` o la atestación de este repositorio deben considerarse lanzamientos oficiales. Ningún fork puede falsificar estas firmas.

### 1. Clave pública oficial Ed25519 (`CARC3LT`)

* **ID público oficial:** `@f9733c1a7443e00547ed7b3ba73fcdb972142c527e1300f96c2a58da78ab7f6b`
* **Aplica a:** módulos `.wasm` (`lux.sello`), contenedores comprimidos `.lxz` (WASM y Cranelift AOT, marcador `LXS1`) y bóvedas blindadas `.luxb`.

```bash
# Verificar un artefacto firmado (.wasm, .lxz o .luxb) contra la clave oficial de CARC3LT
lux verificar app.lxz --clave-publica @f9733c1a7443e00547ed7b3ba73fcdb972142c527e1300f96c2a58da78ab7f6b

# Bloquear la ejecución si el archivo no está firmado por CARC3LT o si fue alterado
lux ejecutar app.lxz --exigir-firma --clave-publica @f9733c1a7443e00547ed7b3ba73fcdb972142c527e1300f96c2a58da78ab7f6b
```

### 2. Procedencia de ejecutables y paquetes (GitHub Attestation / SLSA + GPG)

Cada binario y paquete `.deb` publicado en GitHub Releases incluye atestación criptográfica OIDC emitida por GitHub para `carc3lt1/lux-carc`:

```bash
gh attestation verify <archivo-descargado> --repo carc3lt1/lux-carc
```

* **Huella GPG del repositorio APT / Termux (`Lux APT Repository`):** `572D B35F C0EF 34FC E6EF 81C2 A081 4A59 0D9F 4B0E`
* **SHA-256 de `lux-archive-keyring.gpg`:** `bb201cdb74ead22fcf7f6722174944205c2474bf9aa752547b814d5e171e0a30`

> **Nota sobre forks:** el campo `lux.firma` (`CARC3LT`) incrustado por el compilador es una etiqueta informativa del compilador. Para garantizar autoría e integridad inalterable, verifica siempre el sello criptográfico Ed25519 (`lux verificar --clave-publica`) o la atestación SLSA del release.

## Licencia

MIT — creado por **CARC3LT**.
