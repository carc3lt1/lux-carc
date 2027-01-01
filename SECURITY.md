# Política de Seguridad y Modelo de Amenazas — Lux

Este documento describe de forma directa qué fronteras de seguridad impone **Lux**, qué supuestos requiere del entorno anfitrión y dónde terminan sus garantías reales.

---

## 1. Versiones soportadas

| Serie | Soporte de seguridad | Notas |
| --- | --- | --- |
| `5.7.x` | Activo | Rama actual: paridad 100 % en motor Cranelift (`--turbo`/AOT `LXA1`, 179/179 hostcalls), contenedores `LXZ1` (Zstd+SHA-256), `mimalloc` en CLI, Lux Cronos, Lux Espectro v4.1/NFC, Bóveda `.luxb`, LXP/2 y blindaje *fail-closed* |
| `< 5.7.0` | Sin soporte | Se recomienda actualizar a `5.7.x` |

---

## 2. Fronteras de confianza y garantías reales

Cuando ejecutas código WASM no confiable o parcialmente confiable sobre `lux`:

1. **Sandbox por capacidades (`pide`) y validación cruzada de imports (`src/verificador.rs`, `src/ejecutor.rs`)**
   - Los módulos compilados sin `pide` generan WASM puro con **0 imports del host**.
   - Antes de instanciar un módulo `.wasm` (incluido en CLI, `lux auditar`, `lux servicio`, `workers` y `colas`), el host inspecciona los imports reales del binario frente a la sección personalizada `lux.permisos` y bloquea cualquier inconsistencia o import fuera de `lux` / `wasi_snapshot_preview1` (por ejemplo, intentos de inyectar `env.*` o usar primitivos de archivo/red/sistema sin capacidad declarada).
   - Dentro del host, cada función privilegiada (`func_wrap`) valida explícitamente el booleano de capacidad (`caps.*`) además de su lista blanca de recursos (*no-bypass* aun ante listas vacías).

2. **Límites de ejecución *fail-closed* (`src/ejecutor.rs`, `src/manifiesto.rs`, `src/main.rs`)**
   - El intérprete `wasmi` aplica por defecto un límite de **64 MiB** de memoria lineal y **500 000 000** pasos de combustible.
   - El valor `0` en `LUX_MAX_MEMORIA_MB`, `--max-memoria` o `lux.toml` **no** desactiva el límite de memoria (`construir_limites_store(0)` mantiene 64 MiB y la CLI/manifiesto rechazan `0`).
   - El límite de combustible solo puede desactivarse explícitamente en entorno local de desarrollo combinando `LUX_MAX_PASOS=0` con `LUX_PERMITIR_SIN_LIMITES=1`.

3. **Sandbox de sistema de archivos y logs (`src/sandbox_fs.rs`, `src/servicio.rs`)**
   - Las operaciones sobre rutas autorizadas previenen recorridos transversales (`..`) y escapes por *symlinks* mediante `openat2` con `RESOLVE_BENEATH` cuando el kernel Linux lo soporta, degradando de forma segura en kernels antiguos o Termux/Android sin perder la validación de prefijos y `O_NOFOLLOW`.
   - En Unix, los archivos llave `0600` y la rotación de logs usan `O_DIRECTORY`, `O_NOFOLLOW`, verificación `fstat`/`fstatat` de archivo regular (`S_IFREG`), `flock(LOCK_EX)` y `renameat` sobre `dirfd` para cerrar carreras TOCTOU.

4. **Red saliente anti-SSRF y *DNS pinning* (`src/red.rs`, `src/mqtt.rs`, `src/enjambre.rs`)**
   - Las rutas salientes (`http*`, `tcp_conectar`, `tls_conectar`, `ws://`/`wss://`, `mqtt://`/`mqtts://` y comunicación de nodos) pasan por validación centralizada de lista blanca (`pide red`) y bloquean direcciones internas o de metadatos cloud: IPv4 privadas/loopback/link-local/CGNAT/`0.0.0.0/8`/`192.0.0.0/24`/`240.0.0.0/4`, IPv6 loopback (`::1`) y `::`, ULA (`fc00::/7`), link-local (`fe80::/10`), site-local (`fec0::/10`), NAT64 (`64:ff9b::/96` y `64:ff9b:1::/48`), 6to4 (`2002::/16`), IPv4-mapeadas (`::ffff:*`) e identificadores de zona (`%...`). El rango `198.18.0.0/15` no se bloquea a propósito, porque los proxies/VPN *fake-IP* resuelven todos los dominios a él.
   - Las URLs `http(s)://` y `ws(s)://` que contienen caracteres de control (CR, LF, NUL…) se rechazan antes de construir la petición, para evitar inyección de cabeceras o de una segunda petición; los espacios del *path* se codifican como `%20`.
   - Cada conexión resuelve DNS **una sola vez**, valida las direcciones resultantes y conecta directamente por `SocketAddr` validado (*DNS pinning*), pasando el *hostname* a `rustls` únicamente para SNI/SAN y revalidando cada salto en redirecciones HTTP 3xx.
   - Los lectores de protocolo (`HTTP`, `WebSocket`, `MQTT`, `LXP`) leen cuerpos de longitud declarada de forma incremental acotada antes de aceptar tamaños grandes para evitar OOM por cabeceras truncadas.

