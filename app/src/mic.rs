//! Ajuste automático del micrófono: escucha un momento de silencio y otro hablando, y con eso decide
//! la ganancia y si hace falta sacar el ruido. Mide el micrófono como llega, antes de los efectos y
//! del volumen. No guarda ni manda el sonido: solo el nivel de cada pedacito.

use crate::scene::AudioFx;

/// Nivel medio y pico de un pedacito de 20 ms, en dBFS.
pub type Level = (f32, f32);

const BLOCK: usize = 960;
/// Nivel que se busca para la voz, y lo más alto que tienen que llegar sus picos.
const VOICE: f32 = -20.0;
const PEAK: f32 = -5.0;
pub const GAIN: std::ops::RangeInclusive<f32> = -12.0..=24.0;

pub fn db(x: f32) -> f32 {
    20.0 * x.max(1e-5).log10()
}

/// Mide un micrófono mientras se lo está ajustando.
#[derive(Default)]
pub struct Probe {
    pub levels: Vec<Level>,
    sum: f64,
    n: usize,
    peak: f32,
}

impl Probe {
    /// Muestras estéreo, como llegan del micrófono.
    pub fn feed(&mut self, pcm: &[i16]) {
        for fr in pcm.chunks_exact(2) {
            let x = (fr[0] as f32 + fr[1] as f32) / 65536.0;
            self.sum += (x * x) as f64;
            self.peak = self.peak.max(x.abs());
            self.n += 1;
            if self.n == BLOCK {
                self.levels.push((db((self.sum / BLOCK as f64).sqrt() as f32), db(self.peak)));
                (self.sum, self.n, self.peak) = (0.0, 0, 0.0);
            }
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Problem {
    /// No llegó nada: desenchufado, silenciado desde el micrófono o desde Windows.
    NoSignal,
    /// Llega sonido, pero no se distingue una voz.
    NoVoice,
    /// Llega saturado: eso no se arregla desde WALD.
    Clipped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tuned {
    pub fx: AudioFx,
    /// Ganancia elegida, en dB.
    pub gain: f32,
    /// Hay ruido de fondo que se va a sacar.
    pub noisy: bool,
}

/// El valor que deja abajo a la parte `p` (0 a 1) de la lista.
fn percentile(mut v: Vec<f32>, p: f32) -> f32 {
    if v.is_empty() {
        return -100.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

/// Elige los ajustes a partir de lo que se midió en silencio y hablando.
pub fn tune(quiet: &[Level], talk: &[Level], now: &AudioFx) -> Result<Tuned, Problem> {
    if percentile(talk.iter().map(|l| l.1).collect(), 0.98) < -70.0 {
        return Err(Problem::NoSignal);
    }
    let noise = percentile(quiet.iter().map(|l| l.0).collect(), 0.7);
    // Entre palabras hay pausas: solo cuentan los pedacitos en los que se habla.
    let voice: Vec<Level> = talk.iter().copied().filter(|l| l.0 > (noise + 8.0).max(-65.0)).collect();
    if voice.len() < 40 || voice.len() * 6 < talk.len() {
        return Err(Problem::NoVoice);
    }
    if voice.iter().filter(|l| l.1 > -0.2).count() >= 4 {
        return Err(Problem::Clipped);
    }
    let level = 10.0 * (voice.iter().map(|l| 10f32.powf(l.0 / 10.0)).sum::<f32>() / voice.len() as f32).log10();
    let peak = percentile(voice.iter().map(|l| l.1).collect(), 0.98);
    let gain = (VOICE - level).min(PEAK - peak).clamp(*GAIN.start(), *GAIN.end());
    let gain = (gain * 2.0).round() / 2.0;
    let noisy = noise + gain > -62.0 || level - noise < 35.0;
    let mut fx = AudioFx { gain_db: gain, denoise: now.denoise || noisy, ..now.clone() };
    if fx.gate {
        // La compuerta queda entre el ruido y la voz, más cerca del ruido.
        fx.gate_db = (noise + (level - noise) * 0.35 + gain).clamp(-70.0, -20.0).round();
    }
    Ok(Tuned { fx, gain, noisy })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(n: usize, rms: f32) -> Vec<Level> {
        (0..n).map(|_| (rms, rms + 12.0)).collect()
    }

    /// Hablando: la mitad voz, la mitad pausas.
    fn talking(voice: f32, noise: f32) -> Vec<Level> {
        (0..300).map(|i| if i % 20 < 10 { (voice, voice + 12.0) } else { (noise, noise + 8.0) }).collect()
    }

    #[test]
    fn sube_una_voz_baja_y_baja_una_fuerte() {
        let fx = AudioFx::voice();
        let t = tune(&levels(150, -70.0), &talking(-40.0, -70.0), &fx).unwrap();
        assert_eq!(t.gain, 20.0);
        let t = tune(&levels(150, -70.0), &talking(-13.5, -70.0), &fx).unwrap();
        assert_eq!(t.gain, -6.5);
        // Nunca más de lo permitido.
        assert_eq!(tune(&levels(150, -90.0), &talking(-60.0, -90.0), &fx).unwrap().gain, 24.0);
    }

    #[test]
    fn prende_la_supresion_solo_si_hay_ruido() {
        let off = AudioFx::default();
        assert!(tune(&levels(150, -45.0), &talking(-20.0, -45.0), &off).unwrap().fx.denoise);
        assert!(!tune(&levels(150, -75.0), &talking(-20.0, -75.0), &off).unwrap().fx.denoise);
        // Si ya estaba prendida, no se apaga.
        assert!(tune(&levels(150, -75.0), &talking(-20.0, -75.0), &AudioFx::voice()).unwrap().fx.denoise);
    }

    #[test]
    fn avisa_cuando_no_puede() {
        let fx = AudioFx::voice();
        assert_eq!(tune(&levels(150, -100.0), &levels(300, -100.0), &fx), Err(Problem::NoSignal));
        assert_eq!(tune(&[], &[], &fx), Err(Problem::NoSignal));
        assert_eq!(tune(&levels(150, -50.0), &levels(300, -50.0), &fx), Err(Problem::NoVoice));
        let mut loud = talking(-6.0, -60.0);
        loud.iter_mut().filter(|l| l.0 > -10.0).for_each(|l| l.1 = 0.0);
        assert_eq!(tune(&levels(150, -60.0), &loud, &fx), Err(Problem::Clipped));
    }

    #[test]
    fn la_compuerta_queda_entre_el_ruido_y_la_voz() {
        let fx = AudioFx { gate: true, ..AudioFx::voice() };
        let t = tune(&levels(150, -60.0), &talking(-32.0, -60.0), &fx).unwrap();
        assert!(t.fx.gate_db > -60.0 + t.gain && t.fx.gate_db < -32.0 + t.gain, "{t:?}");
    }

    #[test]
    fn mide_bien_el_nivel() {
        let mut p = Probe::default();
        let pcm: Vec<i16> = (0..BLOCK * 3).flat_map(|i| { let s = ((i as f32 * 0.1).sin() * 3276.8) as i16; [s, s] }).collect();
        p.feed(&pcm);
        assert_eq!(p.levels.len(), 3);
        assert!((p.levels[1].0 + 23.0).abs() < 0.3 && (p.levels[1].1 + 20.0).abs() < 0.2, "{:?}", p.levels[1]);
    }

    /// Una voz real, bajada y con ruido, tiene que terminar al nivel de cualquier directo y sin saturar.
    /// `WALD_VOZ` es un archivo crudo de 48 kHz, estéreo, 16 bits.
    #[test]
    #[ignore = "necesita una voz grabada"]
    fn con_una_voz_real() {
        let raw = std::fs::read(std::env::var("WALD_VOZ").unwrap()).unwrap();
        let pcm: Vec<i16> = raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        for (cut, hiss) in [(-26.0f32, 14.0f32), (-12.0, 60.0), (0.0, 6.0)] {
            let k = 10f32.powf(cut / 20.0);
            let mut seed = 7u32;
            let mut rnd = || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 16) as f32 / 32768.0 - 1.0 };
            let talk: Vec<i16> = pcm.chunks_exact(2).flat_map(|f| { let s = (f[0] as f32 * k + rnd() * hiss) as i16; [s, s] }).collect();
            let still: Vec<i16> = (0..48000 * 3).flat_map(|_| { let s = (rnd() * hiss) as i16; [s, s] }).collect();
            let measure = |pcm: &[i16]| { let mut p = Probe::default(); p.feed(pcm); p.levels };
            let t = tune(&measure(&still), &measure(&talk), &AudioFx::voice()).unwrap();
            let mut fx = crate::fx::Fx::new();
            fx.configure(&t.fx);
            let mut out = Vec::new();
            for c in talk.chunks(1920) {
                fx.process(c, &mut out);
            }
            let after = measure(&out);
            let voice: Vec<Level> = after.iter().copied().filter(|l| l.0 > -45.0).collect();
            let level = 10.0 * (voice.iter().map(|l| 10f32.powf(l.0 / 10.0)).sum::<f32>() / voice.len() as f32).log10();
            let top = voice.iter().map(|l| l.1).fold(-100.0, f32::max);
            println!("voz {cut} dB, ruido {hiss}: ganancia {} dB, queda en {level:.1} dB, pico {top:.1} dB, ruido {}", t.gain, t.noisy);
            assert!((-27.0..=-16.0).contains(&level) && top <= -0.5);
        }
    }
}
