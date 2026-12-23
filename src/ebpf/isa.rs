//! Codificador de instrucciones eBPF (ISA clásica v1/v2 + atómicos Linux 6.6).
//!
//! Cero dependencias externas: compila tanto en CLI nativa como en objetivo WASM
//! (`--features playground`).

/// Registros de propósito general de la VM eBPF (64 bits).
pub const R0: u8 = 0; // Valor de retorno de helpers y del programa
pub const R1: u8 = 1; // Contexto de entrada / argumento 1
pub const R2: u8 = 2; // Argumento 2
pub const R3: u8 = 3; // Argumento 3
pub const R4: u8 = 4; // Argumento 4
pub const R5: u8 = 5; // Argumento 5
pub const R6: u8 = 6; // Preservado entre llamadas (callee-saved)
pub const R7: u8 = 7; // Preservado entre llamadas
pub const R8: u8 = 8; // Preservado entre llamadas
pub const R9: u8 = 9; // Preservado entre llamadas
pub const R10: u8 = 10; // Puntero de pila (solo lectura, máx. 512 bytes)

/// Identificadores de helpers del kernel Linux (`enum bpf_func_id`).
pub mod helpers {
    pub const MAP_LOOKUP_ELEM: i32 = 1;
    pub const MAP_UPDATE_ELEM: i32 = 2;
    pub const MAP_DELETE_ELEM: i32 = 3;
    pub const KTIME_GET_NS: i32 = 5;
    pub const TRACE_PRINTK: i32 = 6;
    pub const GET_SMP_PROCESSOR_ID: i32 = 8;
    pub const GET_CURRENT_PID_TGID: i32 = 14;
    pub const GET_CURRENT_UID_GID: i32 = 15;
    pub const GET_CURRENT_COMM: i32 = 16;
    pub const RINGBUF_RESERVE: i32 = 131;
    pub const RINGBUF_SUBMIT: i32 = 132;
    pub const RINGBUF_DISCARD: i32 = 133;
}

/// Condición de salto para comparaciones de 64 bits (`BPF_JMP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondicionSalto {
    Igual,         // ==
    Distinto,      // !=
    MayorSinSigno, // > (u64)
    MayorIgualU,   // >= (u64)
    MenorSinSigno, // < (u64)
    MenorIgualU,   // <= (u64)
    Mayor,         // > (i64)
    MayorIgual,    // >= (i64)
    Menor,         // < (i64)
    MenorIgual,    // <= (i64)
}

impl CondicionSalto {
    const fn opcode_imm(self) -> u8 {
        match self {
            Self::Igual => 0x15,
            Self::MayorSinSigno => 0x25,
            Self::MayorIgualU => 0x35,
            Self::Distinto => 0x55,
            Self::Mayor => 0x65,
            Self::MayorIgual => 0x75,
            Self::MenorSinSigno => 0xa5,
            Self::MenorIgualU => 0xb5,
            Self::Menor => 0xc5,
            Self::MenorIgual => 0xd5,
        }
    }

    const fn opcode_reg(self) -> u8 {
        self.opcode_imm() | 0x08
    }
}

/// Instrucción eBPF de ancho fijo (exactamente 8 bytes en ABI Linux).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BpfInsn {
    pub code: u8,
    /// Little-endian: `(src << 4) | (dst & 0x0f)`.
    pub regs: u8,
    pub off: i16,
    pub imm: i32,
}

impl BpfInsn {
    #[inline]
    pub const fn new(code: u8, dst: u8, src: u8, off: i16, imm: i32) -> Self {
        Self {
            code,
            regs: ((src & 0x0f) << 4) | (dst & 0x0f),
            off,
            imm,
        }
    }

    #[inline]
    pub const fn dst(self) -> u8 {
        self.regs & 0x0f
    }

    #[inline]
    pub const fn src(self) -> u8 {
        (self.regs >> 4) & 0x0f
    }

    /// Serializa la instrucción a 8 bytes en formato little-endian (ARM64 / x86_64).
    #[inline]
    pub const fn a_bytes(self) -> [u8; 8] {
        let [o0, o1] = self.off.to_le_bytes();
        let [i0, i1, i2, i3] = self.imm.to_le_bytes();
        [self.code, self.regs, o0, o1, i0, i1, i2, i3]
    }

