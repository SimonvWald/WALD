//! Resumen al terminar el stream (cuánto duró, cuánta gente, si se vio bien) y aviso en vivo
//! «tu PC no da» con alternativas. Todo sale de números que WALD ya mide: no suma consumo.
use crate::i18n::tr;
use super::*;
use crate::alerts::Kind as AlertKind;

/// Lo que se va juntando mientras estás en vivo.
struct Session {
    started: Instant,
    started_label: String,
    /// Segundos medidos en cada estado de salud: estable, justa, mal.
    level_secs: [u32; 3],
    samples: u32,
    fps_sum: f64,
    kbps_sum: f64,
    cpu_sum: f64,
    dropped: u64,
    skipped: u64,
    reconnects: u64,
    last_dropped: u64,
    last_skipped: Option<u64>,
    last_reconnects: u64,
    viewers_peak: Option<u64>,
    viewers_sum: u64,
    viewers_n: u32,
    follows: u32,
    subs: u32,
    others: u32,
    clips: u32,
    /// Para separar el cuello de botella: segundos con la PC atrasada y con la red perdiendo cuadros.
    pc_secs: u32,
    net_secs: u32,
    seen: Option<Instant>,
}

/// Un cambio que se puede aplicar con un botón.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Fix {
    Res(u32, u32),
    Fps(u32),
    FastEncoder,
    Kbps(u32),
    Optimize,
}

#[derive(Clone)]
pub(super) struct Advice {
    pub text: String,
    pub fix: Fix,
}

/// El resumen que se muestra al terminar.
#[derive(Clone)]
pub(super) struct Report {
    started_label: String,
    secs: u64,
    /// 0 = muy bien, 1 = bien con algunos tirones, 2 = se vio mal.
    verdict: u8,
    cause: String,
    stable_pct: f32,
    /// Porcentaje del tiempo estable, justo y mal (para la barra de colores).
    levels: [f32; 3],
    fps: f64,
    target_fps: u32,
    res: (u32, u32),
    kbps: f64,
    dropped_pct: f64,
    skipped_pct: f64,
    reconnects: u64,
    cpu: f64,
    viewers_peak: Option<u64>,
    viewers_avg: Option<u64>,
    follows: u32,
    subs: u32,
    others: u32,
    clips: u32,
    advice: Vec<Advice>,
}

#[derive(Default)]
pub(super) struct State {
    session: Option<Session>,
    pub report: Option<Report>,
    /// Aviso en vivo: desde cuándo está mal, si está abierto y hasta cuándo no volver a mostrarlo.
    bad_since: Option<Instant>,
    live_open: bool,
    snooze_until: Option<Instant>,
}

impl State {
    /// Cuenta las alertas que llegaron (seguidores, subs…) si hay un stream en curso.
    pub fn count_alert(&mut self, kind: AlertKind) {
        if let Some(s) = &mut self.session {
            match kind {
                AlertKind::Follow => s.follows += 1,
                AlertKind::Sub | AlertKind::Gift => s.subs += 1,
                _ => s.others += 1,
            }
        }
    }

    pub fn count_clip(&mut self) {
        if let Some(s) = &mut self.session {
            s.clips += 1;
        }
    }
}

fn now_label() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    tf!("{}/{} a las {}:{}", format!("{:02}", t.wDay), format!("{:02}", t.wMonth), format!("{:02}", t.wHour), format!("{:02}", t.wMinute))
}

pub(super) fn duration_label(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs / 60 % 60);
    match (h, m) {
        (0, 0) => format!("{secs} s"),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => tf!("{} h {} min", h, m),
    }
}

