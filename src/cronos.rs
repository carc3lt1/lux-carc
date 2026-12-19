//! Motor de ejecución no determinista y backtracking determinista — Lux Cronos (v5.2.0).
//!
//! Implementa exploración de multiversos mediante una cinta de decisiones determinista
//! (DFS lexicográfico con poda automática de subárboles colapsados), sin requerir
//! serialización de la pila interna de WebAssembly.

#![allow(dead_code)]

use std::fmt;

/// Modo de exploración del espacio de líneas temporales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModoCronos {
    /// Detiene la exploración al encontrar la primera línea temporal válida.
    #[default]
    Primero,
    /// Explora hasta los límites configurados y conserva la línea temporal con mayor puntuación.
    Mejor,
    /// Recolecta todas las líneas temporales válidas hasta `max_soluciones`.
    Todos,
}

impl ModoCronos {
    pub fn desde_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "primero" => Some(Self::Primero),
            "mejor" => Some(Self::Mejor),
            "todos" => Some(Self::Todos),
            _ => None,
        }
    }

    pub fn como_str(self) -> &'static str {
        match self {
            Self::Primero => "primero",
            Self::Mejor => "mejor",
            Self::Todos => "todos",
        }
    }
}

impl fmt::Display for ModoCronos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.como_str())
    }
}

/// Límites de seguridad y configuración del motor de exploración.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigCronos {
    pub modo: ModoCronos,
    pub max_universos: usize,
    pub max_profundidad: usize,
    pub max_ramas_por_eleccion: usize,
    pub max_soluciones: usize,
    pub max_pasos_por_universo: u64,
    pub memoria_max_mb: usize,
}

impl Default for ConfigCronos {
    fn default() -> Self {
        Self {
            modo: ModoCronos::Primero,
            max_universos: 10_000,
            max_profundidad: 64,
            max_ramas_por_eleccion: 1_024,
            max_soluciones: 128,
            max_pasos_por_universo: 5_000_000,
            memoria_max_mb: 16,
        }
    }
}

impl ConfigCronos {
    pub fn validar(&self) -> Result<(), String> {
        if self.max_universos == 0 {
            return Err("ConfigCronos: 'max_universos' debe ser >= 1".to_string());
        }
        if self.max_profundidad == 0 {
            return Err("ConfigCronos: 'max_profundidad' debe ser >= 1".to_string());
        }
        if self.max_ramas_por_eleccion == 0 {
            return Err("ConfigCronos: 'max_ramas_por_eleccion' debe ser >= 1".to_string());
        }
        if self.max_soluciones == 0 {
            return Err("ConfigCronos: 'max_soluciones' debe ser >= 1".to_string());
        }
        if self.max_pasos_por_universo == 0 {
            return Err("ConfigCronos: 'max_pasos_por_universo' debe ser >= 1".to_string());
        }
        Ok(())
    }
}

/// Registro de un punto de bifurcación en la cinta de decisiones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasoDecision {
    pub min: i64,
    pub max: i64,
    pub valor: i64,
}

/// Causa controlada por la que una línea temporal colapsó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MotivoColapso {
    /// `cronos_exigir(falso)` abortó esta línea temporal.
    ExigenciaFallida,
    /// `cronos_elegir(min, max)` recibió `min > max`.
    DominioVacio { min: i64, max: i64 },
    /// `cronos_elegir(min, max)` superó `max_ramas_por_eleccion`.
    RangoExcedido { min: i64, max: i64, limite: usize },
    /// Se superó `max_profundidad` de bifurcaciones anidadas.
    ProfundidadExcedida { limite: usize },
    /// La rama agotó su presupuesto de pasos (`fuel`).
    CombustibleAgotado,
}