    // --- Movimientos y ALU 32/64 ---
    pub const fn mov32_imm(dst: u8, imm: i32) -> Self {
        Self::new(0xb4, dst, 0, 0, imm)
    }
    pub const fn mov64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0xb7, dst, 0, 0, imm)
    }
    pub const fn mov64_reg(dst: u8, src: u8) -> Self {
        Self::new(0xbf, dst, src, 0, 0)
    }

    pub const fn add64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x07, dst, 0, 0, imm)
    }
    pub const fn add64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x0f, dst, src, 0, 0)
    }
    pub const fn sub64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x17, dst, 0, 0, imm)
    }
    pub const fn sub64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x1f, dst, src, 0, 0)
    }
    pub const fn mul64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x27, dst, 0, 0, imm)
    }
    pub const fn mul64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x2f, dst, src, 0, 0)
    }
    pub const fn div64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x37, dst, 0, 0, imm)
    }
    pub const fn div64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x3f, dst, src, 0, 0)
    }
    pub const fn mod64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x97, dst, 0, 0, imm)
    }
    pub const fn mod64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x9f, dst, src, 0, 0)
    }
    pub const fn neg64(dst: u8) -> Self {
        Self::new(0x87, dst, 0, 0, 0)
    }

    pub const fn or64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x4f, dst, src, 0, 0)
    }
    pub const fn and64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x57, dst, 0, 0, imm)
    }
    pub const fn and64_reg(dst: u8, src: u8) -> Self {
        Self::new(0x5f, dst, src, 0, 0)
    }
    pub const fn xor64_reg(dst: u8, src: u8) -> Self {
        Self::new(0xaf, dst, src, 0, 0)
    }
    pub const fn lsh64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x67, dst, 0, 0, imm)
    }
    pub const fn rsh64_imm(dst: u8, imm: i32) -> Self {
        Self::new(0x77, dst, 0, 0, imm)
    }

    // --- Memoria (pila R10 o puntero de mapa verificado) ---
    /// `dst = *(u32*)(src + off)`
    pub const fn ldx_w(dst: u8, src: u8, off: i16) -> Self {
        Self::new(0x61, dst, src, off, 0)
    }
    /// `dst = *(u64*)(src + off)`
    pub const fn ldx_dw(dst: u8, src: u8, off: i16) -> Self {
        Self::new(0x79, dst, src, off, 0)
    }
    /// `*(u32*)(dst + off) = src`
    pub const fn stx_w(dst: u8, src: u8, off: i16) -> Self {
        Self::new(0x63, dst, src, off, 0)
    }
    /// `*(u64*)(dst + off) = src`
    pub const fn stx_dw(dst: u8, src: u8, off: i16) -> Self {
        Self::new(0x7b, dst, src, off, 0)
    }
    /// `lock *(u64*)(dst + off) += src`
    pub const fn atomic_add_dw(dst: u8, src: u8, off: i16) -> Self {
        Self::new(0xdb, dst, src, off, 0)
    }

    // --- Control de flujo ---
    pub const fn ja(off: i16) -> Self {
        Self::new(0x05, 0, 0, off, 0)
    }
    pub const fn jmp_imm(cond: CondicionSalto, dst: u8, imm: i32, off: i16) -> Self {
        Self::new(cond.opcode_imm(), dst, 0, off, imm)
    }
    pub const fn jmp_reg(cond: CondicionSalto, dst: u8, src: u8, off: i16) -> Self {
        Self::new(cond.opcode_reg(), dst, src, off, 0)
    }
    pub const fn call(helper_id: i32) -> Self {
        Self::new(0x85, 0, 0, 0, helper_id)
    }
    pub const fn exit() -> Self {
        Self::new(0x95, 0, 0, 0, 0)
    }

    // --- Instrucciones anchas de 16 bytes (2 slots `BpfInsn`) ---
    /// Carga una constante de 64 bits en `dst`.
    pub const fn ld_imm64(dst: u8, valor: u64) -> [Self; 2] {
        [
            Self::new(0x18, dst, 0, 0, (valor & 0xffff_ffff) as u32 as i32),
            Self::new(0x00, 0, 0, 0, (valor >> 32) as u32 as i32),
        ]
    }

    /// Carga un descriptor de mapa BPF (`BPF_PSEUDO_MAP_FD = 1`) en `dst`.
    pub const fn ld_map_fd(dst: u8, map_fd: i32) -> [Self; 2] {
        [
            Self::new(0x18, dst, 1, 0, map_fd),
            Self::new(0x00, 0, 0, 0, 0),
        ]
    }
}

/// Ensamblador lineal con soporte para saltos diferidos y parches de FDs de mapas.
#[derive(Debug, Default, Clone)]
pub struct EnsambladorBpf {
    insns: Vec<BpfInsn>,
    parches_mapa: Vec<(usize, String)>,
}

impl EnsambladorBpf {
    pub fn nuevo() -> Self {
        Self::default()
    }

    #[inline]
    pub fn posicion(&self) -> usize {
        self.insns.len()
    }

    #[inline]
    pub fn emitir(&mut self, insn: BpfInsn) -> usize {
        let idx = self.insns.len();
        self.insns.push(insn);
        idx
    }

