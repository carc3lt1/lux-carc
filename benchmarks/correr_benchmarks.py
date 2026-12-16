#!/usr/bin/env python3
"""Suite reproducible de benchmarks para Lux frente a runtimes instalados."""

import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPETICIONES = 7

MEDIDOR_C = r"""
#define _GNU_SOURCE
#define _DARWIN_C_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    pid_t pid = fork();
    if (pid < 0) return 3;
    if (pid == 0) {
        int fd = open("/dev/null", O_WRONLY);
        if (fd >= 0) {
            dup2(fd, STDOUT_FILENO);
            dup2(fd, STDERR_FILENO);
            if (fd > 2) close(fd);
        }
        execvp(argv[1], &argv[1]);
        _exit(127);
    }
    int status = 0;
    struct rusage ru;
    if (wait4(pid, &status, 0, &ru) < 0) return 4;
    clock_gettime(CLOCK_MONOTONIC, &t1);
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) return 5;
    double ms = (t1.tv_sec - t0.tv_sec) * 1000.0 + (t1.tv_nsec - t0.tv_nsec) / 1e6;
    printf("%.3f %ld\n", ms, (long)ru.ru_maxrss);
    return 0;
}
"""


def localizar_lux() -> Path:
    candidatos = [
        os.environ.get("LUX_BIN"),
        str(ROOT / "target/release/lux"),
        shutil.which("lux"),
    ]
    for c in candidatos:
        if c and Path(c).is_file():
            return Path(c).resolve()
    raise FileNotFoundError("No se encontró el binario release de lux (ejecuta 'cargo build --release').")


def compilar_medidor(tmp_dir: Path) -> Path | None:
    cc = shutil.which("cc") or shutil.which("clang") or shutil.which("gcc")
    if not cc:
        return None
    src = tmp_dir / "medidor.c"
    exe = tmp_dir / "medidor"
    src.write_text(MEDIDOR_C, encoding="utf-8")
    r = subprocess.run([cc, "-O2", str(src), "-o", str(exe)], capture_output=True, text=True)
    return exe if r.returncode == 0 else None


def rss_a_mib(ru_maxrss: int) -> float:
    if sys.platform == "darwin":
        return ru_maxrss / (1024.0 * 1024.0)
    return ru_maxrss / 1024.0


