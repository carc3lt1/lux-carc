const TIMEOUT_MS = 3000;

const ESTADO_HOST_INICIAL = {
  archivos: {
    "/datos/config.txt": "proyecto=Lux\nversion=5.3.0\nmodo=sandbox-virtual",
    "/datos/notas.txt": "Archivo virtual en RAM del Playground"
  },
  entorno: {
    MODO: "web-sandbox",
    USUARIO: "CARC3LT",
    VERSION_LUX: "5.3.0"
  },
  kv: {
    visitas: "0"
  }
};

const PALABRAS_CLAVE = new Set([
  "funcion", "retorna", "sea", "fijo", "si", "sino", "mientras", "para", "en",
  "coincidir", "intentar", "capturar", "lanzar", "estructura", "importar",
  "como", "muestra", "romper", "continuar", "y", "o", "no"
]);

const TIPOS_Y_LITERALES = new Set([
  "entero", "decimal", "texto", "booleano", "lista", "mapa", "bytes", "vacio",
  "verdadero", "falso", "nulo"
]);

const CAPACIDADES_LUX = new Set([
  "consola", "teclado", "archivos", "red", "tiempo", "entorno", "estado",
  "cronos", "cripto", "base_datos", "sistema", "kernel", "luxnet", "puente", "docker"
]);

const editor = document.getElementById("editor");
const editorCode = document.getElementById("editor-code");
const editorHighlight = document.getElementById("editor-highlight");
const editorGutter = document.getElementById("editor-gutter");
const cursorPosEl = document.getElementById("cursor-pos");
const selectEjemplo = document.getElementById("ejemplo-select");
const btnEjecutar = document.getElementById("btn-ejecutar");
const btnDescargar = document.getElementById("btn-descargar");
const btnCompartir = document.getElementById("btn-compartir");
const btnEstadoHost = document.getElementById("btn-estado-host");
const btnResetHost = document.getElementById("btn-reset-host");
const panelHost = document.getElementById("panel-host");
const hostArchivosEl = document.getElementById("host-archivos");
const hostEntornoEl = document.getElementById("host-entorno");
const hostKvEl = document.getElementById("host-kv");
const salidaEl = document.getElementById("salida");
const accionesRapidasEl = document.getElementById("acciones-rapidas");
const auditoriaEl = document.getElementById("auditoria");
const estadoEl = document.getElementById("estado");
const tiemposEl = document.getElementById("tiempos");
const estadoEjecucionEl = document.getElementById("estado-ejecucion");
const tamanoWasmEl = document.getElementById("tamano-wasm");
const subtituloEl = document.getElementById("subtitulo");

const permChecks = {
  consola: document.getElementById("perm-consola"),
  archivos: document.getElementById("perm-archivos"),
  tiempo: document.getElementById("perm-tiempo"),
  entorno: document.getElementById("perm-entorno"),
  estado: document.getElementById("perm-estado"),
  cronos: document.getElementById("perm-cronos")
};

let worker = null;
let reqId = 0;
let timerId = null;
let ultimoWasm = null;

