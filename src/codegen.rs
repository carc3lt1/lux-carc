use crate::ast::{
    Acceso, Capacidades, Expr, OpBinario, OpUnario, Programa, SegmentoTexto, Sentencia, Tipo,
};
use crate::runtime::{
    self, escribir_texto_estatico, mem, mem_off, ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG,
    ADDR_FALSO, ADDR_HEAP_BASE, ADDR_HEAP_PTR, ADDR_INF, ADDR_NAN, ADDR_NEG_INF, ADDR_NEWLINE,
    ADDR_VERDADERO, STATIC_START,
};
use crate::runtime_json;
use crate::runtime_texto;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use wasm_encoder::{
    BlockType, CodeSection, CustomSection, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, ImportSection, Instruction, MemorySection, MemoryType, Module, TypeSection,
    ValType,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
enum RtId {
    Alloc = 0,
    I64ToStr,
    F64ToStr,
    BoolToStr,
    StrConcat,
    StrEq,
    StrLen,
    StrToI64,
    StrToF64,
    ListNew,
    ListPush,
    ListPop,
    ListGet,
    ListSet,
    MapNew,
    MapSet,
    MapGet,
    MapHas,
    MapDel,
    MapKeys,
    BytesNew,
    BytesClone,
    BytesFromList,
    BytesGet,
    BytesSet,
    StrContains,
    StrStartsWith,
    StrEndsWith,
    StrTrim,
    StrToUpper,
    StrToLower,
    StrSlice,
    StrReplace,
    StrSplit,
    StrJoin,
    JsonSkipWs,
    JsonParseStr,
    JsonParseVal,
    JsonEscapeStr,
    JsonAMapa,
    JsonALista,
    JsonRuta,
    MapaAJson,
    ListaAJson,
    MemMark,
    MemUsed,
    MemRestore,
    PrintBytes,
    PrintStr,
    PrintI64,
    PrintF64,
    PrintBool,
    ReadLine,
    ReadAll,
}

const NUM_RT_IDS: usize = 54;

const RT_CORE: [RtId; 47] = [
    RtId::Alloc,
    RtId::I64ToStr,
    RtId::F64ToStr,
    RtId::BoolToStr,
    RtId::StrConcat,
    RtId::StrEq,
    RtId::StrLen,
    RtId::StrToI64,
    RtId::StrToF64,
    RtId::ListNew,
    RtId::ListPush,
    RtId::ListPop,
    RtId::ListGet,
    RtId::ListSet,
    RtId::MapNew,
    RtId::MapSet,
    RtId::MapGet,
    RtId::MapHas,
    RtId::MapDel,
    RtId::MapKeys,
    RtId::BytesNew,
    RtId::BytesClone,
    RtId::BytesFromList,
    RtId::BytesGet,
    RtId::BytesSet,
    RtId::StrContains,
    RtId::StrStartsWith,
    RtId::StrEndsWith,
    RtId::StrTrim,
    RtId::StrToUpper,
    RtId::StrToLower,
    RtId::StrSlice,
    RtId::StrReplace,
    RtId::StrSplit,
    RtId::StrJoin,
    RtId::JsonSkipWs,
    RtId::JsonParseStr,
    RtId::JsonParseVal,
    RtId::JsonEscapeStr,
    RtId::JsonAMapa,
    RtId::JsonALista,
    RtId::JsonRuta,
    RtId::MapaAJson,
    RtId::ListaAJson,
    RtId::MemMark,
    RtId::MemUsed,
    RtId::MemRestore,
];

impl RtId {
    const fn idx(self) -> usize {
        self as usize
    }

    const fn tipo_base(self) -> u32 {
        match self {
            RtId::Alloc
            | RtId::BoolToStr
            | RtId::ListNew
            | RtId::MapNew
            | RtId::MapKeys
            | RtId::BytesClone
            | RtId::BytesFromList
            | RtId::StrTrim
            | RtId::StrToUpper
            | RtId::StrToLower
            | RtId::JsonEscapeStr
            | RtId::JsonAMapa
            | RtId::JsonALista
            | RtId::MapaAJson
            | RtId::ListaAJson => 2,
            RtId::I64ToStr | RtId::BytesNew => 5,
            RtId::F64ToStr => 10,
            RtId::StrConcat
            | RtId::StrEq
            | RtId::MapHas
            | RtId::MapDel
            | RtId::StrContains
            | RtId::StrStartsWith
            | RtId::StrEndsWith
            | RtId::StrSplit
            | RtId::StrJoin
            | RtId::JsonSkipWs
            | RtId::JsonRuta => 6,
            RtId::StrLen | RtId::StrToI64 | RtId::ListPop => 8,
            RtId::StrToF64 => 11,
            RtId::ListPush => 12,
            RtId::ListGet | RtId::BytesGet => 13,
            RtId::ListSet | RtId::BytesSet => 14,
            RtId::MapSet => 17,
            RtId::MapGet | RtId::JsonParseStr | RtId::JsonParseVal => 18,
            RtId::StrSlice => 19,
            RtId::StrReplace => 20,
            RtId::MemMark | RtId::MemUsed => 16,
            RtId::MemRestore | RtId::PrintI64 => 7,
            RtId::PrintBytes => 3,
            RtId::PrintStr | RtId::PrintBool => 4,
            RtId::PrintF64 => 15,
            RtId::ReadLine | RtId::ReadAll => 9,
        }
    }

    const fn deps(self) -> &'static [RtId] {
        match self {
            RtId::Alloc
            | RtId::BoolToStr
            | RtId::StrEq
            | RtId::StrLen
            | RtId::StrToI64
            | RtId::StrToF64
            | RtId::ListPop
            | RtId::ListGet
            | RtId::ListSet
            | RtId::BytesGet
            | RtId::BytesSet
            | RtId::StrContains
            | RtId::StrStartsWith
            | RtId::StrEndsWith
            | RtId::JsonSkipWs
            | RtId::MemMark
            | RtId::MemUsed
            | RtId::PrintBytes => &[],
            RtId::I64ToStr
            | RtId::StrConcat
            | RtId::ListNew
            | RtId::ListPush
            | RtId::MapNew
            | RtId::BytesNew
            | RtId::BytesClone
            | RtId::BytesFromList
            | RtId::StrTrim
            | RtId::StrToUpper
            | RtId::StrToLower
            | RtId::StrSlice
            | RtId::StrReplace
            | RtId::JsonParseStr
            | RtId::JsonEscapeStr
            | RtId::MemRestore
            | RtId::ReadLine
            | RtId::ReadAll => &[RtId::Alloc],
            RtId::F64ToStr => &[RtId::Alloc, RtId::I64ToStr],
            RtId::MapSet => &[RtId::Alloc, RtId::StrEq],
            RtId::MapGet | RtId::MapHas | RtId::MapDel => &[RtId::StrEq],
            RtId::MapKeys => &[RtId::ListNew, RtId::ListPush],
            RtId::StrSplit => &[RtId::Alloc, RtId::ListNew, RtId::ListPush],
            RtId::StrJoin => &[RtId::Alloc, RtId::ListGet],
            RtId::JsonParseVal => &[RtId::Alloc, RtId::JsonSkipWs, RtId::JsonParseStr],
            RtId::JsonAMapa => &[
                RtId::Alloc,
                RtId::MapNew,
                RtId::MapSet,
                RtId::JsonSkipWs,
                RtId::JsonParseStr,
                RtId::JsonParseVal,
            ],
            RtId::JsonALista => &[
                RtId::Alloc,
                RtId::ListNew,
                RtId::ListPush,
                RtId::JsonSkipWs,
                RtId::JsonParseVal,
            ],
            RtId::JsonRuta => &[
                RtId::Alloc,
                RtId::JsonSkipWs,
                RtId::JsonAMapa,
                RtId::JsonALista,
                RtId::MapHas,
                RtId::MapGet,
                RtId::ListGet,
                RtId::StrToI64,
            ],
            RtId::MapaAJson => &[
                RtId::Alloc,
                RtId::MapKeys,
                RtId::MapGet,
                RtId::ListNew,
                RtId::ListPush,
                RtId::ListGet,
                RtId::StrConcat,
                RtId::StrJoin,
                RtId::JsonEscapeStr,
            ],
            RtId::ListaAJson => &[
                RtId::Alloc,
                RtId::ListNew,
                RtId::ListPush,
                RtId::ListGet,
                RtId::StrConcat,
                RtId::StrJoin,
                RtId::JsonEscapeStr,
            ],
            RtId::PrintStr => &[RtId::PrintBytes],
            RtId::PrintI64 => &[RtId::I64ToStr, RtId::PrintStr],
            RtId::PrintF64 => &[RtId::F64ToStr, RtId::PrintStr],
            RtId::PrintBool => &[RtId::BoolToStr, RtId::PrintStr],
        }
    }

    fn construir(
        self,
        rt_final: &[Option<u32>; NUM_RT_IDS],
        fd_write: Option<u32>,
        fd_read: Option<u32>,
    ) -> Function {
        let g = |id: RtId| rt_final[id.idx()].expect("dependencia runtime faltante");
        match self {
            RtId::Alloc => runtime::runtime_alloc(),
            RtId::I64ToStr => runtime::runtime_i64_to_str(g(RtId::Alloc)),
            RtId::F64ToStr => runtime::runtime_f64_to_str(g(RtId::Alloc), g(RtId::I64ToStr)),
            RtId::BoolToStr => runtime::runtime_bool_to_str(),
            RtId::StrConcat => runtime::runtime_str_concat(g(RtId::Alloc)),
            RtId::StrEq => runtime::runtime_str_eq(),
            RtId::StrLen => runtime::runtime_str_len(),
            RtId::StrToI64 => runtime::runtime_str_to_i64(),
            RtId::StrToF64 => runtime::runtime_str_to_f64(),
            RtId::ListNew => runtime::runtime_list_new(g(RtId::Alloc)),
            RtId::ListPush => runtime::runtime_list_push(g(RtId::Alloc)),
            RtId::ListPop => runtime::runtime_list_pop(),
            RtId::ListGet => runtime::runtime_list_get(),
            RtId::ListSet => runtime::runtime_list_set(),
            RtId::MapNew => runtime::runtime_map_new(g(RtId::Alloc)),
            RtId::MapSet => runtime::runtime_map_set(g(RtId::Alloc), g(RtId::StrEq)),
            RtId::MapGet => runtime::runtime_map_get(g(RtId::StrEq)),
            RtId::MapHas => runtime::runtime_map_has(g(RtId::StrEq)),
            RtId::MapDel => runtime::runtime_map_del(g(RtId::StrEq)),
            RtId::MapKeys => runtime::runtime_map_keys(g(RtId::ListNew), g(RtId::ListPush)),
            RtId::BytesNew => runtime::runtime_bytes_new(g(RtId::Alloc)),
            RtId::BytesClone => runtime::runtime_bytes_clone(g(RtId::Alloc)),
            RtId::BytesFromList => runtime::runtime_bytes_from_list(g(RtId::Alloc)),
            RtId::BytesGet => runtime::runtime_bytes_get(),
            RtId::BytesSet => runtime::runtime_bytes_set(),
            RtId::StrContains => runtime_texto::runtime_str_contains(),
            RtId::StrStartsWith => runtime_texto::runtime_str_starts_with(),
            RtId::StrEndsWith => runtime_texto::runtime_str_ends_with(),
            RtId::StrTrim => runtime_texto::runtime_str_trim(g(RtId::Alloc)),
            RtId::StrToUpper => runtime_texto::runtime_str_to_upper(g(RtId::Alloc)),
            RtId::StrToLower => runtime_texto::runtime_str_to_lower(g(RtId::Alloc)),
            RtId::StrSlice => runtime_texto::runtime_str_slice(g(RtId::Alloc)),
            RtId::StrReplace => runtime_texto::runtime_str_replace(g(RtId::Alloc)),
            RtId::StrSplit => runtime_texto::runtime_str_split(
                g(RtId::Alloc),
                g(RtId::ListNew),
                g(RtId::ListPush),
            ),
            RtId::StrJoin => runtime_texto::runtime_str_join(g(RtId::Alloc), g(RtId::ListGet)),
            RtId::JsonSkipWs => runtime_json::runtime_json_skip_ws(),
            RtId::JsonParseStr => runtime_json::runtime_json_parse_str(g(RtId::Alloc)),
            RtId::JsonParseVal => runtime_json::runtime_json_parse_val(
                g(RtId::Alloc),
                g(RtId::JsonSkipWs),
                g(RtId::JsonParseStr),
            ),
            RtId::JsonEscapeStr => runtime_json::runtime_json_escape_str(g(RtId::Alloc)),
            RtId::JsonAMapa => runtime_json::runtime_json_to_map(
                g(RtId::Alloc),
                g(RtId::MapNew),
                g(RtId::MapSet),
                g(RtId::JsonSkipWs),
                g(RtId::JsonParseStr),
                g(RtId::JsonParseVal),
            ),
            RtId::JsonALista => runtime_json::runtime_json_to_list(
                g(RtId::Alloc),
                g(RtId::ListNew),
                g(RtId::ListPush),
                g(RtId::JsonSkipWs),
                g(RtId::JsonParseVal),
            ),
            RtId::JsonRuta => runtime_json::runtime_json_path(
                g(RtId::Alloc),
                g(RtId::JsonSkipWs),
                g(RtId::JsonAMapa),
                g(RtId::JsonALista),
                g(RtId::MapHas),
                g(RtId::MapGet),
                g(RtId::ListGet),
                g(RtId::StrToI64),
            ),
            RtId::MapaAJson => runtime_json::runtime_map_to_json(
                g(RtId::Alloc),
                g(RtId::MapKeys),
                g(RtId::MapGet),
                g(RtId::ListNew),
                g(RtId::ListPush),
                g(RtId::ListGet),
                g(RtId::StrConcat),
                g(RtId::StrJoin),
                g(RtId::JsonEscapeStr),
            ),
            RtId::ListaAJson => runtime_json::runtime_list_to_json(
                g(RtId::Alloc),
                g(RtId::ListNew),
                g(RtId::ListPush),
                g(RtId::ListGet),
                g(RtId::StrConcat),
                g(RtId::StrJoin),
                g(RtId::JsonEscapeStr),
            ),
            RtId::MemMark => runtime::runtime_mem_mark(),
            RtId::MemUsed => runtime::runtime_mem_used(),
            RtId::MemRestore => runtime::runtime_mem_restore(g(RtId::Alloc)),
            RtId::PrintBytes => runtime::runtime_print_bytes(fd_write.expect("fd_write requerido")),
            RtId::PrintStr => runtime::runtime_print_str(g(RtId::PrintBytes)),
            RtId::PrintI64 => runtime::runtime_print_i64(g(RtId::I64ToStr), g(RtId::PrintStr)),
            RtId::PrintF64 => runtime::runtime_print_f64(g(RtId::F64ToStr), g(RtId::PrintStr)),
            RtId::PrintBool => runtime::runtime_print_bool(g(RtId::BoolToStr), g(RtId::PrintStr)),
            RtId::ReadLine => {
                runtime::runtime_read_line(g(RtId::Alloc), fd_read.expect("fd_read requerido"))
            }
            RtId::ReadAll => {
                runtime::runtime_read_all(g(RtId::Alloc), fd_read.expect("fd_read requerido"))
            }
        }
    }
}