5. **Bóveda Binaria `.luxb` y entrega remota (`src/boveda.rs`, `src/boveda_remota.rs`)**
   - Esquema *Encrypt-then-Sign* (ChaCha20-Poly1305 + Ed25519) con derivación HKDF-SHA256 / PBKDF2-HMAC-SHA256 (600 000 iteraciones por defecto), constantes verificables `PI_DOMINIO_64`, *padding* a bloques de 4 KiB y verificación obligatoria de firma antes de derivar claves o descifrar.
   - El desbloqueo remoto opera sobre LXP/2 (X25519 PFS + Ed25519 mutuo) con política *deny-by-default*, clave pública del servidor explícita (`--servidor-pub`) contra MITM y validación local previa de firma/permisos antes de tocar la red.

6. **Resistencia anti-HashDoS en mapas WASM (`src/runtime_mapa.rs`)**
   - Los mapas nativos en WASM puro utilizan semilla por tabla, mezcla no lineal por byte con rotación y finalizador de avalancha (`fmix32`), factor de carga del 50 % y re-semillado adaptativo ante sondeos largos sin introducir imports del host.

7. **Motor Cranelift (`--turbo`), artefactos AOT `LXA1` y contenedores `LXZ1` (`src/ejecutor/turbo*.rs`, `src/compresion.rs`)**
   - Todo contenedor `LXZ1` verifica su huella **SHA-256** y aplica límites estrictos de expansión antes de aceptar la carga útil (protección contra bombas de descompresión y artefactos corruptos).
   - Antes de instanciar un módulo en Cranelift (JIT o AOT `LXA1`), el motor valida cada import real del módulo contra `lux.permisos` y bloquea cualquier import no autorizado o no soportado bajo política *fail-closed*, manteniendo límites de memoria, combustible (*fuel*) y paridad estricta en los 179/179 hostcalls (`sandbox_fs`, `entorno`, `sistema`, `base_datos`, `red`, `estado`, `kernel`, `luxnet`, `puente`, `docker` y `cronos`) respecto a `wasmi`.

   - En el host, las estructuras de cabeceras HTTP usan `BTreeMap` (`O(log n)`) o `std::collections::HashMap` con `RandomState` (SipHash) y límites explícitos de tamaño.

7. **Lux Espectro — Capa física acústica y parsers no confiables (`src/espectro/`, `src/fuzz_parsers.rs`)**
   - Todo audio y flujo demodulado se trata como entrada hostil: el descompresor LZSS impone un tope estricto de **2 MiB**, rechaza cabeceras con relación de expansión imposible (`> 9x`) y evita pre-asignaciones grandes antes de decodificar; el lector WAV acota el tamaño de entrada (**64 MiB**), frecuencias (`8 000–192 000 Hz`), canales (`1–8`), aritmética de *chunks* con `checked_add` y duración remuestreada.
   - Cada gota RLNC lleva CRC32 y los parsers (`comp`, `wav`, `fountain`, `pulso`, `stream`) están cubiertos por la suite de *fuzzing* determinista (`fuzz_determinista_espectro`).
   - La recepción con `--ejecutar` nunca concede confianza implícita: en escenarios no confiables exige firma Ed25519 con `--exigir-firma --clave-publica <@hex|ruta>`.

8. **Lux Cronos — Multiversos deterministas puros (`src/cronos.rs`, `src/ejecutor.rs`)**
   - `lux cronos` exige ejecución pura y rechaza módulos con capacidades de efectos secundarios (`archivos`, `sistema`, `red`, `base_datos`, `estado`, `kernel`, `luxnet`, `puente`, `docker`, `teclado`) para garantizar que las ramas colapsadas nunca muten el exterior.
   - Cada universo corre con límites independientes de combustible, memoria, profundidad, cardinalidad y total de universos, con poda inmediata por *trap* WASM en `cronos_exigir(falso)`.

9. **Distribución y verificación fuera de banda (APT / Termux / Releases)**
   - Los binarios de release publican `SHA256SUMS.txt` y atestación SLSA (`actions/attest-build-provenance` fijado por SHA de commit).
   - Verificación fuera de banda de `lux-archive-keyring.gpg`:
     - **Huella GPG (`Lux APT Repository`):** `572D B35F C0EF 34FC E6EF 81C2 A081 4A59 0D9F 4B0E`
     - **SHA-256 (`lux-archive-keyring.gpg`):** `bb201cdb74ead22fcf7f6722174944205c2474bf9aa752547b814d5e171e0a30`