    #[inline]
    pub fn emitir_par(&mut self, par: [BpfInsn; 2]) -> usize {
        let idx = self.insns.len();
        self.insns.extend_from_slice(&par);
        idx
    }

    /// Emite una carga `LD_MAP_FD` con FD=0 y registra el índice para parchearlo al cargar.
    pub fn emitir_mapa_pendiente(&mut self, dst: u8, nombre_mapa: impl Into<String>) -> usize {
        let idx = self.emitir_par(BpfInsn::ld_map_fd(dst, 0));
        self.parches_mapa.push((idx, nombre_mapa.into()));
        idx
    }

    /// Parchea el desplazamiento relativo de una instrucción de salto emitida en `idx_salto`
    /// para que apunte a `destino` (típicamente `self.posicion()`).
    pub fn parchear_salto(&mut self, idx_salto: usize, destino: usize) -> Result<(), String> {
        if idx_salto >= self.insns.len() {
            return Err(format!("índice de salto fuera de rango: {}", idx_salto));
        }
        let delta = (destino as isize) - (idx_salto as isize) - 1;
        let off = i16::try_from(delta)
            .map_err(|_| format!("desplazamiento eBPF fuera de i16: {}", delta))?;
        self.insns[idx_salto].off = off;
        Ok(())
    }

    /// Aplica los FDs reales creados por `BPF_MAP_CREATE` sobre todos los `LD_MAP_FD` pendientes.
    pub fn parchear_mapa_fd(&mut self, nombre_mapa: &str, fd: i32) -> usize {
        let mut aplicados = 0;
        for (idx, nombre) in &self.parches_mapa {
            if nombre == nombre_mapa {
                self.insns[*idx].imm = fd;
                aplicados += 1;
            }
        }
        aplicados
    }

    pub fn instrucciones(&self) -> &[BpfInsn] {
        &self.insns
    }

    pub fn parches_mapa(&self) -> &[(usize, String)] {
        &self.parches_mapa
    }

    pub fn a_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.insns.len() * 8);
        for insn in &self.insns {
            out.extend_from_slice(&insn.a_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn tamano_instruccion_es_8_bytes() {
        assert_eq!(size_of::<BpfInsn>(), 8);
    }

    #[test]
    fn codificacion_programa_minimo_retorna_cero() {
        let mut asm = EnsambladorBpf::nuevo();
        asm.emitir(BpfInsn::mov64_imm(R0, 0));
        asm.emitir(BpfInsn::exit());

        assert_eq!(
            asm.a_bytes(),
            vec![
                0xb7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // mov64 r0, 0
                0x95, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // exit
            ]
        );
    }

    #[test]
    fn codificacion_ld_imm64_divide_palabras_correctamente() {
        let par = BpfInsn::ld_imm64(R6, 0x1122_3344_5566_7788);
        assert_eq!(par[0].code, 0x18);
        assert_eq!(par[0].dst(), R6);
        assert_eq!(par[0].src(), 0);
        assert_eq!(par[0].imm as u32, 0x5566_7788);
        assert_eq!(par[1].imm as u32, 0x1122_3344);
    }

    #[test]
    fn programa_contador_execve_coincide_con_probe_66118() {
        // Reproduce exactamente las 12 instrucciones validadas en Android 15 GKI 6.6.118.
        let mut asm = EnsambladorBpf::nuevo();
        asm.emitir(BpfInsn::mov32_imm(R1, 0));
        asm.emitir(BpfInsn::stx_w(R10, R1, -4));
        asm.emitir_mapa_pendiente(R1, "execs");
        asm.emitir(BpfInsn::mov64_reg(R2, R10));
        asm.emitir(BpfInsn::add64_imm(R2, -4));
        asm.emitir(BpfInsn::call(helpers::MAP_LOOKUP_ELEM));
        let salto_nulo = asm.emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
        asm.emitir(BpfInsn::mov64_imm(R1, 1));
        asm.emitir(BpfInsn::atomic_add_dw(R0, R1, 0));
        let fin = asm.posicion();
        asm.parchear_salto(salto_nulo, fin).unwrap();
        asm.emitir(BpfInsn::mov64_imm(R0, 0));
        asm.emitir(BpfInsn::exit());

        assert_eq!(asm.parchear_mapa_fd("execs", 3), 1);
        assert_eq!(asm.instrucciones().len(), 12);
        assert_eq!(asm.instrucciones()[2].regs, 0x11); // src=1 (PSEUDO_MAP_FD), dst=R1
        assert_eq!(asm.instrucciones()[2].imm, 3);
        assert_eq!(asm.instrucciones()[salto_nulo].off, 2); // salta idx 8 y 9 hasta idx 10
        assert_eq!(asm.a_bytes().len(), 96);
    }
}