fn firma_tipo_base(id: u32) -> (&'static [ValType], &'static [ValType]) {
    use ValType::{F64, I32, I64};
    match id {
        0 => (&[I32, I32, I32, I32], &[I32]),
        1 => (&[], &[]),
        2 | 32 | 55 => (&[I32], &[I32]),
        3 => (&[I32, I32], &[]),
        4 => (&[I32], &[]),
        5 => (&[I64], &[I32]),
        6 | 57 => (&[I32, I32], &[I32]),
        7 => (&[I64], &[]),
        8 | 45 => (&[I32], &[I64]),
        9 | 46 => (&[], &[I32]),
        10 => (&[F64], &[I32]),
        11 => (&[I32], &[F64]),
        12 => (&[I32, I64], &[]),
        13 => (&[I32, I64], &[I64]),
        14 => (&[I32, I64, I64], &[]),
        15 => (&[F64], &[]),
        16 => (&[], &[I64]),
        17 => (&[I32, I32, I64], &[]),
        18 => (&[I32, I32], &[I64]),
        19 => (&[I32, I64, I64], &[I32]),
        20 => (&[I32, I32, I32], &[I32]),
        21 => (&[I64], &[I64]),
        22 => (&[I64, I32], &[]),
        23 => (&[I64, I64], &[I32]),
        24 => (&[I64, I32], &[I64]),
        25 => (&[I64, I64], &[]),
        26 | 54 => (&[I32, I32, I32], &[I64]),
        27 => (&[I32, I32, I32, I32], &[I32]),
        28 => (&[I32, I64, I32, I32], &[]),
        29 => (&[I64, I32, I32], &[I64]),
        30 => (&[I64, I32, I32], &[I32]),
        31 => (&[I32, I32], &[]),
        33 => (&[I64, I32, I64], &[]),
        34 => (&[I32, I64, I64], &[I64]),
        35 | 56 => (&[I32, I32, I32, I64], &[I32]),
        36 => (&[I64, I64, I64], &[]),
        37 => (&[I64, I32, I64, I32, I32, I64], &[]),
        38 => (&[I32, I64, I64], &[]),
        39 | 53 => (&[I32, I64], &[I32]),
        40 => (&[I32, I64, I32], &[I64]),
        41 => (&[I32, I32, I32, I64, I32], &[I32]),
        42 => (&[I32, I32, I64, I32], &[I64]),
        43 | 63 => (&[I64, I32], &[I32]),
        44 => (&[I32, I64, I32], &[]),
        47 => (&[I64, I64], &[I64]),
        48 => (&[I64, I32, I64, I32, I32, I32], &[I32]),
        49 => (&[I64, I64], &[I32]),
        50 => (&[I64, I64, I64, I32, I32], &[I32]),
        51 => (&[I64, I64, I32, I32], &[I32]),
        52 => (&[I32, I64, I64], &[I32]),
        58 => (&[I32, I32, I64], &[I32]),
        59 => (&[I32, I32, I32, I32, I64], &[I32]),
        60 => (&[I32, I32, I32, I32], &[I64]),
        61 => (&[I64, I32, I32, I64, I32], &[I32]),
        62 => (&[I64, I32, I64], &[I32]),
        64 => (&[I32, I32, I32, I32, I32], &[I64]),
        65 => (&[I64, I64, I32], &[I32]),
        66 => (&[I64, I64, I32, I64], &[I32]),
        67 => (&[I32, I32, I64], &[I64]),
        otro => unreachable!("tipo base desconocido: {}", otro),
    }
}

struct CompresorTipos {
    types: TypeSection,
    mapa: HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    siguiente: u32,
}

impl CompresorTipos {
    fn nuevo() -> Self {
        Self {
            types: TypeSection::new(),
            mapa: HashMap::new(),
            siguiente: 0,
        }
    }

    fn registrar(&mut self, params: &[ValType], results: &[ValType]) -> u32 {
        let clave = (params.to_vec(), results.to_vec());
        if let Some(&idx) = self.mapa.get(&clave) {
            return idx;
        }
        let idx = self.siguiente;
        self.types
            .ty()
            .function(params.iter().copied(), results.iter().copied());
        self.mapa.insert(clave, idx);
        self.siguiente += 1;
        idx
    }

    fn registrar_base(&mut self, base_id: u32) -> u32 {
        let (params, results) = firma_tipo_base(base_id);
        self.registrar(params, results)
    }
}

