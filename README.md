[![CI](https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml/badge.svg)](https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml)

# Lux

Lenguaje de programación en español compilado directamente a **WebAssembly (WASI + Web)**, escrito en Rust.

A diferencia de los intérpretes tradicionales, Lux compila lógica, bucles, recursividad y manejo de memoria dinámica a instrucciones nativas de WebAssembly, aplicando **seguridad por capacidades (`pide`) en tiempo de compilación**.

## Características

- **Compilación real a WebAssembly:** genera binarios `.wasm` ligeros (~2 KB) con runtime propio en WASM (asignador de memoria lineal, cadenas dinámicas, conversiones y E/S WASI).
- **Sandbox por capacidades (`pide`):**
  - Un programa sin `pide` se compila con **0 imports del sistema operativo** (caja cerrada matemática).
  - `pide consola` habilita `muestra` e importa únicamente `wasi_snapshot_preview1.fd_write`.
  - `pide teclado` habilita `leer()` e importa únicamente `wasi_snapshot_preview1.fd_read`.
  - Cada binario incrusta la sección personalizada `lux.permisos`, auditable antes de ejecutarse con `inspeccionar`.
- **Tipado estático con inferencia:** `entero` (`i64`), `booleano`, `texto` y `vacio`, con errores claros en español indicando la línea exacta.
- **Control de flujo y funciones:** `si / sino si / sino`, `mientras`, `romper`, `continuar`, funciones recursivas y precedencia completa de operadores.
- **Multiplataforma:** los `.wasm` corren en Linux, Windows, macOS y Android (Termux) vía WASI (`wasmtime`, `wasmer`), o directamente en cualquier navegador con el modo `web`.

## Ejemplo rápido

```lux
pide consola
pide teclado

muestra "¿Cómo te llamas?"
sea nombre = leer()

muestra "¿Qué edad tienes?"
sea edad = a_entero(leer())

si edad >= 18 {
    muestra "Bienvenido, " + nombre
} sino {
    muestra "Hola " + nombre + ", te faltan " + (18 - edad) + " años."
}
```

## Uso

```bash
# Ejecutar pruebas del compilador
cargo test

# Compilar a WebAssembly nativo
cargo run --release -- compilar ejemplos/demo.lux salida.wasm
wasmtime salida.wasm

# Auditar seguridad del binario antes de ejecutarlo
cargo run --release -- inspeccionar salida.wasm

# Compilar un módulo puro (0 imports) y verificar su caja cerrada
cargo run --release -- compilar ejemplos/puro.lux puro.wasm
cargo run --release -- inspeccionar puro.wasm

# Exportar a HTML autocontenido (corre en cualquier navegador sin servidor)
cargo run --release -- web ejemplos/interactivo.lux
```

## Arquitectura

```text
src/
├── lux.pest        # Gramática PEG con precedencia de operadores
├── ast.rs          # Árbol de Sintaxis Abstracta (AST), tipos y capacidades
├── parser.rs       # Parser a AST con seguimiento de números de línea
├── verificador.rs  # Verificador de tipos, ámbitos y permisos `pide`
├── codegen.rs      # Generador de bytecode WebAssembly + runtime nativo
└── main.rs         # CLI, auditor binario WASM, exportador web y tests
```

## Licencia

MIT