---

## 3. Limitaciones explícitas (lo que Lux NO aísla por sí solo)

Debes diseñar tu despliegue considerando explícitamente estas limitaciones:

- **`pide puente` (`src/puente.rs`):** lanza intérpretes o binarios externos del sistema (Python, Bash, PHP, Java, etc.) con los privilegios del usuario del sistema operativo que ejecuta `lux`. Aunque en Unix se aplican medidas *best-effort* (`env_clear()`, `setpgid`, `PR_SET_NO_NEW_PRIVS`, `setrlimit` acotado y namespaces opcionales sin root en Linux cuando el kernel los permite), el código ejecutado por el proceso hijo **corre fuera del sandbox WASM** y su aislamiento efectivo depende del kernel y del contenedor/usuario del anfitrión.
- **`pide docker` (`src/docker.rs`):** el acceso a la API o socket del Docker Engine es una capacidad privilegiada de alto riesgo; dependiendo de cómo esté expuesto el demonio Docker en el host, puede permitir elevación de privilegios o control sobre contenedores e host. Solo debe concederse a módulos auditados y acotarse con políticas estrictas (`permisos_bloqueados` / listas blancas).
- **`pide red` es seguro por defecto (desde 5.0.2):** sin lista equivale a `"*"`: internet pública, con bloqueo de loopback, redes privadas, link-local y metadatos cloud (también como IP literal), y solo permite escuchar en loopback. Para exponer un servicio hay que declarar la dirección (`pide red "0.0.0.0:8080"`) y para conectar a un destino interno, declararlo (`pide red "127.0.0.1:22"`).
- **Modo VPN/túnel explícito (`pide red "vpn"`):** desactiva el filtro de destinos internos y de escucha, para túneles WebSocket/TCP, proxies y VPN (estilo HTTP Injector). Nunca se concede implícitamente: `lux auditar` lo marca con advertencia, el manifiesto debe autorizarlo con `permisos_permitidos = ["red", "vpn"]` (con solo `"red"` se rechaza), las dependencias necesitan `"vpn"` en su `permisos`, y un proceso hijo no puede escalar a él. Antes de 5.0.2, `pide red` sin lista tenía este alcance.
- **`pide sistema` sin comandos** sigue permitiendo cualquier ejecutable y `ejecutar_shell`; en producción declara siempre la lista (`pide sistema "comando"`).
- **`LUXPACK1` (`src/empaquetar.rs`) da integridad, no autenticidad:** el SHA-256 viaja dentro del mismo archivo, así que quien pueda modificar el binario puede recalcularlo. Para autenticidad usa el sello `lux.sello` (Ed25519) verificado contra una clave pública conocida, o la firma/atestación de tu distribución.
- **`lux.firma` es solo una etiqueta informativa** (`CARC3LT`): no es una firma criptográfica. La firma real del módulo es `lux.sello`.
- **`BufferSecreto` (`src/boveda.rs`):** limpia llaves y binarios descifrados de la memoria del proceso mediante `std::ptr::write_volatile` y barrera de compilador en `Drop`, reduciendo la ventana de exposición en RAM. Sin embargo, ningún mecanismo de espacio de usuario puede borrar copias ya volcadas por el sistema operativo, hipervisor o hardware hacia *swap*, *core dumps*, hibernación o cachés/registros de CPU.
- **Madurez y auditoría externa:** aunque el compilador, runtime y parsers críticos cuentan con suite automatizada E2E, compilación estricta (`clippy -D warnings`) y pruebas deterministas de mutación (*fuzzing*), **Lux aún no ha sido sometido a una auditoría criptográfica ni de seguridad externa independiente**. Para cargas hostiles multi-tenant no confiables, combina `lux` con aislamiento adicional a nivel de SO (contenedores sin root, *seccomp*, microVMs o cuentas sin privilegios).

---

## 4. Divulgación responsable de vulnerabilidades

Si encuentras un fallo de seguridad, bypass de sandbox, problema criptográfico o pánico/DoS en el compilador, runtime o herramientas CLI:

1. **No abras un *issue* público** si el fallo es explotable en versiones activas.
2. Envía un reporte privado mediante **GitHub Security Advisories** en:
   `https://github.com/carc3lt1/lux-carc/security/advisories/new`
3. Incluye siempre que sea posible:
   - Versión de `lux` y sistema operativo/arquitectura (Linux, macOS, Windows o Android/Termux).
   - Código fuente `.lux`, binario/payload mínimo o bandera CLI necesaria para reproducirlo.
   - Impacto observado y comportamiento esperado.

El mantenedor confirmará la recepción, evaluará la severidad y coordinará el parche y la nota de seguridad pública una vez disponible la corrección.
