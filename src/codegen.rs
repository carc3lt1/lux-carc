use crate::ast::{Capacidades, Expr, OpBinario, OpUnario, Programa, Sentencia, Tipo};
use std::borrow::Cow;
use std::collections::HashMap;
use wasm_encoder::{
    BlockType, CodeSection, CustomSection, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, ImportSection, Instruction, MemArg, MemorySection, MemoryType, Module,
    TypeSection, ValType,
};

// Direcciones fijas en memoria lineal
const ADDR_IOV_BUF: i32 = 0;
const ADDR_IOV_LEN: i32 = 4;
const ADDR_NWRITTEN: i32 = 8;
const ADDR_HEAP_PTR: i32 = 12;
const ADDR_NEWLINE: i32 = 16;
const ADDR_EMPTY_STR: i32 = 20;
const ADDR_VERDADERO: i32 = 24;
const ADDR_FALSO: i32 = 40;
const STATIC_START: u32 = 56;

#[derive(Clone, Copy)]
struct IndicesRuntime {
    fd_write: Option<u32>,
    fd_read: Option<u32>,
    alloc: u32,
    i64_to_str: u32,
    bool_to_str: u32,
    str_concat: u32,
    str_eq: u32,
    str_len: u32,
    str_to_i64: u32,
    print_bytes: Option<u32>,
    print_str: Option<u32>,
    print_i64: Option<u32>,
    print_bool: Option<u32>,
    read_line: Option<u32>,
}

#[derive(Clone)]
struct InfoFuncion {
    fn_idx: u32,
    retorno: Tipo,
}

#[derive(Clone)]
enum Ubicacion {
    Local(u32),
    Global(u32),
}

struct ContextoFn {
    es_global: bool,
    ambitos: Vec<HashMap<String, (Ubicacion, Tipo)>>,
    locales_extra: Vec<(u32, ValType)>,
    siguiente_local: u32,
    profundidad_bloques: u32,
    pila_bucles: Vec<u32>,
    instrs: Vec<Instruction<'static>>,
}

impl ContextoFn {
    fn nuevo(es_global: bool, num_params: u32) -> Self {
        Self {
            es_global,
            ambitos: vec![HashMap::new()],
            locales_extra: Vec::new(),
            siguiente_local: num_params,
            profundidad_bloques: 0,
            pila_bucles: Vec::new(),
            instrs: Vec::new(),
        }
    }

    fn alloc_local(&mut self, vt: ValType) -> u32 {
        let idx = self.siguiente_local;
        self.siguiente_local += 1;
        self.locales_extra.push((1, vt));
        idx
    }

    fn buscar_local(&self, nombre: &str) -> Option<(Ubicacion, Tipo)> {
        for a in self.ambitos.iter().rev() {
            if let Some(v) = a.get(nombre) {
                return Some(v.clone());
            }
        }
        None
    }
}

