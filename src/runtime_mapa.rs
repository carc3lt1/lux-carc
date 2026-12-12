use crate::runtime::{mem, mem_off};
use wasm_encoder::{BlockType, Function, Instruction, ValType};

const SLOT_EMPTY: i32 = 0;
const SLOT_TOMBSTONE: i32 = 1;
const MAX_SONDA_MAPA: i32 = 48;

/// Calcula hash anti-HashDoS (32 bits) con semilla por tabla (hdr[20]),
/// mezcla no lineal por byte (XOR + multiplicación + rotación + adición)
/// y finalizador de avalancha completa Murmur3 (`fmix32`). Cero imports de host.
fn emit_map_hash(
    f: &mut Function,
    hdr_local: u32,
    key_local: u32,
    hash_local: u32,
    len_local: u32,
    i_local: u32,
) {
    f.instruction(&Instruction::LocalGet(key_local));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(len_local));

    // hash = hdr[20] ^ 0x811c_9dc5 ^ (len * 0x9e37_79b1)
    f.instruction(&Instruction::LocalGet(hdr_local));
    f.instruction(&Instruction::I32Load(mem_off(20, 2)));
    f.instruction(&Instruction::I32Const(0x811c_9dc5u32 as i32));
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::LocalGet(len_local));
    f.instruction(&Instruction::I32Const(0x9e37_79b1u32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::LocalSet(hash_local));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(i_local));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(i_local));
    f.instruction(&Instruction::LocalGet(len_local));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    // h = rotl((h ^ byte) * 0x85eb_ca6b, 13) + 0xc2b2_ae35
    f.instruction(&Instruction::LocalGet(hash_local));
    f.instruction(&Instruction::LocalGet(key_local));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(i_local));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::I32Const(0x85eb_ca6bu32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32Rotl);
    f.instruction(&Instruction::I32Const(0xc2b2_ae35u32 as i32));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(hash_local));

    f.instruction(&Instruction::LocalGet(i_local));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(i_local));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Finalizador fmix32 (avalancha estricta sobre los 32 bits)
    f.instruction(&Instruction::LocalGet(hash_local));
    f.instruction(&Instruction::LocalGet(len_local));
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::LocalTee(hash_local));
    f.instruction(&Instruction::LocalGet(hash_local));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::I32Const(0x85eb_ca6bu32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::LocalTee(hash_local));
    f.instruction(&Instruction::LocalGet(hash_local));
    f.instruction(&Instruction::I32Const(13));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::I32Const(0xc2b2_ae35u32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::LocalTee(hash_local));
    f.instruction(&Instruction::LocalGet(hash_local));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::LocalSet(hash_local));
}

/// map_new(init_cap: i32) -> hdr: i32
pub fn runtime_map_new(fn_alloc: u32) -> Function {
    // 0: init_cap | 1: cap, 2: hdr, 3: keys, 4: vals, 5: i
    let mut f = Function::new([(5, ValType::I32)]);

    // cap = potencia de 2 >= max(8, init_cap + 1)
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(0x4000_0000));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(24));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(4));

    // Poner a cero las ranuras de keys
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(SLOT_EMPTY));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Cabecera: [len=0, cap, keys, vals, used=0, seed]
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem_off(4, 2)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Store(mem_off(8, 2)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_off(12, 2)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_off(16, 2)));

    // seed = (hdr * 0x9e37_79b1) ^ (cap * 0x85eb_ca6b) ^ 0x243f_6a88
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0x9e37_79b1u32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(0x85eb_ca6bu32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::I32Const(0x243f_6a88u32 as i32));
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::I32Store(mem_off(20, 2)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::End);
    f
}

