[![CI](https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml/badge.svg)](https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml)

# Lux v1.3

Lenguaje de programación en español compilado directamente a **WebAssembly (WASM)** nativo, con seguridad basada en capacidades explícitas (`pide`) y motor de ejecución integrado.

Un programa en Lux sin declaraciones `pide` compila a un módulo WASM **100% caja cerrada con 0 imports del sistema operativo**. Cada permiso declarado inyecta únicamente los imports estrictamente necesarios y queda auditado dentro de la sección personalizada `lux.permisos` del binario.

---

## Novedades en v1.3

* **Módulos multiarchivo (`importar`):** divide proyectos en múltiples archivos `.lux` con resolución relativa y protección contra importaciones duplicadas.
* **Estructuras (`estructura`):** tipos compuestos con campos tipados, acceso por punto (`p.nombre`) y mutación encadenada (`sesiones["id"].mensajes = 5`).
* **Mapas dinámicos (`mapa<T>`):** diccionarios clave `texto` -> valor `T` con literales `{ "clave": valor }`, redimensionamiento automático e iteración con `para`.
* **Buffers binarios (`bytes`):** manipulación byte a byte (`0..255`), concatenación (`+`), lectura/escritura binaria en disco y conversión bidireccional con `texto` y `lista<entero>`.
* **Operadores de bits y literales hexadecimales:** soporte nativo sobre `entero` para `&`, `|`, `^`, `<<`, `>>`, `~` y constantes `0x...`.
* **Manejo de errores (`intentar / capturar / lanzar`):** propagación de errores entre funciones 100% compatible con `wasmi`, `wasmtime` y navegadores sin depender de propuestas experimentales de WASM.

---

## Instalación y compilación

Requiere Rust (`cargo`). Funciona en Linux, macOS, Windows y Android (Termux).

```bash
git clone https://github.com/carc3lt1/lux-lang.git
cd lux-lang
cargo test
cargo build --release
```

Opcional: instala el binario en tu `PATH` (en Termux usa `$PREFIX/bin/lux`):

```bash
cp ./target/release/lux-compiler "$PREFIX/bin/lux"
```

---

## Uso del CLI

| Comando | Descripción |
| :--- | :--- |
| `lux ejecutar <archivo.lux\|.wasm> [args...]` | Compila (si es `.lux`) y ejecuta directamente con el motor WASM integrado (alias: `correr`) |
| `lux compilar <archivo.lux> [salida.wasm]` | Compila a un binario WebAssembly nativo |
| `lux web <archivo.lux>` | Compila y genera un `index.html` autocontenido (soporta `consola` y `teclado`) |
| `lux inspeccionar <archivo.wasm>` | Audita tamaño, metadatos `lux.permisos`, imports reales del SO y exports |
| `lux ayuda` | Muestra la ayuda del compilador |

---

## Sistema de permisos (`pide`)

Todas las capacidades externas deben declararse explícitamente al inicio del programa. Si el código intenta usar una función sin su permiso, el compilador rechaza el programa antes de generar WASM.

| Capacidad | Habilita |
| :--- | :--- |
| `pide consola` | `muestra` (`wasi_snapshot_preview1.fd_write`) |
| `pide teclado` | `leer()` (`wasi_snapshot_preview1.fd_read`) |
| `pide archivos` | `leer_archivo`, `escribir_archivo`, `agregar_archivo`, `existe_archivo`, `borrar_archivo`, `crear_carpeta`, `listar_carpeta`, `leer_bytes`, `escribir_bytes` |
| `pide sistema` | `ejecutar_comando`, `ejecutar_shell`, `var_entorno`, `argumentos` |
| `pide tiempo` | `ahora_ms`, `dormir` |

---

## Guía rápida de Lux v1.3

### 1. Módulos (`importar`) y estructuras (`estructura`)

`ejemplos/modelos.lux`:

```lux
estructura Sesion {
    usuario: texto,
    mensajes: entero,
    premium: booleano
}

funcion describir(s: Sesion) -> texto {
    retorna s.usuario + " (msgs=" + s.mensajes + ", premium=" + s.premium + ")"
}
```

### 2. Mapas dinámicos (`mapa<T>`)