pub fn compilar(programa: &Programa, caps: &Capacidades) -> Result<Vec<u8>, String> {
    // 1. Asignar índices de funciones según capacidades (0 imports si no pide nada)
    let mut siguiente_fn = 0u32;

    let fd_write = if caps.consola {
        let i = siguiente_fn;
        siguiente_fn += 1;
        Some(i)
    } else {
        None
    };

    let fd_read = if caps.teclado {
        let i = siguiente_fn;
        siguiente_fn += 1;
        Some(i)
    } else {
        None
    };

    let alloc = siguiente_fn;
    siguiente_fn += 1;
    let i64_to_str = siguiente_fn;
    siguiente_fn += 1;
    let bool_to_str = siguiente_fn;
    siguiente_fn += 1;
    let str_concat = siguiente_fn;
    siguiente_fn += 1;
    let str_eq = siguiente_fn;
    siguiente_fn += 1;
    let str_len = siguiente_fn;
    siguiente_fn += 1;
    let str_to_i64 = siguiente_fn;
    siguiente_fn += 1;

    let (print_bytes, print_str, print_i64, print_bool) = if caps.consola {
        let pb = siguiente_fn;
        siguiente_fn += 1;
        let ps = siguiente_fn;
        siguiente_fn += 1;
        let pi = siguiente_fn;
        siguiente_fn += 1;
        let pbo = siguiente_fn;
        siguiente_fn += 1;
        (Some(pb), Some(ps), Some(pi), Some(pbo))
    } else {
        (None, None, None, None)
    };

    let read_line = if caps.teclado {
        let i = siguiente_fn;
        siguiente_fn += 1;
        Some(i)
    } else {
        None
    };

    let rt = IndicesRuntime {
        fd_write,
        fd_read,
        alloc,
        i64_to_str,
        bool_to_str,
        str_concat,
        str_eq,
        str_len,
        str_to_i64,
        print_bytes,
        print_str,
        print_i64,
        print_bool,
        read_line,
    };

    let mut gen = Generador {
        rt,
        funciones: HashMap::new(),
        globales: HashMap::new(),
        textos_estaticos: Vec::new(),
        cursor_estatico: STATIC_START,
    };

    // Registrar funciones nativas
    gen.funciones.insert(
        "longitud".to_string(),
        InfoFuncion {
            fn_idx: rt.str_len,
            retorno: Tipo::Entero,
        },
    );
    gen.funciones.insert(
        "a_entero".to_string(),
        InfoFuncion {
            fn_idx: rt.str_to_i64,
            retorno: Tipo::Entero,
        },
    );
    if let Some(rl) = rt.read_line {
        gen.funciones.insert(
            "leer".to_string(),
            InfoFuncion {
                fn_idx: rl,
                retorno: Tipo::Texto,
            },
        );
    }

    // 2. Sección de tipos (0..9 fijos del runtime, 10.. funciones de usuario)
    let mut types = TypeSection::new();
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        [ValType::I32],
    ); // 0: fd_write / fd_read
    types.ty().function([], []); // 1: () -> ()
    types.ty().function([ValType::I32], [ValType::I32]); // 2: alloc / bool_to_str
    types.ty().function([ValType::I32, ValType::I32], []); // 3: print_bytes
    types.ty().function([ValType::I32], []); // 4: print_str / print_bool
    types.ty().function([ValType::I64], [ValType::I32]); // 5: i64_to_str
    types
        .ty()
        .function([ValType::I32, ValType::I32], [ValType::I32]); // 6: str_concat / str_eq
    types.ty().function([ValType::I64], []); // 7: print_i64
    types.ty().function([ValType::I32], [ValType::I64]); // 8: str_len / str_to_i64
    types.ty().function([], [ValType::I32]); // 9: read_line

    let mut defs_usuario = Vec::new();
    for s in &programa.sentencias {
        if let Sentencia::Funcion {
            nombre,
            parametros,
            tipo_retorno,
            cuerpo,
            ..
        } = s
        {
            let params_wasm: Vec<ValType> = parametros.iter().map(|p| valtype(&p.tipo)).collect();
            let ret = tipo_retorno.clone().unwrap_or(Tipo::Vacio);
            let res_wasm: Vec<ValType> = match &ret {
                Tipo::Vacio => vec![],
                t => vec![valtype(t)],
            };
            types.ty().function(params_wasm, res_wasm);

            gen.funciones.insert(
                nombre.clone(),
                InfoFuncion {
                    fn_idx: siguiente_fn,
                    retorno: ret.clone(),
                },
            );
            defs_usuario.push((nombre.clone(), siguiente_fn, parametros.clone(), ret, cuerpo.clone()));
            siguiente_fn += 1;
        }
    }

    let fn_start_idx = siguiente_fn;

    // 3. Compilar cuerpo principal (_start)
    let mut ctx_start = ContextoFn::nuevo(true, 0);
    for s in &programa.sentencias {
        if !matches!(s, Sentencia::Funcion { .. } | Sentencia::Pide { .. }) {
            gen.emitir_sentencia(s, &mut ctx_start);
        }
    }

    // 4. Compilar funciones de usuario
    let mut funciones_compiladas = Vec::new();
    for (_, _, params, ret, cuerpo) in &defs_usuario {
        let mut ctx = ContextoFn::nuevo(false, params.len() as u32);
        for (i, p) in params.iter().enumerate() {
            ctx.ambitos[0].insert(p.nombre.clone(), (Ubicacion::Local(i as u32), p.tipo.clone()));
        }
        for s in cuerpo {
            gen.emitir_sentencia(s, &mut ctx);
        }
        match ret {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Const(0)),
            Tipo::Booleano => ctx.instrs.push(Instruction::I32Const(0)),
            Tipo::Texto => ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR)),
            Tipo::Vacio => {}
        }
        ctx.instrs.push(Instruction::End);

        let mut f = Function::new(ctx.locales_extra);
        for instr in &ctx.instrs {
            f.instruction(instr);
        }
        funciones_compiladas.push(f);
    }

    // 5. Armar _start con inicialización de memoria estática + heap_ptr
    let heap_inicio = (gen.cursor_estatico + 7) & !7;
    let mut f_start = Function::new(ctx_start.locales_extra);
    gen.emitir_init_memoria(&mut f_start, heap_inicio);
    for instr in &ctx_start.instrs {
        f_start.instruction(instr);
    }
    f_start.instruction(&Instruction::End);

    // 6. Ensamblar módulo WASM
    let mut module = Module::new();
    module.section(&types);

    // Solo agrega sección de imports si pidió capacidades (sandbox real)
    if caps.consola || caps.teclado {
        let mut imports = ImportSection::new();
        if caps.consola {
            imports.import(
                "wasi_snapshot_preview1",
                "fd_write",
                EntityType::Function(0),
            );
        }
        if caps.teclado {
            imports.import(
                "wasi_snapshot_preview1",
                "fd_read",
                EntityType::Function(0),
            );
        }
        module.section(&imports);
    }

    let mut funcs = FunctionSection::new();
    funcs.function(2); // alloc
    funcs.function(5); // i64_to_str
    funcs.function(2); // bool_to_str
    funcs.function(6); // str_concat
    funcs.function(6); // str_eq
    funcs.function(8); // str_len
    funcs.function(8); // str_to_i64
    if caps.consola {
        funcs.function(3); // print_bytes
        funcs.function(4); // print_str
        funcs.function(7); // print_i64
        funcs.function(4); // print_bool
    }
    if caps.teclado {
        funcs.function(9); // read_line
    }
    for (i, _) in defs_usuario.iter().enumerate() {
        funcs.function(10 + i as u32);
    }
    funcs.function(1); // _start
    module.section(&funcs);

    let mut memory = MemorySection::new();
    memory.memory(MemoryType {
        minimum: 16,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    module.section(&memory);

    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    exports.export("_start", ExportKind::Func, fn_start_idx);
    // Exportar funciones de usuario para usar módulos Lux puros desde otros lenguajes/JS
    for (nombre, idx, _, _, _) in &defs_usuario {
        exports.export(nombre, ExportKind::Func, *idx);
    }
    module.section(&exports);

    let mut code = CodeSection::new();
    code.function(&runtime_alloc());
    code.function(&runtime_i64_to_str(rt.alloc));
    code.function(&runtime_bool_to_str());
    code.function(&runtime_str_concat(rt.alloc));
    code.function(&runtime_str_eq());
    code.function(&runtime_str_len());
    code.function(&runtime_str_to_i64());
    if let (Some(fd_w), Some(pb), Some(ps)) = (rt.fd_write, rt.print_bytes, rt.print_str) {
        code.function(&runtime_print_bytes(fd_w));
        code.function(&runtime_print_str(pb));
        code.function(&runtime_print_i64(rt.i64_to_str, ps));
        code.function(&runtime_print_bool(rt.bool_to_str, ps));
    }
    if let Some(fd_r) = rt.fd_read {
        code.function(&runtime_read_line(rt.alloc, fd_r));
    }
    for f in &funciones_compiladas {
        code.function(f);
    }
    code.function(&f_start);
    module.section(&code);

    // Sección auditable "lux.permisos" incrustada en el binario WASM
    let mut lista_permisos = Vec::new();
    if caps.consola {
        lista_permisos.push("consola");
    }
    if caps.teclado {
        lista_permisos.push("teclado");
    }
    let metadata = if lista_permisos.is_empty() {
        "ninguno (caja cerrada pura)".to_string()
    } else {
        lista_permisos.join(",")
    };
    module.section(&CustomSection {
        name: Cow::Borrowed("lux.permisos"),
        data: Cow::Borrowed(metadata.as_bytes()),
    });

    Ok(module.finish())
}

struct Generador {
    rt: IndicesRuntime,
    funciones: HashMap<String, InfoFuncion>,
    globales: HashMap<String, (u32, Tipo)>,
    textos_estaticos: Vec<(u32, String)>,
    cursor_estatico: u32,
}

impl Generador {
    fn reservar_global(&mut self) -> u32 {
        self.cursor_estatico = (self.cursor_estatico + 7) & !7;
        let addr = self.cursor_estatico;
        self.cursor_estatico += 8;
        addr
    }

    fn registrar_texto(&mut self, s: &str) -> u32 {
        for (addr, existente) in &self.textos_estaticos {
            if existente == s {
                return *addr;
            }
        }
        self.cursor_estatico = (self.cursor_estatico + 3) & !3;
        let addr = self.cursor_estatico;
        self.cursor_estatico += 4 + s.len() as u32;
        self.textos_estaticos.push((addr, s.to_string()));
        addr
    }

    fn buscar_variable(&self, nombre: &str, ctx: &ContextoFn) -> (Ubicacion, Tipo) {
        if let Some(local) = ctx.buscar_local(nombre) {
            return local;
        }
        let (addr, tipo) = self.globales.get(nombre).unwrap();
        (Ubicacion::Global(*addr), tipo.clone())
    }

    fn inferir_tipo(&self, expr: &Expr, ctx: &ContextoFn) -> Tipo {
        match expr {
            Expr::Entero(_, _) => Tipo::Entero,
            Expr::Booleano(_, _) => Tipo::Booleano,
            Expr::Texto(_, _) => Tipo::Texto,
            Expr::Variable(n, _) => self.buscar_variable(n, ctx).1,
            Expr::Unaria { op, .. } => match op {
                OpUnario::Negar => Tipo::Entero,
                OpUnario::No => Tipo::Booleano,
            },
            Expr::Binaria { izq, op, der, .. } => match op {
                OpBinario::Suma => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Texto || td == Tipo::Texto {
                        Tipo::Texto
                    } else {
                        Tipo::Entero
                    }
                }
                OpBinario::Resta | OpBinario::Mult | OpBinario::Div | OpBinario::Mod => {
                    Tipo::Entero
                }
                _ => Tipo::Booleano,
            },
            Expr::Llamada { nombre, .. } => self.funciones.get(nombre).unwrap().retorno.clone(),
        }
    }

    fn emitir_sentencia(&mut self, s: &Sentencia, ctx: &mut ContextoFn) {
        match s {
            Sentencia::Pide { .. } | Sentencia::Funcion { .. } => {}
            Sentencia::Declaracion { nombre, valor, .. } => {
                let tipo = self.inferir_tipo(valor, ctx);
                if ctx.es_global && ctx.ambitos.len() == 1 {
                    let addr = self.reservar_global();
                    self.globales.insert(nombre.clone(), (addr, tipo.clone()));
                    ctx.ambitos[0].insert(nombre.clone(), (Ubicacion::Global(addr), tipo.clone()));
                    self.emitir_guardar_global(addr, &tipo, valor, ctx);
                } else {
                    let idx = ctx.alloc_local(valtype(&tipo));
                    self.emitir_expr(valor, ctx);
                    ctx.instrs.push(Instruction::LocalSet(idx));
                    ctx.ambitos
                        .last_mut()
                        .unwrap()
                        .insert(nombre.clone(), (Ubicacion::Local(idx), tipo));
                }
            }
            Sentencia::Asignacion { nombre, valor, .. } => {
                let (ubic, tipo) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => {
                        self.emitir_expr(valor, ctx);
                        ctx.instrs.push(Instruction::LocalSet(idx));
                    }
                    Ubicacion::Global(addr) => {
                        self.emitir_guardar_global(addr, &tipo, valor, ctx);
                    }
                }
            }
            Sentencia::Muestra { valor, .. } => {
                let tipo = self.inferir_tipo(valor, ctx);
                self.emitir_expr(valor, ctx);
                match tipo {
                    Tipo::Entero => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_i64.unwrap())),
                    Tipo::Booleano => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_bool.unwrap())),
                    Tipo::Texto => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_str.unwrap())),
                    Tipo::Vacio => {}
                }
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                ..
            } => {
                self.emitir_si(
                    condicion,
                    bloque_si,
                    ramas_sino_si,
                    bloque_sino.as_deref(),
                    ctx,
                );
            }
            Sentencia::Mientras {
                condicion, cuerpo, ..
            } => {
                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                ctx.pila_bucles.push(ctx.profundidad_bloques);

                self.emitir_expr(condicion, ctx);
                ctx.instrs.push(Instruction::I32Eqz);
                ctx.instrs.push(Instruction::BrIf(1));

                ctx.ambitos.push(HashMap::new());
                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }
                ctx.ambitos.pop();

                ctx.instrs.push(Instruction::Br(0));

                ctx.pila_bucles.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::Romper { .. } => {
                let profundidad_loop = *ctx.pila_bucles.last().unwrap();
                let salto = (ctx.profundidad_bloques - profundidad_loop) + 1;
                ctx.instrs.push(Instruction::Br(salto));
            }
            Sentencia::Continuar { .. } => {
                let profundidad_loop = *ctx.pila_bucles.last().unwrap();
                let salto = ctx.profundidad_bloques - profundidad_loop;
                ctx.instrs.push(Instruction::Br(salto));
            }
            Sentencia::Retorna { valor, .. } => {
                if let Some(expr) = valor {
                    self.emitir_expr(expr, ctx);
                }
                ctx.instrs.push(Instruction::Return);
            }
            Sentencia::Expresion { expr, .. } => {
                let tipo = self.inferir_tipo(expr, ctx);
                self.emitir_expr(expr, ctx);
                if tipo != Tipo::Vacio {
                    ctx.instrs.push(Instruction::Drop);
                }
            }
        }
    }

    fn emitir_si(
        &mut self,
        condicion: &Expr,
        bloque_si: &[Sentencia],
        ramas_sino_si: &[(Expr, Vec<Sentencia>)],
        bloque_sino: Option<&[Sentencia]>,
        ctx: &mut ContextoFn,
    ) {
        self.emitir_expr(condicion, ctx);
        ctx.instrs.push(Instruction::If(BlockType::Empty));
        ctx.profundidad_bloques += 1;

        ctx.ambitos.push(HashMap::new());
        for s in bloque_si {
            self.emitir_sentencia(s, ctx);
        }
        ctx.ambitos.pop();

        if let Some(((sig_cond, sig_bloque), resto)) = ramas_sino_si.split_first() {
            ctx.instrs.push(Instruction::Else);
            self.emitir_si(sig_cond, sig_bloque, resto, bloque_sino, ctx);
        } else if let Some(sino) = bloque_sino {
            ctx.instrs.push(Instruction::Else);
            ctx.ambitos.push(HashMap::new());
            for s in sino {
                self.emitir_sentencia(s, ctx);
            }
            ctx.ambitos.pop();
        }

        ctx.profundidad_bloques -= 1;
        ctx.instrs.push(Instruction::End);
    }

    fn emitir_guardar_global(&mut self, addr: u32, tipo: &Tipo, valor: &Expr, ctx: &mut ContextoFn) {
        ctx.instrs.push(Instruction::I32Const(addr as i32));
        self.emitir_expr(valor, ctx);
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Store(mem(3))),
            Tipo::Booleano | Tipo::Texto => ctx.instrs.push(Instruction::I32Store(mem(2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_como_texto(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        let tipo = self.inferir_tipo(expr, ctx);
        self.emitir_expr(expr, ctx);
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::Call(self.rt.i64_to_str)),
            Tipo::Booleano => ctx.instrs.push(Instruction::Call(self.rt.bool_to_str)),
            Tipo::Texto | Tipo::Vacio => {}
        }
    }

    fn emitir_expr(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        match expr {
            Expr::Entero(n, _) => ctx.instrs.push(Instruction::I64Const(*n)),
            Expr::Booleano(b, _) => ctx.instrs.push(Instruction::I32Const(if *b { 1 } else { 0 })),
            Expr::Texto(s, _) => {
                let addr = self.registrar_texto(s);
                ctx.instrs.push(Instruction::I32Const(addr as i32));
            }
            Expr::Variable(nombre, _) => {
                let (ubic, tipo) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => ctx.instrs.push(Instruction::LocalGet(idx)),
                    Ubicacion::Global(addr) => {
                        ctx.instrs.push(Instruction::I32Const(addr as i32));
                        match tipo {
                            Tipo::Entero => ctx.instrs.push(Instruction::I64Load(mem(3))),
                            Tipo::Booleano | Tipo::Texto => {
                                ctx.instrs.push(Instruction::I32Load(mem(2)))
                            }
                            Tipo::Vacio => {}
                        }
                    }
                }
            }
            Expr::Unaria { op, expr, .. } => match op {
                OpUnario::Negar => {
                    ctx.instrs.push(Instruction::I64Const(0));
                    self.emitir_expr(expr, ctx);
                    ctx.instrs.push(Instruction::I64Sub);
                }
                OpUnario::No => {
                    self.emitir_expr(expr, ctx);
                    ctx.instrs.push(Instruction::I32Eqz);
                }
            },
            Expr::Binaria { izq, op, der, .. } => match op {
                OpBinario::Y => {
                    self.emitir_expr(izq, ctx);
                    ctx.instrs
                        .push(Instruction::If(BlockType::Result(ValType::I32)));
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::Else);
                    ctx.instrs.push(Instruction::I32Const(0));
                    ctx.instrs.push(Instruction::End);
                }
                OpBinario::O => {
                    self.emitir_expr(izq, ctx);
                    ctx.instrs
                        .push(Instruction::If(BlockType::Result(ValType::I32)));
                    ctx.instrs.push(Instruction::I32Const(1));
                    ctx.instrs.push(Instruction::Else);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::End);
                }
                OpBinario::Suma => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Texto || td == Tipo::Texto {
                        self.emitir_como_texto(izq, ctx);
                        self.emitir_como_texto(der, ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        ctx.instrs.push(Instruction::I64Add);
                    }
                }
                OpBinario::Igual | OpBinario::Diferente => {
                    let ti = self.inferir_tipo(izq, ctx);
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    match ti {
                        Tipo::Entero => ctx.instrs.push(if *op == OpBinario::Igual {
                            Instruction::I64Eq
                        } else {
                            Instruction::I64Ne
                        }),
                        Tipo::Booleano => ctx.instrs.push(if *op == OpBinario::Igual {
                            Instruction::I32Eq
                        } else {
                            Instruction::I32Ne
                        }),
                        Tipo::Texto => {
                            ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                            if *op == OpBinario::Diferente {
                                ctx.instrs.push(Instruction::I32Eqz);
                            }
                        }
                        Tipo::Vacio => {}
                    }
                }
                _ => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    let instr = match op {
                        OpBinario::Resta => Instruction::I64Sub,
                        OpBinario::Mult => Instruction::I64Mul,
                        OpBinario::Div => Instruction::I64DivS,
                        OpBinario::Mod => Instruction::I64RemS,
                        OpBinario::Menor => Instruction::I64LtS,
                        OpBinario::MenorIgual => Instruction::I64LeS,
                        OpBinario::Mayor => Instruction::I64GtS,
                        OpBinario::MayorIgual => Instruction::I64GeS,
                        _ => unreachable!(),
                    };
                    ctx.instrs.push(instr);
                }
            },
            Expr::Llamada {
                nombre, argumentos, ..
            } => {
                let info = self.funciones.get(nombre).unwrap().clone();
                for arg in argumentos {
                    self.emitir_expr(arg, ctx);
                }
                ctx.instrs.push(Instruction::Call(info.fn_idx));
            }
        }
    }

    fn emitir_init_memoria(&self, f: &mut Function, heap_inicio: u32) {
        f.instruction(&Instruction::I32Const(ADDR_NEWLINE));
        f.instruction(&Instruction::I32Const(10));
        f.instruction(&Instruction::I32Store8(mem(0)));

        escribir_texto_estatico(f, ADDR_EMPTY_STR as u32, "");
        escribir_texto_estatico(f, ADDR_VERDADERO as u32, "verdadero");
        escribir_texto_estatico(f, ADDR_FALSO as u32, "falso");

        for (addr, texto) in &self.textos_estaticos {
            escribir_texto_estatico(f, *addr, texto);
        }

        f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
        f.instruction(&Instruction::I32Const(heap_inicio as i32));
        f.instruction(&Instruction::I32Store(mem(2)));
    }
}