/// map_set(hdr: i32, key: i32, val: i64)
pub fn runtime_map_set(fn_alloc: u32, fn_str_eq: u32) -> Function {
    // params: 0=hdr, 1=key, 2=val(i64)
    // locals i32: 3=len, 4=cap, 5=keys, 6=vals, 7=used, 8=mask, 9=hash, 10=slot,
    //             11=first_tomb, 12=k, 13=i, 14=new_cap, 15=new_keys, 16=new_vals,
    //             17=tmp_len, 18=tmp_i, 19=sondas, 20=reseed_intentado, 21=forzar_rehash
    // locals i64: 22=old_val
    let mut f = Function::new([(19, ValType::I32), (1, ValType::I64)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(4, 2)));
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(12, 2)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(16, 2)));
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(20));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(21));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    // Rehash si forzar_rehash o si used + 1 > cap / 2 (factor de carga estricto 50%)
    f.instruction(&Instruction::LocalGet(21));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));

    // Duplicar si len*2 >= cap o si fue rehash forzado por cadena larga; si no, limpiar tombstones
    f.instruction(&Instruction::LocalGet(21));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(0x4000_0000));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(14));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalSet(14));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalSet(14));
    f.instruction(&Instruction::End);

    // Rotar semilla de la tabla antes de reinsertar para dispersar posibles colisiones
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(20, 2)));
    f.instruction(&Instruction::I32Const(0x9e37_79b9u32 as i32));
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Xor);
    f.instruction(&Instruction::I32Const(0x85eb_ca6bu32 as i32));
    f.instruction(&Instruction::I32Mul);
    f.instruction(&Instruction::I32Const(0x243f_6a88u32 as i32));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_off(20, 2)));

    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(15));

    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(16));

    // Poner a cero new_keys
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(13));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(SLOT_EMPTY));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(13));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Reinsertar entradas activas (k >= 2)
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(13));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(12));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::LocalSet(22));

    emit_map_hash(&mut f, 0, 12, 9, 17, 18);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(10));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(22));
    f.instruction(&Instruction::I64Store(mem(3)));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(13));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Actualizar cabecera y locales tras rehash
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Store(mem_off(4, 2)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::I32Store(mem_off(8, 2)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::I32Store(mem_off(12, 2)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Store(mem_off(16, 2)));

    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(21));
    f.instruction(&Instruction::End);

    // Sondeo lineal acotado para insertar o actualizar
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(8));

    emit_map_hash(&mut f, 0, 1, 9, 17, 18);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(19));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(12));

    // Caso 1: ranura vacía -> insertar (reutilizando tombstone si hubo uno)
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::LocalSet(10));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_off(16, 2)));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I64Store(mem(3)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::Else);

    // Caso 2: tombstone -> recordar el primero visto y seguir buscando
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I32Const(SLOT_TOMBSTONE));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Else);

    // Caso 3: clave activa -> actualizar si coincide
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I64Store(mem(3)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Guardia anti-HashDoS: si el sondeo supera MAX_SONDA_MAPA, rotar semilla y rehash
    f.instruction(&Instruction::LocalGet(19));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(19));
    f.instruction(&Instruction::I32Const(MAX_SONDA_MAPA));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(20));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(20));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(21));
    f.instruction(&Instruction::Br(3));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(19));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(10));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(1));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::End);
    f
}

/// map_get(hdr: i32, key: i32) -> val: i64
pub fn runtime_map_get(fn_str_eq: u32) -> Function {
    // params: 0=hdr, 1=key | locals: 2=cap, 3=keys, 4=vals, 5=mask, 6=hash, 7=slot, 8=k, 9=tmp_len, 10=tmp_i, 11=sondas
    let mut f = Function::new([(10, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(4, 2)));
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(12, 2)));
    f.instruction(&Instruction::LocalSet(4));

    emit_map_hash(&mut f, 0, 1, 6, 9, 10);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(11));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(8));

    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(11));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);
    f
}

/// map_has(hdr: i32, key: i32) -> i32 (0 o 1)
pub fn runtime_map_has(fn_str_eq: u32) -> Function {
    // params: 0=hdr, 1=key | locals: 2=cap, 3=keys, 4=mask, 5=hash, 6=slot, 7=k, 8=tmp_len, 9=tmp_i, 10=sondas
    let mut f = Function::new([(9, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(4, 2)));
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));

    emit_map_hash(&mut f, 0, 1, 5, 8, 9);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(7));

    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f
}

/// map_del(hdr: i32, key: i32) -> i32 (1 si existía, 0 si no)
pub fn runtime_map_del(fn_str_eq: u32) -> Function {
    // params: 0=hdr, 1=key | locals: 2=cap, 3=keys, 4=mask, 5=hash, 6=slot, 7=k, 8=tmp_len, 9=tmp_i, 10=sondas
    let mut f = Function::new([(9, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(4, 2)));
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));

    emit_map_hash(&mut f, 0, 1, 5, 8, 9);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(7));

    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    // Marcar como tombstone y decrementar len
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(SLOT_TOMBSTONE));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f
}

/// map_keys(hdr: i32) -> lista<texto>
pub fn runtime_map_keys(fn_list_new: u32, fn_list_push: u32) -> Function {
    // 0: hdr | 1: len, 2: cap, 3: keys, 4: list, 5: i, 6: k
    let mut f = Function::new([(6, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(4, 2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_list_new));
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_push));
    f.instruction(&Instruction::End);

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