fn registrar_llamadas_vivas(
    instrs: &[Instruction<'static>],
    rt_prov_inicio: u32,
    prov_a_rt: &[RtId],
    vivas: &mut [bool; NUM_RT_IDS],
    cola: &mut VecDeque<RtId>,
) {
    let rt_prov_fin = rt_prov_inicio + prov_a_rt.len() as u32;
    for instr in instrs {
        if let Instruction::Call(idx) = instr {
            if *idx >= rt_prov_inicio && *idx < rt_prov_fin {
                let rt_id = prov_a_rt[(*idx - rt_prov_inicio) as usize];
                if !vivas[rt_id.idx()] {
                    vivas[rt_id.idx()] = true;
                    cola.push_back(rt_id);
                }
            }
        }
    }
}

fn remapea_llamadas(instrs: &mut [Instruction<'static>], remap_fn: &[u32]) {
    for instr in instrs {
        if let Instruction::Call(idx) = instr {
            *idx = remap_fn[*idx as usize];
        }
    }
}

#[derive(Clone, Copy)]
struct IndicesRuntime {
    alloc: u32,
    i64_to_str: u32,
    f64_to_str: u32,
    bool_to_str: u32,
    str_concat: u32,
    str_eq: u32,
    str_len: u32,
    str_to_i64: u32,
    str_to_f64: u32,
    list_new: u32,
    list_push: u32,
    list_pop: u32,
    list_get: u32,
    list_set: u32,
    map_new: u32,
    map_set: u32,
    map_get: u32,
    map_has: u32,
    map_del: u32,
    map_keys: u32,
    bytes_new: u32,
    bytes_clone: u32,
    bytes_from_list: u32,
    bytes_get: u32,
    bytes_set: u32,
    str_contains: u32,
    str_starts_with: u32,
    str_ends_with: u32,
    str_trim: u32,
    str_to_upper: u32,
    str_to_lower: u32,
    str_slice: u32,
    str_replace: u32,
    str_split: u32,
    str_join: u32,
    json_a_mapa: u32,
    json_a_lista: u32,
    json_ruta: u32,
    mapa_a_json: u32,
    lista_a_json: u32,
    mem_mark: u32,
    mem_used: u32,
    mem_restore: u32,
    print_str: Option<u32>,
    print_i64: Option<u32>,
    print_f64: Option<u32>,
    print_bool: Option<u32>,
    read_line: Option<u32>,
    read_all: Option<u32>,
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
    retorno_fn: Tipo,
    ambitos: Vec<HashMap<String, (Ubicacion, Tipo)>>,
    locales_extra: Vec<(u32, ValType)>,
    siguiente_local: u32,
    profundidad_bloques: u32,
    pila_bucles: Vec<(u32, u32)>,
    pila_intentar: Vec<u32>,
    instrs: Vec<Instruction<'static>>,
}

impl ContextoFn {
    fn nuevo(es_global: bool, num_params: u32, retorno_fn: Tipo) -> Self {
        Self {
            es_global,
            retorno_fn,
            ambitos: vec![HashMap::new()],
            locales_extra: Vec::new(),
            siguiente_local: num_params,
            profundidad_bloques: 0,
            pila_bucles: Vec::new(),
            pila_intentar: Vec::new(),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetCompilacion {
    #[default]
    Wasm,
    Edge,
}

impl TargetCompilacion {
    pub fn desde_str(valor: &str) -> Result<Self, String> {
        match valor.trim().to_ascii_lowercase().as_str() {
            "wasm" => Ok(Self::Wasm),
            "edge" => Ok(Self::Edge),
            otro => Err(format!(
                "Target desconocido '{}'. Opciones válidas: wasm, edge",
                otro
            )),
        }
    }

    pub fn como_str(self) -> &'static str {
        match self {
            Self::Wasm => "wasm",
            Self::Edge => "edge",
        }
    }
}

pub fn compilar(programa: &Programa, caps: &Capacidades) -> Result<Vec<u8>, String> {
    compilar_con_target(programa, caps, TargetCompilacion::Wasm)
}

pub fn compilar_con_target(
    programa: &Programa,
    caps: &Capacidades,
    target: TargetCompilacion,
) -> Result<Vec<u8>, String> {
    let programa_opt = crate::optimizador::optimizar(programa);
    compilar_con_target_interno(&programa_opt, caps, target)
}

#[cfg(all(test, feature = "cli", not(feature = "playground")))]
pub(crate) fn compilar_sin_optimizar(
    programa: &Programa,
    caps: &Capacidades,
) -> Result<Vec<u8>, String> {
    compilar_con_target_interno(programa, caps, TargetCompilacion::Wasm)
}

fn compilar_con_target_interno(
    programa: &Programa,
    caps: &Capacidades,
    target: TargetCompilacion,
) -> Result<Vec<u8>, String> {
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

    let mut host_imports: Vec<(&'static str, &'static str, u32, u32, Tipo)> = Vec::new();
    let mut add_host = |nombre: &'static str, ty: u32, ret: Tipo| {
        let idx = siguiente_fn;
        siguiente_fn += 1;
        host_imports.push(("lux", nombre, ty, idx, ret));
    };
    if caps.archivos {
        add_host("leer_archivo", 2, Tipo::Texto);
        add_host("escribir_archivo", 6, Tipo::Booleano);
        add_host("agregar_archivo", 6, Tipo::Booleano);
        add_host("existe_archivo", 2, Tipo::Booleano);
        add_host("borrar_archivo", 2, Tipo::Booleano);
        add_host("crear_carpeta", 2, Tipo::Booleano);
        add_host("listar_carpeta", 2, Tipo::Lista(Box::new(Tipo::Texto)));
        add_host("leer_bytes", 2, Tipo::Bytes);
        add_host("escribir_bytes", 6, Tipo::Booleano);
        add_host("info_archivo", 2, Tipo::Mapa(Box::new(Tipo::Texto)));
    }
    if caps.sistema {
        add_host("ejecutar_comando", 6, Tipo::Texto);
        add_host("ejecutar_shell", 2, Tipo::Texto);
        add_host("argumentos", 9, Tipo::Lista(Box::new(Tipo::Texto)));
    }
    if caps.entorno {
        add_host("var_entorno", 2, Tipo::Texto);
    }
    if caps.tiempo {
        add_host("ahora_ms", 16, Tipo::Entero);
        add_host("dormir", 7, Tipo::Vacio);
        add_host("tarea_cada", 40, Tipo::Entero);
        add_host("tarea_detener", 7, Tipo::Vacio);
    }
    if caps.cronos {
        add_host("cronos_elegir", 47, Tipo::Entero);
        add_host("cronos_exigir", 4, Tipo::Vacio);
        add_host("cronos_puntuar", 7, Tipo::Vacio);
        add_host("cronos_universo", 16, Tipo::Entero);
    }
    if caps.estado {
        add_host("estado_guardar", 31, Tipo::Vacio);
        add_host("estado_leer", 32, Tipo::Texto);
        add_host("estado_existe", 32, Tipo::Booleano);
        add_host("estado_borrar", 32, Tipo::Booleano);
        add_host("kv_poner", 17, Tipo::Vacio);
        add_host("kv_obtener", 32, Tipo::Texto);
        add_host("kv_incrementar", 34, Tipo::Entero);
        add_host("kv_cas", 35, Tipo::Booleano);
        add_host("kv_borrar", 32, Tipo::Booleano);
        add_host("kv_estadisticas", 9, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("cola_crear", 38, Tipo::Vacio);
        add_host("cola_enviar", 6, Tipo::Booleano);
        add_host("cola_consumir_con", 17, Tipo::Vacio);
        add_host("cola_dlq_leer", 39, Tipo::Texto);
        add_host("cola_estadisticas", 2, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("metricas_prometheus", 5, Tipo::Texto);
        add_host("recarga_pendiente", 9, Tipo::Booleano);
        if caps.red {
            add_host("enjambre_migrar", 6, Tipo::Texto);
        }
    }
    if caps.kernel {
        add_host("kernel_mi_pid", 16, Tipo::Entero);
        add_host("kernel_lanzar", 42, Tipo::Entero);
        add_host("kernel_detener", 2, Tipo::Booleano);
        add_host("kernel_recargar", 67, Tipo::Entero);
        add_host("kernel_montar", 31, Tipo::Vacio);
        add_host("kernel_desmontar", 2, Tipo::Booleano);
        add_host("kernel_enviar", 20, Tipo::Booleano);
        add_host("kernel_recibir", 5, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("kernel_llamar", 35, Tipo::Texto);
        add_host("kernel_responder", 43, Tipo::Booleano);
        add_host("kernel_abrir", 8, Tipo::Entero);
        add_host("kernel_cerrar", 5, Tipo::Booleano);
        add_host("kernel_enviar_id", 65, Tipo::Booleano);
        add_host("kernel_llamar_id", 66, Tipo::Texto);
        add_host("kernel_mem_crear", 12, Tipo::Vacio);
        add_host("kernel_mem_otorgar", 44, Tipo::Vacio);
        add_host("kernel_mem_escribir", 40, Tipo::Entero);
        add_host("kernel_mem_leer", 19, Tipo::Bytes);
        add_host("kernel_mem_liberar", 2, Tipo::Booleano);
        add_host("kernel_mem_otorgar_modo", 44, Tipo::Vacio);
        add_host("kernel_mem_presentar", 45, Tipo::Entero);
        add_host("kernel_mem_esperar", 34, Tipo::Entero);
        add_host("kernel_mem_delta", 39, Tipo::Bytes);
        add_host("kernel_inspeccionar", 2, Tipo::Texto);
    }
    if caps.luxnet {
        add_host("luxnet_mi_id", 46, Tipo::Texto);
        add_host("luxnet_escuchar", 45, Tipo::Entero);
        add_host("luxnet_puerto", 21, Tipo::Entero);
        add_host("luxnet_aceptar", 47, Tipo::Entero);
        add_host("luxnet_conectar", 45, Tipo::Entero);
        add_host("luxnet_enviar", 48, Tipo::Booleano);
        add_host("luxnet_recibir", 49, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("luxnet_responder", 50, Tipo::Booleano);
        add_host("luxnet_emitir", 51, Tipo::Booleano);
        add_host(
            "luxnet_recibir_respuesta",
            49,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("luxnet_cuerpo_bytes", 5, Tipo::Bytes);
        add_host("luxnet_cerrar", 5, Tipo::Booleano);
        add_host("luxnet_sala_unir", 52, Tipo::Booleano);
        add_host("luxnet_sala_salir", 53, Tipo::Booleano);
        add_host("luxnet_sala_difundir", 54, Tipo::Entero);
        add_host("luxnet_sala_recibir", 53, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("luxnet_sala_contar", 45, Tipo::Entero);
    }
    if caps.puente {
        add_host("puente_disponible", 55, Tipo::Booleano);
        add_host("puente_ejecutar", 56, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("puente_lanzar", 54, Tipo::Entero);
        add_host("puente_lanzar_politica", 60, Tipo::Entero);
        add_host("puente_llamar", 56, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("puente_detener", 55, Tipo::Booleano);
        add_host("puente_estado", 55, Tipo::Mapa(Box::new(Tipo::Texto)));
    }
    if caps.docker {
        add_host("docker_ping", 55, Tipo::Booleano);
        add_host("docker_listar", 57, Tipo::Texto);
        add_host("docker_ejecutar", 59, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("docker_logs", 58, Tipo::Texto);
        add_host("docker_detener", 57, Tipo::Booleano);
    }
    if caps.base_datos {
        add_host("db_abrir", 8, Tipo::Entero);
        add_host("db_ejecutar", 29, Tipo::Entero);
        add_host("db_consultar", 30, Tipo::Texto);
        add_host("db_consultar_uno", 30, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("db_ultimo_id", 21, Tipo::Entero);
        add_host("db_iniciar", 7, Tipo::Vacio);
        add_host("db_confirmar", 7, Tipo::Vacio);
        add_host("db_revertir", 7, Tipo::Vacio);
        add_host("db_cerrar", 7, Tipo::Vacio);
    }
    if caps.cripto {
        add_host("sha256", 2, Tipo::Texto);
        add_host("sha256_bytes", 2, Tipo::Texto);
        add_host("hmac_sha256", 6, Tipo::Texto);
        add_host("hmac_sha256_bytes", 6, Tipo::Bytes);
        add_host("hex_codificar", 2, Tipo::Texto);
        add_host("hex_decodificar", 2, Tipo::Bytes);
        add_host("base64_codificar", 2, Tipo::Texto);
        add_host("base64_decodificar", 2, Tipo::Bytes);
        add_host("base64url_codificar", 2, Tipo::Texto);
        add_host("base64url_decodificar", 2, Tipo::Bytes);
        add_host("aleatorio_bytes", 5, Tipo::Bytes);
        add_host("uuid_v4", 9, Tipo::Texto);
        add_host("comparar_constante", 6, Tipo::Booleano);
    }
    if caps.red {
        add_host("ws_conectar", 8, Tipo::Entero);
        add_host("ws_escuchar", 8, Tipo::Entero);
        add_host("ws_puerto", 21, Tipo::Entero);
        add_host("ws_aceptar", 21, Tipo::Entero);
        add_host("ws_enviar", 22, Tipo::Vacio);
        add_host("ws_recibir", 5, Tipo::Texto);
        add_host("ws_enviar_bytes", 22, Tipo::Vacio);
        add_host("ws_recibir_bytes", 5, Tipo::Bytes);
        add_host("ws_cerrar", 7, Tipo::Vacio);
        add_host("tcp_escuchar", 8, Tipo::Entero);
        add_host("tcp_puerto", 21, Tipo::Entero);
        add_host("tcp_aceptar", 21, Tipo::Entero);
        add_host("tcp_conectar", 8, Tipo::Entero);
        add_host("tcp_leer", 23, Tipo::Bytes);
        add_host("tcp_escribir", 24, Tipo::Entero);
        add_host("tcp_timeout", 25, Tipo::Vacio);
        add_host("tcp_cerrar", 7, Tipo::Vacio);
        add_host("tcp_puente", 25, Tipo::Vacio);
        add_host("ws_puente_tcp", 25, Tipo::Vacio);
        add_host("tls_conectar", 8, Tipo::Entero);
        add_host("tls_aceptar", 21, Tipo::Entero);
        add_host("http_obtener", 2, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_enviar", 27, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_enviar_timeout", 59, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_peticion", 27, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host(
            "http_peticion_timeout",
            59,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("http_peticion_bytes", 27, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host(
            "http_peticion_bytes_timeout",
            59,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("http_escuchar", 8, Tipo::Entero);
        add_host("http_puerto", 21, Tipo::Entero);
        add_host("http_aceptar", 5, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_responder", 28, Tipo::Vacio);
        add_host("http_cerrar", 7, Tipo::Vacio);
        add_host("red_filtrar_con", 22, Tipo::Vacio);
        add_host(
            "red_filtro_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("firewall_contar", 13, Tipo::Entero);
        add_host("firewall_banear", 12, Tipo::Vacio);
        add_host("http_servir_con", 33, Tipo::Vacio);
        add_host("http_servir_detener", 7, Tipo::Vacio);
        add_host(
            "http_workers_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("red_enrutar_con", 33, Tipo::Vacio);
        add_host("enrutador_balancear", 6, Tipo::Texto);
        add_host("enrutador_sni", 9, Tipo::Texto);
        add_host("enrutador_sano", 2, Tipo::Booleano);
        add_host("enrutador_detener", 1, Tipo::Vacio);
        add_host(
            "red_enrutador_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("http_cache_activar", 36, Tipo::Vacio);
        add_host("http_responder_cache", 37, Tipo::Vacio);
        add_host("cache_invalidar", 24, Tipo::Entero);
        add_host("cache_invalidar_prefijo", 24, Tipo::Entero);
        add_host(
            "http_cache_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("traza_otlp_enviar", 41, Tipo::Booleano);
        if caps.archivos {
            add_host("tls_escuchar", 26, Tipo::Entero);
            add_host("https_escuchar", 26, Tipo::Entero);
        }
        add_host("mqtt_conectar", 60, Tipo::Entero);
        add_host("mqtt_conectar_opciones", 64, Tipo::Entero);
        add_host("mqtt_publicar", 30, Tipo::Booleano);
        add_host("mqtt_publicar_opciones", 61, Tipo::Booleano);
        add_host("mqtt_suscribir", 62, Tipo::Booleano);
        add_host("mqtt_desuscribir", 63, Tipo::Booleano);
        add_host("mqtt_recibir", 23, Tipo::Texto);
        add_host("mqtt_ping", 5, Tipo::Booleano);
        add_host("mqtt_reconectar", 5, Tipo::Booleano);
        add_host("mqtt_cerrar", 5, Tipo::Booleano);
    }

    let num_imports = siguiente_fn;
    let mut rt_candidatos: Vec<RtId> = RT_CORE.to_vec();
    if caps.consola {
        rt_candidatos.extend([
            RtId::PrintBytes,
            RtId::PrintStr,
            RtId::PrintI64,
            RtId::PrintF64,
            RtId::PrintBool,
        ]);
    }
    if caps.teclado {
        rt_candidatos.extend([RtId::ReadLine, RtId::ReadAll]);
    }

    let mut rt_prov: [Option<u32>; NUM_RT_IDS] = [None; NUM_RT_IDS];
    let mut prov_a_rt: Vec<RtId> = Vec::with_capacity(rt_candidatos.len());
    for &rt_id in &rt_candidatos {
        rt_prov[rt_id.idx()] = Some(siguiente_fn);
        prov_a_rt.push(rt_id);
        siguiente_fn += 1;
    }

    let p = |id: RtId| rt_prov[id.idx()].unwrap();
    let rt = IndicesRuntime {
        alloc: p(RtId::Alloc),
        i64_to_str: p(RtId::I64ToStr),
        f64_to_str: p(RtId::F64ToStr),
        bool_to_str: p(RtId::BoolToStr),
        str_concat: p(RtId::StrConcat),
        str_eq: p(RtId::StrEq),
        str_len: p(RtId::StrLen),
        str_to_i64: p(RtId::StrToI64),
        str_to_f64: p(RtId::StrToF64),
        list_new: p(RtId::ListNew),
        list_push: p(RtId::ListPush),
        list_pop: p(RtId::ListPop),
        list_get: p(RtId::ListGet),
        list_set: p(RtId::ListSet),
        map_new: p(RtId::MapNew),
        map_set: p(RtId::MapSet),
        map_get: p(RtId::MapGet),
        map_has: p(RtId::MapHas),
        map_del: p(RtId::MapDel),
        map_keys: p(RtId::MapKeys),
        bytes_new: p(RtId::BytesNew),
        bytes_clone: p(RtId::BytesClone),
        bytes_from_list: p(RtId::BytesFromList),
        bytes_get: p(RtId::BytesGet),
        bytes_set: p(RtId::BytesSet),
        str_contains: p(RtId::StrContains),
        str_starts_with: p(RtId::StrStartsWith),
        str_ends_with: p(RtId::StrEndsWith),
        str_trim: p(RtId::StrTrim),
        str_to_upper: p(RtId::StrToUpper),
        str_to_lower: p(RtId::StrToLower),
        str_slice: p(RtId::StrSlice),
        str_replace: p(RtId::StrReplace),
        str_split: p(RtId::StrSplit),
        str_join: p(RtId::StrJoin),
        json_a_mapa: p(RtId::JsonAMapa),
        json_a_lista: p(RtId::JsonALista),
        json_ruta: p(RtId::JsonRuta),
        mapa_a_json: p(RtId::MapaAJson),
        lista_a_json: p(RtId::ListaAJson),
        mem_mark: p(RtId::MemMark),
        mem_used: p(RtId::MemUsed),
        mem_restore: p(RtId::MemRestore),
        print_str: rt_prov[RtId::PrintStr.idx()],
        print_i64: rt_prov[RtId::PrintI64.idx()],
        print_f64: rt_prov[RtId::PrintF64.idx()],
        print_bool: rt_prov[RtId::PrintBool.idx()],
        read_line: rt_prov[RtId::ReadLine.idx()],
        read_all: rt_prov[RtId::ReadAll.idx()],
    };

    let mut gen = Generador {
        rt,
        funciones: HashMap::new(),
        estructuras: HashMap::new(),
        globales: HashMap::new(),
        textos_estaticos: Vec::new(),
        cursor_estatico: STATIC_START,
    };

    if let Some(rl) = rt.read_line {
        gen.funciones.insert(
            "leer".to_string(),
            InfoFuncion {
                fn_idx: rl,
                retorno: Tipo::Texto,
            },
        );
    }
    if let Some(ra) = rt.read_all {
        gen.funciones.insert(
            "leer_todo".to_string(),
            InfoFuncion {
                fn_idx: ra,
                retorno: Tipo::Texto,
            },
        );
    }

    for &(_, nombre, _, idx, ref ret) in &host_imports {
        gen.funciones.insert(
            nombre.to_string(),
            InfoFuncion {
                fn_idx: idx,
                retorno: ret.clone(),
            },
        );
    }

    gen.funciones.insert(
        "json_a_mapa".to_string(),
        InfoFuncion {
            fn_idx: rt.json_a_mapa,
            retorno: Tipo::Mapa(Box::new(Tipo::Texto)),
        },
    );
    gen.funciones.insert(
        "json_a_lista".to_string(),
        InfoFuncion {
            fn_idx: rt.json_a_lista,
            retorno: Tipo::Lista(Box::new(Tipo::Texto)),
        },
    );
    gen.funciones.insert(
        "json_ruta".to_string(),
        InfoFuncion {
            fn_idx: rt.json_ruta,
            retorno: Tipo::Texto,
        },
    );
    gen.funciones.insert(
        "mapa_a_json".to_string(),
        InfoFuncion {
            fn_idx: rt.mapa_a_json,
            retorno: Tipo::Texto,
        },
    );
    gen.funciones.insert(
        "lista_a_json".to_string(),
        InfoFuncion {
            fn_idx: rt.lista_a_json,
            retorno: Tipo::Texto,
        },
    );
    gen.funciones.insert(
        "memoria_marca".to_string(),
        InfoFuncion {
            fn_idx: rt.mem_mark,
            retorno: Tipo::Entero,
        },
    );
    gen.funciones.insert(
        "memoria_usada".to_string(),
        InfoFuncion {
            fn_idx: rt.mem_used,
            retorno: Tipo::Entero,
        },
    );
    gen.funciones.insert(
        "memoria_restaurar".to_string(),
        InfoFuncion {
            fn_idx: rt.mem_restore,
            retorno: Tipo::Vacio,
        },
    );

    // Registrar definiciones de estructuras
    for s in &programa.sentencias {
        if let Sentencia::Estructura { nombre, campos, .. } = s {
            gen.estructuras.insert(
                nombre.clone(),
                campos
                    .iter()
                    .map(|c| (c.nombre.clone(), c.tipo.clone()))
                    .collect(),
            );
        }
    }

    // 2. Registrar firmas provisionales de funciones de usuario y métodos de estructuras
    let mut defs_usuario = Vec::new();
    for s in &programa.sentencias {
        match s {
            Sentencia::Funcion {
                nombre,
                parametros,
                tipo_retorno,
                cuerpo,
                ..
            } => {
                let params_wasm: Vec<ValType> =
                    parametros.iter().map(|p| valtype(&p.tipo)).collect();
                let ret = tipo_retorno.clone().unwrap_or(Tipo::Vacio);
                let res_wasm: Vec<ValType> = match &ret {
                    Tipo::Vacio => vec![],
                    t => vec![valtype(t)],
                };

                gen.funciones.insert(
                    nombre.clone(),
                    InfoFuncion {
                        fn_idx: siguiente_fn,
                        retorno: ret.clone(),
                    },
                );
                defs_usuario.push((
                    nombre.clone(),
                    siguiente_fn,
                    params_wasm,
                    res_wasm,
                    parametros.clone(),
                    ret,
                    cuerpo.clone(),
                ));
                siguiente_fn += 1;
            }
            Sentencia::Estructura {
                nombre, metodos, ..
            } => {
                for m in metodos {
                    let nombre_interno = crate::ast::nombre_interno_metodo(nombre, &m.nombre);
                    let params_wasm: Vec<ValType> =
                        m.parametros.iter().map(|p| valtype(&p.tipo)).collect();
                    let ret = m.tipo_retorno.clone().unwrap_or(Tipo::Vacio);
                    let res_wasm: Vec<ValType> = match &ret {
                        Tipo::Vacio => vec![],
                        t => vec![valtype(t)],
                    };

                    gen.funciones.insert(
                        nombre_interno.clone(),
                        InfoFuncion {
                            fn_idx: siguiente_fn,
                            retorno: ret.clone(),
                        },
                    );
                    defs_usuario.push((
                        nombre_interno,
                        siguiente_fn,
                        params_wasm,
                        res_wasm,
                        m.parametros.clone(),
                        ret,
                        m.cuerpo.clone(),
                    ));
                    siguiente_fn += 1;
                }
            }
            _ => {}
        }
    }

    let fn_start_idx = siguiente_fn;

    // 3. Compilar cuerpo principal (_start)
    let mut ctx_start = ContextoFn::nuevo(true, 0, Tipo::Vacio);
    for s in &programa.sentencias {
        if !matches!(
            s,
            Sentencia::Funcion { .. }
                | Sentencia::Pide { .. }
                | Sentencia::Estructura { .. }
                | Sentencia::Importar { .. }
        ) {
            gen.emitir_sentencia(s, &mut ctx_start);
        }
    }

    // 4. Compilar funciones de usuario (guardando instrucciones antes del remapeo)
    let mut funciones_usuario = Vec::with_capacity(defs_usuario.len());
    for (nombre, prov_idx, params_wasm, res_wasm, params, ret, cuerpo) in &defs_usuario {
        let mut ctx = ContextoFn::nuevo(false, params.len() as u32, ret.clone());
        for (i, p) in params.iter().enumerate() {
            ctx.ambitos[0].insert(
                p.nombre.clone(),
                (Ubicacion::Local(i as u32), p.tipo.clone()),
            );
        }
        for s in cuerpo {
            gen.emitir_sentencia(s, &mut ctx);
        }
        match ret {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Const(0)),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Const(0.0_f64)),
            Tipo::Booleano => ctx.instrs.push(Instruction::I32Const(0)),
            Tipo::Texto | Tipo::Bytes => ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR)),
            Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {
                ctx.instrs.push(Instruction::I32Const(0))
            }
            Tipo::Vacio => {}
        }
        ctx.instrs.push(Instruction::End);
        funciones_usuario.push((
            nombre.as_str(),
            *prov_idx,
            params_wasm.as_slice(),
            res_wasm.as_slice(),
            ctx,
        ));
    }

    let edge_necesita_alloc = target == TargetCompilacion::Edge
        && defs_usuario.iter().any(|(_, _, _, _, params, _, _)| {
            params
                .iter()
                .any(|p| matches!(p.tipo, Tipo::Texto | Tipo::Bytes))
        });

    // 5. Tree-shaking del runtime: cerradura transitiva y remapeo compacto de índices WASM
    let mut vivas = [false; NUM_RT_IDS];
    let mut cola = VecDeque::new();
    registrar_llamadas_vivas(
        &ctx_start.instrs,
        num_imports,
        &prov_a_rt,
        &mut vivas,
        &mut cola,
    );
    for (_, _, _, _, ctx) in &funciones_usuario {
        registrar_llamadas_vivas(&ctx.instrs, num_imports, &prov_a_rt, &mut vivas, &mut cola);
    }
    if caps.usa_host_lux() {
        for id in [
            RtId::Alloc,
            RtId::ListNew,
            RtId::ListPush,
            RtId::MapNew,
            RtId::MapSet,
        ] {
            if !vivas[id.idx()] {
                vivas[id.idx()] = true;
                cola.push_back(id);
            }
        }
    } else if edge_necesita_alloc && !vivas[RtId::Alloc.idx()] {
        vivas[RtId::Alloc.idx()] = true;
        cola.push_back(RtId::Alloc);
    }
    while let Some(id) = cola.pop_front() {
        for &dep in id.deps() {
            if !vivas[dep.idx()] {
                vivas[dep.idx()] = true;
                cola.push_back(dep);
            }
        }
    }

    let mut remap_fn = vec![0u32; (fn_start_idx + 1) as usize];
    for (i, slot) in remap_fn.iter_mut().enumerate().take(num_imports as usize) {
        *slot = i as u32;
    }
    let mut next_fn = num_imports;
    let mut rt_final: [Option<u32>; NUM_RT_IDS] = [None; NUM_RT_IDS];
    let mut rt_vivas_ordenadas: Vec<RtId> = Vec::new();
    for &rt_id in &rt_candidatos {
        if vivas[rt_id.idx()] {
            let prov = rt_prov[rt_id.idx()].unwrap();
            remap_fn[prov as usize] = next_fn;
            rt_final[rt_id.idx()] = Some(next_fn);
            rt_vivas_ordenadas.push(rt_id);
            next_fn += 1;
        }
    }
    for &(_, prov_idx, _, _, _) in &funciones_usuario {
        remap_fn[prov_idx as usize] = next_fn;
        next_fn += 1;
    }
    let fn_start_final = next_fn;
    remap_fn[fn_start_idx as usize] = fn_start_final;

    // 6. Construir secciones compactadas (solo tipos y funciones alcanzables)
    let mut comp_tipos = CompresorTipos::nuevo();
    let mut imports_sec = if caps.consola || caps.teclado || caps.usa_host_lux() {
        let mut imports = ImportSection::new();
        if caps.consola {
            let ty = comp_tipos.registrar_base(0);
            imports.import(
                "wasi_snapshot_preview1",
                "fd_write",
                EntityType::Function(ty),
            );
        }
        if caps.teclado {
            let ty = comp_tipos.registrar_base(0);
            imports.import(
                "wasi_snapshot_preview1",
                "fd_read",
                EntityType::Function(ty),
            );
        }
        for &(modulo, nombre, base_ty, _, _) in &host_imports {
            let ty = comp_tipos.registrar_base(base_ty);
            imports.import(modulo, nombre, EntityType::Function(ty));
        }
        Some(imports)
    } else {
        None
    };

    let mut funcs = FunctionSection::new();
    let mut code = CodeSection::new();
    for &rt_id in &rt_vivas_ordenadas {
        let ty = comp_tipos.registrar_base(rt_id.tipo_base());
        funcs.function(ty);
        code.function(&rt_id.construir(&rt_final, fd_write, fd_read));
    }

    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    exports.export("_start", ExportKind::Func, fn_start_final);
    if caps.usa_host_lux() || edge_necesita_alloc {
        exports.export(
            "__lux_alloc",
            ExportKind::Func,
            rt_final[RtId::Alloc.idx()].unwrap(),
        );
    }
    if caps.usa_host_lux() {
        exports.export(
            "__lux_list_new",
            ExportKind::Func,
            rt_final[RtId::ListNew.idx()].unwrap(),
        );
        exports.export(
            "__lux_list_push",
            ExportKind::Func,
            rt_final[RtId::ListPush.idx()].unwrap(),
        );
        exports.export(
            "__lux_map_new",
            ExportKind::Func,
            rt_final[RtId::MapNew.idx()].unwrap(),
        );
        exports.export(
            "__lux_map_set",
            ExportKind::Func,
            rt_final[RtId::MapSet.idx()].unwrap(),
        );
    }

    for (nombre, prov_idx, params_wasm, res_wasm, mut ctx) in funciones_usuario {
        let ty = comp_tipos.registrar(params_wasm, res_wasm);
        funcs.function(ty);
        remapea_llamadas(&mut ctx.instrs, &remap_fn);
        let mut f = Function::new(ctx.locales_extra);
        for instr in &ctx.instrs {
            f.instruction(instr);
        }
        code.function(&f);
        exports.export(nombre, ExportKind::Func, remap_fn[prov_idx as usize]);
    }

    // Armar _start con inicialización de memoria estática (solo constantes usadas) + heap_ptr
    let ty_start = comp_tipos.registrar_base(1);
    funcs.function(ty_start);
    remapea_llamadas(&mut ctx_start.instrs, &remap_fn);
    let heap_inicio = (gen.cursor_estatico + 7) & !7;
    let mut f_start = Function::new(ctx_start.locales_extra);
    gen.emitir_init_memoria(
        &mut f_start,
        heap_inicio,
        vivas[RtId::PrintStr.idx()],
        vivas[RtId::BoolToStr.idx()],
        vivas[RtId::F64ToStr.idx()],
    );
    for instr in &ctx_start.instrs {
        f_start.instruction(instr);
    }
    f_start.instruction(&Instruction::End);
    code.function(&f_start);

    // 7. Ensamblar módulo WASM
    let mut module = Module::new();
    module.section(&comp_tipos.types);
    if let Some(ref mut imports) = imports_sec.take() {
        module.section(imports);
    }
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
    module.section(&exports);
    module.section(&code);

    // Sección auditable "lux.permisos" incrustada en el binario WASM
    let metadata = caps.serializar_permisos();
    module.section(&CustomSection {
        name: Cow::Borrowed("lux.permisos"),
        data: Cow::Borrowed(metadata.as_bytes()),
    });
    module.section(&CustomSection {
        name: Cow::Borrowed("lux.firma"),
        data: Cow::Borrowed("CARC3LT".as_bytes()),
    });

    Ok(module.finish())
}

struct Generador {
    rt: IndicesRuntime,
    funciones: HashMap<String, InfoFuncion>,
    estructuras: HashMap<String, Vec<(String, Tipo)>>,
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

    fn campo_info(&self, estructura: &str, campo: &str) -> (u64, Tipo) {
        let def = self.estructuras.get(estructura).unwrap();
        let (idx, (_, tipo)) = def
            .iter()
            .enumerate()
            .find(|(_, (n, _))| n == campo)
            .unwrap();
        ((idx * 8) as u64, tipo.clone())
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
            Expr::Decimal(_, _) => Tipo::Decimal,
            Expr::Booleano(_, _) => Tipo::Booleano,
            Expr::Texto(_, _) | Expr::TextoInterpolado(_, _) => Tipo::Texto,
            Expr::Variable(n, _) => self.buscar_variable(n, ctx).1,
            Expr::Lista(elems, _) => {
                if let Some(primero) = elems.first() {
                    Tipo::Lista(Box::new(self.inferir_tipo(primero, ctx)))
                } else {
                    Tipo::Lista(Box::new(Tipo::Entero))
                }
            }
            Expr::Mapa(pares, _) => {
                if let Some((_, val)) = pares.first() {
                    Tipo::Mapa(Box::new(self.inferir_tipo(val, ctx)))
                } else {
                    Tipo::Mapa(Box::new(Tipo::Entero))
                }
            }
            Expr::CrearEstructura { nombre, .. } => Tipo::Estructura(nombre.clone()),
            Expr::Indice { objetivo, .. } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Lista(interno) | Tipo::Mapa(interno) => *interno,
                _ => Tipo::Entero,
            },
            Expr::Campo {
                objetivo, campo, ..
            } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Estructura(nom) => self.campo_info(&nom, campo).1,
                _ => Tipo::Entero,
            },
            Expr::LlamadaMetodo {
                objetivo, metodo, ..
            } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Estructura(nom) => {
                    let clave = crate::ast::nombre_interno_metodo(&nom, metodo);
                    self.funciones
                        .get(&clave)
                        .map(|f| f.retorno.clone())
                        .unwrap_or(Tipo::Vacio)
                }
                _ => Tipo::Vacio,
            },
            Expr::Unaria { op, expr, .. } => match op {
                OpUnario::Negar => self.inferir_tipo(expr, ctx),
                OpUnario::BitNo => Tipo::Entero,
                OpUnario::No => Tipo::Booleano,
            },
            Expr::Binaria { izq, op, der, .. } => {
                let ti = self.inferir_tipo(izq, ctx);
                let td = self.inferir_tipo(der, ctx);
                match op {
                    OpBinario::Suma => {
                        if ti == Tipo::Texto || td == Tipo::Texto {
                            Tipo::Texto
                        } else if ti == Tipo::Bytes && td == Tipo::Bytes {
                            Tipo::Bytes
                        } else if ti == Tipo::Decimal || td == Tipo::Decimal {
                            Tipo::Decimal
                        } else {
                            Tipo::Entero
                        }
                    }
                    OpBinario::Resta | OpBinario::Mult | OpBinario::Div => {
                        if ti == Tipo::Decimal || td == Tipo::Decimal {
                            Tipo::Decimal
                        } else {
                            Tipo::Entero
                        }
                    }
                    OpBinario::Mod
                    | OpBinario::BitY
                    | OpBinario::BitO
                    | OpBinario::BitXor
                    | OpBinario::DespIzq
                    | OpBinario::DespDer => Tipo::Entero,
                    _ => Tipo::Booleano,
                }
            }
            Expr::Llamada {
                nombre, argumentos, ..
            } => match nombre.as_str() {
                "longitud" | "a_entero" | "leer_entero" => Tipo::Entero,
                "a_decimal" | "leer_decimal" => Tipo::Decimal,
                "a_texto" | "leer" | "recortar" | "a_mayusculas" | "a_minusculas" | "subcadena"
                | "reemplazar" | "unir" => Tipo::Texto,
                "a_bytes" | "crear_bytes" => Tipo::Bytes,
                "contiene" | "eliminar" | "contiene_texto" | "empieza_con" | "termina_con" => {
                    Tipo::Booleano
                }
                "claves" | "dividir" => Tipo::Lista(Box::new(Tipo::Texto)),
                "agregar" | "afirmar" | "afirmar_igual" | "red_filtrar_con" | "http_servir_con"
                | "red_enrutar_con" | "cola_consumir_con" => Tipo::Vacio,
                "tarea_cada" => Tipo::Entero,
                "sacar" => match self.inferir_tipo(&argumentos[0], ctx) {
                    Tipo::Lista(t) => *t,
                    _ => Tipo::Entero,
                },
                _ => self.funciones.get(nombre).unwrap().retorno.clone(),
            },
        }
    }

    fn emitir_sentencia(&mut self, s: &Sentencia, ctx: &mut ContextoFn) {
        match s {
            Sentencia::Pide { .. }
            | Sentencia::Funcion { .. }
            | Sentencia::Importar { .. }
            | Sentencia::Estructura { .. } => {}
            Sentencia::Declaracion {
                nombre,
                tipo,
                valor,
                ..
            } => {
                let tipo_final = tipo
                    .clone()
                    .unwrap_or_else(|| self.inferir_tipo(valor, ctx));
                if ctx.es_global && ctx.ambitos.len() == 1 {
                    let addr = self.reservar_global();
                    self.globales
                        .insert(nombre.clone(), (addr, tipo_final.clone()));
                    ctx.ambitos[0].insert(
                        nombre.clone(),
                        (Ubicacion::Global(addr), tipo_final.clone()),
                    );
                    self.emitir_guardar_global(addr, &tipo_final, valor, ctx);
                } else {
                    let idx = ctx.alloc_local(valtype(&tipo_final));
                    self.emitir_expr(valor, ctx);
                    ctx.instrs.push(Instruction::LocalSet(idx));
                    ctx.ambitos
                        .last_mut()
                        .unwrap()
                        .insert(nombre.clone(), (Ubicacion::Local(idx), tipo_final));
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
            Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor,
                ..
            } => {
                let (ubic, mut tipo_actual) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => ctx.instrs.push(Instruction::LocalGet(idx)),
                    Ubicacion::Global(addr) => {
                        ctx.instrs.push(Instruction::I32Const(addr as i32));
                        ctx.instrs.push(Instruction::I32Load(mem(2)));
                    }
                }
                for acc in &accesos[..accesos.len() - 1] {
                    match acc {
                        Acceso::Indice(idx_expr, _) => match tipo_actual {
                            Tipo::Lista(interno) => {
                                self.emitir_expr(idx_expr, ctx);
                                ctx.instrs.push(Instruction::Call(self.rt.list_get));
                                ctx.instrs.push(Instruction::I32WrapI64);
                                tipo_actual = *interno;
                            }
                            Tipo::Mapa(interno) => {
                                self.emitir_expr(idx_expr, ctx);
                                ctx.instrs.push(Instruction::Call(self.rt.map_get));
                                ctx.instrs.push(Instruction::I32WrapI64);
                                tipo_actual = *interno;
                            }
                            _ => unreachable!(),
                        },
                        Acceso::Campo(campo, _) => {
                            if let Tipo::Estructura(nom) = tipo_actual {
                                let (off, c_tipo) = self.campo_info(&nom, campo);
                                ctx.instrs.push(Instruction::I32Load(mem_off(off, 2)));
                                tipo_actual = c_tipo;
                            } else {
                                unreachable!();
                            }
                        }
                    }
                }

                match accesos.last().unwrap() {
                    Acceso::Indice(idx_expr, _) => match tipo_actual {
                        Tipo::Lista(interno) => {
                            self.emitir_expr(idx_expr, ctx);
                            self.emitir_expr(valor, ctx);
                            self.emitir_empacar_i64(&interno, ctx);
                            ctx.instrs.push(Instruction::Call(self.rt.list_set));
                        }
                        Tipo::Mapa(interno) => {
                            self.emitir_expr(idx_expr, ctx);
                            self.emitir_expr(valor, ctx);
                            self.emitir_empacar_i64(&interno, ctx);
                            ctx.instrs.push(Instruction::Call(self.rt.map_set));
                        }
                        Tipo::Bytes => {
                            self.emitir_expr(idx_expr, ctx);
                            self.emitir_expr(valor, ctx);
                            ctx.instrs.push(Instruction::Call(self.rt.bytes_set));
                        }
                        _ => unreachable!(),
                    },
                    Acceso::Campo(campo, _) => {
                        if let Tipo::Estructura(nom) = tipo_actual {
                            let (off, c_tipo) = self.campo_info(&nom, campo);
                            self.emitir_expr(valor, ctx);
                            self.emitir_store_campo(off, &c_tipo, ctx);
                        } else {
                            unreachable!();
                        }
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
                    Tipo::Decimal => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_f64.unwrap())),
                    Tipo::Booleano => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_bool.unwrap())),
                    Tipo::Texto => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_str.unwrap())),
                    Tipo::Vacio
                    | Tipo::Lista(_)
                    | Tipo::Mapa(_)
                    | Tipo::Estructura(_)
                    | Tipo::Bytes => {}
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
            Sentencia::Coincidir {
                valor,
                ramas,
                defecto,
                ..
            } => {
                let tv = self.inferir_tipo(valor, ctx);
                let vt = match tv {
                    Tipo::Entero => ValType::I64,
                    Tipo::Decimal => ValType::F64,
                    _ => ValType::I32,
                };
                let tmp_local = ctx.alloc_local(vt);
                self.emitir_expr(valor, ctx);
                ctx.instrs.push(Instruction::LocalSet(tmp_local));
                self.emitir_coincidir_ramas(tmp_local, &tv, ramas, defecto.as_deref(), ctx);
            }
            Sentencia::Mientras {
                condicion, cuerpo, ..
            } => {
                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_romper = ctx.profundidad_bloques;

                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_continuar = ctx.profundidad_bloques;

                ctx.pila_bucles.push((d_romper, d_continuar));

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
            Sentencia::ParaRango {
                variable,
                inicio,
                fin,
                inclusivo,
                cuerpo,
                ..
            } => {
                let var_idx = ctx.alloc_local(ValType::I64);
                let fin_idx = ctx.alloc_local(ValType::I64);

                self.emitir_expr(inicio, ctx);
                ctx.instrs.push(Instruction::LocalSet(var_idx));
                self.emitir_expr(fin, ctx);
                ctx.instrs.push(Instruction::LocalSet(fin_idx));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_romper = ctx.profundidad_bloques;

                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;

                ctx.instrs.push(Instruction::LocalGet(var_idx));
                ctx.instrs.push(Instruction::LocalGet(fin_idx));
                ctx.instrs.push(if *inclusivo {
                    Instruction::I64GtS
                } else {
                    Instruction::I64GeS
                });
                ctx.instrs.push(Instruction::BrIf(1));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_continuar = ctx.profundidad_bloques;

                ctx.pila_bucles.push((d_romper, d_continuar));
                ctx.ambitos.push(HashMap::new());
                ctx.ambitos
                    .last_mut()
                    .unwrap()
                    .insert(variable.clone(), (Ubicacion::Local(var_idx), Tipo::Entero));

                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }

                ctx.ambitos.pop();
                ctx.pila_bucles.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);

                ctx.instrs.push(Instruction::LocalGet(var_idx));
                ctx.instrs.push(Instruction::I64Const(1));
                ctx.instrs.push(Instruction::I64Add);
                ctx.instrs.push(Instruction::LocalSet(var_idx));
                ctx.instrs.push(Instruction::Br(0));

                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::ParaLista {
                variable,
                iterable,
                cuerpo,
                ..
            } => {
                let (tipo_elem, modo_it) = match self.inferir_tipo(iterable, ctx) {
                    Tipo::Lista(t) => (*t, 0u8),
                    Tipo::Mapa(_) => (Tipo::Texto, 1u8),
                    Tipo::Bytes => (Tipo::Entero, 2u8),
                    _ => unreachable!(),
                };
                let lista_idx = ctx.alloc_local(ValType::I32);
                let len_idx = ctx.alloc_local(ValType::I64);
                let i_idx = ctx.alloc_local(ValType::I64);
                let elem_idx = ctx.alloc_local(valtype(&tipo_elem));

                self.emitir_expr(iterable, ctx);
                if modo_it == 1 {
                    ctx.instrs.push(Instruction::Call(self.rt.map_keys));
                }
                ctx.instrs.push(Instruction::LocalTee(lista_idx));
                ctx.instrs.push(Instruction::Call(self.rt.str_len));
                ctx.instrs.push(Instruction::LocalSet(len_idx));
                ctx.instrs.push(Instruction::I64Const(0));
                ctx.instrs.push(Instruction::LocalSet(i_idx));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_romper = ctx.profundidad_bloques;

                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;

                ctx.instrs.push(Instruction::LocalGet(i_idx));
                ctx.instrs.push(Instruction::LocalGet(len_idx));
                ctx.instrs.push(Instruction::I64GeS);
                ctx.instrs.push(Instruction::BrIf(1));

                ctx.instrs.push(Instruction::LocalGet(lista_idx));
                ctx.instrs.push(Instruction::LocalGet(i_idx));
                if modo_it == 2 {
                    ctx.instrs.push(Instruction::Call(self.rt.bytes_get));
                } else {
                    ctx.instrs.push(Instruction::Call(self.rt.list_get));
                    self.emitir_desempacar_i64(&tipo_elem, ctx);
                }
                ctx.instrs.push(Instruction::LocalSet(elem_idx));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_continuar = ctx.profundidad_bloques;

                ctx.pila_bucles.push((d_romper, d_continuar));
                ctx.ambitos.push(HashMap::new());
                ctx.ambitos
                    .last_mut()
                    .unwrap()
                    .insert(variable.clone(), (Ubicacion::Local(elem_idx), tipo_elem));

                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }

                ctx.ambitos.pop();
                ctx.pila_bucles.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);

                ctx.instrs.push(Instruction::LocalGet(i_idx));
                ctx.instrs.push(Instruction::I64Const(1));
                ctx.instrs.push(Instruction::I64Add);
                ctx.instrs.push(Instruction::LocalSet(i_idx));
                ctx.instrs.push(Instruction::Br(0));
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::Romper { .. } => {
                let (d_romper, _) = *ctx.pila_bucles.last().unwrap();
                let salto = ctx.profundidad_bloques - d_romper;
                ctx.instrs.push(Instruction::Br(salto));
            }
            Sentencia::Intentar {
                cuerpo,
                variable_error,
                capturar,
                ..
            } => {
                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_try = ctx.profundidad_bloques;
                ctx.pila_intentar.push(d_try);

                ctx.ambitos.push(HashMap::new());
                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }
                ctx.ambitos.pop();

                ctx.pila_intentar.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);

                // Si hubo error lanzado, ejecutar bloque capturar
                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                ctx.instrs.push(Instruction::I32Load(mem(2)));
                ctx.instrs.push(Instruction::If(BlockType::Empty));
                ctx.profundidad_bloques += 1;

                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                ctx.instrs.push(Instruction::I32Const(0));
                ctx.instrs.push(Instruction::I32Store(mem(2)));

                let err_idx = ctx.alloc_local(ValType::I32);
                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                ctx.instrs.push(Instruction::I32Load(mem(2)));
                ctx.instrs.push(Instruction::LocalSet(err_idx));

                ctx.ambitos.push(HashMap::new());
                ctx.ambitos.last_mut().unwrap().insert(
                    variable_error.clone(),
                    (Ubicacion::Local(err_idx), Tipo::Texto),
                );
                for instr in capturar {
                    self.emitir_sentencia(instr, ctx);
                }
                ctx.ambitos.pop();

                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::Lanzar { mensaje, .. } => {
                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                self.emitir_expr(mensaje, ctx);
                ctx.instrs.push(Instruction::I32Store(mem(2)));

                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                ctx.instrs.push(Instruction::I32Const(1));
                ctx.instrs.push(Instruction::I32Store(mem(2)));

                self.emitir_propagar_error(ctx);
            }
            Sentencia::Continuar { .. } => {
                let (_, d_continuar) = *ctx.pila_bucles.last().unwrap();
                let salto = ctx.profundidad_bloques - d_continuar;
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
    fn emitir_igualdad_patron(
        &mut self,
        tmp_local: u32,
        tv: &Tipo,
        patron: &Expr,
        ctx: &mut ContextoFn,
    ) {
        let tp = self.inferir_tipo(patron, ctx);
        if *tv == Tipo::Decimal || tp == Tipo::Decimal {
            ctx.instrs.push(Instruction::LocalGet(tmp_local));
            if *tv == Tipo::Entero {
                ctx.instrs.push(Instruction::F64ConvertI64S);
            }
            self.emitir_como_decimal(patron, ctx);
            ctx.instrs.push(Instruction::F64Eq);
        } else {
            ctx.instrs.push(Instruction::LocalGet(tmp_local));
            self.emitir_expr(patron, ctx);
            match tv {
                Tipo::Entero => ctx.instrs.push(Instruction::I64Eq),
                Tipo::Booleano => ctx.instrs.push(Instruction::I32Eq),
                Tipo::Texto | Tipo::Bytes => {
                    ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                }
                _ => {}
            }
        }
    }

    fn emitir_coincidir_ramas(
        &mut self,
        tmp_local: u32,
        tv: &Tipo,
        ramas: &[(Vec<Expr>, Vec<Sentencia>)],
        defecto: Option<&[Sentencia]>,
        ctx: &mut ContextoFn,
    ) {
        let Some(((patrones, cuerpo), resto)) = ramas.split_first() else {
            if let Some(def) = defecto {
                ctx.ambitos.push(HashMap::new());
                for s in def {
                    self.emitir_sentencia(s, ctx);
                }
                ctx.ambitos.pop();
            }
            return;
        };

        // Evaluar patrones con cortocircuito: p0 || p1 || ...
        let mut ifs_cortocircuito = 0usize;
        for (i, pat) in patrones.iter().enumerate() {
            self.emitir_igualdad_patron(tmp_local, tv, pat, ctx);
            if i + 1 < patrones.len() {
                ctx.instrs
                    .push(Instruction::If(BlockType::Result(ValType::I32)));
                ctx.profundidad_bloques += 1;
                ctx.instrs.push(Instruction::I32Const(1));
                ctx.instrs.push(Instruction::Else);
                ifs_cortocircuito += 1;
            }
        }
        for _ in 0..ifs_cortocircuito {
            ctx.profundidad_bloques -= 1;
            ctx.instrs.push(Instruction::End);
        }

        ctx.instrs.push(Instruction::If(BlockType::Empty));
        ctx.profundidad_bloques += 1;

        ctx.ambitos.push(HashMap::new());
        for s in cuerpo {
            self.emitir_sentencia(s, ctx);
        }
        ctx.ambitos.pop();

        if !resto.is_empty() || defecto.is_some() {
            ctx.instrs.push(Instruction::Else);
            self.emitir_coincidir_ramas(tmp_local, tv, resto, defecto, ctx);
        }

        ctx.profundidad_bloques -= 1;
        ctx.instrs.push(Instruction::End);
    }

    fn emitir_propagar_error(&self, ctx: &mut ContextoFn) {
        if let Some(&d_try) = ctx.pila_intentar.last() {
            let salto = ctx.profundidad_bloques - d_try;
            ctx.instrs.push(Instruction::Br(salto));
        } else if ctx.es_global {
            ctx.instrs.push(Instruction::Unreachable);
        } else {
            match &ctx.retorno_fn {
                Tipo::Entero => ctx.instrs.push(Instruction::I64Const(0)),
                Tipo::Decimal => ctx.instrs.push(Instruction::F64Const(0.0_f64)),
                Tipo::Booleano => ctx.instrs.push(Instruction::I32Const(0)),
                Tipo::Texto | Tipo::Bytes => ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR)),
                Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {
                    ctx.instrs.push(Instruction::I32Const(0))
                }
                Tipo::Vacio => {}
            }
            ctx.instrs.push(Instruction::Return);
        }
    }
    fn emitir_store_campo(&self, off: u64, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Store(mem_off(off, 3))),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Store(mem_off(off, 3))),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Store(mem_off(off, 2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_load_campo(&self, off: u64, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Load(mem_off(off, 3))),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Load(mem_off(off, 3))),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Load(mem_off(off, 2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_guardar_global(
        &mut self,
        addr: u32,
        tipo: &Tipo,
        valor: &Expr,
        ctx: &mut ContextoFn,
    ) {
        ctx.instrs.push(Instruction::I32Const(addr as i32));
        self.emitir_expr(valor, ctx);
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Store(mem(3))),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Store(mem(3))),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Store(mem(2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_como_texto(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        let tipo = self.inferir_tipo(expr, ctx);
        self.emitir_expr(expr, ctx);
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::Call(self.rt.i64_to_str)),
            Tipo::Decimal => ctx.instrs.push(Instruction::Call(self.rt.f64_to_str)),
            Tipo::Booleano => ctx.instrs.push(Instruction::Call(self.rt.bool_to_str)),
            Tipo::Bytes => ctx.instrs.push(Instruction::Call(self.rt.bytes_clone)),
            Tipo::Texto | Tipo::Vacio | Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {}
        }
    }

    fn emitir_como_decimal(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        let tipo = self.inferir_tipo(expr, ctx);
        self.emitir_expr(expr, ctx);
        if tipo == Tipo::Entero {
            ctx.instrs.push(Instruction::F64ConvertI64S);
        }
    }

    fn emitir_empacar_i64(&self, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => {}
            Tipo::Decimal => ctx.instrs.push(Instruction::I64ReinterpretF64),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I64ExtendI32U),
            Tipo::Vacio => {}
        }
    }

    fn emitir_desempacar_i64(&self, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => {}
            Tipo::Decimal => ctx.instrs.push(Instruction::F64ReinterpretI64),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32WrapI64),
            Tipo::Vacio => {}
        }
    }

    fn emitir_segmento_texto(&mut self, seg: &SegmentoTexto, ctx: &mut ContextoFn) {
        match seg {
            SegmentoTexto::Literal(s) => {
                let addr = self.registrar_texto(s);
                ctx.instrs.push(Instruction::I32Const(addr as i32));
            }
            SegmentoTexto::Expresion(sub) => {
                self.emitir_como_texto(sub, ctx);
            }
        }
    }

    fn emitir_expr(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        match expr {
            Expr::Entero(n, _) => ctx.instrs.push(Instruction::I64Const(*n)),
            Expr::Decimal(n, _) => ctx.instrs.push(Instruction::F64Const(*n)),
            Expr::Booleano(b, _) => ctx
                .instrs
                .push(Instruction::I32Const(if *b { 1 } else { 0 })),
            Expr::Texto(s, _) => {
                let addr = self.registrar_texto(s);
                ctx.instrs.push(Instruction::I32Const(addr as i32));
            }
            Expr::TextoInterpolado(segmentos, _) => {
                let mut activos = segmentos
                    .iter()
                    .filter(|s| !matches!(s, SegmentoTexto::Literal(lit) if lit.is_empty()));
                let Some(primero) = activos.next() else {
                    ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR));
                    return;
                };
                self.emitir_segmento_texto(primero, ctx);
                for seg in activos {
                    self.emitir_segmento_texto(seg, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                }
            }
            Expr::Variable(nombre, _) => {
                let (ubic, tipo) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => ctx.instrs.push(Instruction::LocalGet(idx)),
                    Ubicacion::Global(addr) => {
                        ctx.instrs.push(Instruction::I32Const(addr as i32));
                        match tipo {
                            Tipo::Entero => ctx.instrs.push(Instruction::I64Load(mem(3))),
                            Tipo::Decimal => ctx.instrs.push(Instruction::F64Load(mem(3))),
                            Tipo::Booleano
                            | Tipo::Texto
                            | Tipo::Lista(_)
                            | Tipo::Mapa(_)
                            | Tipo::Estructura(_)
                            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Load(mem(2))),
                            Tipo::Vacio => {}
                        }
                    }
                }
            }
            Expr::Lista(elementos, _) => {
                let tmp_hdr = ctx.alloc_local(ValType::I32);
                let init_cap = std::cmp::max(4, elementos.len() as i32);
                ctx.instrs.push(Instruction::I32Const(init_cap));
                ctx.instrs.push(Instruction::Call(self.rt.list_new));
                ctx.instrs.push(Instruction::LocalSet(tmp_hdr));

                for elem in elementos {
                    let te = self.inferir_tipo(elem, ctx);
                    ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
                    self.emitir_expr(elem, ctx);
                    self.emitir_empacar_i64(&te, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_push));
                }
                ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
            }
            Expr::Mapa(pares, _) => {
                let tmp_hdr = ctx.alloc_local(ValType::I32);
                let init_cap = std::cmp::max(4, pares.len() as i32);
                ctx.instrs.push(Instruction::I32Const(init_cap));
                ctx.instrs.push(Instruction::Call(self.rt.map_new));
                ctx.instrs.push(Instruction::LocalSet(tmp_hdr));

                for (clave, val) in pares {
                    let tv = self.inferir_tipo(val, ctx);
                    ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
                    self.emitir_expr(clave, ctx);
                    self.emitir_expr(val, ctx);
                    self.emitir_empacar_i64(&tv, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_set));
                }
                ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
            }
            Expr::CrearEstructura { nombre, campos, .. } => {
                let def_len = self.estructuras.get(nombre).unwrap().len();
                let tamano = std::cmp::max(8, (def_len * 8) as i32);
                let tmp_ptr = ctx.alloc_local(ValType::I32);
                ctx.instrs.push(Instruction::I32Const(tamano));
                ctx.instrs.push(Instruction::Call(self.rt.alloc));
                ctx.instrs.push(Instruction::LocalSet(tmp_ptr));

                for (c_nom, c_expr) in campos {
                    let (off, c_tipo) = self.campo_info(nombre, c_nom);
                    ctx.instrs.push(Instruction::LocalGet(tmp_ptr));
                    self.emitir_expr(c_expr, ctx);
                    self.emitir_store_campo(off, &c_tipo, ctx);
                }
                ctx.instrs.push(Instruction::LocalGet(tmp_ptr));
            }
            Expr::Indice {
                objetivo, indice, ..
            } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Lista(interno) => {
                    self.emitir_expr(objetivo, ctx);
                    self.emitir_expr(indice, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_get));
                    self.emitir_desempacar_i64(&interno, ctx);
                }
                Tipo::Mapa(interno) => {
                    self.emitir_expr(objetivo, ctx);
                    self.emitir_expr(indice, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_get));
                    self.emitir_desempacar_i64(&interno, ctx);
                }
                Tipo::Bytes => {
                    self.emitir_expr(objetivo, ctx);
                    self.emitir_expr(indice, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.bytes_get));
                }
                _ => unreachable!(),
            },
            Expr::Campo {
                objetivo, campo, ..
            } => {
                let nom = match self.inferir_tipo(objetivo, ctx) {
                    Tipo::Estructura(n) => n,
                    _ => unreachable!(),
                };
                let (off, c_tipo) = self.campo_info(&nom, campo);
                self.emitir_expr(objetivo, ctx);
                self.emitir_load_campo(off, &c_tipo, ctx);
            }
            Expr::Unaria { op, expr, .. } => match op {
                OpUnario::Negar => {
                    if self.inferir_tipo(expr, ctx) == Tipo::Decimal {
                        self.emitir_expr(expr, ctx);
                        ctx.instrs.push(Instruction::F64Neg);
                    } else {
                        ctx.instrs.push(Instruction::I64Const(0));
                        self.emitir_expr(expr, ctx);
                        ctx.instrs.push(Instruction::I64Sub);
                    }
                }
                OpUnario::BitNo => {
                    self.emitir_expr(expr, ctx);
                    ctx.instrs.push(Instruction::I64Const(-1));
                    ctx.instrs.push(Instruction::I64Xor);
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
                    } else if ti == Tipo::Bytes && td == Tipo::Bytes {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                    } else if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        ctx.instrs.push(Instruction::F64Add);
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        ctx.instrs.push(Instruction::I64Add);
                    }
                }
                OpBinario::Resta | OpBinario::Mult | OpBinario::Div => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        let instr = match op {
                            OpBinario::Resta => Instruction::F64Sub,
                            OpBinario::Mult => Instruction::F64Mul,
                            OpBinario::Div => Instruction::F64Div,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        let instr = match op {
                            OpBinario::Resta => Instruction::I64Sub,
                            OpBinario::Mult => Instruction::I64Mul,
                            OpBinario::Div => Instruction::I64DivS,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    }
                }
                OpBinario::Mod => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64RemS);
                }
                OpBinario::BitY => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64And);
                }
                OpBinario::BitO => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64Or);
                }
                OpBinario::BitXor => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64Xor);
                }
                OpBinario::DespIzq => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64Shl);
                }
                OpBinario::DespDer => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64ShrS);
                }
                OpBinario::Menor
                | OpBinario::MenorIgual
                | OpBinario::Mayor
                | OpBinario::MayorIgual => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        let instr = match op {
                            OpBinario::Menor => Instruction::F64Lt,
                            OpBinario::MenorIgual => Instruction::F64Le,
                            OpBinario::Mayor => Instruction::F64Gt,
                            OpBinario::MayorIgual => Instruction::F64Ge,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        let instr = match op {
                            OpBinario::Menor => Instruction::I64LtS,
                            OpBinario::MenorIgual => Instruction::I64LeS,
                            OpBinario::Mayor => Instruction::I64GtS,
                            OpBinario::MayorIgual => Instruction::I64GeS,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    }
                }
                OpBinario::Igual | OpBinario::Diferente => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        ctx.instrs.push(if *op == OpBinario::Igual {
                            Instruction::F64Eq
                        } else {
                            Instruction::F64Ne
                        });
                    } else {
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
                            Tipo::Texto | Tipo::Bytes => {
                                ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                                if *op == OpBinario::Diferente {
                                    ctx.instrs.push(Instruction::I32Eqz);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            },
            Expr::Llamada {
                nombre, argumentos, ..
            } => match nombre.as_str() {
                "longitud" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_len));
                }
                "agregar" => {
                    let te = match self.inferir_tipo(&argumentos[0], ctx) {
                        Tipo::Lista(t) => *t,
                        _ => self.inferir_tipo(&argumentos[1], ctx),
                    };
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    self.emitir_empacar_i64(&te, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_push));
                }
                "sacar" => {
                    let te = match self.inferir_tipo(&argumentos[0], ctx) {
                        Tipo::Lista(t) => *t,
                        _ => unreachable!(),
                    };
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_pop));
                    self.emitir_desempacar_i64(&te, ctx);
                }
                "contiene" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_has));
                }
                "eliminar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_del));
                }
                "claves" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_keys));
                }
                "leer" => {
                    if let Some(prompt) = argumentos.first() {
                        self.emitir_expr(prompt, ctx);
                        ctx.instrs
                            .push(Instruction::Call(self.rt.print_str.unwrap()));
                    }
                    ctx.instrs
                        .push(Instruction::Call(self.rt.read_line.unwrap()));
                }
                "leer_entero" => {
                    if let Some(prompt) = argumentos.first() {
                        self.emitir_expr(prompt, ctx);
                        ctx.instrs
                            .push(Instruction::Call(self.rt.print_str.unwrap()));
                    }
                    ctx.instrs
                        .push(Instruction::Call(self.rt.read_line.unwrap()));
                    ctx.instrs.push(Instruction::Call(self.rt.str_to_i64));
                }
                "leer_decimal" => {
                    if let Some(prompt) = argumentos.first() {
                        self.emitir_expr(prompt, ctx);
                        ctx.instrs
                            .push(Instruction::Call(self.rt.print_str.unwrap()));
                    }
                    ctx.instrs
                        .push(Instruction::Call(self.rt.read_line.unwrap()));
                    ctx.instrs.push(Instruction::Call(self.rt.str_to_f64));
                }
                "a_entero" => {
                    let t = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    match t {
                        Tipo::Texto => ctx.instrs.push(Instruction::Call(self.rt.str_to_i64)),
                        Tipo::Decimal => ctx.instrs.push(Instruction::I64TruncF64S),
                        _ => {}
                    }
                }
                "a_decimal" => {
                    let t = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    match t {
                        Tipo::Texto => ctx.instrs.push(Instruction::Call(self.rt.str_to_f64)),
                        Tipo::Entero => ctx.instrs.push(Instruction::F64ConvertI64S),
                        _ => {}
                    }
                }
                "red_enrutar_con" => {
                    let info = self.funciones.get("red_enrutar_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => {
                            self.emitir_expr(otro, ctx);
                        }
                    }
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "cola_consumir_con" => {
                    let info = self.funciones.get("cola_consumir_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) | Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => self.emitir_expr(otro, ctx),
                    }
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "tarea_cada" => {
                    let info = self.funciones.get("tarea_cada").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    match &argumentos[2] {
                        Expr::Variable(fn_nombre, _) | Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => self.emitir_expr(otro, ctx),
                    }
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "http_servir_con" => {
                    let info = self.funciones.get("http_servir_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => {
                            self.emitir_expr(otro, ctx);
                        }
                    }
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "red_filtrar_con" => {
                    let info = self.funciones.get("red_filtrar_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => {
                            self.emitir_expr(otro, ctx);
                        }
                    }
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "afirmar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::I32Eqz);
                    ctx.instrs
                        .push(Instruction::If(wasm_encoder::BlockType::Empty));
                    ctx.profundidad_bloques += 1;

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                    if argumentos.len() == 2 {
                        self.emitir_expr(&argumentos[1], ctx);
                    } else {
                        self.emitir_expr(&Expr::Texto("Aserción fallida".to_string(), 0), ctx);
                    }
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Const(1));
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "afirmar_igual" => {
                    let tipo = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    match tipo {
                        Tipo::Entero => ctx.instrs.push(Instruction::I64Ne),
                        Tipo::Decimal => ctx.instrs.push(Instruction::F64Ne),
                        Tipo::Booleano => ctx.instrs.push(Instruction::I32Ne),
                        Tipo::Texto => {
                            ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                            ctx.instrs.push(Instruction::I32Eqz);
                        }
                        _ => ctx.instrs.push(Instruction::I32Ne),
                    }
                    ctx.instrs
                        .push(Instruction::If(wasm_encoder::BlockType::Empty));
                    ctx.profundidad_bloques += 1;

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                    if argumentos.len() == 3 {
                        self.emitir_expr(&argumentos[2], ctx);
                    } else {
                        self.emitir_expr(
                            &Expr::Texto("afirmar_igual falló: actual='".to_string(), 0),
                            ctx,
                        );
                        self.emitir_como_texto(&argumentos[0], ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                        self.emitir_expr(&Expr::Texto("' != esperado='".to_string(), 0), ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                        self.emitir_como_texto(&argumentos[1], ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                        self.emitir_expr(&Expr::Texto("'".to_string(), 0), ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                    }
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Const(1));
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "a_texto" => {
                    self.emitir_como_texto(&argumentos[0], ctx);
                }
                "crear_bytes" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.bytes_new));
                }
                "a_bytes" => {
                    let t = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    match t {
                        Tipo::Texto | Tipo::Bytes => {
                            ctx.instrs.push(Instruction::Call(self.rt.bytes_clone));
                        }
                        Tipo::Lista(_) => {
                            ctx.instrs.push(Instruction::Call(self.rt.bytes_from_list));
                        }
                        _ => {}
                    }
                }
                "contiene_texto" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_contains));
                }
                "empieza_con" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_starts_with));
                }
                "termina_con" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_ends_with));
                }
                "recortar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_trim));
                }
                "a_mayusculas" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_to_upper));
                }
                "a_minusculas" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_to_lower));
                }
                "subcadena" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_slice));
                }
                "reemplazar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_replace));
                }
                "dividir" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_split));
                }
                "unir" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_join));
                }
                _ => {
                    let nombre_fn = if nombre == "http_enviar" && argumentos.len() == 5 {
                        "http_enviar_timeout"
                    } else if nombre == "http_peticion" && argumentos.len() == 5 {
                        "http_peticion_timeout"
                    } else if nombre == "http_peticion_bytes" && argumentos.len() == 5 {
                        "http_peticion_bytes_timeout"
                    } else if nombre == "puente_lanzar" && argumentos.len() == 4 {
                        "puente_lanzar_politica"
                    } else {
                        nombre.as_str()
                    };
                    let info = self.funciones.get(nombre_fn).unwrap().clone();
                    for arg in argumentos {
                        self.emitir_expr(arg, ctx);
                    }
                    ctx.instrs.push(Instruction::Call(info.fn_idx));

                    // Propagar error si la función llamada ejecutó 'lanzar'
                    if info.retorno == Tipo::Vacio {
                        ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                        ctx.instrs.push(Instruction::I32Load(mem(2)));
                        ctx.instrs.push(Instruction::If(BlockType::Empty));
                        ctx.profundidad_bloques += 1;
                        self.emitir_propagar_error(ctx);
                        ctx.profundidad_bloques -= 1;
                        ctx.instrs.push(Instruction::End);
                    } else {
                        let tmp = ctx.alloc_local(valtype(&info.retorno));
                        ctx.instrs.push(Instruction::LocalSet(tmp));
                        ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                        ctx.instrs.push(Instruction::I32Load(mem(2)));
                        ctx.instrs.push(Instruction::If(BlockType::Empty));
                        ctx.profundidad_bloques += 1;
                        self.emitir_propagar_error(ctx);
                        ctx.profundidad_bloques -= 1;
                        ctx.instrs.push(Instruction::End);
                        ctx.instrs.push(Instruction::LocalGet(tmp));
                    }
                }
            },
            Expr::LlamadaMetodo {
                objetivo,
                metodo,
                argumentos,
                ..
            } => {
                let Tipo::Estructura(nom) = self.inferir_tipo(objetivo, ctx) else {
                    unreachable!("LlamadaMetodo sobre no-estructura debió fallar en verificador");
                };
                let clave = crate::ast::nombre_interno_metodo(&nom, metodo);
                let info = self.funciones.get(&clave).unwrap().clone();
                self.emitir_expr(objetivo, ctx);
                for arg in argumentos {
                    self.emitir_expr(arg, ctx);
                }
                ctx.instrs.push(Instruction::Call(info.fn_idx));

                if info.retorno == Tipo::Vacio {
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                } else {
                    let tmp = ctx.alloc_local(valtype(&info.retorno));
                    ctx.instrs.push(Instruction::LocalSet(tmp));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                    ctx.instrs.push(Instruction::LocalGet(tmp));
                }
            }
        }
    }

    fn emitir_init_memoria(
        &self,
        f: &mut Function,
        heap_inicio: u32,
        necesita_newline: bool,
        necesita_bool_strs: bool,
        necesita_float_strs: bool,
    ) {
        if necesita_newline {
            f.instruction(&Instruction::I32Const(ADDR_NEWLINE));
            f.instruction(&Instruction::I32Const(10));
            f.instruction(&Instruction::I32Store8(mem(0)));
        }

        escribir_texto_estatico(f, ADDR_EMPTY_STR as u32, "");
        if necesita_bool_strs {
            escribir_texto_estatico(f, ADDR_VERDADERO as u32, "verdadero");
            escribir_texto_estatico(f, ADDR_FALSO as u32, "falso");
        }
        if necesita_float_strs {
            escribir_texto_estatico(f, ADDR_NAN as u32, "NaN");
            escribir_texto_estatico(f, ADDR_INF as u32, "Inf");
            escribir_texto_estatico(f, ADDR_NEG_INF as u32, "-Inf");
        }

        for (addr, texto) in &self.textos_estaticos {
            escribir_texto_estatico(f, *addr, texto);
        }
        f.instruction(&Instruction::I32Const(ADDR_ERR_FLAG));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(2)));

        f.instruction(&Instruction::I32Const(ADDR_ERR_MSG));
        f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
        f.instruction(&Instruction::I32Store(mem(2)));
        f.instruction(&Instruction::I32Const(ADDR_HEAP_BASE));
        f.instruction(&Instruction::I32Const(heap_inicio as i32));
        f.instruction(&Instruction::I32Store(mem(2)));
        f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
        f.instruction(&Instruction::I32Const(heap_inicio as i32));
        f.instruction(&Instruction::I32Store(mem(2)));
    }
}