fn escribir_texto_estatico(f: &mut Function, addr: u32, s: &str) {
    let bytes = s.as_bytes();
    f.instruction(&Instruction::I32Const(addr as i32));
    f.instruction(&Instruction::I32Const(bytes.len() as i32));
    f.instruction(&Instruction::I32Store(mem(2)));
    for (i, b) in bytes.iter().enumerate() {
        f.instruction(&Instruction::I32Const((addr + 4 + i as u32) as i32));
        f.instruction(&Instruction::I32Const(*b as i32));
        f.instruction(&Instruction::I32Store8(mem(0)));
    }
}

fn mem(align: u32) -> MemArg {
    MemArg {
        offset: 0,
        align,
        memory_index: 0,
    }
}

fn valtype(t: &Tipo) -> ValType {
    match t {
        Tipo::Entero => ValType::I64,
        Tipo::Booleano | Tipo::Texto | Tipo::Vacio => ValType::I32,
    }
}

// ======================== RUNTIME NATIVO EN WASM ========================

fn runtime_alloc() -> Function {
    let mut f = Function::new(vec![(1, ValType::I32)]);
    f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-4));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::End);
    f
}

fn runtime_print_bytes(fn_fd_write: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::I32Const(ADDR_IOV_BUF));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(ADDR_IOV_LEN));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Const(ADDR_IOV_BUF));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Const(ADDR_NWRITTEN));
    f.instruction(&Instruction::Call(fn_fd_write));
    f.instruction(&Instruction::Drop);
    f.instruction(&Instruction::End);
    f
}

