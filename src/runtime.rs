use wasm_encoder::{BlockType, Function, Instruction, MemArg, ValType};

// Direcciones fijas en memoria lineal
pub const ADDR_IOV_BUF: i32 = 0;
pub const ADDR_IOV_LEN: i32 = 4;
pub const ADDR_NWRITTEN: i32 = 8;
pub const ADDR_HEAP_PTR: i32 = 12;
pub const ADDR_NEWLINE: i32 = 16;
pub const ADDR_EMPTY_STR: i32 = 20;
pub const ADDR_VERDADERO: i32 = 24;
pub const ADDR_FALSO: i32 = 40;
pub const ADDR_NAN: i32 = 52;
pub const ADDR_INF: i32 = 60;
pub const ADDR_NEG_INF: i32 = 68;
pub const ADDR_ERR_FLAG: i32 = 80;
pub const ADDR_ERR_MSG: i32 = 84;
pub const STATIC_START: u32 = 96;

pub fn mem(align: u32) -> MemArg {
    MemArg {
        offset: 0,
        align,
        memory_index: 0,
    }
}

pub fn mem_off(offset: u64, align: u32) -> MemArg {
    MemArg {
        offset,
        align,
        memory_index: 0,
    }
}

pub fn escribir_texto_estatico(f: &mut Function, addr: u32, s: &str) {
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

// Asignador de memoria lineal con crecimiento automático (memory.grow) y alineación a 8 bytes
pub fn runtime_alloc() -> Function {
    // 0: size, 1: ptr, 2: new_ptr, 3: mem_bytes
    let mut f = Function::new(vec![(3, ValType::I32)]);

    f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    // new_ptr = ptr + ((size + 7) & -8)
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));

    // mem_bytes = memory.size(0) << 16
    f.instruction(&Instruction::MemorySize(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(3));

    // Si new_ptr > mem_bytes, crecer memoria automáticamente
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));

    // pages = ((new_ptr - mem_bytes) + 65535) >> 16
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Const(65535));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::MemoryGrow(0));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_print_bytes(fn_fd_write: u32) -> Function {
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

pub fn runtime_print_str(fn_print_bytes: u32) -> Function {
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

pub fn runtime_print_i64(fn_i64_to_str: u32, fn_print_str: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(fn_i64_to_str));
    f.instruction(&Instruction::Call(fn_print_str));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_print_f64(fn_f64_to_str: u32, fn_print_str: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(fn_f64_to_str));
    f.instruction(&Instruction::Call(fn_print_str));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_print_bool(fn_bool_to_str: u32, fn_print_str: u32) -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(fn_bool_to_str));
    f.instruction(&Instruction::Call(fn_print_str));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_i64_to_str(fn_alloc: u32) -> Function {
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

// Convierte decimal (f64) a texto con hasta 6 decimales sin ceros sobrantes
pub fn runtime_f64_to_str(fn_alloc: u32, fn_i64_to_str: u32) -> Function {
    // 0: x (f64), 1: abs_x (f64)
    // 2: neg, 3: int_str, 4: int_len, 5: frac_buf, 6: frac_len, 7: i, 8: out_ptr, 9: pos (i32)
    // 10: scaled, 11: int_part, 12: frac_part (i64)
    let mut f = Function::new(vec![
        (1, ValType::F64),
        (8, ValType::I32),
        (3, ValType::I64),
    ]);

    // NaN check (x != x)
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(ADDR_NAN));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Signo y valor absoluto
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(0.0_f64.into()));
    f.instruction(&Instruction::F64Lt);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Abs);
    f.instruction(&Instruction::LocalSet(1));

    // Infinito o fuera de rango i64
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(9_000_000_000_000_000_000.0_f64.into()));
    f.instruction(&Instruction::F64Ge);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(ADDR_NEG_INF));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(ADDR_INF));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // Separar parte entera y fraccionaria (6 decimales redondeados)
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(1_000_000_000_000.0_f64.into()));
    f.instruction(&Instruction::F64Ge);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64TruncF64U);
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(1_000_000.0_f64.into()));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::F64Const(0.5_f64.into()));
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::I64TruncF64U);
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::I64Const(1_000_000));
    f.instruction(&Instruction::I64DivU);
    f.instruction(&Instruction::LocalSet(11));

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I64Const(1_000_000));
    f.instruction(&Instruction::I64RemU);
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::End);

    // Convertir parte entera a texto
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::Call(fn_i64_to_str));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(4));

    // Llenar 6 dígitos fraccionarios de derecha a izquierda
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32LtS);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64RemU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64DivU);
    f.instruction(&Instruction::LocalSet(12));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Recortar ceros a la derecha (dejando al menos 1 dígito: ej. 3.0)
    f.instruction(&Instruction::I32Const(6));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32LeS);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Const(48));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Reservar texto final: neg + int_len + 1 ('.') + frac_len
    f.instruction(&Instruction::I32Const(5));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(8));

    // Guardar longitud
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(9));

    // Signo '-' si es negativo
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(45));
    f.instruction(&Instruction::I32Store8(mem(0)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::End);

    // Copiar parte entera
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Escribir punto '.'
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(46));
    f.instruction(&Instruction::I32Store8(mem(0)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));

    // Copiar parte fraccionaria
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_bool_to_str() -> Function {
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

pub fn runtime_str_concat(fn_alloc: u32) -> Function {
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

pub fn runtime_str_eq() -> Function {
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

pub fn runtime_str_len() -> Function {
    let mut f = Function::new(vec![]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_str_to_i64() -> Function {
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
    f.instruction(&Instruction::I32Const(45));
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
    f.instruction(&Instruction::I32Const(43));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::End);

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

pub fn runtime_str_to_f64() -> Function {
    // 0: ptr, 1: len, 2: i, 3: neg, 4: ch (i32), 5: acc (f64), 6: div (f64)
    let mut f = Function::new(vec![(4, ValType::I32), (2, ValType::F64)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::F64Const(0.0_f64.into()));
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

    // Signo opcional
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
    f.instruction(&Instruction::I32Const(45));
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
    f.instruction(&Instruction::I32Const(43));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Parte entera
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
    f.instruction(&Instruction::F64Const(10.0_f64.into()));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::F64ConvertI32U);
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Parte fraccionaria opcional después de '.'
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
    f.instruction(&Instruction::I32Const(46)); // '.'
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::F64Const(10.0_f64.into()));
    f.instruction(&Instruction::LocalSet(6));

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
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::F64ConvertI32U);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::F64Const(10.0_f64.into()));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::F64Neg);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_read_line(fn_alloc: u32, fn_fd_read: u32) -> Function {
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

    f.instruction(&Instruction::I32Const(0));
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

    f.instruction(&Instruction::I32Const(10));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(13));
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

// ======================== LISTAS DINÁMICAS (SLOTS DE 8 BYTES) ========================
// Cabecera de lista (12 bytes): [0: len (i32)] [4: cap (i32)] [8: data_ptr (i32)]

pub fn runtime_list_new(fn_alloc: u32) -> Function {
    // 0: init_cap, 1: hdr, 2: data
    let mut f = Function::new(vec![(2, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalSet(0));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Store(mem_off(4, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_off(8, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_list_push(fn_alloc: u32) -> Function {
    // 0: hdr (i32), 1: val (i64)
    // 2: len, 3: cap, 4: data, 5: new_cap, 6: new_data, 7: i (i32)
    let mut f = Function::new(vec![(6, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(4, 2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(4));

    // Redimensionar (x2) si está llena
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::I64Store(mem(3)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Store(mem_off(4, 2)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_off(8, 2)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::End);

    // Escribir elemento al final e incrementar len
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Store(mem(3)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_list_pop() -> Function {
    // 0: hdr (i32), 1: len (i32)
    let mut f = Function::new(vec![(1, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalTee(1));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable); // Error seguro: sacar de lista vacía
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_list_get() -> Function {
    // 0: hdr (i32), 1: idx (i64), 2: len (i32)
    let mut f = Function::new(vec![(1, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(2));

    // Verificar límites: idx < 0 || idx >= len
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64GeS);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable); // Error seguro: índice fuera de rango
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_list_set() -> Function {
    // 0: hdr (i32), 1: idx (i64), 2: val (i64), 3: len (i32)
    let mut f = Function::new(vec![(1, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64GeS);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable); // Error seguro: índice fuera de rango
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I64Store(mem(3)));
    f.instruction(&Instruction::End);
    f
}
// ======================== MAPAS DINÁMICOS (CLAVE TEXTO -> VALOR I64) ========================
// Cabecera de mapa (16 bytes): [0: len (i32)] [4: cap (i32)] [8: keys_ptr (i32[])] [12: vals_ptr (i64[])]

pub fn runtime_map_new(fn_alloc: u32) -> Function {
    // 0: init_cap, 1: hdr, 2: keys, 3: vals
    let mut f = Function::new(vec![(3, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalSet(0));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Store(mem_off(4, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_off(8, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Store(mem_off(12, 2)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_map_set(fn_alloc: u32, fn_str_eq: u32) -> Function {
    // 0: hdr, 1: key, 2: val (i64)
    // 3: len, 4: cap, 5: keys, 6: vals, 7: i, 8: new_cap, 9: new_keys, 10: new_vals
    let mut f = Function::new(vec![(8, ValType::I32)]);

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

    // Buscar si la clave ya existe y actualizar en sitio
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I64Store(mem(3)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Redimensionar (x2) si está lleno
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::I64Store(mem(3)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_off(4, 2)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_off(8, 2)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Store(mem_off(12, 2)));

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::End);

    // Insertar nueva clave y valor al final
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(3));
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
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_map_get(fn_str_eq: u32) -> Function {
    // 0: hdr, 1: key | 2: len, 3: keys, 4: vals, 5: i
    let mut f = Function::new(vec![(4, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(12, 2)));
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
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Unreachable); // Error seguro: clave no encontrada en mapa
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_map_has(fn_str_eq: u32) -> Function {
    // 0: hdr, 1: key | 2: len, 3: keys, 4: i
    let mut f = Function::new(vec![(3, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_map_del(fn_str_eq: u32) -> Function {
    // 0: hdr, 1: key | 2: len, 3: keys, 4: vals, 5: i, 6: j, 7: last
    let mut f = Function::new(vec![(6, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(12, 2)));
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
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_str_eq));
    f.instruction(&Instruction::If(BlockType::Empty));

    // Desplazar elementos a la izquierda para conservar orden de inserción
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(7));

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::I64Store(mem(3)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_off(0, 2)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_map_keys(fn_list_new: u32, fn_list_push: u32) -> Function {
    // 0: hdr | 1: len, 2: keys, 3: list, 4: i
    let mut f = Function::new(vec![(4, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(1));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(fn_list_new));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::Call(fn_list_push));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::End);
    f
}
// ======================== BUFFERS DE BYTES ========================
// Mismo formato en memoria que texto: [0: len (i32)] [4..4+len: bytes]

pub fn runtime_bytes_new(fn_alloc: u32) -> Function {
    // 0: n (i64) | 1: len, 2: ptr, 3: i (i32)
    let mut f = Function::new(vec![(3, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable); // Error seguro: tamaño negativo
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::LocalTee(1));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_bytes_clone(fn_alloc: u32) -> Function {
    // 0: src | 1: len, 2: dst, 3: i
    let mut f = Function::new(vec![(3, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalTee(1));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_bytes_from_list(fn_alloc: u32) -> Function {
    // 0: list_hdr | 1: len, 2: data_ptr, 3: dst, 4: i
    let mut f = Function::new(vec![(4, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(0, 2)));
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_off(8, 2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(fn_alloc));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem(2)));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(mem(3)));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Store8(mem(0)));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_bytes_get() -> Function {
    // 0: ptr (i32), 1: idx (i64) | 2: len (i32)
    let mut f = Function::new(vec![(1, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64GeS);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem(0)));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::End);
    f
}

pub fn runtime_bytes_set() -> Function {
    // 0: ptr (i32), 1: idx (i64), 2: val (i64) | 3: len (i32)
    let mut f = Function::new(vec![(1, ValType::I32)]);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem(2)));
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64LtS);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64GeS);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Store8(mem(0)));
    f.instruction(&Instruction::End);
    f
}