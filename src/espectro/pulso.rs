/// Telemetria compacta para pulseras o sensores con buzzer piezoelectrico (13 bytes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulsoTelemetria {
    pub latitud: f64,
    pub longitud: f64,
    pub bpm: u8,
    pub temp_decimas_c: i16,
    pub bateria_pct: u8,
    pub sos: bool,
}

impl PulsoTelemetria {
    pub const TAMANO: usize = 13;

    pub fn codificar(&self) -> [u8; Self::TAMANO] {
        let mut out = [0u8; Self::TAMANO];
        let lat_i32 = (self.latitud * 1e7).round() as i32;
        let lon_i32 = (self.longitud * 1e7).round() as i32;
        out[0..4].copy_from_slice(&lat_i32.to_le_bytes());
        out[4..8].copy_from_slice(&lon_i32.to_le_bytes());
        out[8] = self.bpm;
        out[9..11].copy_from_slice(&self.temp_decimas_c.to_le_bytes());
        out[11] = self.bateria_pct.min(100);
        out[12] = u8::from(self.sos);
        out
    }

    pub fn decodificar(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::TAMANO {
            return None;
        }
        let lat_i32 = i32::from_le_bytes(bytes[0..4].try_into().ok()?);
        let lon_i32 = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
        Some(Self {
            latitud: (lat_i32 as f64) / 1e7,
            longitud: (lon_i32 as f64) / 1e7,
            bpm: bytes[8],
            temp_decimas_c: i16::from_le_bytes(bytes[9..11].try_into().ok()?),
            bateria_pct: bytes[11],
            sos: bytes[12] != 0,
        })
    }
}
