use crate::runtime::{mem, ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG};
use wasm_encoder::{BlockType, Function, Instruction, ValType};

fn emit_alloc_str(f: &mut Function, fn_alloc: u32, dst_local: u32, s: &str) {
    let bytes = s.as_bytes();
    f.instruction(&Instruction::I32Const(4 + bytes.len() as i32));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalTee(dst_local));
    f.instruction(&Instruction::I32Const(bytes.len() as i32));
    f.instruction(&Instruction::I32Store(mem(2)));
    for (i, &b) in bytes.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(dst_local));
        f.instruction(&Instruction::I32Const(4 + i as i32));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(b as i32));
        f.instruction(&Instruction::I32Store8(mem(0)));
    }
}

fn emit_set_err(f: &mut Function, fn_alloc: u32, tmp_local: u32, msg: &str) {
    emit_alloc_str(f, fn_alloc, tmp_local, msg);
    f.instruction(&Instruction::I32Const(ADDR_ERR_MSG));
    f.instruction(&Instruction::LocalGet(tmp_local));
    f.instruction(&Instruction::I32Store(mem(2)));
    f.instruction(&Instruction::I32Const(ADDR_ERR_FLAG));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem(2)));
}

/// Interno: salta espacios en blanco (espacio, \t, \n, \r). (s: i32, pos: i32) -> i32
pub fn runtime_json_skip_ws() -> Function {
    // params: 0=s, 1=pos; locals: 2=len, 3=b
    let mut f = Function::new([(2, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(3));

    f.instruction(&Instruction::I32Const(32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::End);
    f
}

/// Interno: parsea una cadena JSON en s[pos] (debe ser '"').
/// Retorna ((nuevo_pos as u64) << 32) | (str_ptr as u64), o -1 si hay error.
fn emit_parse_hex4(
    f: &mut Function,
    fn_alloc: u32,
    dst_cp: u32,
    hex_start: u32,
    hi_idx: u32,
    b_local: u32,
    tmp: u32,
) {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(dst_cp));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(hi_idx));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(hi_idx));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(hex_start));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(hi_idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(b_local));

    // '0'..='9'
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(57));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(tmp));
    f.instruction(&Instruction::Else);

    // 'a'..='f'
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(97));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(102));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(87));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(tmp));
    f.instruction(&Instruction::Else);

    // 'A'..='F'
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(65));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(70));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(b_local));
    f.instruction(&Instruction::I32Const(55));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(tmp));
    f.instruction(&Instruction::Else);

    emit_set_err(
        f,
        fn_alloc,
        tmp,
        "JSON invalido: digito hex invalido en \\u",
    );
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);

    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(dst_cp));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalGet(tmp));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalSet(dst_cp));

    f.instruction(&Instruction::LocalGet(hi_idx));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(hi_idx));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
}

fn emit_store_dst_byte(f: &mut Function, offset_extra: i32, push_val: impl FnOnce(&mut Function)) {
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4 + offset_extra));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);
    push_val(f);
    f.instruction(&Instruction::I32Store8(mem(0)));
}

