//! Diseño «Vivo»: vidrio translúcido sobre el acrílico de Windows 11.
//! Izquierda: chats, escenas, fuentes y audio. Centro: vista previa (doble si hay un destino
//! vertical) y «Live on». Abajo: ecualizador del micrófono y ajustes. Derecha: chat en vivo.

use crate::i18n::tr;
use super::*;
use crate::chat;
use crate::fx;
use crate::optim;
use crate::kick_api;
use crate::scene::VBASE_H;
use crate::scene::VBASE_W;

pub(super) const VIDRIO: Theme = Theme {
    bg: Color32::from_rgba_premultiplied(6, 7, 11, 70),
    panel: Color32::from_rgba_premultiplied(15, 17, 25, 150),
    widget: Color32::from_rgba_premultiplied(46, 50, 66, 175),
    hover: Color32::from_rgba_premultiplied(70, 76, 98, 200),
    accent: Color32::from_rgb(160, 176, 255),
    text: Color32::from_rgb(240, 242, 248),
    weak: Color32::from_rgb(168, 174, 192),
    live: Color32::from_rgb(255, 86, 108),
};

/// Plataformas de la barra de chats: (nombre, ícono chico).
pub(super) const CHAT_PLATFORMS: [(&str, &str); 4] = [("Kick", "K"), ("TikTok", "♪"), ("YouTube", "▶"), ("Twitch", "◆")];

/// Logos de las plataformas (Simple Icons, CC0), en blanco de 64x64 para teñirlos con su color.
const LOGOS: [(&str, &[u8]); 4] = [
    ("kick", include_bytes!("../assets/logos/kick.rgba")),
    ("tiktok", include_bytes!("../assets/logos/tiktok.rgba")),
    ("youtube", include_bytes!("../assets/logos/youtube.rgba")),
    ("twitch", include_bytes!("../assets/logos/twitch.rgba")),
];

/// El logo de una plataforma (por su nombre o el del destino), si es una conocida.
pub(super) fn logo(ctx: &egui::Context, name: &str) -> Option<egui::TextureId> {
    let n = name.to_lowercase();
    let (key, px) = LOGOS.iter().find(|(k, _)| n.contains(k))?;
    let id = Id::new(("logo", *key));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t.id());
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([64, 64], px);
    let t = ctx.load_texture(format!("logo-{key}"), img, egui::TextureOptions::LINEAR);
    let tid = t.id();
    ctx.data_mut(|d| d.insert_temp(id, t));
    Some(tid)
}

pub(super) fn logo_img(ctx: &egui::Context, name: &str, size: f32, tint: Color32) -> Option<egui::Image<'static>> {
    logo(ctx, name).map(|id| egui::Image::new((id, Vec2::splat(size))).tint(tint))
}

pub enum KickJob {
    Connected(kick_api::Tokens, kick_api::Channel),
    Channel(Option<kick_api::Tokens>, kick_api::Channel),
    Titled(Option<kick_api::Tokens>, kick_api::Channel),
    Categorized(Option<kick_api::Tokens>, kick_api::Channel),
}

/// Salud del stream: se calcula con los números que WALD ya mide cada segundo (no suma trabajo).
#[derive(Default)]
pub(super) struct Health {
    /// (momento, cuadros perdidos por la red, cuadros que el codificador no alcanzó)
    samples: std::collections::VecDeque<(Instant, u64, u64)>,
    seen: Option<Instant>,
    /// 0 = estable, 1 = justa, 2 = mal.
    pub level: u8,
    pub reason: String,
    /// El problema es la PC (el codificador se atrasa), no el internet.
    pub pc: bool,
    warned: Option<Instant>,
}

pub(super) fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

pub(super) fn edge() -> Stroke {
    Stroke::new(1.0f32, Color32::from_rgba_premultiplied(30, 30, 34, 34))
}

/// Estado propio del diseño de vidrio.
#[derive(Default)]
pub(super) struct GlassState {
    pub chat: Option<chat::Chat>,
    pub chat_platform: usize,
    pub channel_input: String,
    pub adj_tab: u8,
    pub optim: Option<optim::Report>,
    pub optim_job: Option<JoinHandle<optim::Report>>,
    pub confirm_close: Option<String>,
    /// «Optimizar PC» de un clic en marcha.
    pub optim_all: Option<JoinHandle<(Vec<String>, Vec<String>, optim::Report)>>,
    /// Resultado del último «Optimizar PC» (qué cambió y qué falló), mostrado en una ventana.
    pub optim_summary: Option<(Vec<String>, Vec<String>)>,
    /// Programas marcados para cerrar en esa ventana.
    pub close_marked: Vec<String>,
    pub capture_hotkey: Option<usize>,
    /// La tecla apretada mientras se elige, y cuándo se dibujó por última vez la lista de atajos.
    pub captured: Option<(egui::Modifiers, u32)>,
    pub capture_seen: Option<Instant>,
    pub hotkey_hint: &'static str,
    pub hotkeys_applied: Vec<(String, String)>,
    pub hotkey_errors: Vec<String>,
    pub clips: Vec<(Vec<String>, JoinHandle<Result<()>>)>,
    /// Elemento que se está moviendo en la vista vertical.
    pub vdrag: Option<u64>,
    /// Título del stream (API oficial de Kick).
    pub title_input: String,
    pub kick_info: Option<kick_api::Channel>,
    pub kick_job: Option<JoinHandle<Result<KickJob>>>,
    pub kick_setup: bool,
    pub kick_loaded: bool,
    /// Micrófono que se ve en el ecualizador (si hay varios).
    pub eq_mic: Option<u64>,
    pub health: Health,
    /// Espectadores en Kick (se pregunta una vez por minuto mientras estás en vivo).
    pub viewers: Option<u64>,
    pub viewers_job: Option<JoinHandle<(Option<kick_api::Tokens>, Result<Option<u64>>)>>,
    pub viewers_at: Option<Instant>,
    /// Buscador de categoría.
    pub cat_query: String,
    pub cat_results: Vec<kick_api::Category>,
    pub cat_job: Option<JoinHandle<Result<Vec<kick_api::Category>>>>,
    pub cat_searched: String,
    pub cat_typed: Option<Instant>,
    /// Alertas que se están editando en el panel «Alertas».
    pub alert_item: Option<u64>,
}

/// Duraciones de clip que se ofrecen, en segundos.
const CLIP_SECS: [u32; 4] = [30, 60, 120, 180];

/// «30 s», «1 min» o «1:30 min».
pub(super) fn dur(secs: u32) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => tf!("{} s", s),
        (m, 0) => tf!("{} min", m),
        (m, s) => tf!("{} min", format!("{m}:{s:02}")),
    }
}

impl Vivo {
    /// Tarjeta de vidrio de tamaño fijo con título.
    fn card(&mut self, ui: &mut Ui, title: &str, size: Vec2, f: impl FnOnce(&mut Self, &mut Ui)) {
        let t = self.theme;
        ui.allocate_ui(size, |ui| {
            egui::Frame::default().fill(t.panel).stroke(edge()).corner_radius(rr(14.0)).inner_margin(10.0).show(ui, |ui| {
                ui.set_width(size.x - 22.0);
                ui.set_height(size.y - 22.0);
                ui.vertical(|ui| {
                    if !title.is_empty() {
                        dock_title(ui, &t, title);
                    }
                    f(self, ui);
                });
            });
        });
    }

    // ----- Atajos, repetición y chat (se atienden en todos los diseños) -----

