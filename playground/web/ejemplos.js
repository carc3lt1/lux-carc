const LUX_EJEMPLOS = [
  {
    id: "hola",
    titulo: "1. Hola Lux en WASM",
    esperaCompilar: true,
    codigo: `pide consola

funcion saludar(nombre: texto) -> texto {
    retorna "Hola, " + nombre + " desde WebAssembly nativo"
}

sea version = "v5.6.0"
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
    titulo: "5. Sandbox: archivos virtuales (/datos)",
    esperaCompilar: true,
    codigo: `// Compila con 'pide archivos' pero el host lo bloquea por defecto.
// Activa 'Host WASM: archivos' (o pulsa el botón rápido) para leer el FS virtual.
pide consola
pide archivos "/datos"

sea contenido = leer_archivo("/datos/config.txt")
muestra "--- /datos/config.txt ---"
muestra contenido
`
  },
  {
    id: "interpolacion",
    titulo: "6. Interpolación y constantes fijo",
    esperaCompilar: true,
    codigo: `pide consola

fijo PROYECTO = "Lux"
fijo VERSION = "v5.6.0"
sea gotas = 1
sea latencia_ms = 640

muestra "\${PROYECTO} \${VERSION} en WebAssembly"
muestra "Espectro-NFC rápido: \${gotas} gota (~\${latencia_ms} ms)"
`
  },
  {
    id: "emulador_caps",
    titulo: "7. Emulador: tiempo, entorno y KV",
    esperaCompilar: true,
    codigo: `// Ejecuta capacidades del host emuladas 100 % en el navegador.
// Abre '⚙ Estado virtual' para ver cómo se actualiza el KV tras cada ejecución.
pide consola
pide tiempo
pide entorno "MODO"
pide estado

sea ahora = ahora_ms()
sea modo = var_entorno("MODO")
sea visitas = kv_incrementar("visitas", 1, 0)
estado_guardar("ultimo_modo", modo)

muestra "Modo del host: \${modo}"
muestra "Reloj virtual (ms): \${ahora}"
muestra "Ejecuciones en KV: \${visitas}"
muestra "Estado leído: " + estado_leer("ultimo_modo")
`
  },
  {
    id: "cronos_multiverso",
    titulo: "8. Lux Cronos: multiverso en WASM",
    esperaCompilar: true,
    codigo: `// Backtracking determinista en WebAssembly:
// busca dos números entre 1 y 9 cuya suma sea 12 y maximiza su producto.
pide consola
pide cronos

sea a = cronos_elegir(1, 9)
sea b = cronos_elegir(1, 9)

cronos_exigir(a < b)
cronos_exigir(a + b == 12)
cronos_puntuar(a * b)

muestra "Universo ganador #\${cronos_universo()}"
muestra "Solución óptima: a=\${a}, b=\${b} -> producto=\${a * b}"
`
  },
  {
    id: "pseint_cadenas",
    titulo: "9. PSeInt -> Lux: Cadenas de texto",
    esperaCompilar: true,
    codigo: `// Equivalente a 'Algoritmo CadenasDeTexto' en PSeInt
pide consola

sea pokemon = "Pikachu"
sea tamanio = longitud(pokemon)
sea prefijo = subcadena(pokemon, 0, 4)

muestra "Pokemon: " + pokemon
muestra "Longitud: " + a_texto(tamanio)
muestra "Primeras 4 letras: " + prefijo
muestra "Mayusculas: " + a_mayusculas(pokemon)
muestra "Contiene 'ka': " + a_texto(contiene_texto(pokemon, "ka"))
`
  },
  {
    id: "pseint_mayor3",
    titulo: "10. PSeInt -> Lux: Mayor de 3 números",
    esperaCompilar: true,
    codigo: `// Análisis clásico: encontrar el mayor entre tres números
pide consola

funcion mayor_de_tres(n1: entero, n2: entero, n3: entero) -> entero {
    sea mayor = n1
    si n2 > mayor {
        mayor = n2
    }
    si n3 > mayor {
        mayor = n3
    }
    retorna mayor
}

sea n1 = 854
sea n2 = 27
sea n3 = 987
sea resultado = mayor_de_tres(n1, n2, n3)

muestra "Numeros: \${n1}, \${n2}, \${n3}"
muestra "\${resultado} es el mayor"
`
  },
  {
    id: "pseint_reloj",
    titulo: "11. PSeInt -> Lux: Reloj 24 h (si + mientras)",
    esperaCompilar: true,
    codigo: `// Condicionales anidadas + ciclo 'mientras': paso por medianoche
pide consola

funcion dos_digitos(n: entero) -> texto {
    si n < 10 {
        retorna "0" + a_texto(n)
    } sino {
        retorna a_texto(n)
    }
}

sea hr = 23
sea min = 59
sea seg = 58
sea pasos = 0

mientras pasos < 4 {
    muestra dos_digitos(hr) + ":" + dos_digitos(min) + ":" + dos_digitos(seg)

    seg = seg + 1
    si seg == 60 {
        seg = 0
        min = min + 1
        si min == 60 {
            min = 0
            hr = hr + 1
            si hr == 24 {
                hr = 0
            }
        }
    }
    pasos = pasos + 1
}
`
  },
  {
    id: "teclado_intercambio",
    titulo: "12. Teclado interactivo: Intercambiar dos números",
    esperaCompilar: true,
    codigo: `// Prueba la consola interactiva inline (sin ventanas emergentes).
pide consola
pide teclado

muestra "Ingresa el valor del primer número:"
sea num1 = a_entero(leer())

muestra "Ingresa el valor del segundo número:"
sea num2 = a_entero(leer())

muestra "Antes   -> num1: \${num1}, num2: \${num2}"

sea aux = num1
num1 = num2
num2 = aux

muestra "Después -> num1: \${num1}, num2: \${num2}"
`
  }
];

if (typeof module !== "undefined" && module.exports) {
  module.exports = LUX_EJEMPLOS;
}