pub fn runtime_json_parse_str(fn_alloc: u32) -> Function {
    // params: 0=s, 1=pos
    // locals: 2=len, 3=p, 4=raw_len, 5=closed, 6=end_pos, 7=b, 8=dst, 9=out_i, 10=tmp,
    //         11=content_end, 12=cp, 13=low, 14=hi_idx, 15=hex_start
    let mut f = Function::new([(14, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: se esperaba cadena");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: se esperaba '\"'");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Pasada 1: ubicar '"' de cierre respetando escapes '\'
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(7));

    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(92));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: escape incompleto");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: cadena sin cerrar");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // content_end = end_pos - 1; raw_len = content_end - (pos + 1)
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalTee(11));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(4));

    // Pasada 2: decodificar escapes (incluyendo \uXXXX y pares sustitutos UTF-16 -> UTF-8)
    // Invariante: longitud UTF-8 decodificada <= raw_len siempre.
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(7));

    f.instruction(&Instruction::I32Const(92)); // '\'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(7));

    // Escape Unicode \uXXXX (+ par sustituto UTF-16 opcional)
    f.instruction(&Instruction::I32Const(117)); // 'u'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));

    // Verificar 4 digitos hex disponibles: p + 5 <= content_end
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: escape \\u incompleto");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(15));
    emit_parse_hex4(&mut f, fn_alloc, 12, 15, 14, 7, 10);

    // Avanzar p tras 'u' + 4 hex
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));

    // Sustituto alto (0xD800..=0xDBFF)
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0xD800));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0xDBFF));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));

    // Verificar si sigue otro \uYYYY
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(92));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(117));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(15));
    emit_parse_hex4(&mut f, fn_alloc, 13, 15, 14, 7, 10);

    // Verificar sustituto bajo (0xDC00..=0xDFFF)
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(0xDC00));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(0xDFFF));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    // cp = 0x10000 + ((cp - 0xD800) << 10) + (low - 0xDC00)
    f.instruction(&Instruction::I32Const(0x10000));
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0xD800));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(0xDC00));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0xFFFD));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0xFFFD));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0xFFFD));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Else);
    // Sustituto bajo aislado (0xDC00..=0xDFFF) -> U+FFFD
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0xDC00));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0xDFFF));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0xFFFD));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Codificar cp (local 12) a UTF-8 en dst[4 + out_i..]
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0x7F));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_store_dst_byte(&mut f, 0, |f| {
        f.instruction(&Instruction::LocalGet(12));
    });
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Else);

    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0x7FF));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_store_dst_byte(&mut f, 0, |f| {
        f.instruction(&Instruction::I32Const(0xC0));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(6));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::I32Or);
    });
    emit_store_dst_byte(&mut f, 1, |f| {
        f.instruction(&Instruction::I32Const(0x80));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
    });
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Else);

    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(0xFFFF));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_store_dst_byte(&mut f, 0, |f| {
        f.instruction(&Instruction::I32Const(0xE0));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::I32Or);
    });
    emit_store_dst_byte(&mut f, 1, |f| {
        f.instruction(&Instruction::I32Const(0x80));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(6));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
    });
    emit_store_dst_byte(&mut f, 2, |f| {
        f.instruction(&Instruction::I32Const(0x80));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
    });
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Else);

    // 4 bytes UTF-8 (0x10000..=0x10FFFF)
    emit_store_dst_byte(&mut f, 0, |f| {
        f.instruction(&Instruction::I32Const(0xF0));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(18));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::I32Or);
    });
    emit_store_dst_byte(&mut f, 1, |f| {
        f.instruction(&Instruction::I32Const(0x80));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
    });
    emit_store_dst_byte(&mut f, 2, |f| {
        f.instruction(&Instruction::I32Const(0x80));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(6));
        f.instruction(&Instruction::I32ShrU);
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
    });
    emit_store_dst_byte(&mut f, 3, |f| {
        f.instruction(&Instruction::I32Const(0x80));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0x3F));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
    });
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Else);
    // Escapes simples (\n, \r, \t, \b, \f, \", \\, \/)
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(110)); // \n
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(114)); // \r
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(116)); // \t
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(98)); // \b
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(102)); // \f
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    emit_store_dst_byte(&mut f, 0, |f| {
        f.instruction(&Instruction::LocalGet(7));
    });
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End); // fin if 'u'

    f.instruction(&Instruction::Else);
    // Byte literal sin escape
    emit_store_dst_byte(&mut f, 0, |f| {
        f.instruction(&Instruction::LocalGet(7));
    });
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End); // fin if '\'

    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Escribir longitud final UTF-8 real en la cabecera [dst]
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem(2)));
    f.instruction(&Instruction::End);

    // Empacar (end_pos << 32) | dst
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64Shl);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Or);
    f.instruction(&Instruction::End);
    f
}

/// Interno: parsea cualquier valor JSON en s[pos] (cadena, objeto, lista o primitivo).
/// Retorna ((nuevo_pos as u64) << 32) | (str_ptr as u64), o -1 si hay error.
pub fn runtime_json_parse_val(fn_alloc: u32, fn_skip_ws: u32, fn_parse_str: u32) -> Function {
    // params: 0=s, 1=pos
    // locals: 2=len, 3=p, 4=b, 5=depth, 6=in_str, 7=slice_len, 8=dst, 9=i, 10=tmp
    let mut f = Function::new([(9, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: valor faltante");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(4));

    // Caso 1: cadena "..."
    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_parse_str));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Caso 2: objeto {...} o lista [...]
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(123));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(91));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(92));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(123));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(91));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(125));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(93));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: bloque sin cerrar");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Else);

    // Caso 3: primitivo (numero, true, false, null)
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(45)); // '-'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(48)); // '0'
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(57)); // '9'
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(116)); // 't'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(102)); // 'f'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(110)); // 'n'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 10, "JSON invalido: valor inesperado");
    f.instruction(&Instruction::I64Const(-1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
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
    f.instruction(&Instruction::LocalTee(4));

    f.instruction(&Instruction::I32Const(32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(44)); // ','
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(125)); // '}'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(93)); // ']'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Copiar slice s[pos..p)
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64Shl);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Or);
    f.instruction(&Instruction::End);
    f
}