/// Alternativas según qué falló. `pc`: el codificador se atrasa; `net`: se pierden cuadros en la red.
pub(super) fn advice_for(s: &config::Settings, pc: bool, net: bool, smooth: bool) -> Vec<Advice> {
    let mut out = Vec::new();
    if pc {
        if s.height > 720 {
            out.push(Advice { text: tr("Bajar a 720p: la PC trabaja mucho menos y en el celular casi no se nota").into(), fix: Fix::Res(1280, 720) });
        }
        if s.fps > 30 {
            out.push(Advice { text: tr("Bajar a 30 cuadros por segundo: la mitad de trabajo").into(), fix: Fix::Fps(30) });
        }
        if s.quality > 0 {
            out.push(Advice { text: tr("Codificador en modo «Rápida»: un poco menos de calidad, menos trabajo").into(), fix: Fix::FastEncoder });
        }
        out.push(Advice { text: tr("Optimizar la PC: cierra lo que no hace falta y prepara Windows").into(), fix: Fix::Optimize });
    }
    if net {
        let k = ((s.kbps as f64 * 0.7 / 250.0).round() * 250.0).max(1500.0) as u32;
        if k < s.kbps {
            out.push(Advice { text: tf!("Bajar la calidad a {} kbps: tu internet no aguanta {} kbps de subida", k, s.kbps), fix: Fix::Kbps(k) });
        }
        if s.height > 720 && !pc {
            out.push(Advice { text: tr("Bajar a 720p: necesita bastante menos internet").into(), fix: Fix::Res(1280, 720) });
        }
    }
    if smooth && !pc && !net {
        if s.height < 1080 {
            out.push(Advice { text: tr("Tu PC y tu internet aguantaron de sobra: podés probar 1080p").into(), fix: Fix::Res(1920, 1080) });
        } else if s.fps < 60 {
            out.push(Advice { text: tr("Tu PC y tu internet aguantaron de sobra: podés probar 60 cuadros por segundo").into(), fix: Fix::Fps(60) });
        }
    }
    out
}

impl Vivo {
    /// Se llama en cada cuadro: junta datos mientras estás en vivo y arma el resumen al terminar.
    pub(super) fn summary_tick(&mut self) {
        let live = self.engine.is_live();
        if live && self.summary.session.is_none() {
            self.summary.session = Some(Session {
                started: Instant::now(),
                started_label: now_label(),
                level_secs: [0; 3],
                samples: 0,
                fps_sum: 0.0,
                kbps_sum: 0.0,
                cpu_sum: 0.0,
                dropped: 0,
                skipped: 0,
                reconnects: 0,
                last_dropped: 0,
                last_skipped: None,
                last_reconnects: 0,
                viewers_peak: None,
                viewers_sum: 0,
                viewers_n: 0,
                follows: 0,
                subs: 0,
                others: 0,
                clips: 0,
                pc_secs: 0,
                net_secs: 0,
                seen: None,
            });
            self.summary.report = None;
        }
        if !live {
            self.summary.bad_since = None;
            self.summary.live_open = false;
            if let Some(s) = self.summary.session.take() {
                // Menos de 20 s no es un stream: seguramente fue una prueba o un error al conectar.
                if s.started.elapsed() >= Duration::from_secs(20) && s.samples > 0 {
                    let r = self.build_report(&s);
                    save_history(&r);
                    self.summary.report = Some(r);
                }
            }
            return;
        }
        let Some(s) = &mut self.summary.session else { return };
        if s.seen == Some(self.last_stats) {
            return;
        }
        s.seen = Some(self.last_stats);
        let st = &self.stats;
        if st.fps <= 0.0 {
            return;
        }
        s.samples += 1;
        s.fps_sum += st.fps;
        s.kbps_sum += st.dests.iter().map(|d| d.kbps).sum::<f64>() / st.dests.len().max(1) as f64;
        s.cpu_sum += st.cpu;
        // Los contadores vuelven a cero si se reinicia la transmisión: se suma lo que creció.
        let dropped: u64 = st.dests.iter().map(|d| d.dropped).sum();
        let d_drop = if dropped >= s.last_dropped { dropped - s.last_dropped } else { dropped };
        s.last_dropped = dropped;
        s.dropped += d_drop;
        let rec: u64 = st.dests.iter().map(|d| d.reconnects).sum();
        s.reconnects += if rec >= s.last_reconnects { rec - s.last_reconnects } else { rec };
        s.last_reconnects = rec;
        let d_skip = s.last_skipped.map_or(0, |l| st.skipped.saturating_sub(l));
        s.last_skipped = Some(st.skipped);
        s.skipped += d_skip;
        if d_skip > 0 {
            s.pc_secs += 1;
        }
        if d_drop > 0 {
            s.net_secs += 1;
        }
        let forced = std::env::var_os("WALD_PRUEBA_TRABA").is_some();
        let level = if forced { 2 } else { self.glass.health.level.min(2) };
        // Los primeros segundos de cada salida son «Conectando…»: no cuentan como tirones.
        if forced || st.elapsed >= Duration::from_secs(10) {
            s.level_secs[level as usize] += 1;
        }
        if let Some(v) = self.glass.viewers {
            s.viewers_peak = Some(s.viewers_peak.unwrap_or(0).max(v));
            s.viewers_sum += v;
            s.viewers_n += 1;
        }
        // Aviso en vivo: si está mal 15 s seguidos, ofrece alternativas.
        if level == 2 {
            let since = *self.summary.bad_since.get_or_insert_with(Instant::now);
            let snoozed = self.summary.snooze_until.is_some_and(|t| Instant::now() < t);
            if since.elapsed() >= Duration::from_secs(15) && !snoozed {
                self.summary.live_open = true;
            }
        } else {
            self.summary.bad_since = None;
        }
    }