impl fmt::Display for MotivoColapso {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExigenciaFallida => write!(f, "exigencia no cumplida"),
            Self::DominioVacio { min, max } => {
                write!(f, "dominio vacío en cronos_elegir({}, {})", min, max)
            }
            Self::RangoExcedido { min, max, limite } => write!(
                f,
                "rango cronos_elegir({}, {}) excede el límite de {} ramas",
                min, max, limite
            ),
            Self::ProfundidadExcedida { limite } => write!(
                f,
                "profundidad máxima de bifurcaciones excedida ({})",
                limite
            ),
            Self::CombustibleAgotado => write!(f, "límite de pasos (fuel) agotado en la rama"),
        }
    }
}

/// Resultado de invocar `cronos_elegir` sobre la cinta activa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorDecision {
    Colapso(MotivoColapso),
    NoDeterminista(String),
}

/// Estado por ejecución individual de una línea temporal.
#[derive(Debug, Clone)]
pub struct EstadoCintaCronos {
    id_universo: u64,
    ruta: Vec<PasoDecision>,
    cursor: usize,
    max_profundidad: usize,
    max_ramas_por_eleccion: usize,
    puntuacion: Option<i64>,
    colapso: Option<MotivoColapso>,
    error_fatal: Option<String>,
}

impl EstadoCintaCronos {
    pub fn nuevo(
        id_universo: u64,
        prefijo: Vec<PasoDecision>,
        max_profundidad: usize,
        max_ramas_por_eleccion: usize,
    ) -> Self {
        Self {
            id_universo,
            ruta: prefijo,
            cursor: 0,
            max_profundidad,
            max_ramas_por_eleccion,
            puntuacion: None,
            colapso: None,
            error_fatal: None,
        }
    }

    /// Bifurca en `[min, max]` siguiendo la cinta determinista o descubriendo un nuevo nodo.
    pub fn elegir(&mut self, min: i64, max: i64) -> Result<i64, ErrorDecision> {
        if min > max {
            let m = MotivoColapso::DominioVacio { min, max };
            self.colapso = Some(m.clone());
            return Err(ErrorDecision::Colapso(m));
        }

        let ancho = (max as i128) - (min as i128) + 1;
        if ancho > self.max_ramas_por_eleccion as i128 {
            let m = MotivoColapso::RangoExcedido {
                min,
                max,
                limite: self.max_ramas_por_eleccion,
            };
            self.colapso = Some(m.clone());
            return Err(ErrorDecision::Colapso(m));
        }

        if self.cursor >= self.max_profundidad {
            let m = MotivoColapso::ProfundidadExcedida {
                limite: self.max_profundidad,
            };
            self.colapso = Some(m.clone());
            return Err(ErrorDecision::Colapso(m));
        }

        if self.cursor < self.ruta.len() {
            let paso = self.ruta[self.cursor];
            if paso.min != min || paso.max != max {
                let msg = format!(
                    "Ejecución no determinista en universo #{} (decisión #{}): se esperaba rango [{}..={}], pero el programa pidió [{}..={}]",
                    self.id_universo, self.cursor, paso.min, paso.max, min, max
                );
                self.error_fatal = Some(msg.clone());
                return Err(ErrorDecision::NoDeterminista(msg));
            }
            self.cursor += 1;
            Ok(paso.valor)
        } else {
            self.ruta.push(PasoDecision {
                min,
                max,
                valor: min,
            });
            self.cursor += 1;
            Ok(min)
        }
    }

    /// Evalúa una invariante temporal; si es falsa marca la rama para colapso inmediato.
    pub fn exigir(&mut self, condicion: bool) -> Result<(), MotivoColapso> {
        if condicion {
            Ok(())
        } else {
            let m = MotivoColapso::ExigenciaFallida;
            self.colapso = Some(m.clone());
            Err(m)
        }
    }

    /// Registra o actualiza la puntuación de la línea temporal actual.
    pub fn puntuar(&mut self, puntos: i64) {
        self.puntuacion = Some(puntos);
    }

    pub fn id_universo(&self) -> u64 {
        self.id_universo
    }

