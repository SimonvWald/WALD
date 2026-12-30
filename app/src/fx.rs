//! Efectos del micrófono: supresión de ruido (RNNoise), ecualizador de 5 bandas y compuerta.
//! Corren en el hilo de audio, sobre muestras de 48 kHz estéreo.

use crate::scene::AudioFx;
use nnnoiseless::DenoiseState;

pub const RATE: f32 = 48_000.0;
/// Frecuencias centrales de las bandas del ecualizador.
pub const BANDS: [f32; 5] = [100.0, 300.0, 1000.0, 3000.0, 8000.0];
pub const BAND_NAMES: [&str; 5] = ["Graves", "Cuerpo", "Medios", "Presencia", "Brillo"];

#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [[f32; 2]; 2],
}

impl Biquad {
    /// Coeficientes de las fórmulas clásicas de ecualizador (RBJ): estante en los extremos, campana en el medio.
    fn new(band: usize, gain_db: f32) -> Self {
        let f = BANDS[band];
        let a = 10f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * f / RATE;
        let (sn, cs) = w.sin_cos();
        let (b0, b1, b2, a0, a1, a2);
        if band == 0 || band == BANDS.len() - 1 {
            let alpha = sn / 2.0 * std::f32::consts::SQRT_2;
            let sq = 2.0 * a.sqrt() * alpha;
            if band == 0 {
                b0 = a * ((a + 1.0) - (a - 1.0) * cs + sq);
                b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cs);
                b2 = a * ((a + 1.0) - (a - 1.0) * cs - sq);
                a0 = (a + 1.0) + (a - 1.0) * cs + sq;
                a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cs);
                a2 = (a + 1.0) + (a - 1.0) * cs - sq;
            } else {
                b0 = a * ((a + 1.0) + (a - 1.0) * cs + sq);
                b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cs);
                b2 = a * ((a + 1.0) + (a - 1.0) * cs - sq);
                a0 = (a + 1.0) - (a - 1.0) * cs + sq;
                a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cs);
                a2 = (a + 1.0) - (a - 1.0) * cs - sq;
            }
        } else {
            let alpha = sn / (2.0 * 1.0);
            b0 = 1.0 + alpha * a;
            b1 = -2.0 * cs;
            b2 = 1.0 - alpha * a;
            a0 = 1.0 + alpha / a;
            a1 = -2.0 * cs;
            a2 = 1.0 - alpha / a;
        }
        Self { b: [b0 / a0, b1 / a0, b2 / a0], a: [a1 / a0, a2 / a0], z: [[0.0; 2]; 2] }
    }

    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let z = &mut self.z[ch];
        let y = self.b[0] * x + z[0];
        z[0] = self.b[1] * x - self.a[0] * y + z[1];
        z[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    /// Respuesta en dB a una frecuencia (para dibujar la curva).
    fn response_db(&self, f: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * f / RATE;
        let (c1, s1) = (w.cos(), -w.sin());
        let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
        let nr = self.b[0] + self.b[1] * c1 + self.b[2] * c2;
        let ni = self.b[1] * s1 + self.b[2] * s2;
        let dr = 1.0 + self.a[0] * c1 + self.a[1] * c2;
        let di = self.a[0] * s1 + self.a[1] * s2;
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).max(1e-12).log10()
    }
}

/// Curva total del ecualizador en dB para la frecuencia dada.
pub fn curve_db(eq: &[f32; 5], f: f32) -> f32 {
    (0..5).filter(|&b| eq[b].abs() > 0.01).map(|b| Biquad::new(b, eq[b]).response_db(f)).sum()
}

pub struct Fx {
    cfg: AudioFx,
    eq: Vec<Biquad>,
    denoise: Option<Box<DenoiseState<'static>>>,
    /// Muestras mono que esperan completar un bloque de 10 ms para el supresor.
    pending: Vec<f32>,
    out: Vec<f32>,
    gate_gain: f32,
    /// Cuánto está bajando el limitador (1 = nada).
    limit: f32,
}

impl Fx {
    pub fn new() -> Self {
        Self { cfg: AudioFx::default(), eq: Vec::new(), denoise: None, pending: Vec::new(), out: vec![0.0; DenoiseState::FRAME_SIZE], gate_gain: 1.0, limit: 1.0 }
    }

    pub fn active(&self) -> bool {
        self.cfg.denoise || self.cfg.gate || self.cfg.gain_db != 0.0 || !self.eq.is_empty()
    }

