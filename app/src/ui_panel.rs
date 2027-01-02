//! El dashboard de WALD: arriba la escena, el título y los botones de vista; al medio las vistas
//! horizontal y vertical; abajo escenas, fuentes, audio, destinos y controles; y una barra de
//! estado. Todo en vidrio. Con la ventana chica, las columnas de abajo pasan a pestañas.
use crate::i18n::tr;
use super::glass::{edge, logo_img, rgb, CHAT_PLATFORMS};
use super::*;
use crate::scene::{VBASE_H, VBASE_W};

#[derive(Default)]
pub(super) struct PanelState {
    /// Vista horizontal oculta (por el botón de arriba).
    hide_h: bool,
    /// Vista vertical: 0 = sola (si hay un destino vertical), 1 = siempre, 2 = oculta.
    v_mode: u8,
    /// Chat abierto a la derecha.
    chat: bool,
    /// Pestaña de abajo cuando la ventana es angosta.
    tab: u8,
}

/// Ancho desde el que entran las cinco columnas de abajo.
const WIDE: f32 = 960.0;

impl Vivo {
    pub(super) fn layout_panel(&mut self, ctx: &egui::Context) {
        self.optim_window(ctx);
        self.kick_setup_window(ctx);
        self.plugins_window(ctx);
        self.kick_poll();
        self.live_poll();
        let t = self.theme;
        let clear = egui::Frame::default().fill(Color32::TRANSPARENT);
        egui::TopBottomPanel::top("dash-arriba")
            .exact_height(50.0)
            .frame(clear.inner_margin(egui::Margin { left: 16, right: 12, top: 8, bottom: 6 }))
            .show(ctx, |ui| self.dash_top(ui));
        egui::TopBottomPanel::bottom("dash-estado")
            .exact_height(28.0)
            .frame(clear.fill(t.panel).inner_margin(egui::Margin { left: 14, right: 14, top: 4, bottom: 4 }))
            .show(ctx, |ui| self.dash_status(ui));
        egui::TopBottomPanel::bottom("dash-abajo")
            .resizable(true)
            .default_height((ctx.screen_rect().height() * 0.36).clamp(230.0, 318.0))
            .height_range(230.0..=520.0)
            .frame(clear.fill(t.panel).stroke(edge()).inner_margin(egui::Margin { left: 0, right: 0, top: 10, bottom: 8 }))
            .show(ctx, |ui| self.dash_bottom(ui));
        if self.panel.chat {
            egui::SidePanel::right("dash-chat")
                .resizable(true)
                .default_width(320.0)
                .width_range(250.0..=560.0)
                .frame(clear.inner_margin(egui::Margin { left: 4, right: 10, top: 4, bottom: 10 }))
                .show(ctx, |ui| {
                    egui::Frame::default().fill(t.panel).stroke(edge()).corner_radius(rr(14.0)).inner_margin(10.0).show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        self.chat_tab(ui);
                    });
                });
        }
        egui::CentralPanel::default().frame(clear.inner_margin(egui::Margin { left: 16, right: 16, top: 4, bottom: 12 })).show(ctx, |ui| self.dash_previews(ui));
    }

    // ----- Barra de arriba -----

    fn dash_top(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new("WALD").size(17.0).strong().color(t.text));
            ui.label(RichText::new("/").size(15.0).color(t.weak));
            ui.label(RichText::new(short(&self.col.scene().name, 22)).size(15.0).color(t.weak));
            ui.add_space(18.0);
            // Lo de la derecha ocupa ~430 px; el título y la categoría usan lo que queda. Si no les alcanza,
            // los botones de la derecha van sin nombre (queda en la ayuda de cada uno).
            let roomy = ui.available_width() > 440.0 + 430.0;
            let w = (ui.available_width() - if roomy { 440.0 } else { 260.0 }).max(0.0);
            let name = |s: &'static str| if roomy { s } else { s.split(' ').next().unwrap_or(s) };
            if w > 370.0 {
                let r = Rect::from_min_size(ui.cursor().min, Vec2::new(w, ui.available_height()));
                ui.scope_builder(egui::UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    self.title_bar(ui);
                });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Ajustes bien visible: botón con fondo, ícono grande y nombre.
                let gear = egui::Button::new(RichText::new("⚙").size(22.0).color(t.text)).fill(t.widget).corner_radius(rr(9.0)).min_size(Vec2::new(40.0, 34.0));
                if ui.add(gear).on_hover_text(tr("Ajustes: destinos, video, micrófono, alertas, apariencia, plugins, optimizar la PC y atajos")).clicked() {
                    self.open_settings(0);
                }
                // Corazoncito chiquito y apagado: abre Ajustes → Apoyar WALD. No titila ni salta solo.
                let heart = egui::Button::new(RichText::new("❤").size(14.0).color(t.weak)).frame(false);
                if ui.add(heart).on_hover_text(tr("Apoyar WALD")).clicked() {
                    self.open_settings(12);
                }
                if !self.settings.plugins.is_empty() {
                    let on = self.plugins.panel_open;
                    if ui.add(egui::Button::new(RichText::new("🧩").size(16.0)).selected(on).frame(on)).on_hover_text(tr("Plugins")).clicked() {
                        self.plugins.panel_open = !on;
                    }
                }
                let chat = self.panel.chat;
                if ui.add(egui::Button::new(RichText::new("💬").size(15.0)).selected(chat).frame(chat)).on_hover_text(if chat { tr("Cerrar el chat") } else { tr("Ver el chat") }).clicked() {
                    self.panel.chat = !chat;
                }
                ui.add_space(6.0);
                // Botones Horizontal / Vertical para mostrar u ocultar cada vista.
                egui::Frame::default().fill(t.widget).corner_radius(rr(10.0)).inner_margin(3.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let v_on = self.v_visible();
                    let h_on = !self.panel.hide_h;
                    if seg(ui, &t, name(tr("▯  Vertical")), v_on).on_hover_text(tr("Mostrar u ocultar la vista vertical (TikTok)")).clicked() {
                        if v_on && !h_on {
                            self.panel.hide_h = false;
                        }
                        self.panel.v_mode = if v_on { 2 } else { 1 };
                    }
                    if seg(ui, &t, name(tr("🖵  Horizontal")), h_on).on_hover_text(tr("Mostrar u ocultar la vista horizontal")).clicked() {
                        if h_on && !v_on {
                            self.panel.v_mode = 1;
                        }
                        self.panel.hide_h = h_on;
                    }
                });
                let studio = self.air.is_some();
                let tip = tr("Modo estudio: a la izquierda preparás la próxima escena sin que nadie la vea y a la derecha ves lo que está al aire");
                let b = egui::Button::new(RichText::new(name(tr("◫  Estudio"))).size(13.0).color(if studio { t.text } else { t.weak })).fill(if studio { t.accent.gamma_multiply(0.35) } else { t.widget }).corner_radius(rr(10.0)).min_size(Vec2::new(0.0, 32.0));
                if ui.add(b).on_hover_text(tip).clicked() {
                    self.set_studio(!studio);
                }
            });
        });
    }

    fn vertical_dest(&self) -> bool {
        self.settings.dests.iter().any(|d| d.enabled && d.vertical)
    }

    fn v_visible(&self) -> bool {
        match self.panel.v_mode {
            1 => true,
            2 => false,
            _ => self.vertical_dest(),
        }
    }

    // ----- Vistas -----

    fn dash_previews(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let v_on = self.v_visible();
        let h_on = !self.panel.hide_h || !v_on;
        // La vertical se compone si hay un destino vertical o si la querés ver.
        let compose_v = self.vertical_dest() || v_on;
        self.engine.video.vertical.store(compose_v, std::sync::atomic::Ordering::Relaxed);
        let area = ui.available_rect_before_wrap();
        let label_h = 26.0;
        let gap = 22.0;
        let top = Rect::from_min_max(Pos2::new(area.min.x, area.min.y + label_h), area.max);
        // Destinos va a la derecha de las vistas, abajo (como el «LIVE ON» de antes).
        let dest_w = (area.width() * 0.2).clamp(210.0, 270.0);
        let (kh, kv) = (BASE_W as f32 / BASE_H as f32, VBASE_W as f32 / VBASE_H as f32);
        let k = if h_on { kh } else { 0.0 } + if v_on { kv } else { 0.0 };
        let gaps = if h_on && v_on { gap } else { 0.0 } + gap;
        let studio = self.air.is_some();
        // En el modo estudio, a la derecha va lo mismo otra vez (lo que está al aire) y en el medio el botón.
        let mid = if studio { 96.0 } else { 0.0 };
        let free = top.width() - gaps - dest_w;
        let h = top.height().min(if studio { (free - mid - gaps + gap) / (k * 2.0) } else { free / k }).max(10.0);
        let (wh, wv) = (if h_on { h * kh } else { 0.0 }, if v_on { h * kv } else { 0.0 });
        // Ancho de un grupo de vistas, sin el espacio que lo separa de los destinos.
        let group = wh + wv + gaps - gap;
        let air_w = if studio { mid + group } else { 0.0 };
        let x0 = top.center().x - (group + air_w + gap + dest_w) / 2.0;
        let y0 = top.top();
        let hrect = h_on.then(|| Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(wh, h)));
        let vrect = v_on.then(|| Rect::from_min_size(Pos2::new(x0 + wh + if h_on { gap } else { 0.0 }, y0), Vec2::new(wv, h)));
        // Alto justo para los destinos que haya (con un tope: si no entran, se desplaza).
        let n = self.settings.dests.len().max(1) as f32;
        let card_h = (52.0 + n * 46.0).min(h).max(110.0_f32.min(h));
        let card = Rect::from_min_size(Pos2::new(x0 + group + air_w + gap, y0 + h - card_h), Vec2::new(dest_w, card_h));
        ui.painter().rect_filled(card, rr(12.0), t.panel);
        ui.painter().rect_stroke(card, rr(12.0), edge(), egui::StrokeKind::Inside);
        ui.scope_builder(egui::UiBuilder::new().max_rect(card.shrink2(Vec2::new(12.0, 10.0))).layout(Layout::top_down(Align::Min)), |ui| {
            ui.set_clip_rect(card.shrink(2.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("DESTINOS")).size(11.5).strong().color(t.weak));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("+").size(15.0).color(t.weak)).frame(false)).on_hover_text(tr("Agregar o editar destinos")).clicked() {
                        self.open_settings(0);
                    }
                });
            });
            ui.add_space(4.0);
            self.dash_destinations(ui);
        });
        let p = ui.painter().clone();
        let live = self.engine.is_live();
        if let Some(r) = hrect {
            let names: Vec<String> = self.settings.dests.iter().filter(|d| d.enabled && !d.vertical).map(|d| d.name.clone()).collect();
            p.circle_filled(Pos2::new(r.left() + 4.0, r.top() - 13.0), 3.5, if live && !studio { t.live } else { t.accent });
            let title = if studio { tr("Preparación") } else { tr("Horizontal") };
            p.text(Pos2::new(r.left() + 14.0, r.top() - 13.0), egui::Align2::LEFT_CENTER, title, FontId::proportional(15.0), t.text);
            if studio {
                if r.width() > 260.0 {
                    p.text(Pos2::new(r.right(), r.top() - 13.0), egui::Align2::RIGHT_CENTER, tr("solo la ves vos"), FontId::proportional(12.0), t.weak);
                }
            } else if !names.is_empty() {
                p.text(Pos2::new(r.right(), r.top() - 13.0), egui::Align2::RIGHT_CENTER, format!("{} · 16:9", names.join(", ")), FontId::proportional(12.0), t.weak);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| self.preview(ui));
        }
        if let Some(r) = vrect {
            p.text(Pos2::new(r.left(), r.top() - 13.0), egui::Align2::LEFT_CENTER, tr("Vertical"), FontId::proportional(15.0), if self.vertical_dest() { t.text } else { t.weak });
            self.vertical_edit(ui, r);
            let p = ui.painter();
            p.rect_filled(r, rr(6.0), Color32::BLACK);
            let (on, tex) = if studio { (self.engine.video.prep_views.lock().unwrap()[1].is_some(), 4) } else { (self.engine.video.vpreview.lock().unwrap().is_some(), 2) };
            if on {
                p.image(TextureId::User(tex), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            // En la preparación, nada en rojo: eso es lo que está al aire.
            let edge = if studio { t.accent } else { rgb(config::platform_color("TikTok")) };
            p.rect_stroke(r, rr(6.0), Stroke::new(1.0f32, edge.gamma_multiply(0.6)), egui::StrokeKind::Outside);
            let vs = r.width() / VBASE_W as f32;
            for it in self.col.scene().items.iter().filter(|i| self.col.scene().shown(i) && matches!(i.source, Source::Alerts { .. })) {
                let [x, y, w, hh] = it.rect_in(true);
                let ar = Rect::from_min_size(Pos2::new(r.left() + x * vs, r.top() + y * vs), Vec2::new(w * vs, hh * vs));
                let c = Color32::from_rgb(83, 252, 24);
                p.rect_filled(ar, rr(4.0), c.gamma_multiply(0.06));
                p.extend(egui::Shape::dashed_line(&[ar.left_top(), ar.right_top(), ar.right_bottom(), ar.left_bottom(), ar.left_top()], Stroke::new(1.2f32, c.gamma_multiply(0.85)), 5.0, 3.0));
            }
            if !self.vertical_dest() && r.width() > 120.0 {
                p.text(r.center_bottom() - Vec2::new(0.0, 12.0), egui::Align2::CENTER_BOTTOM, tr("Solo vista: prendé TikTok\npara transmitirla"), FontId::proportional(11.5), Color32::from_white_alpha(170));
            }
        }
        if studio {
            let x = x0 + group;
            self.take_button(ui, Rect::from_min_size(Pos2::new(x, y0), Vec2::new(mid, h)));
            self.air_views(ui, hrect.map(|r| r.translate(Vec2::new(group + mid, 0.0))), vrect.map(|r| r.translate(Vec2::new(group + mid, 0.0))));
        }
        // Avisos (clip guardado, micrófono silenciado…) arriba de la vista.
        if let Some((m, _, at)) = &self.message {
            // Los avisos largos quedan más tiempo y en varios renglones.
            if at.elapsed() < Duration::from_secs((m.chars().count() as u64 / 15).clamp(5, 12)) {
                let p = ui.painter();
                let g = p.layout(m.clone(), FontId::proportional(14.0), Color32::WHITE, (top.width() - 60.0).clamp(200.0, 680.0));
                let size = g.size() + Vec2::new(28.0, 14.0);
                let r = Rect::from_min_size(Pos2::new(top.center().x - size.x / 2.0, top.top() + 10.0), size);
                p.rect_filled(r, rr(12.0), Color32::from_rgba_premultiplied(18, 20, 30, 225));
                p.rect_stroke(r, rr(12.0), Stroke::new(1.0f32, t.accent.gamma_multiply(0.6)), egui::StrokeKind::Inside);
                p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
            }
        }
    }

    /// El botón del medio en el modo estudio.
    fn take_button(&mut self, ui: &mut Ui, r: Rect) {
        let t = self.theme;
        let key = self.settings.hotkeys.iter().find(|h| h.0 == "pasar_al_aire").map(|h| h.1.clone()).unwrap_or_default();
        let tip = format!("{}{}", tr("La gente pasa a ver lo que preparaste a la izquierda"), if key.is_empty() { String::new() } else { tf!(". Atajo: {}", key) });
        let at = Rect::from_center_size(r.center(), Vec2::new(r.width() - 16.0, 64.0_f32.min(r.height())));
        let b = egui::Button::new(RichText::new(tr("Pasar\nal aire  ▶")).size(14.0).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent).corner_radius(rr(12.0)).min_size(at.size());
        let resp = ui.put(at, b).on_hover_text(tip);
        if resp.clicked() {
            self.take();
        }
        resp.context_menu(|ui| {
            if ui.button(if key.is_empty() { tr("⌨  Poner un atajo").to_string() } else { tf!("⌨  Cambiar el atajo ({})", key) }).clicked() {
                self.choose_hotkey("pasar_al_aire");
                ui.close_menu();
            }
        });
    }

    /// Lo que está viendo la gente, en el modo estudio: solo para mirar.
    fn air_views(&mut self, ui: &mut Ui, h: Option<Rect>, v: Option<Rect>) {
        let t = self.theme;
        let p = ui.painter();
        let name = self.air_scene().name.clone();
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        for (r, tex) in [(h, 1), (v, 2)] {
            let Some(r) = r else { continue };
            p.rect_filled(r, rr(0.0), Color32::BLACK);
            if tex == 1 || self.engine.video.vpreview.lock().unwrap().is_some() {
                p.image(TextureId::User(tex), r, full, Color32::WHITE);
            }
            p.rect_stroke(r, rr(2.0), Stroke::new(2.0f32, t.live.gamma_multiply(0.85)), egui::StrokeKind::Outside);
        }
        let Some(r) = h.or(v) else { return };
        let right = v.or(h).map_or(r.right(), |r| r.right());
        p.circle_filled(Pos2::new(r.left() + 4.0, r.top() - 13.0), 3.5, t.live);
        let g = p.layout_no_wrap(tr("Al aire").to_string(), FontId::proportional(15.0), t.text);
        let end = r.left() + 14.0 + g.size().x;
        p.galley(Pos2::new(r.left() + 14.0, r.top() - 13.0 - g.size().y / 2.0), g, t.text);
        let room = right - end - 10.0;
        if room > 50.0 {
            let mut job = egui::text::LayoutJob::simple_singleline(name, FontId::proportional(12.0), t.weak);
            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
            let g = p.layout_job(job);
            p.galley(Pos2::new(right - g.size().x, r.top() - 13.0 - g.size().y / 2.0), g, t.weak);
        }
    }

    // ----- Abajo: escenas, fuentes, audio, destinos y controles -----

    fn dash_bottom(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let wide = area.width() >= WIDE;
        let controls_w = if wide { (area.width() * 0.19).clamp(260.0, 340.0) } else { 260.0 };
        let left = Rect::from_min_max(area.min, Pos2::new(area.max.x - controls_w, area.max.y));
        let right = Rect::from_min_max(Pos2::new(left.max.x, area.min.y), area.max);
        if wide {
            // Proporciones parecidas a la imagen de referencia.
            let parts = [("ESCENAS", 0.27), ("FUENTES", 0.33), (tr("MEZCLADOR DE AUDIO"), 0.40)];
            let mut x = left.min.x;
            for (i, (title, f)) in parts.iter().enumerate() {
                let w = left.width() * f;
                let r = Rect::from_min_max(Pos2::new(x, left.min.y), Pos2::new(x + w, left.max.y));
                self.dash_column(ui, r, title, i as u8);
                x += w;
            }
        } else {
            // Ventana angosta: una pestaña a la vez, sin amontonar.
            let t = self.theme;
            let tabs = Rect::from_min_size(left.min + Vec2::new(16.0, 0.0), Vec2::new(left.width() - 32.0, 26.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(tabs).layout(Layout::left_to_right(Align::Center)), |ui| {
                for (i, n) in [tr("Escenas"), tr("Fuentes"), tr("Audio")].iter().enumerate() {
                    let on = self.panel.tab == i as u8;
                    if ui.add(egui::Button::new(RichText::new(*n).size(13.0).color(if on { t.text } else { t.weak })).selected(on).corner_radius(rr(8.0))).clicked() {
                        self.panel.tab = i as u8;
                    }
                }
            });
            let body = Rect::from_min_max(Pos2::new(left.min.x, tabs.max.y + 4.0), left.max);
            // El nombre ya está en la pestaña.
            self.dash_column(ui, body, "", self.panel.tab.min(2));
        }
        self.dash_column(ui, right, "CONTROLES", 4);
    }

    fn dash_column(&mut self, ui: &mut Ui, r: Rect, title: &str, which: u8) {
        let t = self.theme;
        if which > 0 {
            ui.painter().vline(r.left(), r.y_range().shrink(4.0), Stroke::new(1.0f32, Color32::from_white_alpha(14)));
        }
        let inner = r.shrink2(Vec2::new(16.0, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)), |ui| {
            ui.set_clip_rect(inner);
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr(title)).size(11.5).strong().color(t.weak));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if which == 3 && ui.add(egui::Button::new(RichText::new("+").size(15.0).color(t.weak)).frame(false)).on_hover_text(tr("Agregar o editar destinos")).clicked() {
                        self.open_settings(0);
                    }
                });
            });
            ui.add_space(6.0);
            match which {
                0 => self.scenes_panel(ui),
                1 => self.sources_panel(ui),
                2 => self.mixer_panel(ui),
                3 => self.dash_destinations(ui),
                // Con letras más altas (temas) los controles pueden no entrar: se desplazan.
                _ => {
                    egui::ScrollArea::vertical().id_salt("controles").auto_shrink([false, false]).show(ui, |ui| self.dash_controls(ui));
                }
            }
        });
    }

    fn dash_destinations(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let live = self.engine.is_live();
        if self.settings.dests.is_empty() {
            ui.label(RichText::new(tr("Todavía no agregaste a dónde transmitir.")).color(t.weak));
            if ui.button(tr("+  Agregar Kick, TikTok, YouTube…")).clicked() {
                self.open_settings(0);
            }
            return;
        }
        let mut changed = false;
        let mut edit = false;
        let stats = self.stats.dests.clone();
        egui::ScrollArea::vertical().id_salt("destinos").auto_shrink([false, false]).show(ui, |ui| {
            for d in self.settings.dests.iter_mut() {
                let pname = if d.platform.is_empty() { d.name.clone() } else { d.platform.clone() };
                let c = rgb(config::platform_color(&pname));
                let name = if d.name.is_empty() { pname.clone() } else { d.name.clone() };
                let (status, sc) = if !d.enabled {
                    (tr("Apagado").to_string(), t.weak.gamma_multiply(0.7))
                } else if live {
                    let st = stats.iter().find(|s| s.name == d.name);
                    match st.map(|s| s.state) {
                        Some(s) if s != crate::output::STATE_DONE && st.is_some_and(|s| s.problem == crate::output::PROBLEM_KEY) => {
                            (tr("Rechazó el vivo: revisá la clave").into(), Color32::from_rgb(240, 110, 110))
                        }
                        Some(s) if s != crate::output::STATE_DONE && st.is_some_and(|s| s.problem == crate::output::PROBLEM_CONNECT) => {
                            (tr("No conecta: revisá internet y el servidor").into(), Color32::from_rgb(240, 190, 80))
                        }
                        Some(crate::output::STATE_LIVE) => (tr("En vivo").into(), Color32::from_rgb(120, 220, 160)),
                        Some(crate::output::STATE_RETRYING) => (tr("Reintentando…").into(), Color32::from_rgb(240, 190, 80)),
                        Some(crate::output::STATE_DONE) => (tr("Terminó").into(), t.weak),
                        _ => (tr("Conectando…").into(), t.weak),
                    }
                } else {
                    (tr("Listo").into(), t.weak)
                };
                let row = ui.horizontal(|ui| {
                    ui.set_min_height(40.0);
                    // El nombre es texto: si se pudiera seleccionar, se quedaría con el clic derecho y el menú no abriría.
                    ui.style_mut().interaction.selectable_labels = false;
                    let dim = if d.enabled { 1.0 } else { 0.45 };
                    match logo_img(ui.ctx(), &pname, 22.0, c.gamma_multiply(dim)) {
                        Some(img) => {
                            ui.add_sized([28.0, 28.0], img);
                        }
                        None => {
                            ui.add_sized([28.0, 28.0], egui::Label::new(RichText::new(pname.chars().next().unwrap_or('?').to_string()).size(18.0).strong().color(c.gamma_multiply(dim))));
                        }
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&name).size(14.5).color(if d.enabled { t.text } else { t.weak }));
                            if d.vertical {
                                egui::Frame::default().fill(t.accent.gamma_multiply(0.18)).corner_radius(rr(5.0)).inner_margin(egui::Margin::symmetric(5, 1)).show(ui, |ui| {
                                    ui.label(RichText::new(tr("Vertical")).size(11.0).color(t.accent));
                                });
                            }
                        });
                        ui.label(RichText::new(&status).size(12.0).color(sc));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut on = d.enabled;
                        let r = ui.add_enabled_ui(!live, |ui| switch(ui, &mut on, t.accent)).inner;
                        let r = r.on_hover_text(if on { tr("Prendido: transmite acá") } else { tr("Apagado") }).on_disabled_hover_text(tr("Se cambia cuando no estás en vivo"));
                        if r.changed() {
                            d.enabled = on;
                            changed = true;
                        }
                    });
                });
                row.response.context_menu(|ui| {
                    if ui.checkbox(&mut d.vertical, tr("Vertical (9:16)")).changed() {
                        changed = true;
                    }
                    if ui.button(tr("Editar destinos…")).clicked() {
                        edit = true;
                        ui.close_menu();
                    }
                });
                ui.add_space(2.0);
            }
        });
        if changed {
            let _ = self.settings.save();
        }
        if edit {
            self.open_settings(0);
        }
    }

    fn dash_controls(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let live = self.engine.is_live();
        let w = ui.available_width();
        egui::ScrollArea::vertical().id_salt("controles").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            // Salir en vivo / terminar.
            let text = if live { tf!("⏱ {}   ·   Terminar", fmt_time(self.stats.elapsed)) } else { tr("((•))   Salir en vivo").to_string() };
            let b = egui::Button::new(RichText::new(text).size(16.0).strong().color(Color32::WHITE))
                .fill(if live { t.live } else { t.accent.gamma_multiply(0.30) })
                .stroke(Stroke::new(1.2f32, if live { t.live } else { t.accent.gamma_multiply(0.85) }))
                .corner_radius(rr(10.0))
                .min_size(Vec2::new(w, 44.0));
            if ui.add(b).clicked() {
                self.toggle_stream();
            }
            let n = self.settings.dests.iter().filter(|d| d.enabled).count();
            let caption = match (live, n) {
                (true, _) => None,
                (false, 0) => Some(tr("Prendé al menos un destino para transmitir").to_string()),
                (false, 1) => Some(tr("Vas a transmitir a 1 destino").to_string()),
                (false, n) => Some(tf!("Vas a transmitir a {} destinos a la vez", n)),
            };
            match caption {
                Some(c) => {
                    ui.vertical_centered(|ui| ui.label(RichText::new(c).size(12.5).color(t.weak)));
                }
                None => {
                    ui.vertical_centered(|ui| self.health_pill(ui));
                }
            }
            // Grabar.
            let rec = self.engine.is_recording();
            let rtext = if rec { tf!("⏹  Grabando {}", fmt_time(self.stats.rec_elapsed)) } else { tr("⏺  Grabar").to_string() };
            if ui.add(egui::Button::new(RichText::new(rtext).size(14.5).color(if rec { t.live } else { t.text })).corner_radius(rr(10.0)).min_size(Vec2::new(w, 36.0))).clicked() {
                self.toggle_record();
            }
            // Clip de los últimos segundos + repetición.
            let on = self.engine.is_replay_on();
            let secs = self.settings.replay_secs;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let rw = 40.0;
                let b = egui::Button::new(RichText::new(tf!("💾  Guardar clip ({})", super::glass::dur(secs))).size(14.0).color(if on { Color32::from_rgb(14, 16, 30) } else { t.text }))
                    .fill(if on { Color32::from_rgb(120, 220, 160) } else { t.widget })
                    .corner_radius(rr(10.0))
                    .min_size(Vec2::new(w - rw - 6.0, 36.0));
                let key = self.settings.hotkeys.iter().find(|h| h.0 == "guardar_repeticion").map(|h| h.1.clone()).unwrap_or_default();
                let tip = tf!("Guarda lo que acaba de pasar ({}) como MP4 en la carpeta «{}»{}{}\nClic derecho: carpeta y duración de los clips", super::glass::dur(secs), super::folder_name(&self.settings.clips_folder()), if key.is_empty() { String::new() } else { tf!(". Atajo: {}", key) }, if on { "" } else { tr(". La repetición está apagada: el primer clic la prende") });
                let r = ui.add(b).on_hover_text(tip);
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
                let b = egui::Button::new(RichText::new("⟲").size(16.0).color(if on { t.accent } else { t.weak })).selected(on).corner_radius(rr(10.0)).min_size(Vec2::new(rw, 36.0));
                if ui.add(b).on_hover_text(if on { tr("Repetición prendida: guarda los últimos segundos en memoria. Clic para apagarla") } else { tr("Repetición apagada. Clic para prenderla") }).clicked() {
                    self.toggle_replay();
                }
            });
            // Cámara virtual + transición entre escenas.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let rw = 40.0;
                // Para que la vean otros programas hay que anotarla en Windows, y la Store no deja.
                if !crate::tienda::is_store() {
                    self.vcam_button(ui, Vec2::new(w - rw - 6.0, 36.0), true);
                }
                let ms = self.settings.transition_ms;
                let label = if ms == 0 { tr("⇄   Corte directo   ⏷").to_string() } else { tf!("⇄   Fundido · {} ms   ⏷", ms) };
                let tip = format!("{}: {}", tr("Transición al cambiar de escena"), label.trim_matches(['⇄', '⏷', ' ']));
                let b = egui::Button::new(RichText::new("⇄").size(16.0).color(t.text)).corner_radius(rr(10.0)).min_size(Vec2::new(rw, 36.0));
                egui::menu::menu_custom_button(ui, b, |ui| {
                    ui.label(RichText::new(tr("Transición al cambiar de escena")).size(12.0).color(t.weak));
                    let mut v = self.settings.transition_ms;
                    if ui.add(egui::Slider::new(&mut v, 0..=1000).suffix(" ms").step_by(50.0)).on_hover_text(tr("0 = corte directo")).changed() {
                        self.settings.transition_ms = v;
                        self.engine.video.transition_ms.store(v, std::sync::atomic::Ordering::Relaxed);
                        let _ = self.settings.save();
                    }
                })
                .response
                .on_hover_text(tip);
            });
            ui.add_space(2.0);
            let enc = self.stats.encoder.to_ascii_lowercase();
            let soft = self.engine.is_soft();
            let cpu = format!(" ({})", tr("procesador"));
            let gpu = if soft {
                cpu.as_str()
            } else if enc.contains("amd") {
                " (AMD)"
            } else if enc.contains("nv") {
                " (NVIDIA)"
            } else if enc.contains("intel") || enc.contains("qsv") {
                " (Intel)"
            } else {
                ""
            };
            let info = tf!("H.264{} · {} kbps · {} fps · AAC", gpu, self.settings.kbps, self.settings.fps);
            ui.vertical_centered(|ui| {
                let color = if soft { Color32::from_rgb(240, 180, 60) } else { t.weak };
                let r = ui.label(RichText::new(info).size(12.0).color(color));
                if soft {
                    r.on_hover_text(tr(SOFT_NOTE));
                }
            });
            ui.vertical_centered(|ui| {
                if ui.add(egui::Button::new(RichText::new(tr("⚙  Ajustes")).size(14.0)).frame(false)).clicked() {
                    self.open_settings(0);
                }
            });
        });
    }

    // ----- Barra de estado -----

    fn dash_status(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let live = self.engine.is_live();
        ui.horizontal_centered(|ui| {
            if live {
                let viewers = self.glass.viewers.map(|v| format!("   ·   👁 {v}")).unwrap_or_default();
                ui.label(RichText::new(tf!("● En vivo   {}{}", fmt_time(self.stats.elapsed), viewers)).size(12.0).color(t.live));
            } else {
                ui.label(RichText::new(tr("((•))  Sin transmitir")).size(12.0).color(t.weak));
            }
            if self.engine.is_recording() {
                ui.label(RichText::new(format!("   ⏺ {}", fmt_time(self.stats.rec_elapsed))).size(12.0).color(t.live));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                let dir = self.settings.recs_folder();
                if ui.add(egui::Button::new(RichText::new(tr("📂 Clips")).size(12.0).color(t.weak)).frame(false)).on_hover_text(tf!("Abrir la carpeta de las grabaciones: {}", dir.display())).clicked() {
                    self.open_recordings();
                }
                let st = &self.stats;
                let fps = if st.live || st.recording { st.fps } else { st.canvas_fps };
                ui.label(RichText::new(tf!("RAM {} MB", format!("{:.0}", st.working_set_mb))).size(12.0).color(t.weak)).on_hover_text(tr("Memoria que usa WALD"));
                ui.label(RichText::new(tf!("CPU {} %", format!("{:.1}", st.cpu))).size(12.0).color(t.weak)).on_hover_text(tr("Procesador que usa WALD"));
                let c = if fps + 1.0 < self.settings.fps as f64 && (st.live || st.recording) { Color32::from_rgb(240, 190, 80) } else { Color32::from_rgb(120, 220, 160) };
                ui.label(RichText::new(tf!("● {} fps", self.fps_text(fps))).size(12.0).color(c)).on_hover_text(self.fps_hover());
            });
        });
    }

    /// Chat con los logos de cada plataforma arriba.
    fn chat_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.horizontal(|ui| {
            for (i, (pname, icon)) in CHAT_PLATFORMS.iter().enumerate() {
                let c = rgb(config::platform_color(pname));
                let on = i == self.glass.chat_platform;
                let b = match logo_img(ui.ctx(), pname, 16.0, if on { Color32::BLACK } else { c }) {
                    Some(img) => egui::Button::image(img),
                    None => egui::Button::new(RichText::new(*icon).strong().color(c)),
                }
                .fill(if on { c } else { t.widget })
                .corner_radius(rr(8.0))
                .min_size(Vec2::new(36.0, 26.0));
                if ui.add(b).on_hover_text(tf!("Chat de {}", pname)).clicked() {
                    self.glass.chat_platform = i;
                }
            }
        });
        ui.add_space(4.0);
        self.chat_card(ui);
    }

    /// Alertas de la escena: dónde están, cómo se ven, música y GIF.
    pub(super) fn alerts_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let ids: Vec<(u64, String)> = self.col.scene().items.iter().filter(|i| matches!(i.source, Source::Alerts { .. })).map(|i| (i.id, i.name.clone())).collect();
        if ids.is_empty() {
            ui.label(RichText::new(tf!("La escena «{}» no tiene alertas.", self.col.scene().name)).color(t.weak));
            ui.add_space(4.0);
            if ui.button(tr("🔔  Agregar alertas de Kick a esta escena")).clicked() {
                self.insert_item(tr("Alertas").into(), Source::Alerts { style: Default::default() });
            }
            return;
        }
        let id = self.glass.alert_item.filter(|i| ids.iter().any(|x| x.0 == *i)).unwrap_or(ids[0].0);
        self.glass.alert_item = Some(id);
        ui.horizontal(|ui| {
            if ids.len() > 1 {
                for (i, n) in &ids {
                    if ui.selectable_label(*i == id, n).clicked() {
                        self.glass.alert_item = Some(*i);
                    }
                }
            }
            if ui.button(tr("Marcar en la vista previa")).on_hover_text(tr("La selecciona para que la muevas o la agrandes con el mouse")).clicked() {
                self.selected = Some(id);
            }
        });
        ui.label(RichText::new(tf!("Escena «{}». Para moverlas, arrastrá el recuadro verde punteado en la vista previa; las esquinas cambian el tamaño.", self.col.scene().name)).size(11.5).color(t.weak));
        ui.separator();
        let Some(mut style) = self.item(id).and_then(|i| if let Source::Alerts { style } = &i.source { Some(style.clone()) } else { None }) else { return };
        let before = style.clone();
        alert_style_editor(ui, &mut style, &t, self.hwnd);
        if style != before {
            if let Some(it) = self.item_mut(id) {
                fit_alert_rect(it, before.has_gif(), style.has_gif());
                it.source = Source::Alerts { style };
            }
            self.changed();
        }
    }
}