    pub fn puntuacion(&self) -> Option<i64> {
        self.puntuacion
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn decisiones(&self) -> Vec<i64> {
        self.ruta
            .iter()
            .take(self.cursor)
            .map(|p| p.valor)
            .collect()
    }

    pub fn motivo_colapso(&self) -> Option<&MotivoColapso> {
        self.colapso.as_ref()
    }

    pub fn error_fatal(&self) -> Option<&str> {
        self.error_fatal.as_deref()
    }

    /// Devuelve la ruta efectivamente recorrida por esta línea temporal (podada a `cursor`).
    pub fn into_ruta_truncada(mut self) -> Vec<PasoDecision> {
        self.ruta.truncate(self.cursor);
        self.ruta
    }
}

/// Resultado que entrega el ejecutor de una rama al motor de Cronos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultadoRama {
    Sobrevivio {
        salida: String,
        pasos_consumidos: u64,
    },
    Colapsada {
        motivo: MotivoColapso,
        pasos_consumidos: u64,
    },
}

/// Línea temporal que completó su ejecución sin violar ninguna exigencia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniversoSolucion {
    pub id_universo: u64,
    pub decisiones: Vec<i64>,
    pub puntuacion: Option<i64>,
    pub salida: String,
    pub pasos_consumidos: u64,
}

/// Resumen completo de una exploración en Lux Cronos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReporteCronos {
    pub modo: ModoCronos,
    pub universos_explorados: usize,
    pub universos_colapsados: usize,
    pub universos_sin_combustible: usize,
    pub espacio_agotado: bool,
    pub limite_alcanzado: Option<String>,
    pub soluciones: Vec<UniversoSolucion>,
}

/// Avanza la cinta de decisiones al siguiente universo en orden DFS lexicográfico.
/// Devuelve `false` cuando todo el árbol de decisiones ha sido recorrido.
pub fn avanzar_cinta(ruta: &mut Vec<PasoDecision>) -> bool {
    while let Some(ultimo) = ruta.last() {
        if ultimo.valor >= ultimo.max {
            ruta.pop();
        } else {
            break;
        }
    }
    if let Some(ultimo) = ruta.last_mut() {
        ultimo.valor += 1;
        true
    } else {
        false
    }
}