fn valtype(t: &Tipo) -> ValType {
    match t {
        Tipo::Entero => ValType::I64,
        Tipo::Decimal => ValType::F64,
        Tipo::Booleano
        | Tipo::Texto
        | Tipo::Bytes
        | Tipo::Lista(_)
        | Tipo::Mapa(_)
        | Tipo::Estructura(_)
        | Tipo::Vacio => ValType::I32,
    }
}

#[cfg(all(test, feature = "cli", not(feature = "playground")))]
mod tests {
    use crate::ejecutor;
    use crate::runtime::STATIC_START;
    use wasmi::{Engine, Linker, Module, Store};

    #[test]
    fn test_v480_programa_minimo_compacto_y_ejecutable() {
        let (bytes, caps) = crate::compilar_fuente("sea x = 42\n").expect("compilación mínima");
        assert!(
            bytes.len() < 1024,
            "sea x = 42 debe pesar < 1024 bytes tras tree-shaking, pesó {} bytes",
            bytes.len()
        );
        assert!(
            bytes.len() < 512,
            "sea x = 42 debe pesar < 512 bytes tras compactar tipos/runtime, pesó {} bytes",
            bytes.len()
        );

        let engine = Engine::default();
        let module = Module::new(&engine, &bytes).expect("WASM mínimo válido");
        let linker = Linker::new(&engine);
        let mut store = Store::new(&engine, ());
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .expect("instanciación limpia en wasmi");
        let start = instance
            .get_typed_func::<(), ()>(&store, "_start")
            .expect("export _start");
        start
            .call(&mut store, ())
            .expect("ejecución limpia de _start");

        let mem = instance
            .get_memory(&store, "memory")
            .expect("export memory");
        let mut buf = [0u8; 8];
        mem.read(&store, STATIC_START as usize, &mut buf)
            .expect("lectura de global x");
        assert_eq!(i64::from_le_bytes(buf), 42);

        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutor debe correr limpio");
        assert!(salida.is_empty());
    }