    pub(super) fn tick_extras(&mut self, host: &mut HostInfo) {
        // Mientras se elige uno, los atajos se sueltan: si no, el que ya está puesto no se podría apretar.
        if self.glass.capture_hotkey.is_some() && self.glass.capture_seen.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            self.glass.capture_hotkey = None; // se cerró la lista sin elegir nada
        }
        host.capture = self.glass.capture_hotkey.is_some();
        self.glass.captured = host.captured.take().filter(|_| host.capture);
        if host.capture && !self.glass.hotkeys_applied.is_empty() {
            for id in 1..=self.glass.hotkeys_applied.len() as i32 {
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(self.hwnd, id);
                }
            }
            self.glass.hotkeys_applied.clear();
        }
        // Atajos globales: se registran cuando cambian.
        if !host.capture && self.glass.hotkeys_applied != self.settings.hotkeys {
            self.glass.hotkey_errors.clear();
            for (i, (action, combo)) in self.settings.hotkeys.iter().enumerate() {
                let id = i as i32 + 1;
                if combo.is_empty() {
                    unsafe {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(self.hwnd, id);
                    }
                } else if !host::register_hotkey(self.hwnd, id, combo) {
                    let name = config::HOTKEY_ACTIONS.iter().find(|a| a.0 == action).map_or(action.as_str(), |a| tr(a.1));
                    self.glass.hotkey_errors.push(tf!("{} ({}) ya lo usa otro programa", combo, name));
                }
            }
            self.glass.hotkeys_applied = self.settings.hotkeys.clone();
        }
        for id in std::mem::take(&mut host.hotkeys) {
            let Some((action, _)) = self.settings.hotkeys.get(id as usize - 1).cloned() else { continue };
            self.run_action(&action);
        }
        // Clips que se terminaron de guardar.
        let mut i = 0;
        while i < self.glass.clips.len() {
            if self.glass.clips[i].1.is_finished() {
                let (paths, h) = self.glass.clips.remove(i);
                match h.join() {
                    Ok(Ok(())) => {
                        let folder = self.settings.clips_folder();
                        let fname = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.to_string_lossy().into_owned());
                        let kind = if paths.len() > 1 { tr("Horizontal y vertical") } else { tr("Horizontal") };
                        self.summary.count_clip();
                        // Aviso animado arriba de la pantalla (se ve aunque estés jugando) y un sonidito.
                        crate::notify::clip_saved(tr("Clip guardado"), &tf!("{} · carpeta «{}»", kind, fname), true);
                        self.info(tf!("Clip guardado ({}) en {}", kind.to_lowercase(), folder.display()));
                    }
                    Ok(Err(e)) => self.fail(tf!("No se pudo guardar el clip: {}", format!("{:#}", e))),
                    Err(_) => self.fail(tr("No se pudo guardar el clip")),
                }
            } else {
                i += 1;
            }
        }
        // El chat de Kick se conecta solo si hay canal.
        let want = self.settings.kick_channel.trim().to_lowercase();
        let have = self.glass.chat.as_ref().map(|c| c.channel.clone());
        if !want.is_empty() && have.as_deref() != Some(want.as_str()) {
            self.glass.chat = Some(chat::Chat::kick(&want));
        } else if want.is_empty() && have.is_some() {
            self.glass.chat = None;
        }
        if self.glass.optim_all.as_ref().is_some_and(|j| j.is_finished()) {
            if let Ok((done, failed, rep)) = self.glass.optim_all.take().unwrap().join() {
                self.glass.optim = Some(rep);
                self.glass.close_marked.clear();
                self.glass.optim_summary = Some((done, failed));
            }
        }
        if let Some(j) = &self.glass.optim_job {
            if j.is_finished() {
                if let Ok(r) = self.glass.optim_job.take().unwrap().join() {
                    self.glass.optim = Some(r);
                }
            }
        }
    }

    pub(super) fn run_action(&mut self, action: &str) {
        match action {
            "guardar_repeticion" => self.save_clip(),
            "transmision" => self.toggle_stream(),
            "grabacion" => self.toggle_record(),
            "mic" => {
                // Silencia o activa todos los micrófonos juntos.
                let muted = !self.col.audio.iter().filter(|a| matches!(a.kind, AudioKind::Mic { .. })).all(|a| a.muted);
                let mut any = false;
                for m in self.col.audio.iter_mut().filter(|a| matches!(a.kind, AudioKind::Mic { .. })) {
                    m.muted = muted;
                    any = true;
                }
                if any {
                    self.changed();
                    self.info(if muted { tr("Micrófono silenciado") } else { tr("Micrófono activado") });
                }
            }
            "escena_siguiente" | "escena_anterior" => {
                let n = self.col.scenes.len();
                if n > 1 {
                    // En el modo estudio se cuenta desde la que está al aire.
                    let now = self.air_scene().id;
                    let now = self.col.scenes.iter().position(|s| s.id == now).unwrap_or(self.col.current);
                    self.show_scene(if action == "escena_siguiente" { (now + 1) % n } else { (now + n - 1) % n });
                    let name = self.air_scene().name.clone();
                    self.info(tf!("Escena: {}", name));
                }
            }
            "pasar_al_aire" => self.take(),
            _ => {}
        }
    }

    /// Abre Ajustes → Atajos, esperando la combinación nueva de esa acción.
    pub(super) fn choose_hotkey(&mut self, action: &str) {
        self.open_settings(7);
        self.glass.capture_hotkey = self.settings.hotkeys.iter().position(|h| h.0 == action);
        self.glass.capture_seen = Some(Instant::now());
        self.glass.hotkey_hint = "";
    }

    pub(super) fn toggle_replay(&mut self) {
        if self.engine.is_replay_on() {
            if let Some(h) = self.engine.stop_replay() {
                self.stopping.push(h);
            }
            self.info(tr("Repetición instantánea apagada"));
        } else {
            match self.engine.start_replay(&self.settings) {
                Ok(()) if self.engine.is_soft() => self.info(tr(SOFT_NOTE)),
                Ok(()) => self.info(tf!("Repetición prendida: guarda lo último ({})", dur(self.settings.replay_secs))),
                Err(e) => self.fail(tf!("No se pudo prender la repetición: {}", format!("{:#}", e))),
            }
        }
    }

    /// Para el clic derecho del botón de los clips: cuánto guarda cada uno.
    pub(super) fn clip_length_menu(&mut self, ui: &mut egui::Ui) {
        // Sin submenú: el botón está contra el borde de la ventana y quedaba tapado.
        ui.separator();
        ui.weak(tr("Duración de los clips"));
        ui.horizontal(|ui| {
            for s in CLIP_SECS {
                if ui.selectable_label(self.settings.replay_secs == s, dur(s)).clicked() {
                    self.settings.replay_secs = s;
                    self.engine.set_replay_secs(s);
                    let _ = self.settings.save();
                    ui.close_menu();
                }
            }
        });
        ui.separator();
        let key = self.settings.hotkeys.iter().find(|h| h.0 == "guardar_repeticion").map(|h| h.1.clone()).unwrap_or_default();
        if ui.button(if key.is_empty() { tr("⌨  Poner un atajo").to_string() } else { tf!("⌨  Cambiar el atajo ({})", key) }).clicked() {
            self.choose_hotkey("guardar_repeticion");
            ui.close_menu();
        }
    }

    pub(super) fn save_clip(&mut self) {
        if !self.engine.is_replay_on() {
            self.toggle_replay();
            self.info(tr("Repetición prendida: en unos segundos ya podés guardar clips"));
            return;
        }
        match self.engine.save_replay(&self.settings.clips_folder()) {
            Ok((paths, h)) => {
                self.glass.clips.push((paths, h));
                self.info(tr("Guardando clip…"));
            }
            Err(e) => self.fail(tf!("Todavía no se puede guardar: {}", format!("{:#}", e))),
        }
    }

    // ----- Diseño -----

    /// Ventana con el resultado de «Optimizar PC»: qué cambió, programas para cerrar y consejos.
    pub(super) fn optim_window(&mut self, ctx: &egui::Context) {
        let Some((done, failed)) = self.glass.optim_summary.clone() else { return };
        let Some(rep) = self.glass.optim.clone() else { return };
        let t = self.theme;
        let mut open = true;
        let mut close_now = false;
        egui::Window::new(tr("⚡ Optimizar PC")).collapsible(false).resizable(false).default_width(440.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).open(&mut open).show(ctx, |ui| {
            let ok = Color32::from_rgb(90, 220, 130);
            if done.is_empty() && failed.is_empty() {
                ui.label(RichText::new(tr("✔ Los ajustes de Windows ya estaban optimizados.")).color(ok).strong());
            }
            for d in &done {
                ui.label(RichText::new(format!("✔ {d}")).color(ok));
            }
            for f in &failed {
                ui.label(RichText::new(format!("✖ {f}")).color(t.live));
            }
            if !done.is_empty() {
                ui.label(RichText::new(tr("Todo se puede deshacer en Ajustes → Optimizar PC.")).size(12.0).color(t.weak));
            }
            for c in rep.checks.iter().filter(|c| c.id == "fps") {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("🎯 {}", c.title)).strong());
                ui.label(RichText::new(&c.detail).size(12.5).color(t.weak));
            }
            let closable: Vec<_> = rep.heavy.iter().filter(|h| h.has_window && !optim::is_protected(&h.name)).collect();
            if !closable.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(tr("Programas abiertos que consumen bastante")).strong());
                ui.label(RichText::new(tr("Marcá los que no uses mientras jugás. Se cierran como si apretaras la X.")).size(12.0).color(t.weak));
                for h in closable {
                    let mut on = self.glass.close_marked.contains(&h.name);
                    if ui.checkbox(&mut on, tf!("{}  —  {} MB · {} % CPU", h.name, format!("{:.0}", h.ram_mb), format!("{:.0}", h.cpu))).changed() {
                        if on {
                            self.glass.close_marked.push(h.name.clone());
                        } else {
                            self.glass.close_marked.retain(|n| n != &h.name);
                        }
                    }
                }
                let n = self.glass.close_marked.len();
                if ui.add_enabled(n > 0, egui::Button::new(tf!("Cerrar los marcados ({})", n))).clicked() {
                    close_now = true;
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Listo")).clicked() {
                    self.glass.optim_summary = None;
                }
                if ui.button(tr("Ver todo el detalle")).clicked() {
                    self.glass.adj_tab = 1;
                    self.glass.optim_summary = None;
                }
            });
        });
        if close_now {
            let mut closed = Vec::new();
            for name in std::mem::take(&mut self.glass.close_marked) {
                match optim::close_program(&name) {
                    Ok(_) => closed.push(name),
                    Err(e) => self.fail(format!("{e:#}")),
                }
            }
            if !closed.is_empty() {
                self.info(tf!("Se les pidió que se cierren: {}", closed.join(", ")));
            }
            self.glass.optim_summary = None;
            self.glass.optim_job = std::thread::Builder::new().name("optimizacion".into()).spawn(optim::analyze).ok();
        }
        if !open {
            self.glass.optim_summary = None;
        }
    }

    pub(super) fn layout_vidrio(&mut self, ctx: &egui::Context) {
        self.optim_window(ctx);
        self.kick_setup_window(ctx);
        self.kick_poll();
        self.live_poll();
        let t = self.theme;
        let clear = egui::Frame::default().fill(Color32::TRANSPARENT);
        egui::SidePanel::left("vidrio-izq").exact_width(262.0).resizable(false).frame(clear.inner_margin(egui::Margin { left: 10, right: 5, top: 10, bottom: 10 })).show(ctx, |ui| {
            let w = ui.available_width();
            let h = ui.available_height();
            ui.spacing_mut().item_spacing.y = 8.0;
            self.card(ui, "", Vec2::new(w, 132.0), |me, ui| me.chats_card(ui));
            let rest = h - 132.0 - 8.0 * 3.0;
            self.card(ui, "ESCENAS", Vec2::new(w, rest * 0.27), |me, ui| me.scenes_panel(ui));
            self.card(ui, "FUENTES", Vec2::new(w, rest * 0.38), |me, ui| me.sources_panel(ui));
            self.card(ui, "AUDIO", Vec2::new(w, rest * 0.35), |me, ui| me.mixer_panel(ui));
        });
        egui::SidePanel::right("vidrio-chat")
            .default_width(330.0)
            .width_range(260.0..=560.0)
            .resizable(true)
            .frame(clear.inner_margin(egui::Margin { left: 5, right: 10, top: 10, bottom: 10 }))
            .show(ctx, |ui| {
                let s = ui.available_size();
                self.card(ui, "", s, |me, ui| me.chat_card(ui));
            });
        egui::TopBottomPanel::bottom("vidrio-abajo")
            // Alto fijo: si el contenido se pasaba por un píxel, el panel crecía solo en cada cuadro.
            .resizable(false)
            .exact_height(258.0)
            .frame(clear.inner_margin(egui::Margin { left: 5, right: 5, top: 4, bottom: 10 }))
            .show(ctx, |ui| {
                let w = ui.available_width();
                let h = ui.available_height();
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.card(ui, tr("ECUALIZADOR (MIC)"), Vec2::new((w - 8.0) * 0.44, h), |me, ui| me.eq_card(ui));
                    self.card(ui, "AJUSTES", Vec2::new((w - 8.0) * 0.56, h), |me, ui| me.adjust_card(ui));
                });
            });
        egui::CentralPanel::default().frame(clear.inner_margin(egui::Margin { left: 5, right: 5, top: 10, bottom: 4 })).show(ctx, |ui| {
            let s = ui.available_size();
            ui.allocate_ui(s, |ui| {
                egui::Frame::default().fill(t.panel).stroke(edge()).corner_radius(rr(18.0)).inner_margin(10.0).show(ui, |ui| {
                    ui.set_width(s.x - 22.0);
                    ui.set_height(s.y - 22.0);
                    self.previews(ui);
                });
            });
        });
    }

    pub(super) fn chats_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.label(RichText::new(tr("CHATS")).size(11.5).strong().color(t.weak));
        let (name, _) = CHAT_PLATFORMS[self.glass.chat_platform];
        let color = rgb(config::platform_color(name));
        let w = ui.available_width();
        egui::Frame::default().fill(color.gamma_multiply(0.14)).stroke(Stroke::new(1.5f32, color.gamma_multiply(0.8))).corner_radius(rr(10.0)).inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
            ui.set_width(w - 20.0);
            // Solo el logo, grande y centrado.
            ui.vertical_centered(|ui| match logo_img(ui.ctx(), name, 38.0, color) {
                Some(img) => {
                    ui.add(img).on_hover_text(tf!("Chat de {}", name));
                }
                None => {
                    ui.label(RichText::new(name.to_uppercase()).size(30.0).strong().color(color));
                }
            });
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            for (i, (pname, icon)) in CHAT_PLATFORMS.iter().enumerate() {
                if i == self.glass.chat_platform {
                    continue;
                }
                let c = rgb(config::platform_color(pname));
                let b = match logo_img(ui.ctx(), pname, 18.0, c) {
                    Some(img) => egui::Button::image(img),
                    None => egui::Button::new(RichText::new(*icon).size(16.0).strong().color(c)),
                }
                .fill(t.widget)
                .corner_radius(rr(8.0))
                .min_size(Vec2::new(40.0, 30.0));
                if ui.add(b).on_hover_text(tf!("Ver el chat de {}", pname)).clicked() {
                    self.glass.chat_platform = i;
                }
            }
        });
    }

    pub(super) fn chat_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let (pname, _) = CHAT_PLATFORMS[self.glass.chat_platform];
        let pcolor = rgb(config::platform_color(pname));
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("CHAT")).size(20.0).strong());
            match logo_img(ui.ctx(), pname, 18.0, pcolor) {
                Some(img) => {
                    ui.add(img).on_hover_text(pname);
                }
                None => {
                    ui.label(RichText::new(pname).size(14.0).color(pcolor));
                }
            }
            if let Some(c) = &self.glass.chat {
                if self.glass.chat_platform == 0 {
                    let on = c.shared.connected.load(std::sync::atomic::Ordering::Relaxed);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(if on { tr("● en vivo") } else { tr("● conectando") }).size(12.0).color(if on { Color32::from_rgb(90, 220, 130) } else { Color32::from_rgb(230, 190, 60) }))
                            .on_hover_text(c.shared.status.lock().unwrap().clone());
                    });
                }
            }
        });
        ui.separator();
        if self.glass.chat_platform != 0 {
            ui.add_space(10.0);
            ui.label(RichText::new(tf!("El chat de {} todavía no está en WALD.", pname)).strong());
            ui.label(
                RichText::new(if pname == "TikTok" {
                    tr("TikTok no ofrece una forma pública de leer el chat del vivo. Mientras tanto lo podés ver en TikTok LIVE Studio o en el celular.")
                } else {
                    tr("Por ahora WALD lee el chat de Kick. Este se suma más adelante.")
                })
                .color(t.weak),
            );
            ui.add_space(6.0);
            if ui.button(tr("Volver al chat de Kick")).clicked() {
                self.glass.chat_platform = 0;
            }
            return;
        }
        if self.settings.kick_channel.trim().is_empty() {
            ui.add_space(8.0);
            ui.label(tr("Escribí el nombre de tu canal de Kick para ver el chat en tiempo real:"));
            ui.add_space(4.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.glass.channel_input).hint_text(tr("tu canal (como aparece en kick.com/…)")).desired_width(f32::INFINITY));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button(tr("Conectar")).clicked() || enter {
                let ch = self.glass.channel_input.trim().trim_start_matches("https://").trim_start_matches("kick.com/").trim_matches('/').to_string();
                if !ch.is_empty() {
                    self.settings.kick_channel = ch;
                    let _ = self.settings.save();
                }
            }
            ui.add_space(6.0);
            ui.label(RichText::new(tr("Solo lee el chat público: no hace falta iniciar sesión ni ninguna clave.")).size(12.0).color(t.weak));
            return;
        }
        let Some(c) = &self.glass.chat else { return };
        let footer = 30.0;
        let h = (ui.available_height() - footer).max(60.0);
        let msgs: Vec<chat::Message> = c.shared.messages.lock().unwrap().iter().cloned().collect();
        let status = c.shared.status.lock().unwrap().clone();
        egui::ScrollArea::vertical().id_salt("chat").max_height(h).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            if msgs.is_empty() {
                ui.label(RichText::new(tf!("{}\nCuando alguien escriba, aparece acá.", status)).color(t.weak));
            }
            for m in &msgs {
                let mut job = egui::text::LayoutJob::default();
                let font = FontId::proportional(14.0);
                // Los colores muy oscuros no se leen sobre el vidrio: se aclaran.
                let mut c = m.color;
                if (c[0] as u32 + c[1] as u32 + c[2] as u32) < 240 {
                    c = [c[0].saturating_add(90), c[1].saturating_add(90), c[2].saturating_add(90)];
                }
                job.append(&m.user, 0.0, egui::TextFormat { font_id: FontId::proportional(14.0), color: rgb(c), ..Default::default() });
                job.append(&format!(": {}", m.text), 0.0, egui::TextFormat { font_id: font, color: t.text, ..Default::default() });
                job.wrap.max_width = ui.available_width();
                ui.label(job);
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("kick.com/{}", self.settings.kick_channel)).size(12.0).color(t.weak));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(tr("Cambiar canal")).clicked() {
                    self.glass.channel_input = self.settings.kick_channel.clone();
                    self.settings.kick_channel.clear();
                    let _ = self.settings.save();
                }
            });
        });
    }

    // ----- Vista previa doble y «Live on» -----

    pub(super) fn title_bar(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let connected = !self.settings.kick_access.is_empty();
        let busy = self.glass.kick_job.is_some();
        ui.horizontal(|ui| {
            if let Some(img) = logo_img(ui.ctx(), "kick", 18.0, rgb(config::platform_color("Kick"))) {
                ui.add(img);
            }
            if !connected {
                ui.label(RichText::new(tr("Título del stream")).color(t.weak));
                if ui.button(tr("Conectar Kick para cambiarlo")).clicked() {
                    self.glass.kick_setup = true;
                }
                return;
            }
            let w = (ui.available_width() - 290.0).max(120.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.glass.title_input).hint_text(tr("Título del stream")).desired_width(w).char_limit(140));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let same = self.glass.kick_info.as_ref().is_some_and(|c| c.title == self.glass.title_input.trim());
            let label = if busy { tr("Guardando…") } else if same { tr("✔ Al día") } else { tr("Cambiar título") };
            if (ui.add_enabled(!busy && !same, egui::Button::new(label)).clicked() || (enter && !same)) && !busy {
                self.kick_set_title();
            }
            if let Some(c) = &self.glass.kick_info {
                if !c.category.is_empty() {
                    r.on_hover_text(tf!("kick.com/{} · {}", c.slug, c.category));
                }
            }
            self.category_button(ui, busy);
        });
        ui.add_space(4.0);
    }

    /// Botón con la categoría actual; al tocarlo, un buscador para elegir otra.
    fn category_button(&mut self, ui: &mut Ui, busy: bool) {
        let t = self.theme;
        let current = self.glass.kick_info.as_ref().map(|c| (c.category.clone(), c.category_id)).unwrap_or_default();
        let label = if current.0.is_empty() { tr("Sin categoría").to_string() } else { short(&current.0, 18) };
        let mut pick = None;
        let r = ui.menu_button(format!("🎮 {label} ⏷"), |ui| {
            ui.set_min_width(240.0);
            ui.label(RichText::new(tr("Categoría del stream")).size(12.0).color(t.weak));
            let edit = ui.add(egui::TextEdit::singleline(&mut self.glass.cat_query).hint_text(tr("Buscar: Valorant, Just Chatting…")).desired_width(230.0));
            if edit.changed() {
                self.glass.cat_typed = Some(Instant::now());
            }
            if !edit.has_focus() && self.glass.cat_query.is_empty() {
                edit.request_focus();
            }
            let searching = self.glass.cat_job.is_some() || self.glass.cat_typed.is_some();
            if searching && self.glass.cat_query.trim().chars().count() >= 2 {
                ui.label(RichText::new(tr("Buscando…")).size(12.0).color(t.weak));
            }
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for c in self.glass.cat_results.clone() {
                    let on = c.id == current.1;
                    if ui.add_enabled(!busy, egui::Button::new(format!("{}{}", if on { "✔ " } else { "" }, c.name))).clicked() {
                        pick = Some(c);
                        ui.close_menu();
                    }
                }
            });
            if !searching && self.glass.cat_results.is_empty() && self.glass.cat_query.trim().chars().count() >= 2 {
                ui.label(RichText::new(tr("No encontré esa categoría")).size(12.0).color(t.weak));
            }
        });
        r.response.on_hover_text(if current.0.is_empty() { tr("Elegí el juego o la categoría del stream").to_string() } else { tf!("Categoría: {} (tocá para cambiarla)", current.0) });
        if let Some(c) = pick {
            if c.id != current.1 {
                self.kick_set_category(c);
            }
        }
    }

    fn kick_set_category(&mut self, cat: kick_api::Category) {
        let (id, sec, mut tok) = (self.settings.kick_app_id.clone(), self.settings.kick_app_secret.clone(), self.kick_tokens());
        self.glass.kick_job = std::thread::Builder::new()
            .name("kick-api".into())
            .spawn(move || {
                let renewed = kick_api::ensure_fresh(&id, &sec, &mut tok)?;
                kick_api::set_category(&tok, cat.id)?;
                let c = kick_api::get_channel(&tok).unwrap_or(kick_api::Channel { category: cat.name.clone(), category_id: cat.id, ..Default::default() });
                Ok(KickJob::Categorized(renewed.then_some(tok), c))
            })
            .ok();
    }

    /// Búsqueda de categorías (espera a que dejes de escribir), espectadores y salud del stream.
    pub(super) fn live_poll(&mut self) {
        // --- Categorías ---
        if let Some(j) = &self.glass.cat_job {
            if j.is_finished() {
                match self.glass.cat_job.take().unwrap().join() {
                    Ok(Ok(list)) => self.glass.cat_results = list,
                    Ok(Err(e)) => {
                        self.glass.cat_results.clear();
                        log::warn!("categorías de Kick: {e:#}");
                    }
                    Err(_) => {}
                }
            }
        } else if self.glass.cat_typed.is_some_and(|t| t.elapsed() > Duration::from_millis(450)) {
            self.glass.cat_typed = None;
            let q = self.glass.cat_query.trim().to_string();
            if q.chars().count() >= 2 && q != self.glass.cat_searched {
                self.glass.cat_searched = q.clone();
                let (id, sec, mut tok) = (self.settings.kick_app_id.clone(), self.settings.kick_app_secret.clone(), self.kick_tokens());
                self.glass.cat_job = std::thread::Builder::new()
                    .name("kick-categorias".into())
                    .spawn(move || {
                        kick_api::ensure_fresh(&id, &sec, &mut tok)?;
                        kick_api::search_categories(&tok, &q)
                    })
                    .ok();
            } else if q.chars().count() < 2 {
                self.glass.cat_results.clear();
                self.glass.cat_searched.clear();
            }
        }

        let live = self.engine.is_live();
        // --- Espectadores: una consulta por minuto, solo en vivo y con Kick prendido ---
        if let Some(j) = &self.glass.viewers_job {
            if j.is_finished() {
                if let Ok((tok, r)) = self.glass.viewers_job.take().unwrap().join() {
                    if let Some(t) = tok {
                        self.settings.kick_access = t.access;
                        self.settings.kick_refresh = t.refresh;
                        self.settings.kick_expires = t.expires;
                        let _ = self.settings.save();
                    }
                    match r {
                        Ok(v) => self.glass.viewers = v.or(if live { self.glass.viewers } else { None }),
                        Err(e) => log::warn!("espectadores de Kick: {e:#}"),
                    }
                }
            }
        }
        // Igual que en «LIVE ON»: si no se eligió plataforma, vale el nombre del destino.
        let kick_on = self.settings.dests.iter().any(|d| d.enabled && (if d.platform.is_empty() { &d.name } else { &d.platform }).eq_ignore_ascii_case("kick"));
        if !live {
            self.glass.viewers = None;
            self.glass.viewers_at = None;
            self.glass.health = Health::default();
        } else if kick_on
            && self.glass.viewers_job.is_none()
            && self.glass.viewers_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
            && (!self.settings.kick_access.is_empty() || !self.settings.kick_channel.trim().is_empty())
        {
            self.glass.viewers_at = Some(Instant::now());
            let (id, sec, mut tok) = (self.settings.kick_app_id.clone(), self.settings.kick_app_secret.clone(), self.kick_tokens());
            let channel = self.settings.kick_channel.trim().to_lowercase();
            self.glass.viewers_job = std::thread::Builder::new()
                .name("kick-espectadores".into())
                .spawn(move || {
                    // Con la app de Kick conectada se usa la API oficial; si no, la página pública.
                    if !tok.access.is_empty() {
                        if let Ok(renewed) = kick_api::ensure_fresh(&id, &sec, &mut tok) {
                            if let Ok(c) = kick_api::get_channel(&tok) {
                                return (renewed.then_some(tok), Ok(c.viewers));
                            }
                        }
                    }
                    if channel.is_empty() {
                        return (None, Ok(None));
                    }
                    (None, chat::kick_viewers(&channel))
                })
                .ok();
        }

        // --- Salud: solo cuando llegan números nuevos (una vez por segundo) ---
        if !live || self.glass.health.seen == Some(self.last_stats) {
            return;
        }
        self.glass.health.seen = Some(self.last_stats);
        let now = Instant::now();
        let dropped: u64 = self.stats.dests.iter().map(|d| d.dropped).sum();
        let h = &mut self.glass.health;
        h.samples.push_back((now, dropped, self.stats.skipped));
        while h.samples.front().is_some_and(|s| now.duration_since(s.0) > Duration::from_secs(10)) {
            h.samples.pop_front();
        }
        let first = *h.samples.front().unwrap();
        let (d_drop, d_skip) = (dropped.saturating_sub(first.1), self.stats.skipped.saturating_sub(first.2));
        let fps = self.settings.fps.max(1) as u64;
        let elapsed = self.stats.elapsed;
        let down: Vec<String> = self.stats.dests.iter().filter(|d| d.state != output::STATE_LIVE).map(|d| d.name.clone()).collect();
        let (level, reason) = if !down.is_empty() && elapsed > Duration::from_secs(8) {
            (2, tf!("Reconectando con {}", down.join(", ")))
        } else if !down.is_empty() {
            (1, tr("Conectando…").to_string())
        } else if d_drop > 30 {
            (2, tr("La conexión no da abasto: se están perdiendo cuadros").to_string())
        } else if d_skip > fps * 5 {
            (2, tr("La PC no da abasto: el codificador va atrasado").to_string())
        } else if d_drop > 0 {
            (1, tr("La conexión va justa (se perdieron algunos cuadros)").to_string())
        } else if d_skip > fps {
            (1, tr("La PC va justa (el codificador se atrasó un poco)").to_string())
        } else {
            (0, tr("Estable").to_string())
        };
        let rising = level > h.level;
        h.level = level;
        h.reason = reason.clone();
        h.pc = down.is_empty() && d_drop <= 30 && (d_skip > fps * 5 || (d_drop == 0 && d_skip > fps));
        // Aviso suave (arriba de la vista previa), como mucho uno cada 90 s.
        if rising && level > 0 && !(down.len() == self.stats.dests.len() && elapsed < Duration::from_secs(8)) && h.warned.is_none_or(|w| w.elapsed() > Duration::from_secs(90)) {
            h.warned = Some(now);
            let tip = if h.pc { tr("cerrá programas o bajá los cuadros por segundo") } else { tr("si sigue, bajá la calidad en Ajustes") };
            self.info(format!("⚠ {reason}: {tip}"));
        }
    }

    /// Píldora de salud, espectadores y tiempo, al lado de «LIVE ON».
    pub(super) fn health_pill(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let h = &self.glass.health;
        let color = match h.level {
            0 => Color32::from_rgb(80, 210, 120),
            1 => Color32::from_rgb(235, 190, 60),
            _ => Color32::from_rgb(235, 80, 80),
        };
        let kbps: f64 = self.stats.dests.iter().map(|d| d.kbps).sum::<f64>() / self.stats.dests.len().max(1) as f64;
        let room = ui.available_width();
        let viewers = self.glass.viewers.map(|v| format!("👁 {v}"));
        let text = match (&viewers, room) {
            (Some(v), r) if r > 190.0 => tf!("● {} Mbps   {}", format!("{:.1}", kbps / 1000.0), v),
            (Some(v), r) if r > 90.0 => format!("● {v}"),
            (None, r) if r > 120.0 => tf!("● {} Mbps", format!("{:.1}", kbps / 1000.0)),
            _ => "●".to_string(),
        };
        let mut tip = format!("{}\n", if h.reason.is_empty() { tr("Midiendo…") } else { &h.reason });
        for d in &self.stats.dests {
            tip += &tf!("\n{}: {} · {} Mbps · {} cuadros perdidos", d.name, engine::state_label(d.state), format!("{:.1}", d.kbps / 1000.0), d.dropped);
        }
        tip += &tf!("\nCodificador: {} cuadros por segundo", format!("{:.0}", self.stats.fps));
        match self.glass.viewers {
            Some(v) => tip += &tf!("\nEspectadores en Kick: {} (se actualiza cada minuto)", v),
            None => tip += tr("\nEspectadores: aparecen cuando Kick te muestra en vivo (puede tardar un minuto)"),
        }
        let g = RichText::new(text).size(12.5).strong().color(color);
        ui.add(egui::Button::new(g).fill(color.gamma_multiply(0.14)).corner_radius(rr(14.0)).min_size(Vec2::new(0.0, 28.0)).sense(Sense::hover())).on_hover_text(tip);
        let _ = t;
    }

    fn kick_tokens(&self) -> kick_api::Tokens {
        kick_api::Tokens { access: self.settings.kick_access.clone(), refresh: self.settings.kick_refresh.clone(), expires: self.settings.kick_expires }
    }

    fn kick_load(&mut self) {
        let (id, sec, mut tok) = (self.settings.kick_app_id.clone(), self.settings.kick_app_secret.clone(), self.kick_tokens());
        self.glass.kick_job = std::thread::Builder::new()
            .name("kick-api".into())
            .spawn(move || {
                let renewed = kick_api::ensure_fresh(&id, &sec, &mut tok)?;
                let c = kick_api::get_channel(&tok)?;
                Ok(KickJob::Channel(renewed.then_some(tok), c))
            })
            .ok();
    }

    fn kick_set_title(&mut self) {
        let (id, sec, mut tok) = (self.settings.kick_app_id.clone(), self.settings.kick_app_secret.clone(), self.kick_tokens());
        let title = self.glass.title_input.trim().to_string();
        self.glass.kick_job = std::thread::Builder::new()
            .name("kick-api".into())
            .spawn(move || {
                let renewed = kick_api::ensure_fresh(&id, &sec, &mut tok)?;
                kick_api::set_title(&tok, &title)?;
                let c = kick_api::get_channel(&tok).unwrap_or(kick_api::Channel { title: title.clone(), ..Default::default() });
                Ok(KickJob::Titled(renewed.then_some(tok), c))
            })
            .ok();
    }

    fn kick_connect(&mut self) {
        let (id, sec) = (self.settings.kick_app_id.clone(), self.settings.kick_app_secret.clone());
        self.glass.kick_job = std::thread::Builder::new()
            .name("kick-api".into())
            .spawn(move || {
                let tok = kick_api::connect(&id, &sec)?;
                let c = kick_api::get_channel(&tok)?;
                Ok(KickJob::Connected(tok, c))
            })
            .ok();
    }

    /// Resultados de la API de Kick (corre en otro hilo para no trabar la ventana).
    pub(super) fn kick_poll(&mut self) {
        if !self.glass.kick_loaded && !self.settings.kick_access.is_empty() && self.glass.kick_job.is_none() {
            self.glass.kick_loaded = true;
            self.kick_load();
        }
        if !self.glass.kick_job.as_ref().is_some_and(|j| j.is_finished()) {
            return;
        }
        let r = self.glass.kick_job.take().unwrap().join();
        let save_tokens = |s: &mut config::Settings, t: &kick_api::Tokens| {
            s.kick_access = t.access.clone();
            s.kick_refresh = t.refresh.clone();
            s.kick_expires = t.expires;
            let _ = s.save();
        };
        match r {
            Ok(Ok(KickJob::Connected(tok, c))) => {
                save_tokens(&mut self.settings, &tok);
                if self.settings.kick_channel.is_empty() && !c.slug.is_empty() {
                    self.settings.kick_channel = c.slug.clone();
                    let _ = self.settings.save();
                }
                self.info(tf!("Conectado a Kick como {}", c.slug));
                self.glass.title_input = c.title.clone();
                self.glass.kick_info = Some(c);
                self.glass.kick_setup = false;
            }
            Ok(Ok(KickJob::Channel(tok, c))) => {
                if let Some(t) = tok {
                    save_tokens(&mut self.settings, &t);
                }
                if self.glass.title_input.is_empty() {
                    self.glass.title_input = c.title.clone();
                }
                self.glass.kick_info = Some(c);
            }
            Ok(Ok(KickJob::Categorized(tok, c))) => {
                if let Some(t) = tok {
                    save_tokens(&mut self.settings, &t);
                }
                self.info(tf!("Categoría cambiada: {}", c.category));
                self.glass.cat_query.clear();
                self.glass.cat_results.clear();
                self.glass.cat_searched.clear();
                self.glass.kick_info = Some(c);
            }
            Ok(Ok(KickJob::Titled(tok, c))) => {
                if let Some(t) = tok {
                    save_tokens(&mut self.settings, &t);
                }
                self.info(tf!("Título cambiado: {}", c.title));
                self.glass.kick_info = Some(c);
            }
            Ok(Err(e)) => self.fail(format!("Kick: {e:#}")),
            Err(_) => self.fail(tr("Kick: se cortó la tarea")),
        }
    }

    /// Ventana para conectar la app de Kick la primera vez.
    pub(super) fn kick_setup_window(&mut self, ctx: &egui::Context) {
        if !self.glass.kick_setup {
            return;
        }
        let t = self.theme;
        let mut open = true;
        let busy = self.glass.kick_job.is_some();
        egui::Window::new(tr("Conectar Kick")).collapsible(false).resizable(false).default_width(470.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).open(&mut open).show(ctx, |ui| {
            ui.label(tr("Para cambiar el título, Kick pide que WALD use una «app» tuya. Se hace una sola vez:"));
            ui.add_space(4.0);
            ui.label(tr("1. Entrá a kick.com → tu perfil → Configuración → Desarrollador → «Crear app»."));
            ui.horizontal(|ui| {
                ui.label(tr("2. En «Redirect URL» poné:"));
                ui.code(kick_api::REDIRECT);
                if ui.small_button(tr("Copiar")).clicked() {
                    ui.ctx().copy_text(kick_api::REDIRECT.into());
                }
            });
            ui.label(tr("3. Marcá los permisos de leer tu usuario, leer el canal y escribir el canal."));
            ui.label(tr("4. Copiá acá el Client ID y el Client Secret que te da Kick:"));
            ui.add_space(4.0);
            egui::Grid::new("kick-app").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label(tr("Client ID"));
                ui.add(egui::TextEdit::singleline(&mut self.settings.kick_app_id).desired_width(300.0));
                ui.end_row();
                ui.label(tr("Client Secret"));
                ui.add(egui::TextEdit::singleline(&mut self.settings.kick_app_secret).password(true).desired_width(300.0));
                ui.end_row();
            });
            ui.label(RichText::new(tr("Se guardan en vivo.ini, en tu PC, igual que tus claves de stream. No los compartas.")).size(12.0).color(t.weak));
            ui.add_space(6.0);
            let ready = !self.settings.kick_app_id.trim().is_empty() && !self.settings.kick_app_secret.trim().is_empty();
            if ui.add_enabled(ready && !busy, egui::Button::new(if busy { tr("Esperando que inicies sesión en Kick…") } else { tr("Conectar (se abre Kick en el navegador)") })).clicked() {
                let _ = self.settings.save();
                self.kick_connect();
            }
        });
        if !open {
            self.glass.kick_setup = false;
        }
    }

    pub(super) fn previews(&mut self, ui: &mut Ui) {
        let t = self.theme;
        self.title_bar(ui);
        let vertical = self.settings.dests.iter().any(|d| d.enabled && d.vertical);
        self.engine.video.vertical.store(vertical, std::sync::atomic::Ordering::Relaxed);
        let narrow = ui.available_width() < 1000.0;
        let bar = if narrow { 86.0 } else { 46.0 };
        let area = ui.available_rect_before_wrap();
        let top = Rect::from_min_max(area.min, Pos2::new(area.max.x, area.max.y - bar));
        let gap = 12.0;
        let (hrect, vrect) = if vertical {
            let k = BASE_W as f32 / BASE_H as f32 + VBASE_W as f32 / VBASE_H as f32;
            let h = top.height().min((top.width() - gap) / k);
            let (wh, wv) = (h * BASE_W as f32 / BASE_H as f32, h * VBASE_W as f32 / VBASE_H as f32);
            let x0 = top.center().x - (wh + gap + wv) / 2.0;
            let y0 = top.center().y - h / 2.0;
            (Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(wh, h)), Some(Rect::from_min_size(Pos2::new(x0 + wh + gap, y0), Vec2::new(wv, h))))
        } else {
            (top, None)
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(hrect), |ui| self.preview(ui));
        if let Some(r) = vrect {
            self.vertical_edit(ui, r);
            let p = ui.painter();
            p.rect_filled(r, rr(6.0), Color32::BLACK);
            if self.engine.video.vpreview.lock().unwrap().is_some() {
                p.image(TextureId::User(2), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            p.rect_stroke(r, rr(6.0), Stroke::new(1.0f32, rgb(config::platform_color("TikTok")).gamma_multiply(0.7)), egui::StrokeKind::Outside);
            // Lugar de las alertas en la vertical (también se arrastran).
            let vs = r.width() / VBASE_W as f32;
            for it in self.col.scene().items.iter().filter(|i| self.col.scene().shown(i) && matches!(i.source, Source::Alerts { .. })) {
                let [x, y, w, h] = it.rect_in(true);
                let ar = Rect::from_min_size(Pos2::new(r.left() + x * vs, r.top() + y * vs), Vec2::new(w * vs, h * vs));
                let c = Color32::from_rgb(83, 252, 24);
                p.rect_filled(ar, rr(4.0), c.gamma_multiply(0.06));
                p.extend(egui::Shape::dashed_line(&[ar.left_top(), ar.right_top(), ar.right_bottom(), ar.left_bottom(), ar.left_top()], Stroke::new(1.2f32, c.gamma_multiply(0.85)), 5.0, 3.0));
            }
            let names: Vec<String> = self.settings.dests.iter().filter(|d| d.enabled && d.vertical).map(|d| d.name.clone()).collect();
            p.text(r.left_top() + Vec2::new(8.0, 8.0), egui::Align2::LEFT_TOP, format!("{} · 9:16", names.join(", ")), FontId::proportional(12.0), Color32::WHITE);
            let hn: Vec<String> = self.settings.dests.iter().filter(|d| d.enabled && !d.vertical).map(|d| d.name.clone()).collect();
            if !hn.is_empty() {
                p.text(hrect.left_top() + Vec2::new(8.0, 8.0), egui::Align2::LEFT_TOP, format!("{} · 16:9", hn.join(", ")), FontId::proportional(12.0), Color32::WHITE);
            }
        }
        // Avisos (clip guardado, micrófono silenciado…) flotando arriba de la vista previa.
        if let Some((m, _, at)) = &self.message {
            if at.elapsed() < Duration::from_secs(5) {
                let p = ui.painter();
                let g = p.layout_no_wrap(m.clone(), FontId::proportional(14.0), Color32::WHITE);
                let r = Rect::from_center_size(Pos2::new(top.center().x, top.top() + 26.0), g.size() + Vec2::new(28.0, 14.0));
                p.rect_filled(r, rr(12.0), Color32::from_rgba_premultiplied(18, 20, 30, 225));
                p.rect_stroke(r, rr(12.0), Stroke::new(1.0f32, t.accent.gamma_multiply(0.6)), egui::StrokeKind::Inside);
                p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
            }
        }
        let bar_rect = Rect::from_min_max(Pos2::new(area.min.x, area.max.y - bar + 6.0), area.max);
        let live = self.engine.is_live();
        if narrow {
            // Ventana chica: destinos arriba y controles abajo, sin pisarse.
            let mid = bar_rect.top() + (bar_rect.height() - 6.0) / 2.0;
            let r1 = Rect::from_min_max(bar_rect.min, Pos2::new(bar_rect.max.x, mid));
            let r2 = Rect::from_min_max(Pos2::new(bar_rect.min.x, mid + 6.0), bar_rect.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(r1).layout(Layout::left_to_right(Align::Center)), |ui| {
                self.live_on_strip(ui, live);
                if live {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.health_pill(ui));
                }
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(r2).layout(Layout::right_to_left(Align::Center)), |ui| {
                self.controls_strip(ui, live);
            });
        } else {
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar_rect).layout(Layout::left_to_right(Align::Center)), |ui| {
                self.live_on_strip(ui, live);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.controls_strip(ui, live);
                    if live {
                        self.health_pill(ui);
                    }
                    // En el dashboard estos números van en la barra de abajo.
                    if self.settings.layout != 3 {
                        let st = &self.stats;
                        let fps = if st.live || st.recording { st.fps } else { st.canvas_fps };
                        if ui.available_width() > 250.0 {
                            ui.label(RichText::new(tf!("CPU {}%  ·  {} fps  ·  {} MB", format!("{:.1}", st.cpu), self.fps_text(fps), format!("{:.0}", st.working_set_mb))).size(12.0).color(self.theme.weak)).on_hover_text(self.fps_hover());
                        }
                    }
                });
            });
        }
    }

    /// «LIVE ON»: los destinos, cada uno con su logo, para prender o apagar.
    pub(super) fn live_on_strip(&mut self, ui: &mut Ui, live: bool) {
        let t = self.theme;
        ui.label(RichText::new(tr("LIVE ON")).size(12.0).strong().color(t.weak));
        let mut changed = false;
        for d in self.settings.dests.iter_mut() {
            let pname = if d.platform.is_empty() { d.name.clone() } else { d.platform.clone() };
            let c = rgb(config::platform_color(&pname));
            let label = format!("{}{}", if d.name.is_empty() { "destino" } else { &d.name }, if d.vertical { "  9:16" } else { "" });
            let fg = if d.enabled { Color32::BLACK } else { t.weak };
            let text = RichText::new(label).strong().color(fg);
            // Solo el logo; el nombre aparece al pasar el mouse.
            let b = match logo_img(ui.ctx(), &pname, 17.0, if d.enabled { fg } else { c }) {
                Some(img) => egui::Button::image(img),
                None => egui::Button::new(text),
            }
                .fill(if d.enabled { c } else { t.widget })
                .corner_radius(rr(14.0))
                .min_size(Vec2::new(40.0, 28.0));
            let name = if d.name.is_empty() { pname.clone() } else { d.name.clone() };
            let state = if d.enabled { "prendido" } else { tr("apagado (tocá para prenderlo)") };
            let r = ui.add_enabled(!live, b).on_hover_text(format!("{name} · {} · {state}", if d.vertical { tr("vertical 9:16") } else { tr("horizontal 16:9") })).on_disabled_hover_text(tr("Se cambia cuando no estás en vivo"));
            if r.clicked() {
                d.enabled = !d.enabled;
                changed = true;
            }
            r.context_menu(|ui| {
                if ui.checkbox(&mut d.vertical, tr("Vertical (9:16)")).changed() {
                    changed = true;
                }
            });
        }
        if changed {
            let _ = self.settings.save();
        }
        if ui.add(egui::Button::new(RichText::new("+").size(16.0)).corner_radius(rr(14.0)).min_size(Vec2::new(28.0, 28.0))).on_hover_text(tr("Agregar destino (Kick, TikTok, YouTube…)")).clicked() {
            self.open_settings(0);
        }
    }

    /// Salir en vivo, grabar, clip, repetición y optimizar (de derecha a izquierda).
    pub(super) fn controls_strip(&mut self, ui: &mut Ui, live: bool) {
        let t = self.theme;
        let rec = self.engine.is_recording();
        let text = if live { tf!("⏱ {}   Terminar", fmt_time(self.stats.elapsed)) } else { tr("Salir en vivo").to_string() };
        let b = egui::Button::new(RichText::new(text).size(15.0).strong().color(if live { Color32::WHITE } else { Color32::from_rgb(14, 16, 30) }))
            .fill(if live { t.live } else { t.accent })
            .corner_radius(rr(14.0))
            .min_size(Vec2::new(150.0, 32.0));
        if ui.add(b).clicked() {
            self.toggle_stream();
        }
        let rtext = if rec { format!("⏹ {}", fmt_time(self.stats.rec_elapsed)) } else { tr("⏺ Grabar").to_string() };
        if ui.add(egui::Button::new(RichText::new(rtext).color(if rec { t.live } else { t.text })).corner_radius(rr(14.0)).min_size(Vec2::new(0.0, 32.0))).clicked() {
            self.toggle_record();
        }
        let on = self.engine.is_replay_on();
        let key = self.settings.hotkeys.iter().find(|h| h.0 == "guardar_repeticion").map(|h| h.1.clone()).unwrap_or_default();
        // Siempre a la vista: guarda los últimos N segundos (si la repetición estaba
        // apagada, la prende y desde ese momento empieza a juntar).
        let secs = self.settings.replay_secs;
        let tip = tf!("Guarda lo que acaba de pasar ({}) como MP4 en la carpeta «{}»{}{}", dur(secs), super::folder_name(&self.settings.clips_folder()), if key.is_empty() { String::new() } else { tf!(". Atajo: {}", key) }, if on { "" } else { tr(". Ahora la repetición está apagada: el primer clic la prende") });
        let b = egui::Button::new(RichText::new(tf!("💾 Guardar {}", dur(secs))).strong().color(if on { Color32::from_rgb(14, 16, 30) } else { t.text }))
            .fill(if on { Color32::from_rgb(120, 220, 160) } else { t.widget })
            .corner_radius(rr(14.0))
            .min_size(Vec2::new(0.0, 32.0));
        let r = ui.add(b).on_hover_text(tf!("{}\nClic derecho: abrir la carpeta de clips", tip));
        if r.clicked() {
            self.save_clip();
        }
        r.context_menu(|ui| {
            if ui.button(tr("📂  Abrir la carpeta de clips")).clicked() {
                self.open_folder(self.settings.clips_folder());
                ui.close_menu();
            }
            self.clip_length_menu(ui);
        });
        let b = egui::Button::new(RichText::new(if on { tr("⟲ Repetición: sí") } else { tr("⟲ Repetición: no") }).color(if on { t.accent } else { t.weak }))
            .fill(if on { t.accent.gamma_multiply(0.18) } else { t.widget })
            .corner_radius(rr(14.0))
            .min_size(Vec2::new(0.0, 32.0));
        if ui.add(b).on_hover_text(tf!("Guardar lo último ({}) cuando quieras", dur(self.settings.replay_secs))).clicked() {
            self.toggle_replay();
        }
        let full = ui.available_width() > 420.0;
        if !crate::tienda::is_store() {
            self.vcam_button(ui, Vec2::new(0.0, 32.0), full);
        }
        let busy = self.glass.optim_all.is_some();
        // Si no entra al lado de los destinos, queda solo el rayo.
        let full = ui.available_width() > 150.0;
        let label = match (busy, full) {
            (true, true) => tr("⚡ Optimizando…"),
            (false, true) => tr("⚡ Optimizar PC"),
            _ => "⚡",
        };
        let b = egui::Button::new(RichText::new(label).color(Color32::from_rgb(255, 214, 90)))
            .fill(Color32::from_rgba_premultiplied(60, 48, 10, 90))
            .corner_radius(rr(14.0))
            .min_size(Vec2::new(0.0, 32.0));
        let tip = tr("Un clic: plan Alto rendimiento, Modo Juego, sin grabación de fondo de Xbox y juegos en ventana optimizados. Después te muestra qué programas conviene cerrar y a cuántos FPS limitar el juego. Todo se puede deshacer");
        if ui.add_enabled(!busy, b).on_hover_text(tip).clicked() {
            self.glass.optim_all = std::thread::Builder::new().name("optimizar".into()).spawn(optim::optimize_all).ok();
        }
    }

    /// La vista vertical se acomoda sola, pero cada elemento se puede mover (arrastrando)
    /// y agrandar o achicar (con la ruedita) sin tocar la horizontal.
    pub(super) fn vertical_edit(&mut self, ui: &mut Ui, r: Rect) {
        let t = self.theme;
        let scale = r.width() / VBASE_W as f32;
        let resp = ui.interact(r, Id::new("vista-vertical"), Sense::click_and_drag());
        let hit = |me: &Self, p: Pos2| -> Option<u64> {
            let scene = me.col.scene();
            scene.items.iter().filter(|i| scene.shown(i) && !i.locked).find(|i| {
                let [x, y, w, h] = i.rect_in(true);
                Rect::from_min_size(Pos2::new(r.left() + x * scale, r.top() + y * scale), Vec2::new(w * scale, h * scale)).contains(p)
            }).map(|i| i.id)
        };
        let mut changed = false;
        if resp.drag_started() {
            // Se agarra lo que estaba donde se apretó el botón.
            let origin = ui.input(|i| i.pointer.press_origin());
            self.glass.vdrag = origin.or(resp.interact_pointer_pos()).and_then(|p| hit(self, p));
            if let (Some(id), Some(o), Some(now)) = (self.glass.vdrag, origin, resp.interact_pointer_pos()) {
                self.selected = Some(id);
                // Lo que ya se movió antes de que empezara el arrastre.
                let d = (now - o) / scale - resp.drag_delta() / scale;
                if let Some(it) = self.item_mut(id) {
                    let [x, y, w, h] = it.rect_in(true);
                    it.vrect = Some([x + d.x, y + d.y, w, h]);
                    changed = true;
                }
            }
        }
        if resp.dragged() {
            if let Some(id) = self.glass.vdrag {
                let d = resp.drag_delta() / scale;
                if let Some(it) = self.item_mut(id) {
                    let [x, y, w, h] = it.rect_in(true);
                    it.vrect = Some([x + d.x, y + d.y, w, h]);
                    changed = true;
                }
            }
        }
        if resp.drag_stopped() {
            self.glass.vdrag = None;
        }
        if resp.clicked() {
            self.selected = resp.interact_pointer_pos().and_then(|p| hit(self, p));
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll != 0.0 {
                if let Some(id) = ui.input(|i| i.pointer.hover_pos()).and_then(|p| hit(self, p)) {
                    let k = (1.0 + scroll * 0.0015).clamp(0.8, 1.25);
                    if let Some(it) = self.item_mut(id) {
                        let [x, y, w, h] = it.rect_in(true);
                        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                        let (nw, nh) = (w * k, h * k);
                        it.vrect = Some([cx - nw / 2.0, cy - nh / 2.0, nw, nh]);
                        changed = true;
                    }
                }
            }
        }
        let sel = self.selected;
        resp.context_menu(|ui| {
            if let Some(id) = sel {
                if ui.button(tr("Volver a la posición automática")).clicked() {
                    if let Some(it) = self.item_mut(id) {
                        it.vrect = None;
                        changed = true;
                    }
                    ui.close_menu();
                }
            }
            if ui.button(tr("Acomodar todo automáticamente")).clicked() {
                for it in self.col.scene_mut().items.iter_mut() {
                    it.vrect = None;
                }
                changed = true;
                ui.close_menu();
            }
        });
        if let Some(it) = sel.and_then(|id| self.item(id)) {
            let [x, y, w, h] = it.rect_in(true);
            let sr = Rect::from_min_size(Pos2::new(r.left() + x * scale, r.top() + y * scale), Vec2::new(w * scale, h * scale));
            ui.painter_at(r).rect_stroke(sr, rr(0.0), Stroke::new(1.5f32, t.accent), egui::StrokeKind::Inside);
        }
        if resp.hovered() && self.glass.vdrag.is_none() {
            resp.on_hover_text(tr("Arrastrá para mover · ruedita para agrandar o achicar · clic derecho para volver a lo automático"));
        }
        if changed {
            self.changed();
        }
    }

    // ----- Ecualizador del micrófono -----

    pub(super) fn eq_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let mics: Vec<(u64, String, String)> = self
            .col
            .audio
            .iter()
            .filter_map(|a| if let AudioKind::Mic { device } = &a.kind { Some((a.id, a.name.clone(), device.clone())) } else { None })
            .collect();
        if mics.is_empty() {
            ui.label(RichText::new(tr("No hay micrófono en el audio.")).color(t.weak));
            if ui.button(tr("🎤  Agregar micrófono")).clicked() {
                self.col.audio.push(scene::AudioSource { id: scene::new_id(), name: tr("Micrófono").into(), kind: AudioKind::Mic { device: String::new() }, volume: 1.0, muted: false, fx: scene::AudioFx::voice(), capture_card: false, listen: true });
                self.changed();
            }
            return;
        }
        // Qué micrófono se está ajustando (si hay más de uno) y qué dispositivo usa.
        let sel = self.glass.eq_mic.filter(|id| mics.iter().any(|m| m.0 == *id)).unwrap_or(mics[0].0);
        self.glass.eq_mic = Some(sel);
        let (sel_name, sel_dev) = mics.iter().find(|m| m.0 == sel).map(|m| (m.1.clone(), m.2.clone())).unwrap();
        let mut pick = None;
        ui.horizontal(|ui| {
            if mics.len() > 1 {
                egui::ComboBox::from_id_salt("eq-cual").selected_text(sel_name.clone()).width(110.0).show_ui(ui, |ui| {
                    for m in &mics {
                        if ui.selectable_label(m.0 == sel, &m.1).clicked() {
                            self.glass.eq_mic = Some(m.0);
                        }
                    }
                });
            }
            let dev_name = self.mic_name(&sel_dev);
            let short: String = if dev_name.chars().count() > 34 { dev_name.chars().take(33).chain(Some('…')).collect() } else { dev_name.clone() };
            ui.menu_button(format!("🎤  {short}  ⏷"), |ui| {
                ui.label(RichText::new(tr("Qué micrófono usar")).size(12.0).color(t.weak));
                pick = self.mic_menu(ui, Some(&sel_dev));
            })
            .response
            .on_hover_text(tf!("Micrófono: {}\nTocá para elegir otro", dev_name));
            if self.col.audio.iter().any(|a| a.id == sel && Self::can_tune(a)) && ui.button(tr("Ajustar solo")).on_hover_text(tr("Hablás unos segundos y WALD deja tu voz al volumen justo")).clicked() {
                self.open_mic_tune(sel);
            }
        });
        if let Some(d) = pick {
            self.set_mic_device(sel, d);
        }
        let Some(idx) = self.col.audio.iter().position(|a| a.id == sel) else { return };
        let mut fxc = self.col.audio[idx].fx.clone();
        ui.horizontal(|ui| {
            ui.toggle_value(&mut fxc.denoise, tr("Supresión de ruido")).on_hover_text(tr("Saca el ruido de fondo (ventilador, teclado, calle) con una red neuronal liviana"));
            ui.toggle_value(&mut fxc.gate, tr("Compuerta")).on_hover_text(tr("Silencia el micrófono cuando no hablás"));
            if fxc.gate {
                ui.add(egui::Slider::new(&mut fxc.gate_db, -70.0..=-20.0).suffix(" dB").show_value(true)).on_hover_text(tr("Umbral: más alto corta más"));
            }
        });
        if fxc.gain_db != 0.0 {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Ganancia")).size(12.0).color(t.weak));
                ui.add(egui::Slider::new(&mut fxc.gain_db, crate::mic::GAIN).step_by(0.5).suffix(" dB")).on_hover_text(tr("Cuánto sube o baja el micrófono antes de los efectos"));
            });
        }
        ui.add_space(4.0);
        let size = Vec2::new(ui.available_width(), (ui.available_height() - 28.0).max(60.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, rr(10.0), Color32::from_rgba_premultiplied(0, 0, 0, 70));
        let fx_of = |x: f32| 20.0 * 1000f32.powf((x - rect.left()) / rect.width());
        let x_of = |f: f32| rect.left() + (f / 20.0).log10() / 3.0 * rect.width();
        let y_of = |db: f32| rect.center().y - db / 15.0 * rect.height() / 2.0;
        for db in [-12.0, -6.0, 0.0, 6.0, 12.0] {
            let y = y_of(db);
            p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0f32, Color32::from_rgba_premultiplied(40, 40, 46, if db == 0.0 { 60 } else { 30 })));
        }
        for f in [100.0, 1000.0, 10000.0] {
            let x = x_of(f);
            p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0f32, Color32::from_rgba_premultiplied(30, 30, 36, 30)));
            p.text(Pos2::new(x + 3.0, rect.bottom() - 3.0), egui::Align2::LEFT_BOTTOM, if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") }, FontId::proportional(10.0), t.weak);
        }
        let pts: Vec<Pos2> = (0..=120).map(|i| {
            let x = rect.left() + rect.width() * i as f32 / 120.0;
            Pos2::new(x, y_of(fx::curve_db(&fxc.eq, fx_of(x)).clamp(-15.0, 15.0)))
        }).collect();
        p.add(egui::Shape::line(pts, Stroke::new(2.0f32, t.accent)));
        // Puntos de cada banda: se arrastran para arriba o abajo.
        for b in 0..5 {
            let c = Pos2::new(x_of(fx::BANDS[b]), y_of(fxc.eq[b]));
            let r = ui.interact(Rect::from_center_size(c, Vec2::splat(22.0)), Id::new(("eq", b)), Sense::drag());
            if r.dragged() {
                fxc.eq[b] = (fxc.eq[b] - r.drag_delta().y / (rect.height() / 2.0) * 15.0).clamp(-12.0, 12.0);
            }
            if r.double_clicked() {
                fxc.eq[b] = 0.0;
            }
            let hot = r.hovered() || r.dragged();
            if hot {
                p.text(Pos2::new(c.x.clamp(rect.left() + 50.0, rect.right() - 50.0), rect.top() + 4.0), egui::Align2::CENTER_TOP, format!("{} {:+.1} dB", fx::BAND_NAMES[b], fxc.eq[b]), FontId::proportional(12.0), Color32::WHITE);
            }
            p.circle_filled(c, if hot { 7.0 } else { 5.5 }, if hot { Color32::WHITE } else { t.accent });
            let r = r.on_hover_text(tf!("{}: {} dB (doble clic: 0)", fx::BAND_NAMES[b], format!("{:+.1}", fxc.eq[b])));
            let _ = r;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Arrastrá los puntos")).size(11.5).color(t.weak));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(tr("Plano")).clicked() {
                    fxc.eq = [0.0; 5];
                }
                if ui.small_button(tr("Voz")).on_hover_text(tr("Menos graves que retumban, más claridad")).clicked() {
                    fxc.eq = scene::AudioFx::voice().eq;
                }
            });
        });
        if fxc != self.col.audio[idx].fx {
            self.col.audio[idx].fx = fxc;
            self.changed();
        }
    }

    // ----- Ajustes rápidos, optimización y atajos -----

    pub(super) fn adjust_card(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (i, n) in [tr("Rápidos"), tr("Optimizar PC"), tr("Atajos")].iter().enumerate() {
                ui.selectable_value(&mut self.glass.adj_tab, i as u8, *n);
            }
            if ui.selectable_label(false, tr("Más…")).on_hover_text(tr("Destinos, video y apariencia")).clicked() {
                self.open_settings(0);
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("ajustes").auto_shrink([false, false]).show(ui, |ui| match self.glass.adj_tab {
            1 => self.optim_tab(ui),
            2 => self.hotkeys_tab(ui),
            _ => self.quick_tab(ui),
        });
    }

    pub(super) fn quick_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let busy = self.engine.is_live() || self.engine.is_recording() || self.engine.is_replay_on();
        let mut save = false;
        egui::Grid::new("rapidos").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(tr("Calidad horizontal"));
            ui.add_enabled_ui(!busy, |ui| {
                save |= ui.add(egui::Slider::new(&mut self.settings.kbps, 2500..=12000).suffix(" kbps").step_by(500.0)).changed();
            });
            ui.end_row();
            ui.label(tr("Calidad vertical"));
            ui.add_enabled_ui(!busy, |ui| {
                save |= ui.add(egui::Slider::new(&mut self.settings.vkbps, 2000..=10000).suffix(" kbps").step_by(500.0)).changed();
            });
            ui.end_row();
            ui.label(tr("Cuadros por segundo"));
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal(|ui| {
                    save |= ui.add(egui::Slider::new(&mut self.settings.fps, crate::config::MIN_FPS..=crate::config::MAX_FPS).suffix(" fps")).changed();
                    for f in [30, 60] {
                        if ui.selectable_label(self.settings.fps == f, format!("{f}")).clicked() {
                            self.settings.fps = f;
                            save = true;
                        }
                    }
                });
            });
            ui.end_row();
            ui.label(tr("Transición de escenas"));
            if ui.add(egui::Slider::new(&mut self.settings.transition_ms, 0..=1000).suffix(" ms").step_by(50.0)).on_hover_text(tr("0 = corte directo")).changed() {
                self.engine.video.transition_ms.store(self.settings.transition_ms, std::sync::atomic::Ordering::Relaxed);
                save = true;
            }
            ui.end_row();
            ui.label(tr("Duración de los clips"));
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let mut secs = self.settings.replay_secs;
                    for s in CLIP_SECS {
                        ui.selectable_value(&mut secs, s, dur(s));
                    }
                    ui.add(egui::DragValue::new(&mut secs).range(10..=crate::config::MAX_REPLAY).suffix(" s").speed(1)).on_hover_text(tr("O poné la tuya: de 10 segundos a 3 minutos"));
                    if secs != self.settings.replay_secs {
                        self.settings.replay_secs = secs;
                        self.engine.set_replay_secs(secs);
                        save = true;
                    }
                });
                let s = &self.settings;
                let kbps = s.kbps + 160 + if s.clip_vertical { crate::engine::clip_kbps(s.fps) + 160 } else { 0 };
                ui.label(RichText::new(tf!("Con la repetición prendida usa hasta {} MB de memoria", kbps as u64 * s.replay_secs as u64 / 8000)).size(12.0).color(t.weak));
            });
            ui.end_row();
            ui.label("");
            save |= ui.checkbox(&mut self.settings.replay_auto, tr("Prender la repetición al abrir WALD")).changed();
            ui.end_row();
            ui.label(tr("Clip vertical"));
            if ui
                .checkbox(&mut self.settings.clip_vertical, tr("Guardar cada clip también en vertical (el medio de la pantalla, para TikTok)"))
                .on_hover_text(tr("Usa un encoder más, chico (720x1280), solo mientras la repetición está prendida"))
                .changed()
            {
                save = true;
                // Si la repetición está prendida, se reinicia para sumar o sacar el vertical.
                if self.engine.is_replay_on() {
                    let _ = self.engine.stop_replay();
                    if let Err(e) = self.engine.start_replay(&self.settings) {
                        self.fail(tf!("No se pudo prender la repetición: {}", format!("{:#}", e)));
                    }
                }
            }
            ui.end_row();
            ui.label(tr("Carpeta de las grabaciones"));
            ui.add_enabled_ui(!self.engine.is_recording(), |ui| {
                ui.vertical(|ui| save |= folder_row(ui, self.hwnd, &self.settings.recs_folder(), &mut self.settings.recs_dir, tr("Volver a «grabaciones»")));
            });
            ui.end_row();
            ui.label(tr("Carpeta de los clips"));
            ui.vertical(|ui| {
                save |= folder_row(ui, self.hwnd, &self.settings.clips_folder(), &mut self.settings.clips_dir, tr("Usar la de las grabaciones"));
            });
            ui.end_row();
            ui.label(tr("Formato al grabar"));
            ui.add_enabled_ui(!self.engine.is_recording(), |ui| {
                let formats = crate::config::REC_FORMATS;
                let shown = formats.iter().find(|(f, _)| *f == self.settings.rec_format).unwrap_or(&formats[0]).1;
                egui::ComboBox::from_id_salt("formato").selected_text(tr(shown)).width(360.0).show_ui(ui, |ui| {
                    for (f, name) in formats {
                        if ui.selectable_label(self.settings.rec_format == *f, tr(name)).clicked() {
                            self.settings.rec_format = f.to_string();
                            save = true;
                        }
                    }
                });
            });
            ui.end_row();
            ui.label(tr("Pistas de audio"));
            ui.vertical(|ui| {
                let recording = self.engine.is_recording();
                ui.add_enabled_ui(!recording, |ui| {
                    save |= ui.checkbox(&mut self.settings.split_tracks, tr("Al grabar, guardar también cada audio por separado (para editar)")).changed();
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(tr("Además del video, guarda un .wav por cada audio (micrófono, juego, Discord…) que empieza justo con el video. Ocupa unos 700 MB por hora por cada audio. Solo en las grabaciones, no en el vivo."))
                            .size(12.0)
                            .color(t.weak),
                    )
                    .wrap(),
                );
            });
            ui.end_row();
        });
        if busy {
            ui.label(RichText::new(tr("La calidad y los fps se cambian cuando no estás en vivo, grabando ni con la repetición prendida.")).size(12.0).color(t.weak));
        }
        if save {
            let _ = self.settings.save();
        }
    }

    pub(super) fn optim_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.label(RichText::new(tr("Revisa tu PC y te propone cambios seguros para que el juego y el stream vayan mejor. No se aplica nada sin que toques el botón, y todo se puede deshacer.")).size(12.5).color(t.weak));
        ui.horizontal(|ui| {
            let all = self.glass.optim_all.is_some();
            if ui.add_enabled(!all, egui::Button::new(RichText::new(if all { tr("⚡ Optimizando…") } else { tr("⚡ Optimizar todo") }).strong())).on_hover_text(tr("Aplica de una todos los cambios seguros")).clicked() {
                self.glass.optim_all = std::thread::Builder::new().name("optimizar".into()).spawn(optim::optimize_all).ok();
            }
            let running = self.glass.optim_job.is_some();
            if ui.add_enabled(!running, egui::Button::new(if running { tr("Analizando…") } else { tr("🔍 Analizar mi PC") })).clicked() {
                self.glass.optim_job = std::thread::Builder::new().name("optimizacion".into()).spawn(optim::analyze).ok();
            }
            if optim::can_undo() && ui.button(tr("↶ Deshacer cambios")).on_hover_text(tr("Vuelve todo a como estaba antes de optimizar")).clicked() {
                match optim::undo_all() {
                    Ok(m) => self.info(m),
                    Err(e) => self.fail(tf!("No se pudo deshacer: {}", format!("{:#}", e))),
                }
                self.glass.optim_job = std::thread::Builder::new().name("optimizacion".into()).spawn(optim::analyze).ok();
            }
        });
        let Some(rep) = self.glass.optim.clone() else { return };
        ui.add_space(4.0);
        let mut reanalyze = false;
        for c in &rep.checks {
            ui.horizontal(|ui| {
                let (icon, col) = match c.state {
                    optim::State::Good => ("✔", Color32::from_rgb(90, 220, 130)),
                    optim::State::Improve => ("▲", Color32::from_rgb(240, 196, 70)),
                    optim::State::Info => ("ℹ", t.accent),
                };
                ui.label(RichText::new(icon).color(col));
                ui.vertical(|ui| {
                    ui.label(RichText::new(&c.title).strong());
                    ui.label(RichText::new(&c.detail).size(12.0).color(t.weak));
                    if let Some(a) = &c.action {
                        if ui.small_button(a).clicked() {
                            match optim::apply(c.id) {
                                Ok(m) => self.info(m),
                                Err(e) => self.fail(tf!("No se pudo aplicar: {}", format!("{:#}", e))),
                            }
                            reanalyze = true;
                        }
                    }
                });
            });
        }
        if !rep.heavy.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(tr("Programas que más consumen ahora")).strong());
            egui::Grid::new("pesados").num_columns(4).spacing([10.0, 4.0]).show(ui, |ui| {
                for h in &rep.heavy {
                    ui.label(&h.name);
                    ui.label(RichText::new(tf!("{} % CPU", format!("{:.0}", h.cpu))).color(t.weak));
                    ui.label(RichText::new(format!("{:.0} MB", h.ram_mb)).color(t.weak));
                    if h.has_window {
                        if self.glass.confirm_close.as_deref() == Some(h.name.as_str()) {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(tr("¿Cerrarlo?")).color(t.live));
                                if ui.small_button(tr("Sí")).clicked() {
                                    match optim::close_program(&h.name) {
                                        Ok(_) => self.info(tf!("Se le pidió a {} que se cierre", h.name)),
                                        Err(e) => self.fail(format!("{e:#}")),
                                    }
                                    self.glass.confirm_close = None;
                                    reanalyze = true;
                                }
                                if ui.small_button(tr("No")).clicked() {
                                    self.glass.confirm_close = None;
                                }
                            });
                        } else if ui.small_button(tr("Cerrar")).on_hover_text(tr("Le pide que se cierre, como apretar la X (puede preguntarte si guardás)")).clicked() {
                            self.glass.confirm_close = Some(h.name.clone());
                        }
                    } else {
                        ui.label(RichText::new(tr("en segundo plano")).size(11.0).color(t.weak));
                    }
                    ui.end_row();
                }
            });
        }
        if reanalyze {
            self.glass.optim_job = std::thread::Builder::new().name("optimizacion".into()).spawn(optim::analyze).ok();
        }
    }

    pub(super) fn hotkeys_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.label(RichText::new(tr("Funcionan aunque estés dentro del juego. Tocá un atajo y apretá la combinación nueva (Esc cancela).")).size(12.5).color(t.weak));
        // Captura de la combinación nueva.
        if let Some(i) = self.glass.capture_hotkey {
            self.glass.capture_seen = Some(Instant::now());
            if let Some((m, vk)) = self.glass.captured.take() {
                const ESC: u32 = 0x1b;
                match host::combo_text(m, vk) {
                    _ if vk == ESC => self.glass.capture_hotkey = None,
                    Ok(text) => {
                        for (n, h) in self.settings.hotkeys.iter_mut().enumerate() {
                            if n == i {
                                h.1 = text.clone();
                            } else if h.1 == text {
                                h.1.clear(); // una combinación hace una sola cosa
                            }
                        }
                        self.glass.capture_hotkey = None;
                        let _ = self.settings.save();
                    }
                    Err(host::BadKey::Alone) => self.glass.hotkey_hint = "Esa tecla sola dejaría de andar en los demás programas. Sumale Ctrl o Alt.",
                    Err(host::BadKey::Unknown) => self.glass.hotkey_hint = "Esa tecla no se puede usar en un atajo. Probá con otra.",
                }
            }
            if self.glass.capture_hotkey.is_none() {
                self.glass.hotkey_hint = "";
            }
        }
        let mut clear = None;
        egui::Grid::new("atajos").num_columns(3).spacing([10.0, 5.0]).show(ui, |ui| {
            for (i, (action, combo)) in self.settings.hotkeys.iter().enumerate() {
                let name = config::HOTKEY_ACTIONS.iter().find(|a| a.0 == action).map_or(action.as_str(), |a| tr(a.1));
                ui.label(name);
                let capturing = self.glass.capture_hotkey == Some(i);
                let held = if capturing { host::mods_text(ui.input(|i| i.modifiers)) } else { String::new() };
                let text = if !held.is_empty() { held + "…" } else if capturing { tr("Apretá la combinación…").to_string() } else if combo.is_empty() { tr("Sin atajo").to_string() } else { combo.clone() };
                if ui.add(egui::Button::new(RichText::new(text).color(if capturing { t.accent } else { t.text })).min_size(Vec2::new(150.0, 24.0))).clicked() {
                    self.glass.capture_hotkey = Some(i);
                    self.glass.capture_seen = Some(Instant::now());
                    self.glass.hotkey_hint = "";
                }
                if !combo.is_empty() && ui.small_button("✕").on_hover_text(tr("Quitar atajo")).clicked() {
                    clear = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = clear {
            self.settings.hotkeys[i].1.clear();
            let _ = self.settings.save();
        }
        if !self.glass.hotkey_hint.is_empty() {
            ui.label(RichText::new(format!("⚠ {}", tr(self.glass.hotkey_hint))).size(12.0).color(Color32::from_rgb(240, 196, 70)));
        }
        for e in &self.glass.hotkey_errors {
            ui.label(RichText::new(format!("⚠ {e}")).size(12.0).color(Color32::from_rgb(240, 196, 70)));
        }
    }
}

/// Una carpeta que se puede elegir: la muestra, la abre y la cambia. Devuelve si cambió.
fn folder_row(ui: &mut Ui, hwnd: windows::Win32::Foundation::HWND, folder: &std::path::Path, chosen: &mut String, back: &str) -> bool {
    let mut changed = false;
    ui.label(RichText::new(folder.display().to_string()).monospace().size(12.0));
    ui.horizontal(|ui| {
        if ui.button(tr("📂  Abrir")).clicked() {
            let _ = std::fs::create_dir_all(folder);
            crate::kick_api::open_browser(&folder.to_string_lossy());
        }
        if ui.button(tr("Cambiar…")).clicked() {
            if let Some(p) = crate::host::pick_folder(hwnd, &folder.to_string_lossy()) {
                *chosen = p;
                changed = true;
            }
        }
        if !chosen.is_empty() && ui.button(back).clicked() {
            chosen.clear();
            changed = true;
        }
    });
    changed
}