/// Ejecuta el motor de exploración determinista invocando `ejecutar_rama` para cada universo.
pub fn explorar_multiverso<F>(
    config: &ConfigCronos,
    mut ejecutar_rama: F,
) -> Result<ReporteCronos, String>
where
    F: FnMut(&mut EstadoCintaCronos) -> Result<ResultadoRama, String>,
{
    config.validar()?;

    let mut ruta_actual: Vec<PasoDecision> = Vec::new();
    let mut id_universo: u64 = 0;
    let mut universos_explorados: usize = 0;
    let mut universos_colapsados: usize = 0;
    let mut universos_sin_combustible: usize = 0;
    let mut espacio_agotado = false;
    let mut limite_alcanzado: Option<String> = None;
    let mut detenido_por_primero = false;
    let mut soluciones: Vec<UniversoSolucion> = Vec::new();

    while universos_explorados < config.max_universos {
        id_universo += 1;
        let mut cinta = EstadoCintaCronos::nuevo(
            id_universo,
            ruta_actual,
            config.max_profundidad,
            config.max_ramas_por_eleccion,
        );

        let resultado = ejecutar_rama(&mut cinta)?;
        if let Some(fatal) = cinta.error_fatal() {
            return Err(fatal.to_string());
        }

        universos_explorados += 1;

        let resultado_efectivo = match resultado {
            ResultadoRama::Sobrevivio {
                salida,
                pasos_consumidos,
            } => {
                if let Some(motivo) = cinta.motivo_colapso().cloned() {
                    ResultadoRama::Colapsada {
                        motivo,
                        pasos_consumidos,
                    }
                } else {
                    ResultadoRama::Sobrevivio {
                        salida,
                        pasos_consumidos,
                    }
                }
            }
            colapsada => colapsada,
        };

        let mut detener_ahora = false;
        match resultado_efectivo {
            ResultadoRama::Sobrevivio {
                salida,
                pasos_consumidos,
            } => {
                let sol = UniversoSolucion {
                    id_universo,
                    decisiones: cinta.decisiones(),
                    puntuacion: cinta.puntuacion(),
                    salida,
                    pasos_consumidos,
                };
                match config.modo {
                    ModoCronos::Primero => {
                        soluciones.push(sol);
                        detenido_por_primero = true;
                        detener_ahora = true;
                    }
                    ModoCronos::Mejor => {
                        let reemplazar = match soluciones.first() {
                            None => true,
                            Some(actual) => {
                                sol.puntuacion.unwrap_or(i64::MIN)
                                    > actual.puntuacion.unwrap_or(i64::MIN)
                            }
                        };
                        if reemplazar {
                            soluciones.clear();
                            soluciones.push(sol);
                        }
                    }
                    ModoCronos::Todos => {
                        soluciones.push(sol);
                        if soluciones.len() >= config.max_soluciones {
                            detener_ahora = true;
                        }
                    }
                }
            }
            ResultadoRama::Colapsada { motivo, .. } => {
                universos_colapsados += 1;
                if matches!(motivo, MotivoColapso::CombustibleAgotado) {
                    universos_sin_combustible += 1;
                }
            }
        }

        ruta_actual = cinta.into_ruta_truncada();
        let hay_mas = avanzar_cinta(&mut ruta_actual);
        if !hay_mas {
            espacio_agotado = true;
            break;
        }
        if detener_ahora {
            if !detenido_por_primero && soluciones.len() >= config.max_soluciones {
                limite_alcanzado = Some("max_soluciones".to_string());
            }
            break;
        }
    }

    if !espacio_agotado && !detenido_por_primero && limite_alcanzado.is_none() {
        limite_alcanzado = Some("max_universos".to_string());
    }

    Ok(ReporteCronos {
        modo: config.modo,
        universos_explorados,
        universos_colapsados,
        universos_sin_combustible,
        espacio_agotado,
        limite_alcanzado,
        soluciones,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper para simular una ejecución WASM en pruebas unitarias del núcleo.
    fn simular_rama<F>(cinta: &mut EstadoCintaCronos, cuerpo: F) -> Result<ResultadoRama, String>
    where
        F: FnOnce(&mut EstadoCintaCronos) -> Result<String, ErrorDecision>,
    {
        match cuerpo(cinta) {
            Ok(salida) => Ok(ResultadoRama::Sobrevivio {
                salida,
                pasos_consumidos: 10,
            }),
            Err(ErrorDecision::Colapso(motivo)) => Ok(ResultadoRama::Colapsada {
                motivo,
                pasos_consumidos: 5,
            }),
            Err(ErrorDecision::NoDeterminista(msg)) => Err(msg),
        }
    }

    #[test]
    fn cronos_primero_encuentra_solucion_y_poda_subarboles() {
        let cfg = ConfigCronos {
            modo: ModoCronos::Primero,
            ..Default::default()
        };
        let reporte = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                let x = c.elegir(1, 3)?;
                // Cuando x != 2, colapsa antes de bifurcar 'y' (poda completa)
                c.exigir(x == 2).map_err(ErrorDecision::Colapso)?;
                let y = c.elegir(10, 12)?;
                c.exigir(x + y == 13).map_err(ErrorDecision::Colapso)?;
                Ok(format!("x={}, y={}", x, y))
            })
        })
        .expect("exploración exitosa");

        assert_eq!(reporte.soluciones.len(), 1);
        assert_eq!(reporte.soluciones[0].decisiones, vec![2, 11]);
        assert_eq!(reporte.soluciones[0].salida, "x=2, y=11");
        // x=1 (colapso) -> (x=2,y=10) (colapso) -> (x=2,y=11) (ok) = solo 3 universos
        assert_eq!(reporte.universos_explorados, 3);
        assert_eq!(reporte.universos_colapsados, 2);
        assert!(!reporte.espacio_agotado);
    }

    #[test]
    fn cronos_todos_resuelve_4_reinas_exacto() {
        let cfg = ConfigCronos {
            modo: ModoCronos::Todos,
            ..Default::default()
        };
        let reporte = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                let mut cols = [0i64; 4];
                for fila in 0..4 {
                    let col = c.elegir(0, 3)?;
                    for (prev, &col_prev) in cols.iter().enumerate().take(fila) {
                        let misma_col = col_prev == col;
                        let misma_diag = (col_prev - col).abs() == (fila - prev) as i64;
                        c.exigir(!misma_col && !misma_diag)
                            .map_err(ErrorDecision::Colapso)?;
                    }
                    cols[fila] = col;
                }
                Ok(format!("{:?}", cols))
            })
        })
        .expect("4 reinas");

        assert!(reporte.espacio_agotado);
        assert_eq!(reporte.limite_alcanzado, None);
        let sols: Vec<Vec<i64>> = reporte
            .soluciones
            .iter()
            .map(|s| s.decisiones.clone())
            .collect();
        assert_eq!(sols, vec![vec![1, 3, 0, 2], vec![2, 0, 3, 1]]);
        // Con poda temprana explora mucho menos que 4^4 = 256 universos
        assert!(reporte.universos_explorados < 80);
    }

    #[test]
    fn cronos_mejor_maximiza_puntuacion() {
        let cfg = ConfigCronos {
            modo: ModoCronos::Mejor,
            ..Default::default()
        };
        // Problema tipo mochila pequeña: maximizar valor sujeto a peso <= 5
        let reporte = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                let a = c.elegir(0, 1)?; // peso 2, valor 6
                let b = c.elegir(0, 1)?; // peso 3, valor 10
                let d = c.elegir(0, 1)?; // peso 4, valor 12
                let peso = a * 2 + b * 3 + d * 4;
                c.exigir(peso <= 5).map_err(ErrorDecision::Colapso)?;
                let valor = a * 6 + b * 10 + d * 12;
                c.puntuar(valor);
                Ok(format!("valor={}", valor))
            })
        })
        .expect("optimización mochila");

        assert!(reporte.espacio_agotado);
        assert_eq!(reporte.soluciones.len(), 1);
        assert_eq!(reporte.soluciones[0].decisiones, vec![1, 1, 0]);
        assert_eq!(reporte.soluciones[0].puntuacion, Some(16));
        assert_eq!(reporte.soluciones[0].salida, "valor=16");
    }

    #[test]
    fn cronos_sin_bifurcaciones_termina_en_un_universo() {
        let cfg = ConfigCronos::default();
        let reporte = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                c.puntuar(42);
                Ok("determinista".to_string())
            })
        })
        .expect("sin elecciones");

        assert_eq!(reporte.universos_explorados, 1);
        assert!(reporte.espacio_agotado);
        assert_eq!(reporte.soluciones.len(), 1);
        assert!(reporte.soluciones[0].decisiones.is_empty());
        assert_eq!(reporte.soluciones[0].puntuacion, Some(42));
    }

    #[test]
    fn cronos_colapsa_dominio_vacio_y_rango_excedido() {
        let cfg = ConfigCronos {
            max_ramas_por_eleccion: 16,
            ..Default::default()
        };

        let rep_vacio = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                let _ = c.elegir(10, 5)?;
                Ok(String::new())
            })
        })
        .expect("dominio vacío");
        assert!(rep_vacio.soluciones.is_empty());
        assert_eq!(rep_vacio.universos_colapsados, 1);

        let rep_dos = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                // Evita desbordamiento i64 y frena DoS de rango gigante
                let _ = c.elegir(i64::MIN, i64::MAX)?;
                Ok(String::new())
            })
        })
        .expect("rango gigante contenido");
        assert!(rep_dos.soluciones.is_empty());
        assert_eq!(rep_dos.universos_colapsados, 1);
    }

    #[test]
    fn cronos_respeta_limite_profundidad_y_max_universos() {
        let cfg_prof = ConfigCronos {
            max_profundidad: 2,
            ..Default::default()
        };
        let rep_prof = explorar_multiverso(&cfg_prof, |cinta| {
            simular_rama(cinta, |c| {
                let _ = c.elegir(0, 0)?;
                let _ = c.elegir(0, 0)?;
                let _ = c.elegir(0, 0)?; // supera profundidad 2
                Ok(String::new())
            })
        })
        .expect("profundidad");
        assert!(rep_prof.soluciones.is_empty());
        assert_eq!(rep_prof.universos_colapsados, 1);

        let cfg_univ = ConfigCronos {
            modo: ModoCronos::Todos,
            max_universos: 4,
            ..Default::default()
        };
        let rep_univ = explorar_multiverso(&cfg_univ, |cinta| {
            simular_rama(cinta, |c| {
                let x = c.elegir(1, 10)?;
                Ok(format!("{}", x))
            })
        })
        .expect("max_universos");
        assert_eq!(rep_univ.universos_explorados, 4);
        assert_eq!(rep_univ.soluciones.len(), 4);
        assert!(!rep_univ.espacio_agotado);
        assert_eq!(rep_univ.limite_alcanzado.as_deref(), Some("max_universos"));
    }

    #[test]
    fn cronos_detecta_ejecucion_no_determinista() {
        let cfg = ConfigCronos {
            modo: ModoCronos::Todos,
            ..Default::default()
        };
        let err = explorar_multiverso(&cfg, |cinta| {
            simular_rama(cinta, |c| {
                // Error intencional: cambiar el rango según el id de universo rompe la cinta
                let max = if c.id_universo() == 1 { 2 } else { 5 };
                let _ = c.elegir(1, max)?;
                Ok(String::new())
            })
        })
        .unwrap_err();
        assert!(err.contains("no determinista"));
    }

    #[test]
    fn cronos_trata_fuel_agotado_como_colapso_de_rama() {
        let cfg = ConfigCronos {
            modo: ModoCronos::Primero,
            ..Default::default()
        };
        let reporte = explorar_multiverso(&cfg, |cinta| {
            let x = match cinta.elegir(1, 2) {
                Ok(v) => v,
                Err(ErrorDecision::Colapso(m)) => {
                    return Ok(ResultadoRama::Colapsada {
                        motivo: m,
                        pasos_consumidos: 1,
                    })
                }
                Err(ErrorDecision::NoDeterminista(e)) => return Err(e),
            };
            if x == 1 {
                Ok(ResultadoRama::Colapsada {
                    motivo: MotivoColapso::CombustibleAgotado,
                    pasos_consumidos: cfg.max_pasos_por_universo,
                })
            } else {
                Ok(ResultadoRama::Sobrevivio {
                    salida: "rama_2_ok".to_string(),
                    pasos_consumidos: 20,
                })
            }
        })
        .expect("fuel agotado en rama 1, éxito en rama 2");

        assert_eq!(reporte.universos_sin_combustible, 1);
        assert_eq!(reporte.universos_colapsados, 1);
        assert_eq!(reporte.soluciones.len(), 1);
        assert_eq!(reporte.soluciones[0].decisiones, vec![2]);
    }

    #[test]
    fn cronos_aisla_salida_de_ramas_colapsadas() {
        let cfg = ConfigCronos {
            modo: ModoCronos::Primero,
            ..Default::default()
        };
        let reporte = explorar_multiverso(&cfg, |cinta| {
            let mut buffer_local = String::new();
            let x = cinta.elegir(0, 1).unwrap();
            buffer_local.push_str(&format!("intento={}", x));
            if cinta.exigir(x == 1).is_err() {
                return Ok(ResultadoRama::Colapsada {
                    motivo: MotivoColapso::ExigenciaFallida,
                    pasos_consumidos: 3,
                });
            }
            Ok(ResultadoRama::Sobrevivio {
                salida: buffer_local,
                pasos_consumidos: 6,
            })
        })
        .expect("aislamiento salida");

        assert_eq!(reporte.soluciones.len(), 1);
        assert_eq!(reporte.soluciones[0].salida, "intento=1");
        assert!(!reporte.soluciones[0].salida.contains("intento=0"));
    }
}
