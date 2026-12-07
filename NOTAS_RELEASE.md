### Enjambre Cifrado & Hardening Total (*Security Hardening v3.2*)

* **Enjambre cifrado con AEAD (`src/enjambre.rs`):** migración al protocolo `LUXSWARM02` con cifrado autenticado `ChaCha20-Poly1305` (vía `ring`, sin dependencias nuevas), *nonce* aleatorio de 96 bits e identificador único de migración de 128 bits para proteger confidencialidad, integridad y autenticidad del bytecode, argumentos y snapshots en tránsito.
* **Anti-replay persistente en disco (`src/enjambre.rs`):** registro en disco de huellas consumidas con purga automática fuera de la ventana de ±60 s, bloqueando ataques de repetición incluso tras reiniciar el nodo.
* **Reserva atómica de tareas Cron (`src/ejecutor.rs`):** guardia RAII (`GuardiaReservaCron`) que contabiliza tareas activas y en vuelo bajo un orden estricto de bloqueos para eliminar condiciones de carrera sobre `MAX_TAREAS_CRON = 32` (verificado con 64 hilos concurrentes).
* **Anti-SSRF estricto bajo comodín `*` (`src/red.rs`):** `pide red("*")` bloquea direcciones internas literales (`127.0.0.1`, `169.254.169.254`, RFC 1918, `::ffff:...`) y `localhost` salvo que el destino se autorice explícitamente en `pide red`.
* **114 pruebas automáticas en verde** (0 warnings en `cargo clippy --all-targets -- -D warnings`).