    /// Frames retenidos por el supresor (todavía no salieron).
    pub fn pending_frames(&self) -> usize {
        self.pending.len()
    }

    pub fn configure(&mut self, cfg: &AudioFx) {
        if *cfg == self.cfg {
            return;
        }
        if cfg.eq != self.cfg.eq || self.eq.is_empty() {
            self.eq = (0..5).filter(|&b| cfg.eq[b].abs() > 0.01).map(|b| Biquad::new(b, cfg.eq[b])).collect();
        }
        if cfg.denoise && self.denoise.is_none() {
            self.denoise = Some(DenoiseState::new());
        } else if !cfg.denoise {
            self.denoise = None;
            self.pending.clear();
        }
        self.cfg = cfg.clone();
    }

    /// Procesa muestras estéreo i16 y agrega el resultado en `out` (puede devolver menos, por el bloque del supresor).
    pub fn process(&mut self, input: &[i16], out: &mut Vec<i16>) {
        let mut stereo: Vec<f32> = Vec::with_capacity(input.len());
        let gain = 10f32.powf(self.cfg.gain_db / 20.0);
        if let Some(d) = &mut self.denoise {
            // RNNoise trabaja en mono, con muestras en la escala de i16.
            for fr in input.chunks_exact(2) {
                self.pending.push((fr[0] as f32 + fr[1] as f32) * 0.5 * gain);
            }
            let n = DenoiseState::FRAME_SIZE;
            let mut used = 0;
            while self.pending.len() - used >= n {
                d.process_frame(&mut self.out, &self.pending[used..used + n]);
                for &s in &self.out {
                    stereo.push(s);
                    stereo.push(s);
                }
                used += n;
            }
            self.pending.drain(..used);
        } else {
            stereo.extend(input.iter().map(|&s| s as f32 * gain));
        }
        for fr in stereo.chunks_exact_mut(2) {
            for (ch, s) in fr.iter_mut().enumerate() {
                for bq in &mut self.eq {
                    *s = bq.run(ch, *s);
                }
            }
        }
        if self.cfg.gate {
            // Compuerta: baja el micrófono cuando el nivel queda debajo del umbral (teclado, ventilador).
            let thr = 32768.0 * 10f32.powf(self.cfg.gate_db / 20.0);
            for fr in stereo.chunks_exact_mut(2) {
                let lvl = fr[0].abs().max(fr[1].abs());
                let target = if lvl > thr { 1.0 } else { 0.0 };
                let k = if target > self.gate_gain { 0.02 } else { 0.0008 };
                self.gate_gain += (target - self.gate_gain) * k;
                fr[0] *= self.gate_gain;
                fr[1] *= self.gate_gain;
            }
        }
        if self.cfg.gain_db > 0.0 {
            // Con el micrófono subido, un grito saturaría: baja justo lo que se pasa y vuelve de a poco.
            const TOP: f32 = 32768.0 * 0.89;
            for fr in stereo.chunks_exact_mut(2) {
                let lvl = fr[0].abs().max(fr[1].abs());
                self.limit = (self.limit + (1.0 - self.limit) * 0.0002).min(TOP / lvl.max(TOP));
                fr[0] *= self.limit;
                fr[1] *= self.limit;
            }
        }
        out.extend(stereo.iter().map(|s| s.clamp(-32768.0, 32767.0) as i16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_ganancia_sube_y_no_satura() {
        let mut fx = Fx::new();
        fx.configure(&AudioFx { gain_db: 20.0, ..Default::default() });
        let wave = |a: f32| -> Vec<i16> { (0..9600).flat_map(|i| { let s = ((i as f32 * 0.05).sin() * a) as i16; [s, s] }).collect() };
        let top = |v: &[i16]| v.iter().map(|s| s.unsigned_abs()).max().unwrap();
        let mut out = Vec::new();
        fx.process(&wave(1000.0), &mut out);
        assert!((9900..=10000).contains(&top(&out)), "{}", top(&out));
        // Un grito: queda abajo del tope, sin cortarse.
        out.clear();
        fx.process(&wave(12000.0), &mut out);
        assert!(top(&out) <= 29200, "{}", top(&out));
    }

    #[test]
    fn ecualizador_plano_y_con_ganancia() {
        let flat = [0.0; 5];
        assert!(curve_db(&flat, 1000.0).abs() < 0.01);
        let mut eq = [0.0; 5];
        eq[2] = 6.0;
        assert!((curve_db(&eq, 1000.0) - 6.0).abs() < 0.3);
        assert!(curve_db(&eq, 50.0).abs() < 0.5);
    }
}