fn runtime_print_str(fn_print_bytes: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::Call(fn_print_bytes));

    f.instruction(&Instruction::I32Const(ADDR_NEWLINE));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Call(fn_print_bytes));
    f.instruction(&Instruction::End);
    f
}

fn runtime_i64_to_str(fn_alloc: u32) -> Function {
    let mut f = Function::new(vec![(1, ValType::I64), (6, ValType::I32)]);

    f.instruction(&Instruction::I32Const(28));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I64Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32Store8(mem(0)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Else);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I64Sub);
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64RemU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64DivU);
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(45));
    f.instruction(&Instruction::I32Store8(mem(0)));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32GeS);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Store(mem(2)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::End);
    f
}

fn runtime_bool_to_str() -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(ADDR_VERDADERO));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(ADDR_FALSO));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f
}

fn runtime_str_concat(fn_alloc: u32) -> Function {
    let mut f = Function::new(vec![(4, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::End);
    f
}

fn runtime_str_eq() -> Function {
    let mut f = Function::new(vec![(2, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::End);
    f
}

fn runtime_str_len() -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::End);
    f
}

fn runtime_str_to_i64() -> Function {
    // 0: ptr, 1: len, 2: i, 3: neg, 4: ch (i32), 5: acc (i64)
    let mut f = Function::new(vec![(4, ValType::I32), (1, ValType::I64)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::LocalSet(5));

    // Saltar espacios iniciales
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Signo opcional '-' o '+'
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(45)); // '-'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(43)); // '+'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::End);

    // Acumular dígitos
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64Mul);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Add);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I64Sub);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f
}

fn runtime_print_i64(fn_i64_to_str: u32, fn_print_str: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(fn_i64_to_str));
    f.instruction(&Instruction::Call(fn_print_str));
    f.instruction(&Instruction::End);
    f
}

fn runtime_print_bool(fn_bool_to_str: u32, fn_print_str: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(fn_bool_to_str));
    f.instruction(&Instruction::Call(fn_print_str));
    f.instruction(&Instruction::End);
    f
}

fn runtime_read_line(fn_alloc: u32, fn_fd_read: u32) -> Function {
    // 0: ptr, 1: len, 2: ch (máximo 1024 bytes por línea)
    let mut f = Function::new(vec![(3, ValType::I32)]);

    f.instruction(&Instruction::I32Const(1028));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(0));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1024));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::I32Const(ADDR_IOV_BUF));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(ADDR_IOV_LEN));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0)); // stdin
    f.instruction(&Instruction::I32Const(ADDR_IOV_BUF));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Const(ADDR_NWRITTEN));
    f.instruction(&Instruction::Call(fn_fd_read));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::I32Const(ADDR_NWRITTEN));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(2));

    f.instruction(&Instruction::I32Const(10)); // '\n'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(13)); // '\r'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::BrIf(0));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::Br(0));

    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::End);
    f
}