/// Interno: escapa texto a cadena JSON entre comillas ("..."). (s: i32) -> i32
pub fn runtime_json_escape_str(fn_alloc: u32) -> Function {
    // params: 0=s; locals: 1=len, 2=out_len, 3=i, 4=b, 5=dst, 6=out_p
    let mut f = Function::new([(6, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(4));

    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(92));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem(2)));

    // '"' inicial
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(4));

    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(92));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    // Escribir '\\'
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(92));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(110));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(114));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(9));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(116));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // '"' final
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(34));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::End);
    f
}

/// json_a_mapa(s: i32) -> i32 (mapa<texto>)
pub fn runtime_json_to_map(
    fn_alloc: u32,
    fn_map_new: u32,
    fn_map_set: u32,
    fn_skip_ws: u32,
    fn_parse_str: u32,
    fn_parse_val: u32,
) -> Function {
    // params: 0=s; locals: 1=len, 2=pos, 3=map, 4=key, 5=val, 6=tmp (i32), 7=packed (i64)
    let mut f = Function::new([(6, ValType::I32), (1, ValType::I64)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 6, "JSON invalido: objeto vacio");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(123));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 6, "JSON invalido: se esperaba '{'");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::Call(fn_map_new));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    // Objeto vacio {}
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
    f.instruction(&Instruction::I32Const(125));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(
        &mut f,
        fn_alloc,
        6,
        "JSON invalido: contenido extra tras '}'",
    );
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_parse_str));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64ShrU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 6, "JSON invalido: se esperaba ':'");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(58));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 6, "JSON invalido: se esperaba ':'");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_parse_val));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64ShrU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_map_set));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 6, "JSON invalido: objeto sin cerrar");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(6));

    f.instruction(&Instruction::I32Const(44)); // ','
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(125)); // '}'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(
        &mut f,
        fn_alloc,
        6,
        "JSON invalido: contenido extra tras '}'",
    );
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::Else);
    emit_set_err(&mut f, fn_alloc, 6, "JSON invalido: se esperaba ',' o '}'");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::End);
    f
}

/// json_a_lista(s: i32) -> i32 (lista<texto>)
pub fn runtime_json_to_list(
    fn_alloc: u32,
    fn_list_new: u32,
    fn_list_push: u32,
    fn_skip_ws: u32,
    fn_parse_val: u32,
) -> Function {
    // params: 0=s; locals: 1=len, 2=pos, 3=list, 4=val, 5=tmp (i32), 6=packed (i64)
    let mut f = Function::new([(5, ValType::I32), (1, ValType::I64)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 5, "JSON invalido: lista vacia");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(91)); // '['
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 5, "JSON invalido: se esperaba '['");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::Call(fn_list_new));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    // Lista vacia []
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
    f.instruction(&Instruction::I32Const(93)); // ']'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(
        &mut f,
        fn_alloc,
        5,
        "JSON invalido: contenido extra tras ']'",
    );
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_parse_val));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I64Const(32));
    f.instruction(&Instruction::I64ShrU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_push));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 5, "JSON invalido: lista sin cerrar");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(5));

    f.instruction(&Instruction::I32Const(44)); // ','
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(93)); // ']'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(
        &mut f,
        fn_alloc,
        5,
        "JSON invalido: contenido extra tras ']'",
    );
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::Else);
    emit_set_err(&mut f, fn_alloc, 5, "JSON invalido: se esperaba ',' o ']'");
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::End);
    f
}