    fn build_report(&self, s: &Session) -> Report {
        let n = s.samples.max(1) as f64;
        let secs = s.started.elapsed().as_secs();
        let target = self.settings.fps.max(1);
        let expected = (s.samples as f64 * target as f64).max(1.0);
        let dests = self.settings.dests.iter().filter(|d| d.enabled).count().max(1) as f64;
        let dropped_pct = s.dropped as f64 / dests / expected * 100.0;
        let skipped_pct = s.skipped as f64 / expected * 100.0;
        let total: u32 = s.level_secs.iter().sum::<u32>().max(1);
        let stable_pct = s.level_secs[0] as f32 / total as f32 * 100.0;
        let bad_pct = s.level_secs[2] as f32 / total as f32 * 100.0;
        let verdict = if bad_pct > 10.0 || dropped_pct > 2.0 || skipped_pct > 3.0 || s.reconnects > 2 {
            2
        } else if stable_pct < 95.0 || dropped_pct > 0.3 || skipped_pct > 0.5 || s.reconnects > 0 {
            1
        } else {
            0
        };
        let pc = skipped_pct > 0.5 || (verdict > 0 && s.pc_secs > s.net_secs);
        let net = dropped_pct > 0.3 || s.reconnects > 0 || (verdict > 0 && s.net_secs >= s.pc_secs && !pc);
        let cause = match (verdict, pc, net) {
            (0, _, _) => tr("No se perdió nada: la PC y el internet aguantaron todo el stream.").to_string(),
            (_, true, true) => tr("Se atrasó la PC y también se perdieron cuadros en el internet.").to_string(),
            (_, true, false) => tr("La PC no daba abasto: el codificador se atrasaba y el stream se trababa.").to_string(),
            (_, false, true) => tr("El internet no aguantaba: se perdieron cuadros camino a Kick.").to_string(),
            _ => tr("Hubo momentos inestables.").to_string(),
        };
        let mut st = self.settings.clone();
        st.fix_video();
        Report {
            started_label: s.started_label.clone(),
            secs,
            verdict,
            cause,
            stable_pct,
            levels: [0, 1, 2].map(|i| s.level_secs[i] as f32 / total as f32),
            fps: s.fps_sum / n,
            target_fps: target,
            res: (st.width, st.height),
            kbps: s.kbps_sum / n,
            dropped_pct,
            skipped_pct,
            reconnects: s.reconnects,
            cpu: s.cpu_sum / n,
            viewers_peak: s.viewers_peak,
            viewers_avg: (s.viewers_n > 0).then(|| s.viewers_sum / s.viewers_n as u64),
            follows: s.follows,
            subs: s.subs,
            others: s.others,
            clips: s.clips,
            advice: advice_for(&st, pc && verdict > 0, net && verdict > 0, verdict == 0 && s.cpu_sum / n < 25.0),
        }
    }