    #[test]
    fn test_v480_tree_shaking_texto_y_json_dependencias_transitivas() {
        let codigo = r#"
            pide consola
            funcion envolver(etiqueta: texto, valor: texto) -> texto {
                retorna "[" + a_mayusculas(etiqueta) + ":" + valor + "]"
            }

            sea bruto = "  hola lux mundo  "
            sea limpio = recortar(bruto)
            sea reempl = reemplazar(limpio, "lux", "WASM")
            sea partes = dividir("uno,dos,tres", ",")
            sea unido = unir(partes, "-")
            sea trozo = subcadena(a_minusculas(reempl), 0, 4)

            sea payload = "{\"usuario\":{\"nombre\":\"ana\",\"tags\":[\"sec\",\"edge\"]}}"
            sea mapa_u = json_a_mapa(payload)
            sea nombre = json_ruta(payload, "usuario.nombre")
            sea tag1 = json_ruta(payload, "usuario.tags.1")
            sea lista_j = json_a_lista("[\"a\",\"b\"]")
            sea mapa_out: mapa<texto> = {}
            mapa_out["n"] = nombre
            mapa_out["t"] = tag1

            muestra envolver(trozo, unido)
            muestra "c=" + a_texto(contiene_texto(reempl, "WASM")) + ",e=" + a_texto(empieza_con(limpio, "hola")) + ",f=" + a_texto(termina_con(limpio, "mundo"))
            muestra "m=" + a_texto(longitud(mapa_u)) + ",l=" + a_texto(longitud(lista_j))
            muestra "mj=" + json_ruta(mapa_a_json(mapa_out), "t")
            muestra "lj=" + lista_a_json(lista_j)
        "#;

        let (bytes, caps) = crate::compilar_fuente(codigo).expect("compila texto + json");
        assert!(
            bytes.len() < 22_689,
            "debe podar funciones runtime no usadas (peso actual: {} bytes)",
            bytes.len()
        );

        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecución en wasmi con texto y json");
        assert_eq!(
            salida,
            concat!(
                "[HOLA:uno-dos-tres]\n",
                "c=verdadero,e=verdadero,f=verdadero\n",
                "m=1,l=2\n",
                "mj=edge\n",
                "lj=[\"a\",\"b\"]\n",
            )
        );
    }