/// json_ruta(s: i32, ruta: i32) -> i32 (navega "a.b.0.c" en JSON)
#[allow(clippy::too_many_arguments)]
pub fn runtime_json_path(
    fn_alloc: u32,
    fn_skip_ws: u32,
    fn_json_to_map: u32,
    fn_json_to_list: u32,
    fn_map_has: u32,
    fn_map_get: u32,
    fn_list_get: u32,
    fn_str_to_i64: u32,
) -> Function {
    // params: 0=s, 1=ruta
    // locals: 2=rlen, 3=pos, 4=seg_start, 5=seg_len, 6=seg, 7=i, 8=actual, 9=p, 10=c, 11=col, 12=tmp (11 i32), 13=idx (i64)
    let mut f = Function::new([(11, ValType::I32), (1, ValType::I64)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalSet(4));

    // Buscar siguiente '.' o fin de ruta
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(46)); // '.'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 12, "JSON: ruta mal formada");
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Copiar segmento en seg
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Revisar si actual es objeto '{' o lista '['
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Call(fn_skip_ws));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 12, "JSON: valor vacio al navegar ruta");
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(10));

    f.instruction(&Instruction::I32Const(123)); // '{'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::Call(fn_json_to_map));
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::I32Const(ADDR_ERR_FLAG));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(fn_map_has));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 12, "JSON: clave no encontrada en ruta");
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(fn_map_get));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Else);

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(91)); // '['
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));

    // Validar que el segmento sea un entero no negativo ASCII
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::LocalTee(12));
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(57));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 12, "JSON: indice de lista invalido");
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::Call(fn_json_to_list));
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::I32Const(ADDR_ERR_FLAG));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(fn_str_to_i64));
    f.instruction(&Instruction::LocalTee(13));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64GeS);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 12, "JSON: indice fuera de rango");
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::Call(fn_list_get));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::Else);
    emit_set_err(
        &mut f,
        fn_alloc,
        12,
        "JSON: no se puede navegar ruta sobre valor primitivo",
    );
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Fin o avanzar tras '.'
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_set_err(&mut f, fn_alloc, 12, "JSON: ruta termina en punto");
    f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::End);
    f
}

/// mapa_a_json(m: i32) -> i32 (texto JSON de mapa<texto>)
#[allow(clippy::too_many_arguments)]
pub fn runtime_map_to_json(
    fn_alloc: u32,
    fn_map_keys: u32,
    fn_map_get: u32,
    fn_list_new: u32,
    fn_list_push: u32,
    fn_list_get: u32,
    fn_str_concat: u32,
    fn_str_join: u32,
    fn_escape_str: u32,
) -> Function {
    // params: 0=m
    // locals: 1=ks, 2=n, 3=parts, 4=i, 5=k, 6=v, 7=ek, 8=ev, 9=colon, 10=comma, 11=lbrace, 12=rbrace, 13=tmp
    let mut f = Function::new([(13, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(fn_map_keys));
    f.instruction(&Instruction::LocalTee(1));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_alloc_str(&mut f, fn_alloc, 13, "{}");
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(fn_list_new));
    f.instruction(&Instruction::LocalSet(3));

    emit_alloc_str(&mut f, fn_alloc, 9, ":");
    emit_alloc_str(&mut f, fn_alloc, 10, ",");
    emit_alloc_str(&mut f, fn_alloc, 11, "{");
    emit_alloc_str(&mut f, fn_alloc, 12, "}");

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_get));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(fn_map_get));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(fn_escape_str));
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(fn_escape_str));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::Call(fn_str_concat));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::Call(fn_str_concat));
    f.instruction(&Instruction::LocalSet(13));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_push));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::Call(fn_str_join));
    f.instruction(&Instruction::Call(fn_str_concat));
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::Call(fn_str_concat));
    f.instruction(&Instruction::End);
    f
}

/// lista_a_json(l: i32) -> i32 (texto JSON de lista<texto>)
#[allow(clippy::too_many_arguments)]
pub fn runtime_list_to_json(
    fn_alloc: u32,
    fn_list_new: u32,
    fn_list_push: u32,
    fn_list_get: u32,
    fn_str_concat: u32,
    fn_str_join: u32,
    fn_escape_str: u32,
) -> Function {
    // params: 0=l
    // locals: 1=n, 2=parts, 3=i, 4=v, 5=ev, 6=comma, 7=lbrack, 8=rbrack, 9=tmp
    let mut f = Function::new([(9, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(1));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_alloc_str(&mut f, fn_alloc, 9, "[]");
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_list_new));
    f.instruction(&Instruction::LocalSet(2));

    emit_alloc_str(&mut f, fn_alloc, 6, ",");
    emit_alloc_str(&mut f, fn_alloc, 7, "[");
    emit_alloc_str(&mut f, fn_alloc, 8, "]");

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_get));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::Call(fn_escape_str));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_push));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(fn_str_join));
    f.instruction(&Instruction::Call(fn_str_concat));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::Call(fn_str_concat));
    f.instruction(&Instruction::End);
    f
}
