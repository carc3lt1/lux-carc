# De PSeInt a Lux en 5 minutos

Si ya haces algoritmos en **PSeInt**, ya sabes programar en **Lux**. La diferencia es que Lux compila tu código español directo a **WebAssembly (WASM)** real —corre en el navegador sin instalar nada en **[lux.carc3lt.com](https://lux.carc3lt.com)** o en VS Code con la extensión `CARC3LT.lux-wasm`.

---

## 1. Tabla rápida de equivalencias

| Concepto | En PSeInt | En Lux |
| :--- | :--- | :--- |
| Inicio del programa | `Algoritmo Nombre` ... `FinAlgoritmo` | Escribes directo (agrega `pide consola` arriba si vas a imprimir) |
| Comentario | `// texto` | `// texto` |
| Variable | `Definir x Como Entero` / `x <- 10` | `sea x = 10` |
| Constante | *(no obligatorio)* | `fijo LIMITE = 60` |
| Mostrar en pantalla | `Escribir "Hola", nombre` | `muestra "Hola " + nombre` o `muestra "Hola ${nombre}"` |
| Condicional | `Si cond Entonces ... SiNo ... FinSi` | `si cond { ... } sino { ... }` |
| Operadores lógicos | `Y`, `O`, `NO` | `y`, `o`, `no` |
| Booleanos | `Verdadero`, `Falso` | `verdadero`, `falso` |
| Ciclo `Mientras` | `Mientras i <= 5 Hacer ... FinMientras` | `mientras i <= 5 { ... }` |
| Función | `Funcion r <- doble(n)` ... `FinFuncion` | `funcion doble(n: entero) -> entero { retorna n * 2 }` |
| Largo de un texto | `Longitud(cad)` | `longitud(cad)` |
| Subcadena | `Subcadena(cad, 0, 3)` | `subcadena(cad, 0, 4)` |
| Mayúsculas / Minúsculas | `Mayusculas(cad)` / `Minusculas(cad)` | `a_mayusculas(cad)` / `a_minusculas(cad)` |
| Número a texto | `ConvertirATexto(n)` | `a_texto(n)` |

---

## 2. Tres ejercicios clásicos (PSeInt vs. Lux)

Puedes abrir estos mismos tres ejemplos y ejecutarlos con un clic en **[lux.carc3lt.com](https://lux.carc3lt.com)** (opciones **9, 10 y 11** del selector).

### Ejercicio 1: Cadenas de texto

**En PSeInt:**
```pseint
Algoritmo CadenasDeTexto
    Definir pokemon Como Cadena
    Definir tamanio Como Entero
    pokemon <- "Pikachu"
    tamanio <- Longitud(pokemon)
    Escribir "Longitud: ", tamanio
FinAlgoritmo
```

**En Lux:**
```lux
pide consola

sea pokemon = "Pikachu"
sea tamanio = longitud(pokemon)
sea prefijo = subcadena(pokemon, 0, 4)

muestra "Pokemon: " + pokemon
muestra "Longitud: " + a_texto(tamanio)
muestra "Primeras 4 letras: " + prefijo
muestra "Mayusculas: " + a_mayusculas(pokemon)
muestra "Contiene 'ka': " + a_texto(contiene_texto(pokemon, "ka"))
```

### Ejercicio 2: El mayor de tres números

**En PSeInt:**
```pseint
Algoritmo MayorDeTres
    Definir n1, n2, n3, mayor Como Entero
    n1 <- 854; n2 <- 27; n3 <- 987
    mayor <- n1
    Si n2 > mayor Entonces mayor <- n2 FinSi
    Si n3 > mayor Entonces mayor <- n3 FinSi
    Escribir mayor, " es el mayor"
FinAlgoritmo
```

**En Lux (con función tipada):**
```lux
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

muestra "Numeros: ${n1}, ${n2}, ${n3}"
muestra "${resultado} es el mayor"
```

### Ejercicio 3: Reloj 24 h (condicionales anidadas + `mientras`)

**En PSeInt:**
```pseint
Algoritmo Reloj
    Definir hr, min, seg Como Entero
    hr <- 23; min <- 59; seg <- 58
    seg <- seg + 1
    Si seg == 60 Entonces
        seg <- 0
        min <- min + 1
        Si min == 60 Entonces
            min <- 0
            hr <- hr + 1
            Si hr == 24 Entonces hr <- 0 FinSi
        FinSi
    FinSi
    Escribir hr, ":", min, ":", seg
FinAlgoritmo
```

**En Lux (simulando 4 segundos de cambio de medianoche):**
```lux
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
```

---

## 3. ¿Por qué la primera línea dice `pide consola`?

En Lux ningún programa tiene permisos ocultos. Si un archivo quiere imprimir en pantalla, leer archivos o consultar el reloj, debe declararlo arriba con `pide`:

```lux
// error esperado: falta 'pide consola'
muestra "Esto se bloquea antes de compilar"
```

Si borras `pide consola`, el compilador detiene el programa antes de generar el binario `.wasm` y te explica exactamente qué permiso falta. Así pasas de practicar lógica en español a escribir binarios auditables en WebAssembly.

---

## Siguiente paso

- **Pruébalo en el navegador (incluso sin internet como PWA):** https://lux.carc3lt.com
- **Pruébalo en VS Code:** instala la extensión **`CARC3LT.lux-wasm`** desde el Marketplace (descarga el compilador automáticamente e incluye motor WASM offline).