    /// Aplica una alternativa. Con `now` y en vivo, reinicia la salida para usarla ya (corta 2-3 s).
    pub(super) fn apply_fix(&mut self, fix: Fix, now: bool) {
        let s = &mut self.settings;
        match fix {
            Fix::Res(w, h) => {
                (s.width, s.height) = (w, h);
                s.canvas_h = if h <= 720 { 720 } else { 1080 };
                let rec = config::suggested_kbps(w, h, s.fps);
                s.kbps = if h < 1080 { s.kbps.min(rec) } else { s.kbps.max(rec) };
            }
            Fix::Fps(f) => {
                s.fps = f;
                let rec = config::suggested_kbps(s.width, s.height, f);
                s.kbps = if f < 60 { s.kbps.min(rec.max(1500)) } else { s.kbps.max(rec) };
            }
            Fix::FastEncoder => s.quality = 0,
            Fix::Kbps(k) => s.kbps = k,
            Fix::Optimize => {
                self.open_settings(6);
                return;
            }
        }
        s.fix_video();
        let _ = self.settings.save();
        if now && self.engine.is_live() {
            self.restart_outputs();
            self.info(tr("Listo: el stream volvió con el cambio"));
        } else {
            self.info(tr("Listo: se usa en el próximo stream"));
        }
    }

    /// Reinicia transmisión, grabación y repetición con los ajustes nuevos, sin esperar a que cierren las viejas.
    fn restart_outputs(&mut self) {
        let (live, rec, rep) = (self.engine.is_live(), self.engine.is_recording(), self.engine.is_replay_on());
        if let Some(h) = self.engine.stop_live() {
            self.stopping.push(h);
        }
        if rep {
            if let Err(e) = self.engine.start_replay(&self.settings) {
                self.fail(tf!("No se pudo prender la repetición: {}", format!("{:#}", e)));
            }
        }
        if rec {
            if let Err(e) = self.engine.start_record(&self.settings, None) {
                self.fail(tf!("No se pudo seguir grabando: {}", format!("{:#}", e)));
            }
        }
        if live {
            if let Err(e) = self.engine.start_stream(&self.settings) {
                self.fail(tf!("No se pudo volver a transmitir: {}", format!("{:#}", e)));
            }
        }
        self.glass.health = Default::default();
        self.summary.bad_since = None;
        self.last_stats = Instant::now() - Duration::from_secs(5);
    }

    /// Ventanas: el aviso en vivo y el resumen al terminar.
    pub(super) fn summary_windows(&mut self, ctx: &egui::Context) {
        self.live_advice_window(ctx);
        self.report_window(ctx);
    }