/// Botón de un control segmentado (Horizontal / Vertical).
fn seg(ui: &mut Ui, t: &Theme, text: &str, on: bool) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).size(13.0).color(if on { t.text } else { t.weak })).fill(if on { t.hover } else { Color32::TRANSPARENT }).corner_radius(rr(8.0)).min_size(Vec2::new(0.0, 26.0)))
}

/// Interruptor tipo «toggle».
pub(super) fn switch(ui: &mut Ui, on: &mut bool, accent: Color32) -> egui::Response {
    let size = Vec2::new(40.0, 22.0);
    let (rect, mut r) = ui.allocate_exact_size(size, egui::Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let k = ui.ctx().animate_bool_responsive(r.id, *on);
        let enabled = ui.is_enabled();
        let off_bg = Color32::from_white_alpha(28);
        let bg = lerp_color(off_bg, accent.gamma_multiply(0.85), k);
        let p = ui.painter();
        p.rect_filled(rect, rr(11.0), if enabled { bg } else { bg.gamma_multiply(0.6) });
        let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, k);
        p.circle_filled(Pos2::new(x, rect.center().y), 8.0, if *on { Color32::from_rgb(20, 22, 34) } else { Color32::from_gray(150) });
    }
    r
}

fn lerp_color(a: Color32, b: Color32, k: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k) as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}
