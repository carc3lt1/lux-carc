const LUX_EJEMPLOS = [
  {
    id: "hola",
    titulo: "1. Hola Lux en WASM",
    esperaCompilar: true,
    codigo: `pide consola

funcion saludar(nombre: texto) -> texto {
    retorna "Hola, " + nombre + " desde WebAssembly nativo"
}

sea version = "v5.3.0"
muestra saludar("Lux " + version)
muestra "21 * 2 = " + a_texto(21 * 2)
`
  },
  {
    id: "puro",
    titulo: "2. Caja cerrada (0 imports)",
    esperaCompilar: true,
    codigo: `// Sin 'pide': el binario WASM resultante tiene 0 imports del SO.
funcion factorial(n: entero) -> entero {
    si n <= 1 {
        retorna 1
    }
    retorna n * factorial(n - 1)
}

sea resultado = factorial(10)
`
  },
  {
    id: "json",
    titulo: "3. Texto y JSON nativos",
    esperaCompilar: true,
    codigo: `pide consola

sea payload = "{\\"proyecto\\":\\"Lux\\",\\"pilares\\":[\\"espanol\\",\\"wasm\\",\\"sandbox\\"]}"
sea nombre = json_ruta(payload, "proyecto")
sea pilar = a_mayusculas(json_ruta(payload, "pilares.2"))

muestra "Proyecto: " + nombre
muestra "Pilar clave: " + pilar
muestra "Motor: " + reemplazar(recortar("  motor lux  "), "lux", "WASM")
`
  },
  {
    id: "sandbox_compilacion",
    titulo: "4. Sandbox: bloqueo en compilación",
    esperaCompilar: false,
    codigo: `// Intenta usar 'muestra' sin declarar 'pide consola'.
// El verificador de capacidades rechaza el código antes de emitir WASM.
muestra "Esto jamás llega a compilar"
`
  },
  {
    id: "sandbox_host",
    titulo: "5. Sandbox: auditoría y bloqueo del host",
    esperaCompilar: true,
    codigo: `// Declara acceso a archivos: compila y queda grabado en 'lux.permisos'
// y en la tabla real de imports WASM, pero el host web bloquea su ejecución.
pide consola
pide archivos "/datos"

sea contenido = leer_archivo("/datos/config.txt")
muestra contenido
`
  },
  {
    id: "interpolacion",
    titulo: "6. Interpolación y constantes fijo",
    esperaCompilar: true,
    codigo: `pide consola

fijo PROYECTO = "Lux"
fijo VERSION = "v5.3.0"
sea gotas = 1
sea latencia_ms = 640

muestra "\${PROYECTO} \${VERSION} en WebAssembly"
muestra "Espectro-NFC rápido: \${gotas} gota (~\${latencia_ms} ms)"
`
  }
];

if (typeof module !== "undefined" && module.exports) {
  module.exports = LUX_EJEMPLOS;
}