    fn live_advice_window(&mut self, ctx: &egui::Context) {
        if !self.summary.live_open {
            return;
        }
        let t = self.theme;
        let reason = if self.glass.health.reason.is_empty() { tr("El stream se está trabando").to_string() } else { self.glass.health.reason.clone() };
        let pc = self.glass.health.pc || std::env::var_os("WALD_PRUEBA_TRABA").is_some();
        let advice = advice_for(&self.settings, pc, !pc, false);
        let mut open = true;
        let mut chosen = None;
        let mut later = false;
        egui::Window::new(tr("⚠ Tu stream se está trabando"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 70.0))
            .show(ctx, |ui| {
                ui.label(RichText::new(&reason).strong().color(Color32::from_rgb(240, 150, 90)));
                ui.add_space(4.0);
                ui.label(RichText::new(tr("Estas opciones lo arreglan. «Ahora» corta el stream 2 o 3 segundos y vuelve solo; si preferís no cortar, elegí «Después» y se usa en el próximo.")).size(12.5).color(t.weak));
                ui.add_space(6.0);
                for (i, a) in advice.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if a.fix == Fix::Optimize {
                            if ui.button(tr("Abrir")).clicked() {
                                chosen = Some((i, false));
                            }
                        } else {
                            if ui.add(egui::Button::new(RichText::new(tr("Ahora")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent)).clicked() {
                                chosen = Some((i, true));
                            }
                            if ui.button(tr("Después")).clicked() {
                                chosen = Some((i, false));
                            }
                        }
                        ui.label(&a.text);
                    });
                }
                ui.add_space(6.0);
                if ui.small_button(tr("Ignorar por 10 minutos")).clicked() {
                    later = true;
                }
            });
        if let Some((i, now)) = chosen {
            self.apply_fix(advice[i].fix, now);
            later = true;
        }
        if later || !open {
            self.summary.live_open = false;
            self.summary.snooze_until = Some(Instant::now() + Duration::from_secs(600));
        }
    }

    fn report_window(&mut self, ctx: &egui::Context) {
        let Some(r) = self.summary.report.clone() else { return };
        let t = self.theme;
        let mut open = true;
        let mut chosen = None;
        let mut close = false;
        let (green, yellow, red) = (Color32::from_rgb(80, 215, 130), Color32::from_rgb(240, 190, 70), Color32::from_rgb(240, 90, 90));
        let (title, color, icon) = match r.verdict {
            0 => (tr("Se vio muy bien"), green, "✔"),
            1 => (tr("Se vio bien, con algunos tirones"), yellow, "!"),
            _ => (tr("Se vio mal en varios momentos"), red, "✖"),
        };
        egui::Window::new(tr("📊 Cómo te fue en el stream"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(Vec2::new(520.0, 0.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                // --- Encabezado: el veredicto, grande y con su color ---
                egui::Frame::new().fill(color.gamma_multiply(0.13)).stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.5))).corner_radius(rr(12.0)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                        ui.painter().circle_filled(rect.center(), 22.0, color);
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(22.0), Color32::from_rgb(14, 16, 24));
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(title).size(19.0).strong().color(color));
                            ui.label(RichText::new(&r.cause).size(12.5).color(t.text));
                            ui.label(RichText::new(tf!("{}  ·  empezó el {}", duration_label(r.secs), r.started_label)).size(11.5).color(t.weak));
                        });
                    });
                });
                ui.add_space(10.0);

                // --- Cuatro números grandes ---
                let viewers = r.viewers_peak.map_or("—".to_string(), |v| v.to_string());
                let viewers_sub = match r.viewers_avg {
                    Some(a) => tf!("{} en promedio", a),
                    None => tr("conectá Kick para verlos").to_string(),
                };
                let mut follows_sub = format!("+{} subs", r.subs);
                if r.others > 0 {
                    follows_sub += &tf!(" · {} otras", r.others);
                }
                let tiles = [
                    ("⏱", duration_label(r.secs), tr("Duración").to_string(), t.accent),
                    ("👁", viewers, tf!("Espectadores máx. · {}", viewers_sub), Color32::from_rgb(120, 180, 255)),
                    ("❤", format!("+{}", r.follows), tf!("Seguidores · {}", follows_sub), Color32::from_rgb(255, 120, 150)),
                    ("🎬", r.clips.to_string(), tr("Clips guardados").to_string(), Color32::from_rgb(200, 150, 255)),
                ];
                let gap = 8.0;
                let w = (ui.available_width() - gap * 3.0) / 4.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (ic, big, small, c) in tiles {
                        egui::Frame::new().fill(t.widget.gamma_multiply(0.7)).corner_radius(rr(10.0)).inner_margin(egui::Margin::symmetric(8, 9)).show(ui, |ui| {
                            ui.set_width(w - 16.0);
                            ui.set_min_height(96.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new(ic).size(16.0).color(c));
                                ui.label(RichText::new(big).size(20.0).strong().color(t.text));
                                ui.label(RichText::new(small).size(10.5).color(t.weak));
                            });
                        });
                    }
                });
                ui.add_space(12.0);

                // --- Calidad: barra de colores con el tiempo estable, justo y mal ---
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Calidad de la imagen")).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(tf!("{} % estable", format!("{:.0}", r.stable_pct))).color(color).strong());
                    });
                });
                let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
                ui.painter().rect_filled(bar, rr(6.0), t.widget);
                let mut x = bar.left();
                for (frac, c) in r.levels.iter().zip([green, yellow, red]) {
                    let wseg = bar.width() * frac;
                    if wseg > 0.5 {
                        let seg = egui::Rect::from_min_size(egui::pos2(x, bar.top()), Vec2::new(wseg, bar.height()));
                        ui.painter().rect_filled(seg, rr(6.0), c);
                    }
                    x += wseg;
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    for (label, c) in [(tr("estable"), green), (tr("justo"), yellow), (tr("trabado"), red)] {
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, c);
                        ui.label(RichText::new(label).size(11.5).color(t.weak));
                        ui.add_space(6.0);
                    }
                });
                ui.add_space(8.0);

                // --- Tres medidas con su barrita: verde si está bien, roja si no ---
                let meter = |ui: &mut Ui, name: &str, value: String, frac: f32, ok: bool| {
                    ui.horizontal(|ui| {
                        ui.add_sized([150.0, 18.0], egui::Label::new(RichText::new(name).size(12.5).color(t.weak)));
                        let (b, _) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 120.0, 8.0), Sense::hover());
                        ui.painter().rect_filled(b, rr(4.0), t.widget);
                        let fill = egui::Rect::from_min_size(b.min, Vec2::new(b.width() * frac.clamp(0.02, 1.0), b.height()));
                        ui.painter().rect_filled(fill, rr(4.0), if ok { green } else { red });
                        ui.add_sized([110.0, 18.0], egui::Label::new(RichText::new(value).size(12.5).strong().color(if ok { t.text } else { red })));
                    });
                };
                let fps_frac = (r.fps / r.target_fps.max(1) as f64) as f32;
                meter(ui, tr("Cuadros por segundo"), format!("{:.0} / {}", r.fps, r.target_fps), fps_frac, fps_frac > 0.97);
                // Para las pérdidas la barra está llena cuando no se perdió nada.
                meter(ui, tr("Perdidos en internet"), format!("{:.2} %", r.dropped_pct), 1.0 - (r.dropped_pct as f32 / 3.0), r.dropped_pct <= 0.3);
                meter(ui, tr("Atrasados por la PC"), format!("{:.2} %", r.skipped_pct), 1.0 - (r.skipped_pct as f32 / 3.0), r.skipped_pct <= 0.5);
                let mut foot = tf!("{}x{}  ·  {} Mbps  ·  WALD usó {} % de un núcleo", r.res.0, r.res.1, format!("{:.1}", r.kbps / 1000.0), format!("{:.0}", r.cpu));
                if r.reconnects > 0 {
                    foot += &tf!("  ·  {} reconexiones", r.reconnects);
                }
                ui.add_space(2.0);
                ui.label(RichText::new(foot).size(11.5).color(t.weak));

                // --- Recomendaciones ---
                if !r.advice.is_empty() {
                    ui.add_space(12.0);
                    ui.label(RichText::new(if r.verdict == 0 { tr("Para la próxima") } else { tr("Para que la próxima se vea mejor") }).strong());
                    ui.add_space(2.0);
                    for (i, a) in r.advice.iter().enumerate() {
                        egui::Frame::new().fill(t.widget.gamma_multiply(0.55)).corner_radius(rr(8.0)).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // El botón va a la derecha y el texto usa lo que queda (sin taparse).
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let label = if a.fix == Fix::Optimize { tr("Abrir") } else { tr("Usar") };
                                if ui.add(egui::Button::new(RichText::new(label).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent).corner_radius(rr(6.0))).clicked() {
                                    chosen = Some(i);
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.label(RichText::new("💡").size(14.0));
                                    ui.add(egui::Label::new(RichText::new(&a.text).size(12.5)).wrap());
                                });
                            });
                        });
                        ui.add_space(4.0);
                    }
                }
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    if ui.add(egui::Button::new(RichText::new(tr("Listo")).strong()).min_size(Vec2::new(120.0, 28.0)).corner_radius(rr(8.0))).clicked() {
                        close = true;
                    }
                });
            });
        if let Some(i) = chosen {
            self.apply_fix(r.advice[i].fix, false);
            if let Some(rep) = &mut self.summary.report {
                rep.advice.remove(i);
            }
        }
        if !open || close {
            self.summary.report = None;
        }
    }
}

/// Guarda los últimos 30 resúmenes al lado de WALD (vivo-resumenes.txt), para mirarlos después.
fn save_history(r: &Report) {
    let path = config::app_dir().join("vivo-resumenes.txt");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let verdict = [tr("muy bien"), tr("bien con tirones"), "mal"][r.verdict.min(2) as usize];
    let line = tf!("{} · {} · {} · espectadores máx {} · {} seguidores · {} subs · {} clips · {}x{}@{} · perdidos {}% · atrasados {}%", r.started_label, duration_label(r.secs), verdict, r.viewers_peak.map_or("—".to_string(), |v| v.to_string()), r.follows, r.subs, r.clips, r.res.0, r.res.1, r.target_fps, format!("{:.2}", r.dropped_pct), format!("{:.2}", r.skipped_pct));
    let mut lines: Vec<&str> = old.lines().collect();
    lines.push(&line);
    let keep = lines.len().saturating_sub(30);
    let _ = std::fs::write(&path, lines[keep..].join("\n") + "\n");
}