    #[test]
    fn test_v480_tree_shaking_conserva_runtime_de_funcion_usuario_exportada() {
        let codigo = r#"
            sea listo = 1

            funcion extraer_valor() -> entero {
                sea j = "{\"meta\":{\"clave\":\"42\"}}"
                sea txt = a_mayusculas(recortar("  " + json_ruta(j, "meta.clave") + "  "))
                retorna a_entero(txt) + 8
            }
        "#;

        let (bytes, _) =
            crate::compilar_fuente(codigo).expect("compila función exportada con json/texto");
        let engine = Engine::default();
        let module = Module::new(&engine, &bytes).expect("módulo WASM válido");
        let linker = Linker::new(&engine);
        let mut store = Store::new(&engine, ());
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .expect("instanciación en wasmi");
        instance
            .get_typed_func::<(), ()>(&store, "_start")
            .unwrap()
            .call(&mut store, ())
            .unwrap();
        let res = instance
            .get_typed_func::<(), i64>(&store, "extraer_valor")
            .expect("export extraer_valor")
            .call(&mut store, ())
            .expect("llamada directa a extraer_valor");
        assert_eq!(res, 50);
    }

    #[test]
    fn test_v500_opt_wasm_mas_pequeno_sin_muerto_ni_str_concat_y_ejecutable() {
        let (min_bytes, _) = crate::compilar_fuente("sea x = 42\n").unwrap();
        assert!(
            min_bytes.len() <= 159,
            "sea x = 42 debe seguir <= 159 bytes (actual: {})",
            min_bytes.len()
        );

        let codigo = r#"
            pide consola
            sea saludo = "hola " + "lux " + "v5"
            si falso {
                muestra "muerto"
            }
            muestra saludo
        "#;
        let prog = crate::cargador::cargar_desde_codigo(codigo, None).unwrap();
        let caps = crate::verificador::verificar(&prog).unwrap();

        let wasm_opt = super::compilar(&prog, &caps).expect("compila optimizado");
        let wasm_sin_opt =
            super::compilar_sin_optimizar(&prog, &caps).expect("compila sin optimizar");

        let contar_funciones_wasm = |bytes: &[u8]| -> usize {
            let mut pos = 8usize;
            while pos < bytes.len() {
                let sec_id = bytes[pos];
                pos += 1;
                let mut sec_len = 0u32;
                let mut shift = 0u32;
                loop {
                    let b = bytes[pos];
                    pos += 1;
                    sec_len |= ((b & 0x7f) as u32) << shift;
                    if b & 0x80 == 0 {
                        break;
                    }
                    shift += 7;
                }
                if sec_id == 3 {
                    let mut fn_cnt = 0usize;
                    let mut p = pos;
                    let mut sh = 0u32;
                    loop {
                        let b = bytes[p];
                        p += 1;
                        fn_cnt |= ((b & 0x7f) as usize) << sh;
                        if b & 0x80 == 0 {
                            break;
                        }
                        sh += 7;
                    }
                    return fn_cnt;
                }
                pos += sec_len as usize;
            }
            0
        };

        assert!(
            contar_funciones_wasm(&wasm_opt) < contar_funciones_wasm(&wasm_sin_opt),
            "plegar texto y podar rama muerta debe eliminar str_concat/alloc ({} vs {} fns)",
            contar_funciones_wasm(&wasm_opt),
            contar_funciones_wasm(&wasm_sin_opt)
        );

        assert!(
            wasm_opt.len() < wasm_sin_opt.len(),
            "el WASM optimizado ({} bytes) debe ser estrictamente menor que sin optimizar ({} bytes)",
            wasm_opt.len(),
            wasm_sin_opt.len()
        );
        assert!(
            !wasm_opt.windows(b"muerto".len()).any(|w| w == b"muerto"),
            "el WASM optimizado no debe contener la cadena 'muerto'"
        );

        let engine = Engine::default();
        let mod_opt = Module::new(&engine, &wasm_opt).unwrap();
        let mod_sin_opt = Module::new(&engine, &wasm_sin_opt).unwrap();
        assert!(mod_opt.exports().count() == mod_sin_opt.exports().count());

        let mem_estatica_module = |module: &Module| -> Vec<u8> {
            use wasmi::Linker;
            let mut linker: Linker<()> = Linker::new(&engine);
            linker
                .func_wrap(
                    "wasi_snapshot_preview1",
                    "fd_write",
                    |mut caller: wasmi::Caller<'_, ()>,
                     _fd: i32,
                     iovs_ptr: i32,
                     iovs_len: i32,
                     nwritten_ptr: i32|
                     -> i32 {
                        let Some(wasmi::Extern::Memory(mem)) = caller.get_export("memory") else {
                            return 0;
                        };
                        let mut total = 0u32;
                        for i in 0..iovs_len.max(0) as u32 {
                            let mut b = [0u8; 4];
                            let _ =
                                mem.read(&caller, (iovs_ptr as u32 + i * 8 + 4) as usize, &mut b);
                            total += u32::from_le_bytes(b);
                        }
                        let _ = mem.write(&mut caller, nwritten_ptr as usize, &total.to_le_bytes());
                        0
                    },
                )
                .unwrap();
            let mut store = Store::new(&engine, ());
            let inst = linker.instantiate_and_start(&mut store, module).unwrap();
            inst.get_typed_func::<(), ()>(&store, "_start")
                .unwrap()
                .call(&mut store, ())
                .unwrap();
            let mem = inst.get_memory(&store, "memory").unwrap();
            let mut base_b = [0u8; 4];
            mem.read(&store, crate::runtime::ADDR_HEAP_BASE as usize, &mut base_b)
                .unwrap();
            let heap_base = u32::from_le_bytes(base_b) as usize;
            let mut snap = vec![0u8; heap_base];
            mem.read(&store, 0, &mut snap).unwrap();
            snap
        };

        let snap_opt = mem_estatica_module(&mod_opt);
        let snap_sin_opt = mem_estatica_module(&mod_sin_opt);
        assert!(
            snap_sin_opt
                .windows(b"muerto".len())
                .any(|w| w == b"muerto"),
            "control: la memoria lineal sin optimizar sí materializa 'muerto'"
        );
        assert!(
            !snap_opt.windows(b"muerto".len()).any(|w| w == b"muerto"),
            "la memoria lineal optimizada no debe materializar 'muerto'"
        );
        assert!(
            snap_opt
                .windows(b"hola lux v5".len())
                .any(|w| w == b"hola lux v5"),
            "la memoria lineal optimizada debe materializar directamente 'hola lux v5'"
        );
        assert!(
            snap_opt.len() < snap_sin_opt.len(),
            "heap_base optimizado ({}) debe ser menor que sin optimizar ({})",
            snap_opt.len(),
            snap_sin_opt.len()
        );

        let salida = ejecutor::ejecutar_wasm_capturado(&wasm_opt, &caps, vec![], "")
            .expect("ejecución optimizada en wasmi");
        assert_eq!(salida, "hola lux v5\n");

        // Verificar que división por cero sigue atrapando en tiempo de ejecución
        let (wasm_div0, caps_div0) = crate::compilar_fuente("sea x = 10 / 0\n").unwrap();
        let err_div0 = ejecutor::ejecutar_wasm_capturado(&wasm_div0, &caps_div0, vec![], "")
            .expect_err("10 / 0 debe seguir lanzando error en runtime");
        assert!(
            err_div0.to_ascii_lowercase().contains("cero")
                || err_div0.to_ascii_lowercase().contains("div"),
            "error inesperado en div0: {}",
            err_div0
        );
    }
}
