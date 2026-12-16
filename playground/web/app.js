const TIMEOUT_MS = 3000;

const editor = document.getElementById("editor");
const selectEjemplo = document.getElementById("ejemplo-select");
const permConsola = document.getElementById("perm-consola");
const btnEjecutar = document.getElementById("btn-ejecutar");
const btnDescargar = document.getElementById("btn-descargar");
const btnCompartir = document.getElementById("btn-compartir");
const salidaEl = document.getElementById("salida");
const auditoriaEl = document.getElementById("auditoria");
const estadoEl = document.getElementById("estado");
const tiemposEl = document.getElementById("tiempos");
const estadoEjecucionEl = document.getElementById("estado-ejecucion");
const tamanoWasmEl = document.getElementById("tamano-wasm");
const subtituloEl = document.getElementById("subtitulo");

let worker = null;
let reqId = 0;
let timerId = null;
let ultimoWasm = null;

function crearWorker() {
  if (worker) worker.terminate();
  worker = new Worker("worker.js");
  worker.onmessage = (ev) => manejarRespuesta(ev.data);
  worker.onerror = (ev) => {
    limpiarTimer();
    btnEjecutar.disabled = false;
    estadoEl.textContent = "Error del Worker";
    mostrarSalida(`Error interno del Worker: ${ev.message}`, "err");
  };
}

function limpiarTimer() {
  if (timerId !== null) {
    clearTimeout(timerId);
    timerId = null;
  }
}

function mostrarSalida(texto, clase) {
  salidaEl.textContent = texto;
  salidaEl.className = `output ${clase}`;
}