```lux
pide consola
importar "modelos.lux"

// Los mapas vacíos requieren tipo explícito
sea sesiones: mapa<Sesion> = {}
sesiones["s1"] = Sesion { usuario: "Ana", mensajes: 3, premium: verdadero }
sesiones["s2"] = Sesion { usuario: "Luis", mensajes: 1, premium: falso }
sesiones["s2"].mensajes = sesiones["s2"].mensajes + 4

muestra "Total: " + longitud(sesiones)
muestra "Existe s1: " + contiene(sesiones, "s1")

para id en sesiones {
    muestra id + " -> " + describir(sesiones[id])
}

eliminar(sesiones, "s2")
sea lista_ids = claves(sesiones)
```

### 3. Buffers binarios (`bytes`) y operadores de bits

```lux
pide consola
pide archivos

// Operadores de bits y literales hexadecimales
sea mascara = (0x0F << 4) | 0x0A   // 250
sea invertido = mascara ^ 0xFF     // 5
sea bajo = mascara & 0x0F          // 10
sea alto = mascara >> 4            // 15
sea complemento = ~0               // -1

// Creación, indexación, concatenación y E/S binaria
sea cabecera = crear_bytes(3)
cabecera[0] = 0x4C  // 'L'
cabecera[1] = 0x75  // 'u'
cabecera[2] = 0x78  // 'x'

sea paquete = cabecera + a_bytes("!")
escribir_bytes("paquete.bin", paquete)

sea disco = leer_bytes("paquete.bin")
muestra a_texto(disco) + " (" + longitud(disco) + " bytes)"

sea suma = 0
para b en disco {
    suma = suma + b
}
borrar_archivo("paquete.bin")
```

### 4. Manejo de errores (`intentar / capturar / lanzar`)

```lux
pide consola

funcion dividir_seguro(a: entero, b: entero) -> entero {
    si b == 0 {
        lanzar "división por cero"
    }
    retorna a / b
}

intentar {
    muestra dividir_seguro(10, 2)
    muestra dividir_seguro(10, 0)
} capturar err {
    muestra "Error capturado: " + err
}
```

---

## Tipos y funciones integradas

* **Tipos primitivos:** `entero` (`i64`), `decimal` (`f64`), `booleano`, `texto`, `bytes`, `vacio`.
* **Tipos compuestos:** `lista<T>`, `mapa<T>`, `estructura`.
* **Utilidades globales (sin permisos):** `longitud`, `agregar`, `sacar`, `contiene`, `eliminar`, `claves`, `crear_bytes`, `a_entero`, `a_decimal`, `a_texto`, `a_bytes`.

> Nota: `y` y `o` son operadores lógicos reservados en Lux, por lo que no pueden usarse como nombres de variables ni campos de estructuras.

---

## Arquitectura del compilador

| Módulo | Responsabilidad |
| :--- | :--- |
| `src/lux.pest` | Gramática PEG del lenguaje |
| `src/ast.rs` | Definición del AST, tipos, operadores y capacidades |
| `src/parser.rs` | Conversión de texto fuente a AST |
| `src/cargador.rs` | Resolución y fusión de módulos multiarchivo (`importar`) |
| `src/verificador.rs` | Chequeo estático de tipos, estructuras, ámbitos y permisos `pide` |
| `src/runtime.rs` | Funciones WASM embebidas (heap con `memory.grow`, textos, listas, mapas, `bytes`) |
| `src/codegen.rs` | Generación de WebAssembly binario con `wasm-encoder` y sección `lux.permisos` |
| `src/ejecutor.rs` | Motor WASM integrado (`wasmi`) y puentes de host bajo capacidades |
| `src/main.rs` | CLI, auditor de binarios WASM, generador web y 22 pruebas automáticas |

---

## Pruebas

```bash
cargo test
```

La suite ejecuta **22 pruebas automáticas** que cubren compilación pura sin imports, auditoría de permisos, control de flujo, decimales, listas anidadas, estructuras, mapas, módulos multiarchivo, `bytes`, operadores de bits, `intentar/capturar/lanzar` y ejecución real sobre `wasmi`.

## Licencia

Ver [LICENSE](LICENSE).