function escaparHtml(s) {
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function resaltarCadenaLux(cadena) {
  let out = '<span class="tok-str">';
  let i = 0;
  while (i < cadena.length) {
    if (cadena[i] === "\\" && i + 1 < cadena.length) {
      out += escaparHtml(cadena.slice(i, i + 2));
      i += 2;
      continue;
    }
    if (cadena[i] === "$" && cadena[i + 1] === "{") {
      let j = i + 2;
      let prof = 1;
      while (j < cadena.length && prof > 0) {
        if (cadena[j] === "{") prof++;
        else if (cadena[j] === "}") prof--;
        j++;
      }
      out += '</span><span class="tok-interp">' + escaparHtml(cadena.slice(i, j)) + '</span><span class="tok-str">';
      i = j;
      continue;
    }
    out += escaparHtml(cadena[i]);
    i++;
  }
  return out + "</span>";
}

function resaltarLux(src) {
  let out = "";
  let i = 0;
  let trasPide = false;
  const n = src.length;

  while (i < n) {
    const ch = src[i];

    // Comentario de línea
    if (ch === "/" && src[i + 1] === "/") {
      let j = i + 2;
      while (j < n && src[j] !== "\n") j++;
      out += '<span class="tok-com">' + escaparHtml(src.slice(i, j)) + "</span>";
      i = j;
      trasPide = false;
      continue;
    }

    // Cadena con soporte de interpolación ${...}
    if (ch === '"') {
      let j = i + 1;
      while (j < n && src[j] !== '"') {
        if (src[j] === "\\" && j + 1 < n) j += 2;
        else j++;
      }
      if (j < n) j++;
      out += resaltarCadenaLux(src.slice(i, j));
      i = j;
      trasPide = false;
      continue;
    }

    // Números
    if (ch >= "0" && ch <= "9") {
      let j = i + 1;
      while (j < n && ((src[j] >= "0" && src[j] <= "9") || (src[j] === "." && src[j + 1] !== "."))) {
        j++;
      }
      out += '<span class="tok-num">' + escaparHtml(src.slice(i, j)) + "</span>";
      i = j;
      trasPide = false;
      continue;
    }

    // Identificadores / palabras clave (incluye acentos y ñ)
    if (/[A-Za-z_\u00C0-\u024F]/.test(ch)) {
      let j = i + 1;
      while (j < n && /[A-Za-z0-9_\u00C0-\u024F]/.test(src[j])) j++;
      const word = src.slice(i, j);
      let k = j;
      while (k < n && (src[k] === " " || src[k] === "\t")) k++;
      const esLlamada = src[k] === "(";

      if (word === "pide") {
        out += '<span class="tok-cap">pide</span>';
        trasPide = true;
      } else if (trasPide && CAPACIDADES_LUX.has(word)) {
        out += '<span class="tok-cap">' + escaparHtml(word) + "</span>";
        trasPide = false;
      } else if (PALABRAS_CLAVE.has(word)) {
        out += '<span class="tok-kw">' + escaparHtml(word) + "</span>";
        trasPide = false;
      } else if (TIPOS_Y_LITERALES.has(word)) {
        out += '<span class="tok-type">' + escaparHtml(word) + "</span>";
        trasPide = false;
      } else if (esLlamada) {
        out += '<span class="tok-fn">' + escaparHtml(word) + "</span>";
        trasPide = false;
      } else {
        out += escaparHtml(word);
        trasPide = false;
      }
      i = j;
      continue;
    }

    // Operadores compuestos
    const dos = src.slice(i, i + 2);
    if (dos === "->" || dos === "==" || dos === "!=" || dos === "<=" || dos === ">=" || dos === "&&" || dos === "||" || dos === "..") {
      out += '<span class="tok-op">' + escaparHtml(dos) + "</span>";
      i += 2;
      trasPide = false;
      continue;
    }

    if (ch === "\n") {
      trasPide = false;
    }
    out += escaparHtml(ch);
    i++;
  }

  return src.endsWith("\n") ? out + "\n" : out;
}

function actualizarEditorVisual() {
  const val = editor.value;
  editorCode.innerHTML = resaltarLux(val);
  const lineas = val.split("\n").length;
  let nums = "";
  for (let i = 1; i <= lineas; i++) {
    nums += (i === 1 ? "" : "\n") + i;
  }
  editorGutter.textContent = nums;
  sincronizarScroll();
  actualizarCursor();
}

function sincronizarScroll() {
  editorHighlight.scrollTop = editor.scrollTop;
  editorHighlight.scrollLeft = editor.scrollLeft;
  editorGutter.scrollTop = editor.scrollTop;
}

function actualizarCursor() {
  const pos = editor.selectionStart || 0;
  const antes = editor.value.slice(0, pos);
  const partes = antes.split("\n");
  const ln = partes.length;
  const col = partes[partes.length - 1].length + 1;
  cursorPosEl.textContent = `Ln ${ln}, Col ${col} · Ctrl+Enter`;
}

function cargarEstadoHostInicial() {
  hostArchivosEl.value = JSON.stringify(ESTADO_HOST_INICIAL.archivos, null, 2);
  hostEntornoEl.value = JSON.stringify(ESTADO_HOST_INICIAL.entorno, null, 2);
  hostKvEl.value = JSON.stringify(ESTADO_HOST_INICIAL.kv, null, 2);
}

function leerJsonObjeto(el, nombre) {
  const texto = el.value.trim();
  if (!texto) return {};
  const parsed = JSON.parse(texto);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`${nombre} debe ser un objeto JSON {"clave": "valor"}`);
  }
  const limpio = {};
  for (const [k, v] of Object.entries(parsed)) {
    limpio[String(k)] = String(v);
  }
  return limpio;
}

function leerEstadoHost() {
  return {
    archivos: leerJsonObjeto(hostArchivosEl, "Archivos virtuales"),
    entorno: leerJsonObjeto(hostEntornoEl, "Variables de entorno"),
    kv: leerJsonObjeto(hostKvEl, "Estado / KV")
  };
}

function sincronizarEstadoHostUI(estadoHost) {
  if (!estadoHost) return;
  if (estadoHost.archivos) hostArchivosEl.value = JSON.stringify(estadoHost.archivos, null, 2);
  if (estadoHost.kv) hostKvEl.value = JSON.stringify(estadoHost.kv, null, 2);
}

