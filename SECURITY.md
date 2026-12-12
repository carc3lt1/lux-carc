# Política de Seguridad y Modelo de Amenazas — Lux

Este documento describe de forma directa qué fronteras de seguridad impone **Lux**, qué supuestos requiere del entorno anfitrión y dónde terminan sus garantías reales.

---

## 1. Versiones soportadas

| Serie | Soporte de seguridad | Notas |
| --- | --- | --- |
| `4.7.x` | Activo | Rama actual con Bóveda `.luxb`, LXP/2 y blindaje *fail-closed* |
| `< 4.7.0` | Sin soporte | Se recomienda actualizar a `4.7.x` |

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
   - Las rutas salientes (`http*`, `tcp_conectar`, `tls_conectar`, `ws://`/`wss://`, `mqtt://`/`mqtts://` y comunicación de nodos) pasan por validación centralizada de lista blanca (`pide red`) y bloquean direcciones internas o de metadatos cloud: IPv4 privadas/loopback/link-local/CGNAT, IPv6 ULA (`fc00::/7`), link-local (`fe80::/10`), site-local (`fec0::/10`), NAT64 (`64:ff9b::/96`), IPv4-mapeadas (`::ffff:*`) e identificadores de zona (`%...`).
   - Cada conexión resuelve DNS **una sola vez**, valida las direcciones resultantes y conecta directamente por `SocketAddr` validado (*DNS pinning*), pasando el *hostname* a `rustls` únicamente para SNI/SAN y revalidando cada salto en redirecciones HTTP 3xx.
   - Los lectores de protocolo (`HTTP`, `WebSocket`, `MQTT`, `LXP`) leen cuerpos de longitud declarada de forma incremental acotada antes de aceptar tamaños grandes para evitar OOM por cabeceras truncadas.

5. **Bóveda Binaria `.luxb` y entrega remota (`src/boveda.rs`, `src/boveda_remota.rs`)**
   - Esquema *Encrypt-then-Sign* (ChaCha20-Poly1305 + Ed25519) con derivación HKDF-SHA256 / PBKDF2-HMAC-SHA256 (600 000 iteraciones por defecto), constantes verificables `PI_DOMINIO_64`, *padding* a bloques de 4 KiB y verificación obligatoria de firma antes de derivar claves o descifrar.
   - El desbloqueo remoto opera sobre LXP/2 (X25519 PFS + Ed25519 mutuo) con política *deny-by-default*, clave pública del servidor explícita (`--servidor-pub`) contra MITM y validación local previa de firma/permisos antes de tocar la red.

6. **Resistencia anti-HashDoS en mapas WASM (`src/runtime_mapa.rs`)**
   - Los mapas nativos en WASM puro utilizan semilla por tabla, mezcla no lineal por byte con rotación y finalizador de avalancha (`fmix32`), factor de carga del 50 % y re-semillado adaptativo ante sondeos largos sin introducir imports del host.
   - En el host, las estructuras de cabeceras HTTP usan `BTreeMap` (`O(log n)`) o `std::collections::HashMap` con `RandomState` (SipHash) y límites explícitos de tamaño.

---

## 3. Limitaciones explícitas (lo que Lux NO aísla por sí solo)

Debes diseñar tu despliegue considerando explícitamente estas limitaciones:

- **`pide puente` (`src/puente.rs`):** lanza intérpretes o binarios externos del sistema (Python, Bash, PHP, Java, etc.) con los privilegios del usuario del sistema operativo que ejecuta `lux`. Aunque en Unix se aplican medidas *best-effort* (`env_clear()`, `setpgid`, `PR_SET_NO_NEW_PRIVS`, `setrlimit` acotado y namespaces opcionales sin root en Linux cuando el kernel los permite), el código ejecutado por el proceso hijo **corre fuera del sandbox WASM** y su aislamiento efectivo depende del kernel y del contenedor/usuario del anfitrión.
- **`pide docker` (`src/docker.rs`):** el acceso a la API o socket del Docker Engine es una capacidad privilegiada de alto riesgo; dependiendo de cómo esté expuesto el demonio Docker en el host, puede permitir elevación de privilegios o control sobre contenedores e host. Solo debe concederse a módulos auditados y acotarse con políticas estrictas (`permisos_bloqueados` / listas blancas).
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