function escaparHtml(s) {
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function renderizarAuditoria(meta, bloqueados) {
  if (!meta) {
    auditoriaEl.innerHTML = `<span class="meta-key">Sin binario generado.</span>`;
    tamanoWasmEl.textContent = "";
    return;
  }

  if (meta.version) {
    subtituloEl.textContent = `Compilador Lux v${meta.version} en WebAssembly · Sandbox por capacidades`;
  }

  if (!meta.ok) {
    tamanoWasmEl.textContent = "0 bytes";
    auditoriaEl.innerHTML = `
      <span class="badge badge-block">✖ Bloqueado en compilación</span>
      <span class="meta-key">El compilador rechazó el programa antes de emitir WebAssembly.</span>
    `;
    return;
  }

  const imports = meta.imports || [];
  const exports = meta.exports || [];
  const bloqSet = new Set(bloqueados || []);

  tamanoWasmEl.textContent = `${meta.tamano} bytes`;

  let badge;
  if (bloqSet.size > 0) {
    badge = `<span class="badge badge-block">⛔ Bloqueado por el host (${bloqSet.size} import${bloqSet.size > 1 ? "s" : ""} sin permiso)</span>`;
  } else if (imports.length === 0) {
    badge = `<span class="badge badge-safe">🔒 0 imports · 100 % caja cerrada</span>`;
  } else {
    badge = `<span class="badge badge-caps">⚡ ${imports.length} import${imports.length > 1 ? "s" : ""} auditado${imports.length > 1 ? "s" : ""}</span>`;
  }

  const importsHtml = imports.length === 0
    ? `<span class="meta-key">Ninguno (sin acceso al sistema ni a consola)</span>`
    : `<div class="chip-list">${imports.map((i) => `<span class="chip${bloqSet.has(i) ? " blocked" : ""}">${escaparHtml(i)}</span>`).join("")}</div>`;

  const exportsHtml = exports.length === 0
    ? `<span class="meta-key">Ninguno</span>`
    : `<div class="chip-list">${exports.map((e) => `<span class="chip">${escaparHtml(e)}</span>`).join("")}</div>`;

  auditoriaEl.innerHTML = `
    ${badge}
    <div class="meta-grid">
      <span class="meta-key">lux.permisos</span>
      <span class="meta-val">${escaparHtml(meta.permisos_lux || "(ninguno)")}</span>
      <span class="meta-key">lux.firma</span>
      <span class="meta-val">${escaparHtml(meta.firma_lux || "(sin firma)")}</span>
      <span class="meta-key">Tamaño</span>
      <span class="meta-val">${meta.tamano} bytes</span>
    </div>
    <div>
      <div class="meta-key" style="margin-bottom:5px;">Imports reales del módulo</div>
      ${importsHtml}
    </div>
    <div>
      <div class="meta-key" style="margin-bottom:5px;">Exports del módulo</div>
      ${exportsHtml}
    </div>
  `;
}

function manejarRespuesta(res) {
  if (res.id !== reqId) return;
  limpiarTimer();
  btnEjecutar.disabled = false;

  if (res.fatal) {
    ultimoWasm = null;
    btnDescargar.disabled = true;
    estadoEl.textContent = "Error fatal";
    estadoEjecucionEl.textContent = "";
    mostrarSalida(res.fatal, "err");
    renderizarAuditoria(null);
    return;
  }

  tiemposEl.textContent = `Compilación: ${res.tCompilaMs} ms` +
    (res.ejecutado ? ` · Ejecución: ${res.tEjecutaMs} ms` : "");

  if (!res.ok) {
    ultimoWasm = null;
    btnDescargar.disabled = true;
    estadoEl.textContent = "Error de compilación / verificación";
    estadoEjecucionEl.textContent = "Bloqueado";
    mostrarSalida(res.meta.error || "Error desconocido", "err");
    renderizarAuditoria(res.meta);
    return;
  }

  ultimoWasm = res.wasmBytes;
  btnDescargar.disabled = false;

  if (res.bloqueadoPorHost) {
    estadoEl.textContent = "Compilado · Ejecución denegada por el sandbox del host";
    estadoEjecucionEl.textContent = "Denegado por host";
    const lista = res.importsBloqueados.map((i) => `  - ${i}`).join("\n");
    mostrarSalida(
      `El código compiló a WebAssembly (${res.meta.tamano} bytes), pero el sandbox del navegador bloqueó la ejecución porque requiere capacidades no concedidas por el host:\n\n${lista}\n\nRevisa el panel de Auditoría WASM para ver exactamente qué declara 'lux.permisos' y qué importa el binario.`,
      "warn"
    );
    renderizarAuditoria(res.meta, res.importsBloqueados);
    return;
  }

  renderizarAuditoria(res.meta);

  if (res.runtimeError) {
    estadoEl.textContent = "Trampa en tiempo de ejecución WASM";
    estadoEjecucionEl.textContent = "Trap WASM";
    const prefijo = res.stdout ? `${res.stdout}\n---\n` : "";
    mostrarSalida(`${prefijo}Error en ejecución WASM: ${res.runtimeError}`, "err");
    return;
  }

  estadoEl.textContent = "Compilado y ejecutado en WebAssembly";
  estadoEjecucionEl.textContent = "OK";
  let texto = res.stdout;
  if (!texto) {
    texto = "(Ejecutado con éxito sin salida por consola)";
  } else if (res.truncado) {
    texto += "\n[Salida truncada a 64 KiB]";
  }
  mostrarSalida(texto, "ok");
}

function ejecutar() {
  if (!worker) crearWorker();
  reqId += 1;
  const actual = reqId;
  btnEjecutar.disabled = true;
  estadoEl.textContent = "Compilando en WebAssembly...";
  estadoEjecucionEl.textContent = "";

  limpiarTimer();
  timerId = setTimeout(() => {
    if (actual !== reqId) return;
    crearWorker();
    btnEjecutar.disabled = false;
    estadoEl.textContent = "Tiempo agotado";
    estadoEjecucionEl.textContent = "Timeout";
    mostrarSalida(
      `Ejecución detenida: superó el límite de ${TIMEOUT_MS} ms (posible bucle infinito).`,
      "err"
    );
  }, TIMEOUT_MS);

  worker.postMessage({
    id: actual,
    codigo: editor.value,
    permitirConsola: permConsola.checked
  });
}

function aBase64Url(str) {
  const bytes = new TextEncoder().encode(str);
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function desdeBase64Url(b64) {
  const norm = b64.replace(/-/g, "+").replace(/_/g, "/");
  const pad = norm + "=".repeat((4 - (norm.length % 4)) % 4);
  const bin = atob(pad);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new TextDecoder().decode(bytes);
}

// Inicializar selector de ejemplos
for (const ej of LUX_EJEMPLOS) {
  const opt = document.createElement("option");
  opt.value = ej.id;
  opt.textContent = ej.titulo;
  selectEjemplo.appendChild(opt);
}

selectEjemplo.addEventListener("change", () => {
  const ej = LUX_EJEMPLOS.find((e) => e.id === selectEjemplo.value);
  if (ej) {
    editor.value = ej.codigo;
    ejecutar();
  }
});

permConsola.addEventListener("change", () => ejecutar());
btnEjecutar.addEventListener("click", () => ejecutar());

btnDescargar.addEventListener("click", () => {
  if (!ultimoWasm) return;
  const blob = new Blob([ultimoWasm], { type: "application/wasm" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = "programa.wasm";
  a.click();
  URL.revokeObjectURL(url);
});

btnCompartir.addEventListener("click", async () => {
  const hash = `#code=${aBase64Url(editor.value)}`;
  history.replaceState(null, "", hash);
  const url = location.href;
  try {
    await navigator.clipboard.writeText(url);
    estadoEl.textContent = "Enlace copiado al portapapeles";
  } catch {
    estadoEl.textContent = "Enlace actualizado en la barra de dirección";
  }
});

editor.addEventListener("keydown", (ev) => {
  if ((ev.ctrlKey || ev.metaKey) && ev.key === "Enter") {
    ev.preventDefault();
    ejecutar();
  } else if (ev.key === "Tab") {
    ev.preventDefault();
    const s = editor.selectionStart;
    const e = editor.selectionEnd;
    editor.value = editor.value.slice(0, s) + "    " + editor.value.slice(e);
    editor.selectionStart = editor.selectionEnd = s + 4;
  }
});

// Cargar snippet desde URL o primer ejemplo
const matchHash = location.hash.match(/^#code=([A-Za-z0-9_-]+)$/);
if (matchHash) {
  try {
    editor.value = desdeBase64Url(matchHash[1]);
  } catch {
    editor.value = LUX_EJEMPLOS[0].codigo;
  }
} else {
  editor.value = LUX_EJEMPLOS[0].codigo;
}

crearWorker();
ejecutar();