function inferirCapacidadesBloqueadas(importsBloqueados) {
  const caps = new Set();
  for (const imp of importsBloqueados || []) {
    if (imp === "wasi_snapshot_preview1.fd_write") caps.add("consola");
    else if (/_archivo$|_carpeta$|_bytes$/.test(imp)) caps.add("archivos");
    else if (imp === "lux.ahora_ms" || imp === "lux.dormir" || imp.startsWith("lux.tarea_")) caps.add("tiempo");
    else if (imp === "lux.var_entorno") caps.add("entorno");
    else if (imp.startsWith("lux.estado_") || imp.startsWith("lux.kv_") || imp.startsWith("lux.cola_") || imp === "lux.metricas_prometheus" || imp === "lux.recarga_pendiente") caps.add("estado");
    else if (imp.startsWith("lux.cronos_")) caps.add("cronos");
  }
  return [...caps];
}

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

function limpiarAccionesRapidas() {
  accionesRapidasEl.innerHTML = "";
  accionesRapidasEl.classList.add("hidden");
}

function renderizarAuditoria(meta, bloqueados, cronosResumen) {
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

  const cronosHtml = cronosResumen
    ? `<span class="meta-key">Cronos Web</span><span class="meta-val">${cronosResumen.universos} universos · ${cronosResumen.soluciones} válidas · ${cronosResumen.colapsos} colapsos</span>`
    : "";

  auditoriaEl.innerHTML = `
    ${badge}
    <div class="meta-grid">
      <span class="meta-key">lux.permisos</span>
      <span class="meta-val">${escaparHtml(meta.permisos_lux || "(ninguno)")}</span>
      <span class="meta-key">lux.firma</span>
      <span class="meta-val">${escaparHtml(meta.firma_lux || "(sin firma)")}</span>
      <span class="meta-key">Tamaño</span>
      <span class="meta-val">${meta.tamano} bytes</span>
      ${cronosHtml}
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
  limpiarAccionesRapidas();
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
      `El código compiló a WebAssembly (${res.meta.tamano} bytes), pero el sandbox del navegador bloqueó la ejecución porque requiere capacidades no concedidas por el host:\n\n${lista}\n\nActiva las capacidades correspondientes en la barra superior 'Host WASM' para emularlas en vivo.`,
      "warn"
    );
    const capsFaltantes = inferirCapacidadesBloqueadas(res.importsBloqueados);
    if (capsFaltantes.length > 0) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "btn-small btn-primary";
      btn.textContent = `🔓 Conceder ${capsFaltantes.join(" + ")} y re-ejecutar`;
      btn.addEventListener("click", () => {
        for (const c of capsFaltantes) {
          if (permChecks[c]) permChecks[c].checked = true;
        }
        ejecutar();
      });
      accionesRapidasEl.appendChild(btn);
      accionesRapidasEl.classList.remove("hidden");
    }
    renderizarAuditoria(res.meta, res.importsBloqueados);
    return;
  }

  sincronizarEstadoHostUI(res.estadoHost);
  renderizarAuditoria(res.meta, [], res.cronosResumen);

  if (res.runtimeError) {
    estadoEl.textContent = "Trampa / error en tiempo de ejecución WASM";
    estadoEjecucionEl.textContent = "Error WASM";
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
  let estadoHost;
  try {
    estadoHost = leerEstadoHost();
  } catch (err) {
    mostrarSalida(`Error en panel Estado virtual: ${err.message}`, "err");
    estadoEl.textContent = "JSON inválido en Estado virtual";
    return;
  }

  if (!worker) crearWorker();
  reqId += 1;
  const actual = reqId;
  btnEjecutar.disabled = true;
  limpiarAccionesRapidas();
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

  const permisos = {};
  for (const [k, el] of Object.entries(permChecks)) {
    permisos[k] = Boolean(el && el.checked);
  }

  worker.postMessage({
    id: actual,
    codigo: editor.value,
    permisos,
    estadoHost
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
    actualizarEditorVisual();
    ejecutar();
  }
});

for (const el of Object.values(permChecks)) {
  if (el) el.addEventListener("change", () => ejecutar());
}

btnEjecutar.addEventListener("click", () => ejecutar());

btnEstadoHost.addEventListener("click", () => {
  panelHost.classList.toggle("hidden");
});

btnResetHost.addEventListener("click", () => {
  cargarEstadoHostInicial();
  estadoEl.textContent = "Estado virtual reiniciado";
});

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

editor.addEventListener("input", actualizarEditorVisual);
editor.addEventListener("scroll", sincronizarScroll);
editor.addEventListener("click", actualizarCursor);
editor.addEventListener("keyup", actualizarCursor);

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
    actualizarEditorVisual();
  }
});

cargarEstadoHostInicial();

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

actualizarEditorVisual();
crearWorker();
ejecutar();
