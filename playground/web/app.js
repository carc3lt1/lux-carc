const TIMEOUT_MS = 3000;

const ESTADO_HOST_INICIAL = {
  stdin: "",
  args: ["--modo", "playground"],
  archivos: {
    "/datos/config.txt": "proyecto=Lux\nversion=5.7.0\nmodo=sandbox-virtual",
    "/datos/notas.txt": "Archivo virtual en RAM del Playground"
  },
  entorno: {
    MODO: "web-sandbox",
    USUARIO: "CARC3LT",
    VERSION_LUX: "5.7.0"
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
const btnEjecutarInline = document.getElementById("btn-ejecutar-inline");
const btnNuevo = document.getElementById("btn-nuevo");
const btnGuardarLux = document.getElementById("btn-guardar-lux");
const luxFileInput = document.getElementById("lux-file-input");
const nombreArchivoEl = document.getElementById("nombre-archivo");
const btnDescargar = document.getElementById("btn-descargar");
const btnCompartir = document.getElementById("btn-compartir");
const btnEstadoHost = document.getElementById("btn-estado-host");
const btnSintaxis = document.getElementById("btn-sintaxis");
const btnCerrarSintaxis = document.getElementById("btn-cerrar-sintaxis");
const btnResetHost = document.getElementById("btn-reset-host");
const panelHost = document.getElementById("panel-host");
const panelSintaxis = document.getElementById("panel-sintaxis");
const sintaxisBuscarEl = document.getElementById("sintaxis-buscar");
const sintaxisGridEl = document.getElementById("sintaxis-grid");
const terminalStdinBar = document.getElementById("terminal-stdin-bar");
const terminalStdinBadge = document.getElementById("terminal-stdin-badge");
const terminalStdinPrompt = document.getElementById("terminal-stdin-prompt");
const terminalStdinInput = document.getElementById("terminal-stdin-input");
const btnStdinEof = document.getElementById("btn-stdin-eof");
const hostStdinEl = document.getElementById("host-stdin");
const hostArgsEl = document.getElementById("host-args");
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
  teclado: document.getElementById("perm-teclado"),
  archivos: document.getElementById("perm-archivos"),
  tiempo: document.getElementById("perm-tiempo"),
  entorno: document.getElementById("perm-entorno"),
  estado: document.getElementById("perm-estado"),
  cronos: document.getElementById("perm-cronos"),
  cripto: document.getElementById("perm-cripto"),
  sistema: document.getElementById("perm-sistema")
};

const MAX_LECTURAS_INTERACTIVAS = 64;
let worker = null;
let reqId = 0;
let timerId = null;
let ultimoWasm = null;
let ejecucionActiva = null;
let esperaEntradaSesion = null;

const SINTAXIS_RAPIDA = [
  {
    titulo: "Declarar permisos (pide)",
    tag: "seguridad",
    claves: "pide permisos consola teclado archivos cripto cronos sandbox agrupado",
    codigo: `pide consola, teclado, cripto`
  },
  {
    titulo: "Variables, constantes e interpolación",
    tag: "básico",
    claves: "sea fijo variable constante texto interpolacion muestra",
    codigo: `fijo PROYECTO = "Lux"
sea contador = 10
muestra "\${PROYECTO} -> \${contador}"`
  },
  {
    titulo: "Leer teclado con mensaje",
    tag: "teclado",
    claves: "leer leer_entero leer_decimal teclado stdin prompt input muestra",
    codigo: `sea nombre = leer("Tu nombre:")
sea edad = leer_entero("Tu edad:")
muestra "Hola", nombre, "| Próximo año:", edad + 1`
  },
  {
    titulo: "Tubería |> y muestra múltiple",
    tag: "ergonomía",
    claves: "tuberia pipe |> encadenar muestra varios argumentos texto",
    codigo: `sea limpio = "  hola lux  " |> recortar |> a_mayusculas |> reemplazar("LUX", "WASM")
muestra "Resultado:", limpio, "| Largo:", longitud(limpio)`
  },
  {
    titulo: "Condicional si / sino",
    tag: "flujo",
    claves: "si sino if else condicion comparar",
    codigo: `si nota >= 60 {
    muestra "Aprobado"
} sino {
    muestra "Pendiente"
}`
  },
  {
    titulo: "Bucle mientras",
    tag: "flujo",
    claves: "mientras while ciclo bucle iterar romper continuar",
    codigo: `sea i = 1
mientras i <= 5 {
    muestra "Paso \${i}"
    i = i + 1
}`
  },
  {
    titulo: "Función tipada",
    tag: "funciones",
    claves: "funcion retorna entero texto decimal booleano parametro",
    codigo: `funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}`
  },
  {
    titulo: "Texto y JSON nativos",
    tag: "texto/json",
    claves: "json_ruta recortar a_mayusculas reemplazar longitud subcadena",
    codigo: `sea txt = a_mayusculas(recortar("  lux  "))
sea ok = json_ruta("{\\"ok\\":\\"si\\"}", "ok")
muestra "\${txt} | ok=\${ok}"`
  },
  {
    titulo: "Errores: intentar / capturar",
    tag: "errores",
    claves: "intentar capturar lanzar try catch excepcion error",
    codigo: `intentar {
    lanzar "Dato inválido"
} capturar e {
    muestra "Error: " + e
}`
  },
  {
    titulo: "Criptografía en navegador",
    tag: "cripto",
    claves: "cripto sha256 hmac_sha256 base64 uuid_v4 comparar_constante",
    codigo: `pide consola
pide cripto
muestra sha256("hola lux")
muestra uuid_v4()`
  },
  {
    titulo: "Lux Cronos (multiverso)",
    tag: "cronos",
    claves: "cronos cronos_elegir cronos_exigir cronos_puntuar backtracking",
    codigo: `pide consola
pide cronos
sea x = cronos_elegir(1, 9)
cronos_exigir(x * x == 49)
muestra "Solución: x = \${x}"`
  }
];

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

function fijarEjecucionEnCurso(activo) {
  if (btnEjecutar) btnEjecutar.disabled = Boolean(activo);
  if (btnEjecutarInline) btnEjecutarInline.disabled = Boolean(activo);
}

function actualizarCursor() {
  const pos = editor.selectionStart || 0;
  const antes = editor.value.slice(0, pos);
  const partes = antes.split("\n");
  const ln = partes.length;
  const col = partes[partes.length - 1].length + 1;
  const sufijo = window.innerWidth <= 860 ? "" : " · Ctrl+Enter";
  cursorPosEl.textContent = `Ln ${ln}, Col ${col}${sufijo}`;
}

function cargarEstadoHostInicial() {
  if (hostStdinEl) hostStdinEl.value = ESTADO_HOST_INICIAL.stdin;
  if (hostArgsEl) hostArgsEl.value = JSON.stringify(ESTADO_HOST_INICIAL.args, null, 2);
  hostArchivosEl.value = JSON.stringify(ESTADO_HOST_INICIAL.archivos, null, 2);
  hostEntornoEl.value = JSON.stringify(ESTADO_HOST_INICIAL.entorno, null, 2);
  hostKvEl.value = JSON.stringify(ESTADO_HOST_INICIAL.kv, null, 2);
}

function leerJsonLista(el, nombre) {
  if (!el) return [];
  const texto = el.value.trim();
  if (!texto) return [];
  const parsed = JSON.parse(texto);
  if (!Array.isArray(parsed)) {
    throw new Error(`${nombre} debe ser una lista JSON ["arg1", "arg2"]`);
  }
  return parsed.map((v) => String(v));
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
    stdin: hostStdinEl ? hostStdinEl.value : "",
    args: leerJsonLista(hostArgsEl, "Argumentos CLI"),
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

function clasificarCapacidadesBloqueadas(importsBloqueados) {
  const emulables = new Set();
  const nativas = new Set();
  for (const imp of importsBloqueados || []) {
    if (imp === "wasi_snapshot_preview1.fd_write") emulables.add("consola");
    else if (imp === "wasi_snapshot_preview1.fd_read") emulables.add("teclado");
    else if (
      imp === "lux.sha256" || imp === "lux.sha256_bytes" ||
      imp === "lux.hmac_sha256" || imp === "lux.hmac_sha256_bytes" ||
      imp.startsWith("lux.hex_") || imp.startsWith("lux.base64") ||
      imp === "lux.aleatorio_bytes" || imp === "lux.uuid_v4" || imp === "lux.comparar_constante"
    ) emulables.add("cripto");
    else if (imp === "lux.argumentos" || imp === "lux.ejecutar_comando" || imp === "lux.ejecutar_shell") emulables.add("sistema");
    else if (/_archivo$|_carpeta$|^lux\.(leer|escribir)_bytes$/.test(imp)) emulables.add("archivos");
    else if (imp === "lux.ahora_ms" || imp === "lux.dormir" || imp.startsWith("lux.tarea_")) emulables.add("tiempo");
    else if (imp === "lux.var_entorno") emulables.add("entorno");
    else if (imp.startsWith("lux.estado_") || imp.startsWith("lux.kv_") || imp.startsWith("lux.cola_") || imp === "lux.metricas_prometheus" || imp === "lux.recarga_pendiente") emulables.add("estado");
    else if (imp.startsWith("lux.cronos_")) emulables.add("cronos");
    else if (imp.startsWith("lux.db_")) nativas.add("base_datos");
    else if (imp.startsWith("lux.kernel_")) nativas.add("kernel");
    else if (imp.startsWith("lux.luxnet_") || imp.startsWith("lux.sala_")) nativas.add("luxnet");
    else if (imp.startsWith("lux.puente_")) nativas.add("puente");
    else if (imp.startsWith("lux.docker_")) nativas.add("docker");
    else nativas.add("red / nativo");
  }
  return { emulables: [...emulables], nativas: [...nativas] };
}

function crearWorker() {
  if (worker) worker.terminate();
  worker = new Worker("worker.js?v=5.7.0");
  worker.onmessage = (ev) => {
    const d = ev.data || {};
    if (d.accion === "espectro-res") {
      manejarResultadoEspectro(d);
    } else if (d.accion === "espectro-emitido") {
      manejarAudioEmitido(d);
    } else {
      manejarRespuesta(d);
    }
  };
  worker.onerror = (ev) => {
    limpiarTimer();
    fijarEjecucionEnCurso(false);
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

function ocultarTerminalEntrada() {
  esperaEntradaSesion = null;
  if (!terminalStdinBar) return;
  terminalStdinBar.classList.add("hidden");
  if (terminalStdinInput) terminalStdinInput.value = "";
}

function mostrarTerminalEntrada(sesion, promptTexto) {
  esperaEntradaSesion = sesion;
  if (!terminalStdinBar || !terminalStdinInput) return;
  const estabaOculta = terminalStdinBar.classList.contains("hidden");
  const num = sesion.stdinLineas.length + 1;
  if (terminalStdinBadge) terminalStdinBadge.textContent = `stdin #${num}`;
  if (terminalStdinPrompt) terminalStdinPrompt.textContent = promptTexto || "Ingresa un valor para leer():";
  terminalStdinInput.placeholder = "Escribe y pulsa Enter...";
  terminalStdinInput.value = "";
  terminalStdinBar.classList.remove("hidden");
  if (estabaOculta) {
    terminalStdinBar.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }
  if (document.activeElement !== terminalStdinInput) {
    terminalStdinInput.focus({ preventScroll: !estabaOculta });
  }
}

function enviarEntradaTerminal(esEof) {
  const sesion = esperaEntradaSesion;
  if (!sesion || sesion.id !== reqId) {
    ocultarTerminalEntrada();
    return;
  }
  const valor = terminalStdinInput ? terminalStdinInput.value : "";
  esperaEntradaSesion = null;
  if (esEof) {
    sesion.stdinEof = true;
    ocultarTerminalEntrada();
  } else {
    sesion.stdinLineas.push(valor);
    if (terminalStdinInput) {
      terminalStdinInput.value = "";
      terminalStdinInput.placeholder = "Procesando...";
      terminalStdinInput.focus({ preventScroll: true });
    }
  }
  fijarEjecucionEnCurso(true);
  estadoEl.textContent = "Ejecutando en WebAssembly...";
  estadoEjecucionEl.textContent = "Ejecutando...";
  programarTimerEjecucion(sesion.id);
  worker.postMessage({
    id: sesion.id,
    codigo: sesion.codigo,
    permisos: sesion.permisos,
    estadoHost: sesion.estadoHost,
    stdinLineas: sesion.stdinLineas,
    stdinEof: sesion.stdinEof,
    reusarWasm: true
  });
}

function insertarEnEditor(fragmento) {
  const ini = editor.selectionStart ?? editor.value.length;
  const fin = editor.selectionEnd ?? ini;
  const antes = editor.value.slice(0, ini);
  const despues = editor.value.slice(fin);
  const prefijo = antes.length > 0 && !antes.endsWith("\n") ? "\n" : "";
  const sufijo = despues.length > 0 && !despues.startsWith("\n") ? "\n" : "";
  const bloque = prefijo + fragmento + sufijo;
  editor.value = antes + bloque + despues;
  const pos = antes.length + bloque.length;
  editor.focus();
  editor.setSelectionRange(pos, pos);
  marcarComoPersonalizado();
  guardarBorradorLocal();
  actualizarEditorVisual();
}

function renderizarSintaxisRapida(filtro = "") {
  if (!sintaxisGridEl) return;
  const q = String(filtro || "").trim().toLowerCase();
  const items = q
    ? SINTAXIS_RAPIDA.filter((s) =>
        `${s.titulo} ${s.tag} ${s.claves} ${s.codigo}`.toLowerCase().includes(q)
      )
    : SINTAXIS_RAPIDA;

  sintaxisGridEl.innerHTML = "";
  if (items.length === 0) {
    sintaxisGridEl.innerHTML = `<div class="syntax-empty">Sin coincidencias para "${escaparHtml(q)}".</div>`;
    return;
  }

  for (const item of items) {
    const card = document.createElement("article");
    card.className = "syntax-card";
    card.innerHTML = `
      <div class="syntax-card-head">
        <span>${escaparHtml(item.titulo)}</span>
        <span class="syntax-tag">${escaparHtml(item.tag)}</span>
      </div>
      <pre class="syntax-code"><code>${escaparHtml(item.codigo)}</code></pre>
      <div class="syntax-actions">
        <button type="button" class="btn-small btn-primary" data-accion="insertar">+ Insertar</button>
        <button type="button" class="btn-small" data-accion="copiar">Copiar</button>
      </div>
    `;
    card.querySelector('[data-accion="insertar"]').addEventListener("click", () => {
      insertarEnEditor(item.codigo);
      estadoEl.textContent = `Bloque "${item.titulo}" insertado`;
    });
    const btnCopiar = card.querySelector('[data-accion="copiar"]');
    btnCopiar.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(item.codigo);
        btnCopiar.textContent = "✓ Copiado";
        setTimeout(() => { btnCopiar.textContent = "Copiar"; }, 1200);
      } catch (_e) {
        insertarEnEditor(item.codigo);
      }
    });
    sintaxisGridEl.appendChild(card);
  }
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
  fijarEjecucionEnCurso(false);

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

  if (res.necesitaEntrada && ejecucionActiva && ejecucionActiva.id === res.id) {
    fijarEjecucionEnCurso(false);
    estadoEl.textContent = "Esperando entrada en la consola...";
    estadoEjecucionEl.textContent = "Esperando stdin";
    mostrarSalida(res.stdoutParcial || "(Programa esperando lectura de teclado...)", "ok");
    renderizarAuditoria(res.meta, []);

    if (ejecucionActiva.stdinLineas.length >= MAX_LECTURAS_INTERACTIVAS) {
      ocultarTerminalEntrada();
      estadoEl.textContent = "Límite de lecturas interactivas alcanzado";
      estadoEjecucionEl.textContent = "Detenido";
      mostrarSalida(
        `${res.stdoutParcial ? res.stdoutParcial + "\n---\n" : ""}Se alcanzó el límite de ${MAX_LECTURAS_INTERACTIVAS} lecturas interactivas. Para entradas largas, escribe las líneas en '⚙ Estado virtual → Teclado / stdin'.`,
        "warn"
      );
      return;
    }

    mostrarTerminalEntrada(ejecucionActiva, res.prompt);
    return;
  }

  ocultarTerminalEntrada();

  if (res.bloqueadoPorHost) {
    estadoEl.textContent = "Compilado · Ejecución denegada por el sandbox del host";
    estadoEjecucionEl.textContent = "Denegado por host";
    const lista = res.importsBloqueados.map((i) => `  - ${i}`).join("\n");
    const { emulables, nativas } = clasificarCapacidadesBloqueadas(res.importsBloqueados);
    const notas = [];
    if (emulables.length > 0) {
      notas.push(`• Activables en la barra superior 'Host WASM': ${emulables.join(", ")}.`);
    }
    if (nativas.length > 0) {
      notas.push(
        `• Capacidades exclusivas del runtime nativo (${nativas.join(", ")}): el navegador no puede emularlas por seguridad; ejecuta este programa en local con 'lux ejecutar programa.lux' (o '--turbo').`
      );
    }
    mostrarSalida(
      `El código compiló a WebAssembly (${res.meta.tamano} bytes), pero el sandbox del navegador bloqueó la ejecución porque requiere capacidades no concedidas por el host:\n\n${lista}\n\n${notas.join("\n")}`,
      "warn"
    );
    if (emulables.length > 0 && nativas.length === 0) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "btn-small btn-primary";
      btn.textContent = `🔓 Conceder ${emulables.join(" + ")} y re-ejecutar`;
      btn.addEventListener("click", () => {
        for (const c of emulables) {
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
  fijarEjecucionEnCurso(true);
  ocultarTerminalEntrada();
  limpiarAccionesRapidas();
  estadoEl.textContent = "Compilando en WebAssembly...";
  estadoEjecucionEl.textContent = "";

  const permisos = {};
  for (const [k, el] of Object.entries(permChecks)) {
    permisos[k] = Boolean(el && el.checked);
  }

  ejecucionActiva = {
    id: actual,
    codigo: editor.value,
    permisos,
    estadoHost,
    stdinLineas: [],
    stdinEof: false
  };

  programarTimerEjecucion(actual);

  worker.postMessage({
    id: actual,
    codigo: ejecucionActiva.codigo,
    permisos,
    estadoHost,
    stdinLineas: [],
    stdinEof: false,
    reusarWasm: false
  });
}

function programarTimerEjecucion(actual) {
  limpiarTimer();
  timerId = setTimeout(() => {
    if (actual !== reqId) return;
    crearWorker();
    fijarEjecucionEnCurso(false);
    estadoEl.textContent = "Tiempo agotado";
    estadoEjecucionEl.textContent = "Timeout";
    mostrarSalida(
      `Ejecución detenida: superó el límite de ${TIMEOUT_MS} ms (posible bucle infinito).`,
      "err"
    );
  }, TIMEOUT_MS);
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

const BORRADOR_STORAGE_KEY = "lux_playground_borrador_v1";
const PLANTILLA_NUEVO = [
  "pide consola",
  "",
  "// Escribe tu programa en Lux aquí",
  'sea nombre = "Mundo"',
  'muestra "Hola, " + nombre + "!"',
  ""
].join("\n");

let nombreArchivoActual = "programa.lux";
let optPersonalizado = null;

function fijarNombreArchivo(nombre) {
  nombreArchivoActual = (nombre || "programa.lux").trim() || "programa.lux";
  if (nombreArchivoEl) nombreArchivoEl.textContent = nombreArchivoActual;
}

function guardarBorradorLocal() {
  try {
    localStorage.setItem(
      BORRADOR_STORAGE_KEY,
      JSON.stringify({ nombre: nombreArchivoActual, codigo: editor.value })
    );
  } catch {}
}

function leerBorradorLocal() {
  try {
    const raw = localStorage.getItem(BORRADOR_STORAGE_KEY);
    if (!raw) return null;
    const data = JSON.parse(raw);
    if (data && typeof data.codigo === "string") return data;
  } catch {}
  return null;
}

function limpiarBorradorLocal() {
  try {
    localStorage.removeItem(BORRADOR_STORAGE_KEY);
  } catch {}
}

function marcarComoPersonalizado() {
  if (optPersonalizado) {
    optPersonalizado.hidden = false;
    selectEjemplo.value = "__custom__";
  }
}

function iniciarNuevoPrograma() {
  fijarNombreArchivo("mi_programa.lux");
  editor.value = PLANTILLA_NUEVO;
  marcarComoPersonalizado();
  guardarBorradorLocal();
  actualizarEditorVisual();
  editor.focus();
  const pos = editor.value.length;
  editor.setSelectionRange(pos, pos);
  ejecutar();
}

function ejecutarConFocoSalida() {
  ejecutar();
  if (window.innerWidth < 960 && salidaEl) {
    const panelSalida = salidaEl.closest(".pane") || salidaEl;
    panelSalida.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }
}

// Inicializar selector: modo propio + nuevo + ejemplos precargados
optPersonalizado = document.createElement("option");
optPersonalizado.value = "__custom__";
optPersonalizado.textContent = "✎ Mi código (guardado)";
optPersonalizado.hidden = true;
selectEjemplo.appendChild(optPersonalizado);

const optNuevo = document.createElement("option");
optNuevo.value = "__nuevo__";
optNuevo.textContent = "0. ✎ Nuevo programa (en blanco)";
selectEjemplo.appendChild(optNuevo);

for (const ej of LUX_EJEMPLOS) {
  const opt = document.createElement("option");
  opt.value = ej.id;
  opt.textContent = ej.titulo;
  selectEjemplo.appendChild(opt);
}

selectEjemplo.addEventListener("change", () => {
  if (selectEjemplo.value === "__nuevo__") {
    iniciarNuevoPrograma();
    return;
  }
  const ej = LUX_EJEMPLOS.find((e) => e.id === selectEjemplo.value);
  if (ej) {
    fijarNombreArchivo("programa.lux");
    limpiarBorradorLocal();
    if (optPersonalizado) optPersonalizado.hidden = true;
    editor.value = ej.codigo;
    actualizarEditorVisual();
    ejecutar();
  }
});

editor.addEventListener("input", () => {
  marcarComoPersonalizado();
  guardarBorradorLocal();
});

for (const el of Object.values(permChecks)) {
  if (el) el.addEventListener("change", () => ejecutar());
}

btnEjecutar.addEventListener("click", () => ejecutarConFocoSalida());
if (btnEjecutarInline) {
  btnEjecutarInline.addEventListener("click", () => ejecutarConFocoSalida());
}
if (btnNuevo) {
  btnNuevo.addEventListener("click", () => iniciarNuevoPrograma());
}
if (btnGuardarLux) {
  btnGuardarLux.addEventListener("click", () => {
    const blob = new Blob([editor.value], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = nombreArchivoActual.endsWith(".lux")
      ? nombreArchivoActual
      : `${nombreArchivoActual}.lux`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  });
}
if (luxFileInput) {
  luxFileInput.addEventListener("change", async () => {
    const file = luxFileInput.files && luxFileInput.files[0];
    if (!file) return;
    try {
      const texto = await file.text();
      fijarNombreArchivo(file.name);
      editor.value = texto;
      marcarComoPersonalizado();
      guardarBorradorLocal();
      actualizarEditorVisual();
      ejecutarConFocoSalida();
    } finally {
      luxFileInput.value = "";
    }
  });
}

btnEstadoHost.addEventListener("click", () => {
  if (panelSintaxis) panelSintaxis.classList.add("hidden");
  panelHost.classList.toggle("hidden");
});

if (btnSintaxis && panelSintaxis) {
  renderizarSintaxisRapida("");
  btnSintaxis.addEventListener("click", () => {
    panelHost.classList.add("hidden");
    const abrir = panelSintaxis.classList.toggle("hidden") === false;
    if (abrir && sintaxisBuscarEl) {
      sintaxisBuscarEl.focus();
      sintaxisBuscarEl.select();
    }
  });
}

if (btnCerrarSintaxis && panelSintaxis) {
  btnCerrarSintaxis.addEventListener("click", () => {
    panelSintaxis.classList.add("hidden");
  });
}

if (sintaxisBuscarEl) {
  sintaxisBuscarEl.addEventListener("input", () => {
    renderizarSintaxisRapida(sintaxisBuscarEl.value);
  });
}

if (terminalStdinBar) {
  terminalStdinBar.addEventListener("submit", (ev) => {
    ev.preventDefault();
    enviarEntradaTerminal(false);
  });
}

if (btnStdinEof) {
  btnStdinEof.addEventListener("click", () => enviarEntradaTerminal(true));
}

if (terminalStdinInput) {
  terminalStdinInput.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      enviarEntradaTerminal(true);
    }
  });
}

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

// Cargar snippet desde URL, borrador guardado o primer ejemplo
const matchHash = location.hash.match(/^#code=([A-Za-z0-9_-]+)$/);
const borradorPrevio = leerBorradorLocal();
if (matchHash) {
  try {
    editor.value = desdeBase64Url(matchHash[1]);
    fijarNombreArchivo("compartido.lux");
    marcarComoPersonalizado();
  } catch {
    editor.value = LUX_EJEMPLOS[0].codigo;
    selectEjemplo.value = LUX_EJEMPLOS[0].id;
  }
} else if (borradorPrevio) {
  editor.value = borradorPrevio.codigo;
  fijarNombreArchivo(borradorPrevio.nombre || "mi_programa.lux");
  marcarComoPersonalizado();
} else {
  editor.value = LUX_EJEMPLOS[0].codigo;
  selectEjemplo.value = LUX_EJEMPLOS[0].id;
}

actualizarEditorVisual();
crearWorker();
ejecutar();


// =========================================================================
// Lux Espectro, Mensajes Cifrados AES-256-GCM y Emisor/Receptor NFC
// =========================================================================
const btnEspectro = document.getElementById("btn-espectro");
const panelEspectro = document.getElementById("panel-espectro");
const espPerfilEl = document.getElementById("esp-perfil");
const btnEspMic = document.getElementById("btn-esp-mic");
const espWavInput = document.getElementById("esp-wav-input");
const btnEspEmitir = document.getElementById("btn-esp-emitir");
const btnEspWavOut = document.getElementById("btn-esp-wav-out");
const btnEspResetStream = document.getElementById("btn-esp-reset-stream");
const espMeterBar = document.getElementById("esp-meter-bar");
const espStatusEl = document.getElementById("esp-status");
const espAutoloadEl = document.getElementById("esp-autoload");
const espNfcDestEl = document.getElementById("esp-nfc-dest");
const espNfcLlaveEl = document.getElementById("esp-nfc-llave");
const espNfcSeqEl = document.getElementById("esp-nfc-seq");
const espNfcAccionEl = document.getElementById("esp-nfc-accion");
const espNfcParamEl = document.getElementById("esp-nfc-param");
const btnEspNfcGen = document.getElementById("btn-esp-nfc-gen");
const btnEspNfcCopiar = document.getElementById("btn-esp-nfc-copiar");
const btnEspNfcEmitir = document.getElementById("btn-esp-nfc-emitir");
const btnEspNfcWav = document.getElementById("btn-esp-nfc-wav");
const espNfcPubEl = document.getElementById("esp-nfc-pub");
const espNfcTxEl = document.getElementById("esp-nfc-tx");
const btnEspResetReplay = document.getElementById("btn-esp-reset-replay");
const espCifTextoEl = document.getElementById("esp-cif-texto");
const espCifPassEl = document.getElementById("esp-cif-pass");
const btnEspCifVer = document.getElementById("btn-esp-cif-ver");
const btnEspCifEmitir = document.getElementById("btn-esp-cif-emitir");
const btnEspCifWav = document.getElementById("btn-esp-cif-wav");
const espLogEl = document.getElementById("esp-log");

const LUXC_MAGIC = new Uint8Array([0x4c, 0x55, 0x58, 0x43, 0x01]); // "LUXC\x01"
const LUXC_PBKDF2_ITER = 120000;
const NFC_SEQ_STORAGE_KEY = "lux_nfc_emisor_seq_v1";

const WORKLET_CAPTURA_SRC = `
class LuxCapturaProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.buf = new Float32Array(4096);
    this.pos = 0;
    this.pico = 0;
  }
  process(inputs) {
    const ch = inputs[0] && inputs[0][0];
    if (!ch) return true;
    for (let i = 0; i < ch.length; i++) {
      const s = ch[i];
      this.buf[this.pos++] = s;
      const a = s < 0 ? -s : s;
      if (a > this.pico) this.pico = a;
      if (this.pos >= this.buf.length) {
        const out = this.buf;
        this.port.postMessage({ pcm: out, pico: this.pico }, [out.buffer]);
        this.buf = new Float32Array(4096);
        this.pos = 0;
        this.pico = 0;
      }
    }
    return true;
  }
}
registerProcessor("lux-captura", LuxCapturaProcessor);
`;

let espWorker = null;
let espReqId = 0;
let espDecodificando = false;
let espMicActivo = false;
let espStream = null;
let espAudioCtx = null;
let espCaptureNode = null;
let espSilentGain = null;
let espModoCaptura = "AudioWorklet";
let espPendientes = [];
let espPendientesMuestras = 0;
let espSampleRate = 48000;
let espUltimoPico = 0;
let espUltimoHash = "";
let espUltimoTiempo = 0;

// Estado anti-replay del receptor en sesión
const nfcUltimoSeq = new Map();
const nfcNoncesVistos = new Set();

// Pestañas internas de Espectro
for (const tabBtn of document.querySelectorAll(".esp-tab")) {
  tabBtn.addEventListener("click", () => {
    const objetivo = tabBtn.dataset.espTab;
    for (const b of document.querySelectorAll(".esp-tab")) {
      b.classList.toggle("active", b === tabBtn);
    }
    for (const p of document.querySelectorAll(".esp-pane")) {
      p.classList.toggle("hidden", p.dataset.espPane !== objetivo);
    }
  });
}

function obtenerEspWorker() {
  if (!espWorker) {
    espWorker = new Worker("worker.js?v=5.7.0");
    espWorker.onmessage = (ev) => {
      const d = ev.data || {};
      if (d.accion === "espectro-res") manejarResultadoEspectro(d);
      else if (d.accion === "espectro-emitido") manejarAudioEmitido(d);
    };
    espWorker.onerror = (ev) => {
      espDecodificando = false;
      espStatusEl.textContent = `Error Worker Espectro: ${ev.message}`;
    };
  }
  return espWorker;
}

function hexABytes(hex) {
  const limpio = String(hex || "").trim().replace(/^0x/i, "").replace(/\s+/g, "");
  if (!limpio || limpio.length % 2 !== 0 || !/^[0-9a-fA-F]+$/.test(limpio)) return null;
  const out = new Uint8Array(limpio.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(limpio.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function bytesAHex(bytes) {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function concatBytes(...arrs) {
  const total = arrs.reduce((acc, a) => acc + a.length, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const a of arrs) {
    out.set(a, off);
    off += a.length;
  }
  return out;
}

async function sha256Bytes(bytes) {
  const buf = await crypto.subtle.digest("SHA-256", bytes);
  return new Uint8Array(buf);
}

function esPaqueteCifradoLux(datos) {
  if (!datos || datos.length < 49) return false;
  for (let i = 0; i < LUXC_MAGIC.length; i++) {
    if (datos[i] !== LUXC_MAGIC[i]) return false;
  }
  return true;
}

async function derivarClaveAes(passphrase, salt) {
  const enc = new TextEncoder();
  const baseKey = await crypto.subtle.importKey(
    "raw",
    enc.encode(passphrase),
    "PBKDF2",
    false,
    ["deriveKey"]
  );
  return crypto.subtle.deriveKey(
    { name: "PBKDF2", salt, iterations: LUXC_PBKDF2_ITER, hash: "SHA-256" },
    baseKey,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"]
  );
}

async function cifrarMensajeLux(texto, passphrase) {
  if (!crypto || !crypto.subtle) {
    throw new Error("WebCrypto requiere HTTPS para cifrar.");
  }
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const key = await derivarClaveAes(passphrase, salt);
  const plano = new TextEncoder().encode(texto);
  const ct = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: LUXC_MAGIC }, key, plano)
  );
  return concatBytes(LUXC_MAGIC, salt, iv, ct);
}

async function descifrarMensajeLux(paquete, passphrase) {
  if (!crypto || !crypto.subtle) {
    throw new Error("WebCrypto requiere HTTPS para descifrar.");
  }
  if (!esPaqueteCifradoLux(paquete)) {
    throw new Error("Formato de paquete cifrado inválido.");
  }
  const salt = paquete.slice(5, 21);
  const iv = paquete.slice(21, 33);
  const ct = paquete.slice(33);
  const key = await derivarClaveAes(passphrase, salt);
  const plano = await crypto.subtle.decrypt(
    { name: "AES-GCM", iv, additionalData: LUXC_MAGIC },
    key,
    ct
  );
  return new TextDecoder().decode(plano);
}

function leerMapaSeqEmisor() {
  try {
    return JSON.parse(localStorage.getItem(NFC_SEQ_STORAGE_KEY) || "{}") || {};
  } catch {
    return {};
  }
}

function guardarSeqEmisor(clave, seq) {
  try {
    const mapa = leerMapaSeqEmisor();
    mapa[clave] = seq;
    localStorage.setItem(NFC_SEQ_STORAGE_KEY, JSON.stringify(mapa));
  } catch {}
}

async function construirPaseRapidoWeb(clave32, destinoTxt, seq, accion, param) {
  if (!crypto || !crypto.subtle) {
    throw new Error("WebCrypto requiere HTTPS para firmar pases NFC.");
  }
  const enc = new TextEncoder();
  const kidHash = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-KID-HMAC-v1\0"), clave32));
  const destHash = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-DEST-v1\0"), enc.encode(destinoTxt)));
  const buf = new Uint8Array(32);
  const view = new DataView(buf.buffer);
  buf[0] = 0x11;
  buf.set(kidHash.slice(0, 4), 1);
  buf.set(destHash.slice(0, 4), 5);
  view.setUint32(9, seq >>> 0, false);
  buf[13] = accion & 0xff;
  view.setUint16(14, param & 0xffff, false);

  const hmacKey = await crypto.subtle.importKey(
    "raw",
    clave32,
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const sig = new Uint8Array(
    await crypto.subtle.sign(
      "HMAC",
      hmacKey,
      concatBytes(enc.encode("LUX-NFC-HMAC-v1\0"), buf.slice(0, 16))
    )
  );
  buf.set(sig.slice(0, 16), 16);
  return {
    bytes: buf,
    kidHex: bytesAHex(buf.slice(1, 5)),
    destHex: bytesAHex(buf.slice(5, 9))
  };
}

function generarWavDesdePcm(pcmF32, sampleRate = 48000) {
  const numSamples = pcmF32.length;
  const dataBytes = numSamples * 2;
  const buf = new ArrayBuffer(44 + dataBytes);
  const view = new DataView(buf);
  const escribirStr = (off, s) => {
    for (let i = 0; i < s.length; i++) view.setUint8(off + i, s.charCodeAt(i));
  };
  escribirStr(0, "RIFF");
  view.setUint32(4, 36 + dataBytes, true);
  escribirStr(8, "WAVE");
  escribirStr(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  escribirStr(36, "data");
  view.setUint32(40, dataBytes, true);

  let off = 44;
  for (let i = 0; i < numSamples; i++) {
    const s = Math.max(-1, Math.min(1, pcmF32[i]));
    view.setInt16(off, s < 0 ? Math.round(s * 32768) : Math.round(s * 32767), true);
    off += 2;
  }
  return new Blob([buf], { type: "audio/wav" });
}

async function verificarNfcWeb(nfc) {
  const enc = new TextEncoder();
  const destEsperadoTxt = espNfcDestEl.value.trim();
  const notas = [];

  if (!crypto || !crypto.subtle) {
    return { clase: "warn", etiqueta: "ℹ WebCrypto no disponible (abre sobre HTTPS)", notas };
  }

  if (destEsperadoTxt) {
    const hashDest = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-DEST-v1\0"), enc.encode(destEsperadoTxt)));
    const destEsperadoHex = bytesAHex(hashDest.slice(0, 4));
    if (nfc.dest_id !== destEsperadoHex) {
      return {
        clase: "err",
        etiqueta: `⛔ DESTINO DISTINTO (esperado ${destEsperadoHex}, recibido ${nfc.dest_id})`,
        notas
      };
    }
    notas.push(`Destino '${destEsperadoTxt}' (${destEsperadoHex}) coincide`);
  }

  if (nfc.modo === "rapido") {
    const llaveHex = espNfcLlaveEl.value.trim();
    if (llaveHex) {
      const clave = hexABytes(llaveHex);
      if (!clave || clave.length !== 32) {
        return { clase: "warn", etiqueta: "⚠ Llave HMAC inválida (debe tener 64 hex = 32 bytes)", notas };
      }
      const kidHash = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-KID-HMAC-v1\0"), clave));
      const kidEsperado = bytesAHex(kidHash.slice(0, 4));
      if (nfc.kid !== kidEsperado) {
        return {
          clase: "err",
          etiqueta: `⛔ LLAVE DESCONOCIDA (kid esperado ${kidEsperado}, recibido ${nfc.kid})`,
          notas
        };
      }
      const hmacKey = await crypto.subtle.importKey("raw", clave, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
      const cab = hexABytes(nfc.cabecera_hex);
      const sig = new Uint8Array(await crypto.subtle.sign("HMAC", hmacKey, concatBytes(enc.encode("LUX-NFC-HMAC-v1\0"), cab)));
      const macEsperado = bytesAHex(sig.slice(0, 16));
      if (macEsperado !== nfc.mac_hex) {
        return { clase: "err", etiqueta: "⛔ FIRMA HMAC-SHA256 INVÁLIDA", notas };
      }
      notas.push("HMAC-SHA256 verificado OK");
    } else {
      notas.push("Sin llave HMAC configurada (trama decodificada sin verificar MAC)");
    }

    const claveEstado = `${nfc.dest_id}:${nfc.kid}`;
    const ultimo = nfcUltimoSeq.get(claveEstado) || 0;
    if (nfc.seq <= ultimo) {
      return {
        clase: "err",
        etiqueta: `⛔ REPLAY DETECTADO (seq=${nfc.seq} <= ultimo=${ultimo})`,
        notas
      };
    }
    nfcUltimoSeq.set(claveEstado, nfc.seq);
    return {
      clase: llaveHex ? "ok" : "warn",
      etiqueta: llaveHex
        ? `✅ PASE RÁPIDO VÁLIDO · seq=${nfc.seq} · accion=${nfc.accion} · param=${nfc.param}`
        : `ℹ PASE RÁPIDO DECODIFICADO · seq=${nfc.seq} · accion=${nfc.accion} · param=${nfc.param}`,
      notas
    };
  }

  if (nfc.modo === "pago") {
    const txTxt = espNfcTxEl.value.trim();
    if (txTxt) {
      const txH = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-TX-v1\0"), enc.encode(txTxt)));
      const txEsperado = bytesAHex(txH.slice(0, 8));
      if (nfc.tx_hash !== txEsperado) {
        return { clase: "err", etiqueta: `⛔ TX DISTINTA (esperada ${txEsperado}, recibida ${nfc.tx_hash})`, notas };
      }
      notas.push("tx_hash verificado OK");
    }

    const ahoraSeg = Math.floor(Date.now() / 1000);
    if (ahoraSeg > nfc.ts_unix + nfc.ttl_seg + 15) {
      return { clase: "err", etiqueta: `⛔ PAGO EXPIRADO (ts=${nfc.ts_unix}, ttl=${nfc.ttl_seg}s)`, notas };
    }

    const pubHex = espNfcPubEl.value.trim();
    let firmaVerificada = false;
    if (pubHex) {
      const pub = hexABytes(pubHex);
      if (!pub || pub.length !== 32) {
        return { clase: "warn", etiqueta: "⚠ Clave pública Ed25519 inválida (debe tener 64 hex)", notas };
      }
      const kidH = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-KID-ED25519-v1\0"), pub));
      const kidEsperado = bytesAHex(kidH.slice(0, 4));
      if (nfc.kid !== kidEsperado) {
        return { clase: "err", etiqueta: `⛔ CLAVE PÚBLICA NO COINCIDE (kid ${nfc.kid} != ${kidEsperado})`, notas };
      }
      try {
        const key = await crypto.subtle.importKey("raw", pub, { name: "Ed25519" }, false, ["verify"]);
        const msg = concatBytes(enc.encode("LUX-NFC-ED25519-v1\0"), hexABytes(nfc.cabecera_hex));
        const ok = await crypto.subtle.verify("Ed25519", key, hexABytes(nfc.firma_hex), msg);
        if (!ok) {
          return { clase: "err", etiqueta: "⛔ FIRMA Ed25519 INVÁLIDA", notas };
        }
        firmaVerificada = true;
        notas.push("Firma Ed25519 verificada OK");
      } catch {
        notas.push("Este navegador no soporta Ed25519 en WebCrypto (verificación criptográfica omitida)");
      }
    }

    const claveNonce = `${nfc.dest_id}:${nfc.kid}:${nfc.nonce}`;
    if (nfcNoncesVistos.has(claveNonce)) {
      return { clase: "err", etiqueta: `⛔ REPLAY DE PAGO DETECTADO (nonce ${nfc.nonce})`, notas };
    }
    nfcNoncesVistos.add(claveNonce);
    return {
      clase: firmaVerificada ? "ok" : "warn",
      etiqueta: firmaVerificada
        ? `✅ PAGO Ed25519 VÁLIDO · nonce=${nfc.nonce}`
        : `ℹ PAGO DECODIFICADO · nonce=${nfc.nonce}`,
      notas
    };
  }

  return { clase: "warn", etiqueta: "ℹ Trama NFC desconocida", notas };
}

function agregarTarjetaEspectro({ clase, titulo, meta, cuerpo, botones, extraEl }) {
  const vacio = espLogEl.querySelector(".esp-empty");
  if (vacio) vacio.remove();

  const card = document.createElement("div");
  card.className = `esp-card ${clase}`;

  const top = document.createElement("div");
  top.className = "esp-card-top";
  top.innerHTML = `<strong>${escaparHtml(titulo)}</strong><span class="meta-key">${escaparHtml(meta)}</span>`;
  card.appendChild(top);

  if (cuerpo) {
    const pre = document.createElement("pre");
    pre.className = "esp-card-body";
    pre.textContent = cuerpo;
    card.appendChild(pre);
  }

  if (extraEl) {
    card.appendChild(extraEl);
  }

  if (botones && botones.length > 0) {
    const row = document.createElement("div");
    row.className = "esp-card-btns";
    for (const b of botones) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `btn-small${b.primario ? " btn-primary" : ""}`;
      btn.textContent = b.texto;
      btn.addEventListener("click", b.onClick);
      row.appendChild(btn);
    }
    card.appendChild(row);
  }

  espLogEl.prepend(card);
  return card;
}

function agregarTarjetaMensajeDescifrado(textoPlano, meta) {
  const cargarEnEditor = (correr) => {
    editor.value = textoPlano;
    actualizarEditorVisual();
    if (correr) ejecutar();
  };
  agregarTarjetaEspectro({
    clase: "ok",
    titulo: "🔓 Mensaje cifrado descifrado (AES-256-GCM)",
    meta,
    cuerpo: textoPlano,
    botones: [
      {
        texto: "📋 Copiar mensaje",
        primario: false,
        onClick: () => navigator.clipboard?.writeText(textoPlano).catch(() => {})
      },
      { texto: "📝 Cargar al editor", primario: false, onClick: () => cargarEnEditor(false) },
      { texto: "▶ Ejecutar como .lux", primario: true, onClick: () => cargarEnEditor(true) }
    ]
  });
}

async function manejarPaqueteCifradoRecibido(paquete, meta) {
  const passActual = espCifPassEl ? espCifPassEl.value : "";
  if (passActual) {
    try {
      const plano = await descifrarMensajeLux(paquete, passActual);
      agregarTarjetaMensajeDescifrado(plano, meta);
      return;
    } catch {
      // Si la contraseña del campo no coincide, muestra tarjeta interactiva para reintentar
    }
  }

  const wrap = document.createElement("div");
  const row = document.createElement("div");
  row.className = "esp-decrypt-row";
  const inp = document.createElement("input");
  inp.type = "password";
  inp.placeholder = "Escribe la contraseña para leer este mensaje...";
  inp.autocomplete = "off";
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "btn-small btn-primary";
  btn.textContent = "🔓 Descifrar";
  const errEl = document.createElement("div");
  errEl.className = "esp-decrypt-err";
  if (passActual) {
    errEl.textContent = "La contraseña actual no coincidió con este audio.";
  }

  row.appendChild(inp);
  row.appendChild(btn);
  wrap.appendChild(row);
  wrap.appendChild(errEl);

  const card = agregarTarjetaEspectro({
    clase: "warn",
    titulo: "🔐 Mensaje cifrado recibido (AES-256-GCM)",
    meta,
    cuerpo: `Paquete autenticado de ${paquete.length} bytes. Introduce la contraseña compartida para leerlo.`,
    extraEl: wrap
  });

  const intentar = async () => {
    const clave = inp.value;
    if (!clave) {
      errEl.textContent = "Escribe la contraseña primero.";
      return;
    }
    btn.disabled = true;
    errEl.textContent = "";
    try {
      const plano = await descifrarMensajeLux(paquete, clave);
      card.remove();
      agregarTarjetaMensajeDescifrado(plano, meta);
    } catch {
      errEl.textContent = "⛔ Contraseña incorrecta o paquete alterado.";
      btn.disabled = false;
    }
  };

  btn.addEventListener("click", intentar);
  inp.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter") intentar();
  });
}

function reiniciarStreamWasm() {
  espPendientes = [];
  espPendientesMuestras = 0;
  espReqId += 1;
  obtenerEspWorker().postMessage({
    accion: "espectro-stream-iniciar",
    id: espReqId,
    sampleRate: espSampleRate,
    perfilId: Number(espPerfilEl.value) || 0
  });
}

function encolarChunkPcm(pcm, pico) {
  espUltimoPico = pico;
  espMeterBar.style.width = `${Math.min(100, Math.round(pico * 160))}%`;
  espPendientes.push(pcm);
  espPendientesMuestras += pcm.length;

  const maxPendientes = Math.round(espSampleRate * 10);
  while (espPendientesMuestras > maxPendientes && espPendientes.length > 1) {
    espPendientesMuestras -= espPendientes.shift().length;
  }
  drenarStreamPendiente();
}

function drenarStreamPendiente() {
  if (!espMicActivo || espDecodificando) return;
  const minPaso = Math.round(espSampleRate * 0.25);
  if (espPendientesMuestras < minPaso) return;

  const out = new Float32Array(espPendientesMuestras);
  let off = 0;
  for (const ch of espPendientes) {
    out.set(ch, off);
    off += ch.length;
  }
  espPendientes = [];
  espPendientesMuestras = 0;

  espDecodificando = true;
  espReqId += 1;
  obtenerEspWorker().postMessage(
    {
      accion: "espectro-stream-alimentar",
      id: espReqId,
      pcm: out
    },
    [out.buffer]
  );
}

async function manejarResultadoEspectro(res) {
  espDecodificando = false;
  if (res.error) {
    espStatusEl.textContent = `Error Espectro: ${res.error}`;
    return;
  }
  const info = res.info || {};
  if (!info.decodificado) {
    const prog = info.total_bloques
      ? `bloques ${info.bloques_resueltos}/${info.total_bloques} (gotas=${info.gotas_unicas || 0})`
      : `chirps=${info.chirps || 0}, preámbulos=${info.preambulos_ok || 0}`;
    if (espMicActivo) {
      const pico = Math.max(info.nivel_pico || 0, espUltimoPico);
      espStatusEl.textContent = `Escuchando [${espModoCaptura} · ${espSampleRate} Hz · ${info.perfil || "auto"}] · pico=${pico.toFixed(2)} · ${prog}`;
      drenarStreamPendiente();
    } else {
      espStatusEl.textContent = `Sin trama decodificada en el audio (perfil=${info.perfil || "auto"}, ${prog})`;
    }
    return;
  }

  const datosU8 = res.datos ? new Uint8Array(res.datos) : null;
  const huellaBin = datosU8 ? bytesAHex(datosU8.slice(0, 36)) : "";
  const firmaTrama = `${info.tipo}:${info.tamano}:${info.texto || huellaBin}`;
  const ahora = Date.now();
  if (espMicActivo && firmaTrama === espUltimoHash && ahora - espUltimoTiempo < 1800) {
    espPendientes = [];
    espPendientesMuestras = 0;
    drenarStreamPendiente();
    return;
  }
  espUltimoHash = firmaTrama;
  espUltimoTiempo = ahora;

  if (espMicActivo) {
    espPendientes = [];
    espPendientesMuestras = 0;
  }

  const hora = new Date().toLocaleTimeString();
  const meta = `${hora} · ${info.perfil} · ${info.tamano} B · ${info.gotas} gotas · pico=${info.nivel_pico.toFixed(2)}`;
  espStatusEl.textContent = `✔ Recibido (${info.tipo}, ${info.perfil}, ${info.tamano} B)`;

  if (info.tipo === "nfc" && info.nfc) {
    const ver = await verificarNfcWeb(info.nfc);
    const detalles = [
      `modo=${info.nfc.modo} | dest_id=${info.nfc.dest_id} | kid=${info.nfc.kid}`,
      info.nfc.modo === "rapido"
        ? `seq=${info.nfc.seq} | accion=${info.nfc.accion} | param=${info.nfc.param}`
        : `ts=${info.nfc.ts_unix} | ttl=${info.nfc.ttl_seg}s | nonce=${info.nfc.nonce} | tx=${info.nfc.tx_hash}`,
      ...ver.notas
    ].join("\n");
    agregarTarjetaEspectro({
      clase: ver.clase,
      titulo: ver.etiqueta,
      meta,
      cuerpo: detalles
    });
  } else if (info.tipo === "pulso" && info.pulso) {
    const p = info.pulso;
    agregarTarjetaEspectro({
      clase: p.sos ? "err" : "ok",
      titulo: p.sos ? "🚨 PULSO SOS RECIBIDO" : "💓 Pulso de telemetría",
      meta,
      cuerpo: `GPS: ${p.latitud}, ${p.longitud} | BPM: ${p.bpm} | Temp: ${p.temp_c} °C | Batería: ${p.bateria_pct}%`
    });
  } else if (info.tipo === "datos" && datosU8 && esPaqueteCifradoLux(datosU8)) {
    await manejarPaqueteCifradoRecibido(datosU8, meta);
  } else if (info.tipo === "datos" && typeof info.texto === "string") {
    const texto = info.texto;
    const cargarEnEditor = (correr) => {
      editor.value = texto;
      actualizarEditorVisual();
      if (correr) ejecutar();
    };
    agregarTarjetaEspectro({
      clase: "ok",
      titulo: "📡 Texto / código .lux recibido por sonido",
      meta,
      cuerpo: texto,
      botones: [
        { texto: "📋 Cargar en el editor", primario: false, onClick: () => cargarEnEditor(false) },
        { texto: "▶ Cargar y ejecutar", primario: true, onClick: () => cargarEnEditor(true) }
      ]
    });
    if (espAutoloadEl.checked) {
      cargarEnEditor(true);
    }
  } else {
    agregarTarjetaEspectro({
      clase: "ok",
      titulo: `📦 Carga binaria recibida (${info.tipo})`,
      meta,
      cuerpo: `${info.tamano} bytes decodificados.`
    });
  }

  if (espMicActivo) {
    drenarStreamPendiente();
  }
}

function setBotonesEmisionDisabled(estado) {
  for (const b of [btnEspEmitir, btnEspWavOut, btnEspCifEmitir, btnEspCifWav, btnEspNfcEmitir, btnEspNfcWav]) {
    if (b) b.disabled = estado;
  }
}

function manejarAudioEmitido(res) {
  setBotonesEmisionDisabled(false);
  if (!res.ok || !res.pcm) {
    espStatusEl.textContent = `Error al emitir: ${res.error || "desconocido"}`;
    return;
  }

  const dur = (res.pcm.length / 48000).toFixed(2);
  if (res.descargar) {
    const blob = generarWavDesdePcm(res.pcm, 48000);
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = res.nombreArchivo || "programa_lux.wav";
    a.click();
    URL.revokeObjectURL(url);
    espStatusEl.textContent = `💾 ${a.download} generado (${dur} s, 48 kHz PCM).`;
    return;
  }

  try {
    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    const ctx = new AudioCtx({ sampleRate: 48000 });
    const buf = ctx.createBuffer(1, res.pcm.length, 48000);
    buf.getChannelData(0).set(res.pcm);
    const src = ctx.createBufferSource();
    src.buffer = buf;
    src.connect(ctx.destination);
    src.onended = () => {
      ctx.close().catch(() => {});
      espStatusEl.textContent = `Emisión de ${res.etiqueta || "audio"} finalizada.`;
    };
    src.start();
    espStatusEl.textContent = `🔊 Emitiendo ${res.etiqueta || "audio"} (${dur} s)...`;
  } catch (err) {
    espStatusEl.textContent = `No se pudo reproducir audio: ${err.message}`;
  }
}

function detenerMicrofono() {
  espMicActivo = false;
  espDecodificando = false;
  if (espCaptureNode) {
    try {
      if (espCaptureNode.port) espCaptureNode.port.onmessage = null;
      espCaptureNode.disconnect();
    } catch {}
    espCaptureNode = null;
  }
  if (espSilentGain) {
    try { espSilentGain.disconnect(); } catch {}
    espSilentGain = null;
  }
  if (espAudioCtx) {
    espAudioCtx.close().catch(() => {});
    espAudioCtx = null;
  }
  if (espStream) {
    for (const t of espStream.getTracks()) t.stop();
    espStream = null;
  }
  espPendientes = [];
  espPendientesMuestras = 0;
  espMeterBar.style.width = "0%";
  btnEspMic.textContent = "🎙️ Escuchar micrófono";
  btnEspMic.classList.remove("btn-recording");
  espStatusEl.textContent = "Micrófono detenido.";
}

async function iniciarMicrofono() {
  if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
    espStatusEl.textContent = "Tu navegador requiere HTTPS para acceder al micrófono.";
    return;
  }
  try {
    espStream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: false,
        noiseSuppression: false,
        autoGainControl: false,
        channelCount: 1,
        sampleRate: { ideal: 48000 }
      }
    });
    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    espAudioCtx = new AudioCtx({ sampleRate: 48000 });
    if (espAudioCtx.state === "suspended") {
      await espAudioCtx.resume();
    }
    espSampleRate = espAudioCtx.sampleRate;
    const src = espAudioCtx.createMediaStreamSource(espStream);
    espSilentGain = espAudioCtx.createGain();
    espSilentGain.gain.value = 0;

    espPendientes = [];
    espPendientesMuestras = 0;
    espUltimoPico = 0;
    espDecodificando = false;
    reiniciarStreamWasm();

    if (espAudioCtx.audioWorklet && typeof AudioWorkletNode === "function") {
      try {
        const blob = new Blob([WORKLET_CAPTURA_SRC], { type: "application/javascript" });
        const url = URL.createObjectURL(blob);
        try {
          await espAudioCtx.audioWorklet.addModule(url);
        } finally {
          URL.revokeObjectURL(url);
        }
        const workletNode = new AudioWorkletNode(espAudioCtx, "lux-captura", {
          numberOfInputs: 1,
          numberOfOutputs: 1,
          channelCount: 1
        });
        workletNode.port.onmessage = (ev) => {
          if (!espMicActivo || !ev.data || !ev.data.pcm) return;
          encolarChunkPcm(ev.data.pcm, ev.data.pico || 0);
        };
        src.connect(workletNode);
        workletNode.connect(espSilentGain);
        espSilentGain.connect(espAudioCtx.destination);
        espCaptureNode = workletNode;
        espModoCaptura = "AudioWorklet";
      } catch {
        espCaptureNode = null;
      }
    }

    if (!espCaptureNode) {
      const proc = espAudioCtx.createScriptProcessor(4096, 1, 1);
      proc.onaudioprocess = (ev) => {
        if (!espMicActivo) return;
        const input = ev.inputBuffer.getChannelData(0);
        const copia = new Float32Array(input.length);
        let pico = 0;
        for (let i = 0; i < input.length; i++) {
          const s = input[i];
          copia[i] = s;
          const a = s < 0 ? -s : s;
          if (a > pico) pico = a;
        }
        encolarChunkPcm(copia, pico);
      };
      src.connect(proc);
      proc.connect(espSilentGain);
      espSilentGain.connect(espAudioCtx.destination);
      espCaptureNode = proc;
      espModoCaptura = "ScriptProcessor";
    }

    espMicActivo = true;
    btnEspMic.textContent = "⏹ Detener micrófono";
    btnEspMic.classList.add("btn-recording");
    espStatusEl.textContent = `Escuchando [${espModoCaptura} · ${espSampleRate} Hz · streaming continuo]...`;
  } catch (err) {
    detenerMicrofono();
    espStatusEl.textContent = `No se pudo abrir el micrófono: ${err.message}`;
  }
}

function emitirBytesDesdeWorker({ bytes, tipoId, perfilPredeterminado, descargar, nombreArchivo, etiqueta }) {
  if (espMicActivo && !descargar) detenerMicrofono();
  setBotonesEmisionDisabled(true);
  const perfilSel = Number(espPerfilEl.value) || 0;
  const perfilId = perfilSel === 0 ? perfilPredeterminado : perfilSel;
  espStatusEl.textContent = descargar
    ? `Generando ${nombreArchivo} (${bytes.length} B) en WASM...`
    : `Modulando ${etiqueta} (${bytes.length} B) en WASM...`;
  espReqId += 1;
  const copia = bytes.slice();
  obtenerEspWorker().postMessage(
    {
      accion: "espectro-emitir",
      id: espReqId,
      bytes: copia.buffer,
      tipoId,
      perfilId,
      descargar,
      nombreArchivo,
      etiqueta
    },
    [copia.buffer]
  );
}

function solicitarEmisionEditor(descargar) {
  const codigo = editor.value;
  if (!codigo.trim()) return;
  emitirBytesDesdeWorker({
    bytes: new TextEncoder().encode(codigo),
    tipoId: 3,
    perfilPredeterminado: 1,
    descargar,
    nombreArchivo: "programa_lux.wav",
    etiqueta: "código del editor"
  });
}

async function solicitarEmisionCifrada(descargar) {
  const texto = espCifTextoEl.value;
  const pass = espCifPassEl.value;
  if (!texto.trim()) {
    espStatusEl.textContent = "Escribe un mensaje secreto antes de cifrar.";
    return;
  }
  if (!pass) {
    espStatusEl.textContent = "Escribe una contraseña compartida para cifrar el mensaje.";
    return;
  }
  try {
    setBotonesEmisionDisabled(true);
    espStatusEl.textContent = "Cifrando con AES-256-GCM + PBKDF2...";
    const paquete = await cifrarMensajeLux(texto, pass);
    emitirBytesDesdeWorker({
      bytes: paquete,
      tipoId: 3,
      perfilPredeterminado: 1,
      descargar,
      nombreArchivo: "mensaje_cifrado.wav",
      etiqueta: "mensaje cifrado AES-256"
    });
  } catch (err) {
    setBotonesEmisionDisabled(false);
    espStatusEl.textContent = `Error al cifrar: ${err.message}`;
  }
}

async function solicitarEmisionNfc(descargar) {
  const destino = espNfcDestEl.value.trim();
  const llaveHex = espNfcLlaveEl.value.trim();
  const seq = Math.max(1, Number.parseInt(espNfcSeqEl.value, 10) || 1);
  const accion = Math.min(255, Math.max(0, Number.parseInt(espNfcAccionEl.value, 10) || 0));
  const param = Math.min(65535, Math.max(0, Number.parseInt(espNfcParamEl.value, 10) || 0));

  if (!destino) {
    espStatusEl.textContent = "Escribe un destino NFC (ej. puerta-1).";
    return;
  }
  const clave = hexABytes(llaveHex);
  if (!clave || clave.length !== 32) {
    espStatusEl.textContent = "Necesitas una llave HMAC válida de 64 caracteres hex (puedes pulsar 🎲).";
    return;
  }

  try {
    setBotonesEmisionDisabled(true);
    const { bytes, kidHex, destHex } = await construirPaseRapidoWeb(clave, destino, seq, accion, param);
    guardarSeqEmisor(`${destHex}:${kidHex}`, seq);
    espNfcSeqEl.value = String(seq + 1);
    emitirBytesDesdeWorker({
      bytes,
      tipoId: 4,
      perfilPredeterminado: 2,
      descargar,
      nombreArchivo: `pase_nfc_seq${seq}.wav`,
      etiqueta: `pase NFC seq=${seq} (${destino})`
    });
  } catch (err) {
    setBotonesEmisionDisabled(false);
    espStatusEl.textContent = `Error al firmar pase NFC: ${err.message}`;
  }
}

async function sincronizarSeqNfcDesdeStorage() {
  if (!crypto || !crypto.subtle) return;
  const destino = espNfcDestEl.value.trim();
  const clave = hexABytes(espNfcLlaveEl.value.trim());
  if (!destino || !clave || clave.length !== 32) return;
  const enc = new TextEncoder();
  const kidH = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-KID-HMAC-v1\0"), clave));
  const destH = await sha256Bytes(concatBytes(enc.encode("LUX-NFC-DEST-v1\0"), enc.encode(destino)));
  const mapa = leerMapaSeqEmisor();
  const ultimo = mapa[`${bytesAHex(destH.slice(0, 4))}:${bytesAHex(kidH.slice(0, 4))}`] || 0;
  espNfcSeqEl.value = String(ultimo + 1);
}

btnEspectro.addEventListener("click", () => {
  panelEspectro.classList.toggle("hidden");
  if (panelEspectro.classList.contains("hidden") && espMicActivo) {
    detenerMicrofono();
  }
});

btnEspMic.addEventListener("click", () => {
  if (espMicActivo) detenerMicrofono();
  else iniciarMicrofono();
});

espPerfilEl.addEventListener("change", () => {
  if (espMicActivo) {
    reiniciarStreamWasm();
    espStatusEl.textContent = `Perfil actualizado · escuchando [${espModoCaptura} · ${espSampleRate} Hz]...`;
  }
});

if (btnEspResetStream) {
  btnEspResetStream.addEventListener("click", () => {
    reiniciarStreamWasm();
    espStatusEl.textContent = "Acumulador de gotas reiniciado.";
  });
}

espWavInput.addEventListener("change", async () => {
  const archivo = espWavInput.files && espWavInput.files[0];
  espWavInput.value = "";
  if (!archivo) return;
  espStatusEl.textContent = `Decodificando ${archivo.name} en WASM...`;
  const buf = await archivo.arrayBuffer();
  espDecodificando = true;
  espReqId += 1;
  obtenerEspWorker().postMessage(
    {
      accion: "espectro-wav",
      id: espReqId,
      wavBytes: buf,
      perfilId: Number(espPerfilEl.value) || 0
    },
    [buf]
  );
});

btnEspEmitir.addEventListener("click", () => solicitarEmisionEditor(false));
if (btnEspWavOut) btnEspWavOut.addEventListener("click", () => solicitarEmisionEditor(true));

if (btnEspCifVer) {
  btnEspCifVer.addEventListener("click", () => {
    espCifPassEl.type = espCifPassEl.type === "password" ? "text" : "password";
  });
}
if (btnEspCifEmitir) btnEspCifEmitir.addEventListener("click", () => solicitarEmisionCifrada(false));
if (btnEspCifWav) btnEspCifWav.addEventListener("click", () => solicitarEmisionCifrada(true));

if (btnEspNfcGen) {
  btnEspNfcGen.addEventListener("click", () => {
    const k = crypto.getRandomValues(new Uint8Array(32));
    espNfcLlaveEl.value = bytesAHex(k);
    espNfcSeqEl.value = "1";
    espStatusEl.textContent = "Llave HMAC de 32 bytes generada. Cópiala si la usarás en Termux.";
  });
}
if (btnEspNfcCopiar) {
  btnEspNfcCopiar.addEventListener("click", () => {
    if (!espNfcLlaveEl.value.trim()) return;
    navigator.clipboard?.writeText(espNfcLlaveEl.value.trim()).then(() => {
      espStatusEl.textContent = "Llave HMAC copiada al portapapeles.";
    }).catch(() => {});
  });
}
if (btnEspNfcEmitir) btnEspNfcEmitir.addEventListener("click", () => solicitarEmisionNfc(false));
if (btnEspNfcWav) btnEspNfcWav.addEventListener("click", () => solicitarEmisionNfc(true));
espNfcDestEl.addEventListener("change", sincronizarSeqNfcDesdeStorage);
espNfcLlaveEl.addEventListener("change", sincronizarSeqNfcDesdeStorage);

btnEspResetReplay.addEventListener("click", () => {
  nfcUltimoSeq.clear();
  nfcNoncesVistos.clear();
  espStatusEl.textContent = "Estado anti-replay NFC del receptor reiniciado.";
});


// =========================================================================
// PWA Offline (Service Worker + botón de instalación en Android/Desktop)
// =========================================================================
const btnInstalarPwa = document.getElementById("btn-instalar");
let pwaPromptDiferido = null;

function actualizarEstadoRedPwa() {
  const sub = document.getElementById("subtitulo");
  if (!sub) return;
  const base = sub.dataset.baseText || sub.textContent;
  sub.dataset.baseText = base;
  if (!navigator.onLine) {
    sub.textContent = `${base} · Modo offline`;
  } else if (navigator.serviceWorker && navigator.serviceWorker.controller) {
    sub.textContent = `${base} · Offline listo`;
  } else {
    sub.textContent = base;
  }
}

window.addEventListener("beforeinstallprompt", (ev) => {
  ev.preventDefault();
  pwaPromptDiferido = ev;
  if (btnInstalarPwa) btnInstalarPwa.classList.remove("hidden");
});

window.addEventListener("appinstalled", () => {
  pwaPromptDiferido = null;
  if (btnInstalarPwa) btnInstalarPwa.classList.add("hidden");
});

if (btnInstalarPwa) {
  btnInstalarPwa.addEventListener("click", async () => {
    if (!pwaPromptDiferido) return;
    pwaPromptDiferido.prompt();
    try {
      await pwaPromptDiferido.userChoice;
    } catch {}
    pwaPromptDiferido = null;
    btnInstalarPwa.classList.add("hidden");
  });
}

window.addEventListener("online", actualizarEstadoRedPwa);
window.addEventListener("offline", actualizarEstadoRedPwa);

if ("serviceWorker" in navigator) {
  window.addEventListener("load", () => {
    navigator.serviceWorker
      .register("./sw.js", { scope: "./" })
      .then(() => navigator.serviceWorker.ready)
      .then(actualizarEstadoRedPwa)
      .catch(() => {});
  });
}


// =========================================================================
// Verificador criptográfico Ed25519 + SHA-256 (.wasm y .lxz) + Notario Lux
// =========================================================================
const CLAVE_OFICIAL_CARC3LT =
  "@f9733c1a7443e00547ed7b3ba73fcdb972142c527e1300f96c2a58da78ab7f6b";
const CLAVE_OFICIAL_NOTARIO =
  "@ba0370ad83ba1c1cea9793f891ba8caecf7e107145822c38edfde1bd4c7a624a";
const URL_NOTARIO_LUX = "https://notario.carc3lt.com/compilar";

const MAGIC_SELLO_LUX = new Uint8Array([0x4c, 0x55, 0x58, 0x53, 0x01]); // "LUXS\x01"
const DOMINIO_SELLO_WASM = new TextEncoder().encode("LUX-SELLO-V1\0");
const DOMINIO_SELLO_LXZ1 = new TextEncoder().encode("LUX-SELLO-LXZ1-V1\0");
const DOMINIO_SELLO_NOTARIO = new TextEncoder().encode("LUX-NOTARIO-V1\0");
const SPKI_ED25519_PREFIX = new Uint8Array([
  0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
]);

let ultimoArchivoVerificado = null;

function bytesAHex(u8) {
  let out = "";
  for (let i = 0; i < u8.length; i++) {
    out += u8[i].toString(16).padStart(2, "0");
  }
  return out;
}

function normalizarClavePublicaHex(texto) {
  const limpio = (texto || "").trim();
  if (!limpio) return null;
  const sinArroba = limpio.startsWith("@") ? limpio.slice(1) : limpio;
  if (!/^[0-9a-fA-F]{64}$/.test(sinArroba)) {
    throw new Error("Clave pública inválida: debe tener formato @<64 caracteres hex>");
  }
  return "@" + sinArroba.toLowerCase();
}

function concatenarU8(partes) {
  let total = 0;
  for (const p of partes) total += p.length;
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of partes) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

function leerU32LebAcotado(bytes, st, limite) {
  let res = 0;
  let shift = 0;
  for (let paso = 0; paso < 5; paso++) {
    if (st.pos >= limite) throw new Error("WASM truncado al leer entero LEB128");
    const b = bytes[st.pos++];
    const bits = b & 0x7f;
    if (paso === 4 && ((b & 0x80) !== 0 || bits > 0x0f)) {
      throw new Error("Entero LEB128 u32 con desbordamiento");
    }
    res |= bits << shift;
    if ((b & 0x80) === 0) return res >>> 0;
    shift += 7;
  }
  throw new Error("Entero LEB128 u32 excede 5 bytes");
}

function parsearWasmParaSello(bytes) {
  if (
    bytes.length < 8 ||
    bytes[0] !== 0x00 ||
    bytes[1] !== 0x61 ||
    bytes[2] !== 0x73 ||
    bytes[3] !== 0x6d ||
    bytes[4] !== 0x01 ||
    bytes[5] !== 0x00 ||
    bytes[6] !== 0x00 ||
    bytes[7] !== 0x00
  ) {
    throw new Error("Cabecera WASM inválida (se esperaba \\0asm\\x01\\0\\0\\0)");
  }

  const dec = new TextDecoder("utf-8", { fatal: true });
  const partesSinSello = [bytes.subarray(0, 8)];
  const partesBase = [bytes.subarray(0, 8)];
  const st = { pos: 8 };
  let payloadSello = null;
  let payloadNotario = null;
  let permisosLux = null;
  let firmaLux = null;
  let vioSello = false;
  let vioNotario = false;
  let vioPermisos = false;
  let vioFirma = false;
  const vioEstandar = new Uint8Array(13);

  while (st.pos < bytes.length) {
    const secInicio = st.pos;
    const id = bytes[st.pos++];
    if (id > 12) throw new Error(`ID de sección WASM inválido: 0x${id.toString(16)}`);
    const secLen = leerU32LebAcotado(bytes, st, bytes.length);
    const payloadInicio = st.pos;
    const secFin = payloadInicio + secLen;
    if (secFin > bytes.length) {
      throw new Error("Sección WASM truncada o bytes sobrantes al final");
    }

    if (id === 0) {
      const sub = { pos: payloadInicio };
      const nameLen = leerU32LebAcotado(bytes, sub, secFin);
      const nameFin = sub.pos + nameLen;
      if (nameFin > secFin) throw new Error("Nombre de sección custom WASM truncado");
      let nombre;
      try {
        nombre = dec.decode(bytes.subarray(sub.pos, nameFin));
      } catch {
        throw new Error("Nombre de sección custom WASM no es UTF-8 válido");
      }
      const datosSec = bytes.subarray(nameFin, secFin);
      if (nombre === "lux.sello") {
        if (vioSello) throw new Error("Sección custom 'lux.sello' duplicada en el módulo WASM");
        vioSello = true;
        payloadSello = datosSec;
      } else if (nombre === "lux.notario") {
        if (vioNotario) throw new Error("Sección custom 'lux.notario' duplicada en el módulo WASM");
        vioNotario = true;
        payloadNotario = datosSec;
        partesSinSello.push(bytes.subarray(secInicio, secFin));
      } else {
        if (nombre === "lux.permisos") {
          if (vioPermisos) throw new Error("Sección custom 'lux.permisos' duplicada");
          vioPermisos = true;
          try { permisosLux = dec.decode(datosSec); } catch { permisosLux = "(no UTF-8)"; }
        } else if (nombre === "lux.firma") {
          if (vioFirma) throw new Error("Sección custom 'lux.firma' duplicada");
          vioFirma = true;
          try { firmaLux = dec.decode(datosSec); } catch { firmaLux = "(no UTF-8)"; }
        }
        partesSinSello.push(bytes.subarray(secInicio, secFin));
        partesBase.push(bytes.subarray(secInicio, secFin));
      }
    } else {
      if (vioEstandar[id]) {
        throw new Error(`Sección WASM estándar duplicada (id=${id})`);
      }
      vioEstandar[id] = 1;
      partesSinSello.push(bytes.subarray(secInicio, secFin));
      partesBase.push(bytes.subarray(secInicio, secFin));
    }
    st.pos = secFin;
  }

  return {
    contenidoSinSello: concatenarU8(partesSinSello),
    contenidoBase: concatenarU8(partesBase),
    payloadSello,
    payloadNotario,
    permisosLux,
    firmaLux,
  };
}

function parsearLxz1ParaSello(bytes) {
  if (
    bytes.length < 48 ||
    bytes[0] !== 0x4c ||
    bytes[1] !== 0x58 ||
    bytes[2] !== 0x5a ||
    bytes[3] !== 0x31
  ) {
    throw new Error("Cabecera LXZ1 inválida");
  }
  const tipoByte = bytes[4];
  const tipo =
    tipoByte === 1
      ? "wasm"
      : tipoByte === 2
      ? "aot_cranelift"
      : tipoByte === 3
      ? "generico"
      : null;
  if (!tipo) throw new Error(`Tipo de payload LXZ1 desconocido: ${tipoByte}`);

  const flags = bytes[5];
  const conSello = (flags & 0x02) !== 0;
  const nivelZstd = bytes[6];
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const tamanoOriginal = Number(dv.getBigUint64(8, true));
  const sha256Payload = bytesAHex(bytes.subarray(16, 48));

  if (!conSello) {
    return { tipo, nivelZstd, tamanoOriginal, sha256Payload, payloadSello: null, canonico: null };
  }

  if (bytes.length < 48 + 8) {
    throw new Error("Contenedor LXZ1 sellado truncado: falta bloque de firma");
  }
  const total = bytes.length;
  if (
    bytes[total - 4] !== 0x4c ||
    bytes[total - 3] !== 0x58 ||
    bytes[total - 2] !== 0x53 ||
    bytes[total - 1] !== 0x31
  ) {
    throw new Error("Contenedor LXZ1 sellado inválido: marcador final 'LXS1' ausente o alterado");
  }
  const selloLen = dv.getUint32(total - 8, true);
  if (selloLen === 0 || selloLen > 4096) {
    throw new Error(`Longitud de sello LXZ1 inválida: ${selloLen} bytes`);
  }
  const finSello = total - 8;
  const inicioSello = finSello - selloLen;
  if (inicioSello < 48) {
    throw new Error("Contenedor LXZ1 sellado inválido: el sello invade la cabecera LXZ1");
  }
  const canonico = bytes.slice(0, inicioSello);
  canonico[5] &= ~0x02;
  return {
    tipo,
    nivelZstd,
    tamanoOriginal,
    sha256Payload,
    payloadSello: bytes.subarray(inicioSello, finSello),
    canonico,
  };
}

async function importarClavePublicaEd25519(pubBytes) {
  if (!window.crypto || !window.crypto.subtle) {
    throw new Error("Este navegador no expone Web Crypto API (crypto.subtle)");
  }
  try {
    return await crypto.subtle.importKey("raw", pubBytes, { name: "Ed25519" }, false, ["verify"]);
  } catch {
    const spki = new Uint8Array(44);
    spki.set(SPKI_ED25519_PREFIX, 0);
    spki.set(pubBytes, 12);
    try {
      return await crypto.subtle.importKey("spki", spki, { name: "Ed25519" }, false, ["verify"]);
    } catch {
      throw new Error(
        "Tu navegador actual no soporta verificación Ed25519 en Web Crypto; usa Chrome/Edge/Firefox/Safari reciente o 'lux verificar' en CLI"
      );
    }
  }
}

async function verificarPayloadSelloWeb(payload, dominio, etiqueta, contenidoAHashear) {
  const cabeceraMin = 5 + 1 + 8 + 32 + 2;
  if (payload.length < cabeceraMin + 1 + 64) {
    throw new Error(`Payload de sello '${etiqueta}' truncado`);
  }
  for (let i = 0; i < 5; i++) {
    if (payload[i] !== MAGIC_SELLO_LUX[i]) {
      throw new Error(`Magic o versión inválida en sello '${etiqueta}'`);
    }
  }
  const alg = payload[5];
  if (alg !== 0x01) {
    throw new Error(`Algoritmo de firma no soportado en '${etiqueta}': 0x${alg.toString(16)}`);
  }

  const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const timestampUnix = Number(dv.getBigUint64(6, true));
  const tsBytes = payload.subarray(6, 14);
  const clavePublica = payload.subarray(14, 46);
  const autorLenBytes = payload.subarray(46, 48);
  const autorLen = dv.getUint16(46, true);
  if (autorLen === 0 || autorLen > 128) {
    throw new Error(`Longitud de autor inválida en '${etiqueta}': ${autorLen}`);
  }
  const esperadoTotal = 48 + autorLen + 64;
  if (payload.length !== esperadoTotal) {
    throw new Error(
      payload.length < esperadoTotal
        ? `Payload de sello '${etiqueta}' truncado`
        : `Bytes sobrantes en el payload de '${etiqueta}'`
    );
  }

  const autorBytes = payload.subarray(48, 48 + autorLen);
  let autor;
  try {
    autor = new TextDecoder("utf-8", { fatal: true }).decode(autorBytes);
  } catch {
    throw new Error(`Campo autor en '${etiqueta}' no es UTF-8 válido`);
  }
  if (!autor.trim()) throw new Error("El autor del sello no puede estar vacío");

  const firma = payload.subarray(48 + autorLen, 48 + autorLen + 64);
  const sha256Buf = await crypto.subtle.digest("SHA-256", contenidoAHashear);
  const sha256 = new Uint8Array(sha256Buf);

  const msg = concatenarU8([
    dominio,
    new Uint8Array([alg]),
    tsBytes,
    clavePublica,
    autorLenBytes,
    autorBytes,
    sha256,
  ]);

  const cryptoKey = await importarClavePublicaEd25519(clavePublica);
  const firmaValida = await crypto.subtle.verify({ name: "Ed25519" }, cryptoKey, firma, msg);
  if (!firmaValida) {
    throw new Error(
      `Firma Ed25519 inválida en '${etiqueta}': el binario fue alterado o el sello es corrupto`
    );
  }

  return {
    autor,
    idFirmante: "@" + bytesAHex(clavePublica),
    timestampUnix,
    sha256Contenido: bytesAHex(sha256),
  };
}

async function verificarBinarioLuxLocal(nombreArchivo, bytes, claveEsperadaTexto) {
  const claveEsperada = normalizarClavePublicaHex(claveEsperadaTexto);
  const esWasm =
    bytes.length >= 4 &&
    bytes[0] === 0x00 &&
    bytes[1] === 0x61 &&
    bytes[2] === 0x73 &&
    bytes[3] === 0x6d;
  const esLxz1 =
    bytes.length >= 4 &&
    bytes[0] === 0x4c &&
    bytes[1] === 0x58 &&
    bytes[2] === 0x5a &&
    bytes[3] === 0x31;
  const esLuxb =
    bytes.length >= 4 &&
    bytes[0] === 0x4c &&
    bytes[1] === 0x55 &&
    bytes[2] === 0x58 &&
    bytes[3] === 0x42;

  if (esLuxb) {
    return {
      estado: "info",
      formato: "Bóveda .luxb",
      mensaje:
        "Archivo reconocido como bóveda cifrada .luxb. Verifícala desde la CLI con: lux verificar <archivo.luxb> --clave-publica " +
        (claveEsperada || CLAVE_OFICIAL_CARC3LT),
      detalles: { tamano: bytes.length },
      claveEsperada,
    };
  }

  if (esWasm) {
    const parsed = parsearWasmParaSello(bytes);
    let notario = null;
    if (parsed.payloadNotario) {
      const infoNotario = await verificarPayloadSelloWeb(
        parsed.payloadNotario,
        DOMINIO_SELLO_NOTARIO,
        "lux.notario",
        parsed.contenidoBase
      );
      notario = {
        oficial: infoNotario.idFirmante === CLAVE_OFICIAL_NOTARIO,
        info: infoNotario,
      };
    }

    const etiquetasFormato = [];
    if (notario) etiquetasFormato.push("lux.notario");
    if (parsed.payloadSello) etiquetasFormato.push("lux.sello");
    const formatoTxt =
      etiquetasFormato.length > 0
        ? `Módulo WASM (.wasm · ${etiquetasFormato.join(" + ")})`
        : "Módulo WASM (.wasm)";

    if (!parsed.payloadSello) {
      return {
        estado: notario ? "solo_notario" : "sin_sello",
        formato: formatoTxt,
        notario,
        detalles: {
          tamano: bytes.length,
          permisosLux: parsed.permisosLux,
          firmaLux: parsed.firmaLux,
        },
        claveEsperada,
      };
    }

    const info = await verificarPayloadSelloWeb(
      parsed.payloadSello,
      DOMINIO_SELLO_WASM,
      "lux.sello",
      parsed.contenidoSinSello
    );
    const coincide = !claveEsperada || info.idFirmante === claveEsperada;
    return {
      estado: coincide ? "valido" : "otro_firmante",
      formato: formatoTxt,
      info,
      notario,
      detalles: {
        tamano: bytes.length,
        permisosLux: parsed.permisosLux,
        firmaLux: parsed.firmaLux,
      },
      claveEsperada,
    };
  }

  if (esLxz1) {
    const parsed = parsearLxz1ParaSello(bytes);
    if (!parsed.payloadSello) {
      return {
        estado: "sin_sello",
        formato: `Contenedor LXZ1 (${parsed.tipo})`,
        detalles: {
          tamano: bytes.length,
          nivelZstd: parsed.nivelZstd,
          tamanoOriginal: parsed.tamanoOriginal,
          sha256Payload: parsed.sha256Payload,
          notaLxz:
            parsed.tipo === "wasm"
              ? "Este .lxz no tiene sello externo LXS1 (si fue firmado solo dentro del WASM comprimido, re-fírmalo con 'lux firmar archivo.lxz' o verifícalo con 'lux verificar')."
              : "Este contenedor .lxz no tiene sello criptográfico Ed25519 (usa 'lux firmar archivo.lxz').",
        },
        claveEsperada,
      };
    }
    const info = await verificarPayloadSelloWeb(
      parsed.payloadSello,
      DOMINIO_SELLO_LXZ1,
      "LXZ1/lux.sello",
      parsed.canonico
    );
    const coincide = !claveEsperada || info.idFirmante === claveEsperada;
    return {
      estado: coincide ? "valido" : "otro_firmante",
      formato: `Contenedor LXZ1 (${parsed.tipo} · LXS1)`,
      info,
      detalles: {
        tamano: bytes.length,
        nivelZstd: parsed.nivelZstd,
        tamanoOriginal: parsed.tamanoOriginal,
        sha256Payload: parsed.sha256Payload,
      },
      claveEsperada,
    };
  }

  throw new Error(
    `El archivo '${nombreArchivo}' no es un módulo WebAssembly (.wasm) ni un contenedor Lux (.lxz)`
  );
}

function formatearFechaUtc(ts) {
  return ts
    ? new Date(ts * 1000).toISOString().replace("T", " ").slice(0, 19) + " UTC"
    : "0";
}

function renderizarResultadoVerificacionSello(nombreArchivo, resultado, claveInputValor) {
  const esClaveOficial =
    (resultado.claveEsperada || "").toLowerCase() === CLAVE_OFICIAL_CARC3LT;

  const badges = [];
  if (resultado.notario) {
    if (resultado.notario.oficial) {
      badges.push(
        `<span class="badge badge-safe">🏛️ Compilador oficial Lux verificado (lux.notario)</span>`
      );
    } else {
      badges.push(
        `<span class="badge badge-warn">⚠️ Sello lux.notario íntegro, pero de notario externo</span>`
      );
    }
  }

  if (resultado.estado === "valido") {
    badges.push(
      esClaveOficial
        ? `<span class="badge badge-safe">✅ Sello oficial CARC3LT verificado (Ed25519 + SHA-256)</span>`
        : resultado.claveEsperada
        ? `<span class="badge badge-safe">✅ Sello Ed25519 de autor verificado (clave confiable)</span>`
        : `<span class="badge badge-caps">✓ Sello de autor Ed25519 íntegro (sin clave esperada fijada)</span>`
    );
  } else if (resultado.estado === "solo_notario") {
    badges.push(`<span class="badge badge-caps">⚪ Sin sello de autor (lux.sello)</span>`);
  } else if (resultado.estado === "otro_firmante") {
    badges.push(
      `<span class="badge badge-warn">⚠️ Sello de autor íntegro, pero NO pertenece a la clave esperada${esClaveOficial ? " (no es oficial CARC3LT)" : ""}</span>`
    );
  } else if (resultado.estado === "sin_sello") {
    badges.push(`<span class="badge badge-warn">⚪ Sin sello criptográfico Ed25519</span>`);
  } else if (resultado.estado === "info") {
    badges.push(`<span class="badge badge-caps">ℹ ${escaparHtml(resultado.formato)}</span>`);
  } else {
    badges.push(`<span class="badge badge-block">✖ ALTERADO / Firma Ed25519 inválida</span>`);
  }

  const filas = [
    ["Archivo", escaparHtml(nombreArchivo)],
    ["Formato", escaparHtml(resultado.formato || "Desconocido")],
  ];
  if (resultado.detalles && resultado.detalles.tamano != null) {
    filas.push(["Tamaño", `${resultado.detalles.tamano} bytes`]);
  }
  if (resultado.detalles && resultado.detalles.permisosLux != null) {
    filas.push(["lux.permisos", escaparHtml(resultado.detalles.permisosLux || "(ninguno)")]);
  }
  if (resultado.detalles && resultado.detalles.firmaLux != null) {
    filas.push([
      "lux.firma (etiqueta)",
      `${escaparHtml(resultado.detalles.firmaLux)} (informativa, no criptográfica)`,
    ]);
  }
  if (resultado.detalles && resultado.detalles.nivelZstd != null) {
    filas.push([
      "Zstd LXZ1",
      `nivel ${resultado.detalles.nivelZstd} · original ${resultado.detalles.tamanoOriginal} bytes`,
    ]);
  }
  if (resultado.notario && resultado.notario.info) {
    const n = resultado.notario.info;
    filas.push(["Notario compilador", escaparHtml(n.autor)]);
    filas.push(["ID notario", `<span class="sello-mono">${escaparHtml(n.idFirmante)}</span>`]);
    filas.push(["Fecha notario", `${escaparHtml(formatearFechaUtc(n.timestampUnix))} (${n.timestampUnix})`]);
    filas.push(["SHA-256 base", `<span class="sello-mono">${escaparHtml(n.sha256Contenido)}</span>`]);
  }
  if (resultado.info) {
    filas.push(["Autor sellado", escaparHtml(resultado.info.autor)]);
    filas.push([
      "ID firmante",
      `<span class="sello-mono">${escaparHtml(resultado.info.idFirmante)}</span>`,
    ]);
    filas.push([
      "Fecha sello",
      `${escaparHtml(formatearFechaUtc(resultado.info.timestampUnix))} (${resultado.info.timestampUnix})`,
    ]);
    filas.push([
      "SHA-256 sellado",
      `<span class="sello-mono">${escaparHtml(resultado.info.sha256Contenido)}</span>`,
    ]);
  }
  if (resultado.estado === "otro_firmante" && resultado.claveEsperada) {
    filas.push([
      "Clave esperada",
      `<span class="sello-mono">${escaparHtml(resultado.claveEsperada)}</span>`,
    ]);
  }
  if (resultado.detalles && resultado.detalles.notaLxz) {
    filas.push(["Nota", escaparHtml(resultado.detalles.notaLxz)]);
  }
  if (resultado.mensaje) {
    filas.push(["Detalle", escaparHtml(resultado.mensaje)]);
  }

  const gridHtml = filas
    .map(([k, v]) => `<span class="meta-key">${k}</span><span class="meta-val">${v}</span>`)
    .join("");

  tamanoWasmEl.textContent =
    resultado.detalles && resultado.detalles.tamano != null
      ? `${resultado.detalles.tamano} bytes`
      : "";

  auditoriaEl.innerHTML = `
    <div style="display:flex;flex-wrap:wrap;gap:6px;">${badges.join("")}</div>
    <div class="meta-grid">${gridHtml}</div>
    <div class="sello-key-row">
      <input
        id="sello-clave-esperada"
        type="text"
        class="sello-key-input"
        value="${escaparHtml(claveInputValor)}"
        placeholder="Clave pública de autor @<64 hex> (vacío = solo integridad)"
        spellcheck="false"
      />
      <button id="btn-sello-recheck" type="button" class="btn-small">↻ Comprobar</button>
      <button id="btn-sello-oficial" type="button" class="btn-small" title="Restaurar clave pública oficial de CARC3LT">CARC3LT oficial</button>
    </div>
    <div class="meta-key" style="margin-top:6px;">
      Verificación 100 % local en tu navegador (Web Crypto Ed25519 + SHA-256). El archivo nunca sale de tu dispositivo.
    </div>
  `;

  const inp = document.getElementById("sello-clave-esperada");
  const btnRecheck = document.getElementById("btn-sello-recheck");
  const btnOficial = document.getElementById("btn-sello-oficial");
  if (btnRecheck && inp) {
    btnRecheck.addEventListener("click", () => {
      if (ultimoArchivoVerificado) {
        ejecutarVerificacionArchivoLocal(
          ultimoArchivoVerificado.nombre,
          ultimoArchivoVerificado.bytes,
          inp.value
        );
      }
    });
  }
  if (btnOficial && inp) {
    btnOficial.addEventListener("click", () => {
      inp.value = CLAVE_OFICIAL_CARC3LT;
      if (ultimoArchivoVerificado) {
        ejecutarVerificacionArchivoLocal(
          ultimoArchivoVerificado.nombre,
          ultimoArchivoVerificado.bytes,
          CLAVE_OFICIAL_CARC3LT
        );
      }
    });
  }
}

async function ejecutarVerificacionArchivoLocal(nombre, bytes, claveTexto) {
  const claveActual = claveTexto !== undefined ? claveTexto : CLAVE_OFICIAL_CARC3LT;
  ultimoArchivoVerificado = { nombre, bytes };
  try {
    const res = await verificarBinarioLuxLocal(nombre, bytes, claveActual);
    renderizarResultadoVerificacionSello(nombre, res, claveActual);
  } catch (err) {
    renderizarResultadoVerificacionSello(
      nombre,
      {
        estado: "invalido",
        formato: nombre.endsWith(".lxz") ? "Contenedor LXZ1" : "Binario Lux",
        mensaje: err && err.message ? err.message : String(err),
        detalles: { tamano: bytes.length },
        claveEsperada: null,
      },
      claveActual
    );
  }
}

const selloFileInputEl = document.getElementById("sello-file-input");
if (selloFileInputEl) {
  selloFileInputEl.addEventListener("change", async (ev) => {
    const file = ev.target.files && ev.target.files[0];
    if (!file) return;
    const buf = await file.arrayBuffer();
    const inp = document.getElementById("sello-clave-esperada");
    await ejecutarVerificacionArchivoLocal(
      file.name,
      new Uint8Array(buf),
      inp ? inp.value : CLAVE_OFICIAL_CARC3LT
    );
    selloFileInputEl.value = "";
  });
}

const paneAuditoriaEl = auditoriaEl ? auditoriaEl.closest(".pane") : null;
if (paneAuditoriaEl) {
  paneAuditoriaEl.addEventListener("dragover", (ev) => {
    ev.preventDefault();
    paneAuditoriaEl.classList.add("drag-over");
  });
  paneAuditoriaEl.addEventListener("dragleave", () => {
    paneAuditoriaEl.classList.remove("drag-over");
  });
  paneAuditoriaEl.addEventListener("drop", async (ev) => {
    ev.preventDefault();
    paneAuditoriaEl.classList.remove("drag-over");
    const file = ev.dataTransfer && ev.dataTransfer.files && ev.dataTransfer.files[0];
    if (!file) return;
    const buf = await file.arrayBuffer();
    const inp = document.getElementById("sello-clave-esperada");
    await ejecutarVerificacionArchivoLocal(
      file.name,
      new Uint8Array(buf),
      inp ? inp.value : CLAVE_OFICIAL_CARC3LT
    );
  });
}

const btnDescargarCert = document.getElementById("btn-descargar-cert");
if (btnDescargarCert) {
  btnDescargarCert.addEventListener("click", async () => {
    const codigo = editor ? editor.value : "";
    if (!codigo.trim()) {
      estadoEl.textContent = "Escribe código Lux antes de certificar";
      return;
    }
    const textoOriginal = btnDescargarCert.textContent;
    btnDescargarCert.disabled = true;
    btnDescargarCert.textContent = "⏳ Certificando...";
    estadoEl.textContent = "Compilando y sellando en notario.carc3lt.com...";
    try {
      const resp = await fetch(URL_NOTARIO_LUX, {
        method: "POST",
        headers: { "Content-Type": "text/plain; charset=utf-8" },
        body: codigo,
      });
      if (!resp.ok) {
        let detalle = `HTTP ${resp.status}`;
        try {
          const j = await resp.json();
          if (j && j.error) detalle = j.error;
        } catch {}
        throw new Error(detalle);
      }
      const bytes = new Uint8Array(await resp.arrayBuffer());
      await ejecutarVerificacionArchivoLocal("programa_certificado.wasm", bytes, CLAVE_OFICIAL_CARC3LT);

      const blob = new Blob([bytes], { type: "application/wasm" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "programa_certificado.wasm";
      a.click();
      URL.revokeObjectURL(url);
      estadoEl.textContent = `Certificado por notario.carc3lt.com (${bytes.length} bytes)`;
    } catch (err) {
      estadoEl.textContent = `Error del notario: ${err && err.message ? err.message : err}`;
    } finally {
      btnDescargarCert.disabled = false;
      btnDescargarCert.textContent = textoOriginal;
    }
  });
}