def medir_comando(
    cmd: list[str],
    cwd: Path,
    medidor: Path | None,
    esperado: str | None = None,
    runs: int = REPETICIONES,
) -> dict:
    tiempos_ms = []
    rss_mib = []

    cal = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, check=True)
    if esperado is not None:
        salida = cal.stdout.strip()
        if salida != esperado:
            raise AssertionError(f"Salida inesperada para {cmd}: '{salida}' != '{esperado}'")

    for _ in range(runs):
        if medidor is not None:
            r = subprocess.run([str(medidor), *cmd], cwd=cwd, capture_output=True, text=True, check=True)
            ms_str, rss_str = r.stdout.strip().split()
            tiempos_ms.append(float(ms_str))
            rss_mib.append(rss_a_mib(int(rss_str)))
        else:
            t0 = time.perf_counter()
            proc = subprocess.Popen(cmd, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            _, status, rusage = os.wait4(proc.pid, 0)
            elapsed_ms = (time.perf_counter() - t0) * 1000.0
            if not os.WIFEXITED(status) or os.WEXITSTATUS(status) != 0:
                raise RuntimeError(f"Falló {cmd} (status={status})")
            tiempos_ms.append(elapsed_ms)
            rss_mib.append(rss_a_mib(rusage.ru_maxrss))

    return {
        "tiempo_ms_mediana": round(statistics.median(tiempos_ms), 2),
        "tiempo_ms_min": round(min(tiempos_ms), 2),
        "rss_mib_mediana": round(statistics.median(rss_mib), 2),
    }


def version_cmd(cmd: list[str]) -> str:
    out = subprocess.run(cmd, capture_output=True, text=True, check=False)
    linea = (out.stdout or out.stderr).strip().splitlines()
    return linea[0] if linea else "?"


def main() -> int:
    lux_bin = localizar_lux()
    py_bin = shutil.which("python3")
    node_bin = shutil.which("node")

    with tempfile.TemporaryDirectory(prefix="lux-bench-") as tmp:
        tmp_dir = Path(tmp)
        medidor = compilar_medidor(tmp_dir)
        metodo_rss = "medidor nativo en C (fork + execvp + wait4)" if medidor else "Python Popen + wait4"

        hola_lux = tmp_dir / "hola.lux"
        hola_lux.write_text('pide consola\nmuestra "hola"\n', encoding="utf-8")
        hola_py = tmp_dir / "hola.py"
        hola_py.write_text('print("hola")\n', encoding="utf-8")
        hola_js = tmp_dir / "hola.js"
        hola_js.write_text('console.log("hola");\n', encoding="utf-8")

        fib_lux = tmp_dir / "fib.lux"
        fib_lux.write_text(
            "pide consola\n"
            "funcion fib(n: entero) -> entero {\n"
            "    si n <= 1 { retorna n }\n"
            "    retorna fib(n - 1) + fib(n - 2)\n"
            "}\n"
            "muestra a_texto(fib(25))\n",
            encoding="utf-8",
        )
        fib_py = tmp_dir / "fib.py"
        fib_py.write_text(
            "def fib(n):\n"
            "    return n if n <= 1 else fib(n - 1) + fib(n - 2)\n"
            "print(fib(25))\n",
            encoding="utf-8",
        )
        fib_js = tmp_dir / "fib.js"
        fib_js.write_text(
            "function fib(n) { return n <= 1 ? n : fib(n - 1) + fib(n - 2); }\n"
            "console.log(fib(25));\n",
            encoding="utf-8",
        )

        suma_lux = tmp_dir / "suma.lux"
        suma_lux.write_text(
            "pide consola\n"
            "sea total: entero = 0\n"
            "sea i: entero = 0\n"
            "mientras i < 1000000 {\n"
            "    total = total + i\n"
            "    i = i + 1\n"
            "}\n"
            "muestra a_texto(total)\n",
            encoding="utf-8",
        )
        suma_py = tmp_dir / "suma.py"
        suma_py.write_text(
            "total = 0\n"
            "i = 0\n"
            "while i < 1000000:\n"
            "    total += i\n"
            "    i += 1\n"
            "print(total)\n",
            encoding="utf-8",
        )
        suma_js = tmp_dir / "suma.js"
        suma_js.write_text(
            "let total = 0;\n"
            "for (let i = 0; i < 1000000; i++) total += i;\n"
            "console.log(total);\n",
            encoding="utf-8",
        )

        hola_wasm = tmp_dir / "hola.wasm"
        fib_wasm = tmp_dir / "fib.wasm"
        suma_wasm = tmp_dir / "suma.wasm"

        comp_hola = medir_comando([str(lux_bin), "compilar", str(hola_lux)], tmp_dir, medidor)
        (tmp_dir / "salida.wasm").rename(hola_wasm)
        comp_fib = medir_comando([str(lux_bin), "compilar", str(fib_lux)], tmp_dir, medidor)
        (tmp_dir / "salida.wasm").rename(fib_wasm)
        comp_suma = medir_comando([str(lux_bin), "compilar", str(suma_lux)], tmp_dir, medidor)
        (tmp_dir / "salida.wasm").rename(suma_wasm)

        filas = []

        def registrar(nombre: str, cmd_hola, cmd_fib, cmd_suma):
            r_hola = medir_comando(cmd_hola, tmp_dir, medidor, esperado="hola")
            r_fib = medir_comando(cmd_fib, tmp_dir, medidor, esperado="75025")
            r_suma = medir_comando(cmd_suma, tmp_dir, medidor, esperado="499999500000")
            filas.append({
                "runtime": nombre,
                "hola": r_hola,
                "fib25": r_fib,
                "suma_1m": r_suma,
            })

        registrar(
            "Lux (`.wasm` precompilado)",
            [str(lux_bin), "ejecutar", str(hola_wasm)],
            [str(lux_bin), "ejecutar", str(fib_wasm)],
            [str(lux_bin), "ejecutar", str(suma_wasm)],
        )
        registrar(
            "Lux (compilar + ejecutar `.lux`)",
            [str(lux_bin), "ejecutar", str(hola_lux)],
            [str(lux_bin), "ejecutar", str(fib_lux)],
            [str(lux_bin), "ejecutar", str(suma_lux)],
        )
        if py_bin:
            registrar(
                version_cmd([py_bin, "--version"]),
                [py_bin, str(hola_py)],
                [py_bin, str(fib_py)],
                [py_bin, str(suma_py)],
            )
        if node_bin:
            registrar(
                f"Node.js {version_cmd([node_bin, '--version'])}",
                [node_bin, str(hola_js)],
                [node_bin, str(fib_js)],
                [node_bin, str(suma_js)],
            )

        resumen = {
            "entorno": {
                "arquitectura": platform.machine(),
                "sistema": platform.system(),
                "metodo_rss": metodo_rss,
                "repeticiones": REPETICIONES,
                "lux_bin_bytes": lux_bin.stat().st_size,
                "lux_bin_mib": round(lux_bin.stat().st_size / (1024.0 * 1024.0), 2),
                "hola_wasm_bytes": hola_wasm.stat().st_size,
                "fib_wasm_bytes": fib_wasm.stat().st_size,
                "suma_wasm_bytes": suma_wasm.stat().st_size,
                "compilar_hola_ms": comp_hola["tiempo_ms_mediana"],
                "compilar_fib_ms": comp_fib["tiempo_ms_mediana"],
                "compilar_suma_ms": comp_suma["tiempo_ms_mediana"],
            },
            "resultados": filas,
        }

        out_json = ROOT / "benchmarks/resultados.json"
        out_json.write_text(json.dumps(resumen, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

        print(f"Entorno: {resumen['entorno']['sistema']} ({resumen['entorno']['arquitectura']}) — {metodo_rss} — mediana de {REPETICIONES} corridas")
        print(f"Binario lux (release strip+lto): {resumen['entorno']['lux_bin_mib']} MiB ({resumen['entorno']['lux_bin_bytes']} bytes)")
        print(
            f"Artefactos WASM: hola.wasm={resumen['entorno']['hola_wasm_bytes']} B "
            f"({resumen['entorno']['compilar_hola_ms']} ms) | "
            f"fib.wasm={resumen['entorno']['fib_wasm_bytes']} B "
            f"({resumen['entorno']['compilar_fib_ms']} ms) | "
            f"suma.wasm={resumen['entorno']['suma_wasm_bytes']} B "
            f"({resumen['entorno']['compilar_suma_ms']} ms)\n"
        )
        print("| Runtime | Arranque frío (`hola`) | RAM pico (`hola`) | `fib(25)` | Bucle 1M (`suma`) | RAM pico (cómputo) |")
        print("| --- | ---: | ---: | ---: | ---: | ---: |")
        for f in filas:
            ram_comp = max(f["fib25"]["rss_mib_mediana"], f["suma_1m"]["rss_mib_mediana"])
            print(
                f"| {f['runtime']} | {f['hola']['tiempo_ms_mediana']} ms | {f['hola']['rss_mib_mediana']} MiB | "
                f"{f['fib25']['tiempo_ms_mediana']} ms | {f['suma_1m']['tiempo_ms_mediana']} ms | {ram_comp} MiB |"
            )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
