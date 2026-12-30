//! Ajustar el micrófono solo: unos segundos callado, unos segundos hablando, y listo.
//! Las cuentas están en `mic.rs`.
use super::*;
use crate::i18n::tr;
use crate::mic::{self, Problem, Tuned};

const QUIET: f32 = 3.0;
const TALK: f32 = 8.0;

enum Step {
    Intro,
    Quiet(Instant),
    Talk(Instant, Vec<mic::Level>),
    Done(Tuned),
    Failed(Problem),
}

pub(super) struct State {
    id: u64,
    step: Step,
    /// Cómo estaba antes, para deshacer.
    before: (scene::AudioFx, f32),
}

impl Vivo {
    /// Si el micrófono se puede ajustar solo (una capturadora no es una voz).
    pub(super) fn can_tune(a: &scene::AudioSource) -> bool {
        matches!(a.kind, AudioKind::Mic { .. }) && !a.capture_card
    }

    pub(super) fn open_mic_tune(&mut self, id: u64) {
        let Some(a) = self.col.audio.iter().find(|a| a.id == id) else { return };
        self.mic_tune = Some(State { id, step: Step::Intro, before: (a.fx.clone(), a.volume) });
    }

    pub(super) fn mic_window(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.mic_tune.take() else { return };
        let Some(a) = self.col.audio.iter().find(|a| a.id == st.id) else {
            *self.engine.audio.probe.lock().unwrap() = None;
            return;
        };
        let (muted, dev) = (a.muted, if let AudioKind::Mic { device } = &a.kind { device.clone() } else { String::new() });
        let (dev, t) = (self.mic_name(&dev), self.theme);
        let heard: Vec<mic::Level> = self.engine.audio.probe.lock().unwrap().as_ref().map(|p| p.1.clone()).unwrap_or_default();
        self.mic_step(&mut st, &heard);
        let (mut open, mut start, mut undo, mut done) = (true, false, false, false);
        egui::Window::new(tr("Ajustar el micrófono")).id(Id::new("mic_tune")).open(&mut open).collapsible(false).resizable(false).default_width(400.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new(format!("🎤  {dev}")).size(12.5).color(t.weak));
            ui.add_space(6.0);
            let mut again = |ui: &mut Ui, label: &str| start |= ui.add(egui::Button::new(RichText::new(label).strong()).fill(t.accent)).clicked();
            match &st.step {
                Step::Intro => {
                    ui.label(tr("WALD te escucha unos segundos y deja tu voz al volumen justo. Hablá a la distancia y con la fuerza de siempre."));
                    ui.add_space(8.0);
                    again(ui, tr("Empezar"));
                }
                Step::Quiet(at) => {
                    ui.label(RichText::new(tr("1. No hables")).size(22.0).strong());
                    ui.label(tr("Estoy midiendo el ruido de tu pieza."));
                    ui.add(egui::ProgressBar::new(at.elapsed().as_secs_f32() / QUIET).desired_height(10.0));
                }
                Step::Talk(at, _) => {
                    ui.label(RichText::new(tr("2. Ahora hablá")).size(22.0).strong());
                    ui.label(tr("Podés leer esto en voz alta:"));
                    ui.add_space(4.0);
                    ui.label(RichText::new(tr("«Hola, ¿cómo están? Bienvenidos al directo. Hoy vamos a jugar un rato, así que ponete cómodo y contame de dónde sos.»")).size(16.0).italics());
                    ui.add_space(6.0);
                    ui.add(egui::ProgressBar::new(at.elapsed().as_secs_f32() / TALK).desired_height(10.0));
                    // Que se vea que lo está escuchando.
                    let now = heard.last().map_or(0.0, |l| ((l.1 + 60.0) / 60.0).clamp(0.0, 1.0));
                    ui.add(egui::ProgressBar::new(now).desired_height(10.0).fill(Color32::from_rgb(70, 200, 110)));
                }
                Step::Done(r) => {
                    ui.label(RichText::new(tr("¡Listo! Tu micrófono quedó ajustado")).size(18.0).strong());
                    ui.add_space(4.0);
                    ui.label(if r.gain >= 1.0 {
                        tf!("Tu voz llegaba baja: la subí {} dB.", r.gain)
                    } else if r.gain <= -1.0 {
                        tf!("Tu voz llegaba muy fuerte: la bajé {} dB.", -r.gain)
                    } else {
                        tr("Tu voz ya llegaba al volumen justo.").to_string()
                    });
                    ui.label(if r.noisy { tr("Hay ruido de fondo: la supresión de ruido quedó prendida.") } else { tr("Casi no hay ruido de fondo.") });
                    if muted {
                        ui.label(RichText::new(tr("Ojo: el micrófono está silenciado. Prendelo en el mezclador cuando quieras que se escuche.")).color(MUTED));
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        done = ui.add(egui::Button::new(RichText::new(tr("Listo")).strong()).fill(t.accent)).clicked();
                        start |= ui.button(tr("Probar otra vez")).clicked();
                        undo = ui.button(tr("Dejarlo como estaba")).clicked();
                    });
                }
                Step::Failed(p) => {
                    let (title, text) = match p {
                        Problem::NoSignal => (tr("No llega sonido"), tr("Fijate que esté enchufado y que no tenga un botón de silencio. Si usás otro micrófono, elegilo con los tres puntitos del mezclador.")),
                        Problem::NoVoice => (tr("No distinguí tu voz"), tr("Hablá más cerca del micrófono. Si igual no te escucha, puede ser que esté elegido otro: se cambia con los tres puntitos del mezclador.")),
                        Problem::Clipped => (tr("El micrófono llega saturado"), tr("Bajale el volumen en Windows (Configuración, Sonido, Entrada) o alejate un poco, y probá otra vez.")),
                    };
                    ui.label(RichText::new(title).size(18.0).strong());
                    ui.label(text);
                    ui.add_space(8.0);
                    again(ui, tr("Probar otra vez"));
                }
            }
        });
        if undo {
            self.set_mic_fx(st.id, st.before.0.clone(), st.before.1);
        }
        if start {
            st.step = Step::Quiet(Instant::now());
            *self.engine.audio.probe.lock().unwrap() = Some((st.id, Vec::new()));
        }
        if matches!(st.step, Step::Quiet(_) | Step::Talk(..)) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if open && !undo && !done {
            self.mic_tune = Some(st);
        } else {
            *self.engine.audio.probe.lock().unwrap() = None;
        }
    }

    /// Pasa de un paso al otro cuando se cumple el tiempo.
    fn mic_step(&mut self, st: &mut State, heard: &[mic::Level]) {
        // El primer instante no cuenta: es el clic en el botón.
        const CLICK: usize = 25;
        let restart = |s: &Self| *s.engine.audio.probe.lock().unwrap() = Some((st.id, Vec::new()));
        match &st.step {
            Step::Quiet(at) if at.elapsed().as_secs_f32() >= QUIET => {
                restart(self);
                st.step = Step::Talk(Instant::now(), heard.get(CLICK..).unwrap_or_default().to_vec());
            }
            Step::Talk(at, quiet) if at.elapsed().as_secs_f32() >= TALK => {
                let now = self.col.audio.iter().find(|a| a.id == st.id).map(|a| a.fx.clone()).unwrap_or_default();
                let r = mic::tune(quiet, heard, &now);
                *self.engine.audio.probe.lock().unwrap() = None;
                log::info!("ajuste del micrófono: {r:?}");
                st.step = match r {
                    Ok(r) => {
                        self.set_mic_fx(st.id, r.fx.clone(), 1.0);
                        Step::Done(r)
                    }
                    Err(p) => Step::Failed(p),
                };
            }
            _ => {}
        }
    }

    fn set_mic_fx(&mut self, id: u64, fx: scene::AudioFx, volume: f32) {
        if let Some(a) = self.col.audio.iter_mut().find(|a| a.id == id) {
            (a.fx, a.volume) = (fx, volume);
            self.changed();
        }
    }
}
