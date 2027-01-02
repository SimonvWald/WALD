//! Plugins en la interfaz: les pasa los eventos (alertas, chat, escenas, vivo), hace lo que
//! piden, muestra sus botones en el panel 🧩 y tiene su sección en Ajustes.
use crate::i18n::tr;
use super::*;
use crate::plugins::{self, Action, Plugin, View};
use std::path::Path;

#[derive(Default)]
pub(super) struct State {
    pub loaded: bool,
    pub list: Vec<Plugin>,
    /// Errores al cargar: (carpeta, mensaje).
    pub broken: Vec<(String, String)>,
    pub panel_open: bool,
    last_chat: u64,
    last_live: bool,
    last_scene: Option<u64>,
    last_tick: Option<Instant>,
}

impl Vivo {
    fn plugin_view(&self) -> View {
        View {
            scene: self.air_scene().name.clone(),
            scenes: self.col.scenes.iter().map(|s| s.name.clone()).collect(),
            live: self.engine.is_live(),
            live_secs: if self.engine.is_live() { self.stats.elapsed.as_secs() } else { 0 },
            channel: self.settings.kick_channel.trim().to_lowercase(),
        }
    }

    fn plugin_enabled(&self, id: &str) -> bool {
        self.settings.plugins.iter().any(|p| p == id)
    }

    /// Carga los plugins prendidos (al abrir, o al tocar «Recargar»).
    pub(super) fn load_plugins(&mut self) {
        for p in &self.plugins.list {
            p.flush();
        }
        self.plugins.list.clear();
        self.plugins.broken.clear();
        let view = self.plugin_view();
        for id in plugins::list() {
            if !self.plugin_enabled(&id) {
                continue;
            }
            match Plugin::load(&id) {
                Ok(mut p) => {
                    p.start(&view);
                    self.plugins.list.push(p);
                }
                Err(e) => self.plugins.broken.push((id, format!("{e:#}"))),
            }
        }
        self.plugins.loaded = true;
        self.plugins.last_live = view.live;
        self.plugins.last_scene = Some(self.air_scene().id);
        self.plugins.last_chat = self.glass.chat.as_ref().map_or(0, |c| c.shared.count.load(std::sync::atomic::Ordering::Relaxed));
        self.apply_plugin_actions();
    }

    /// Cada cuadro: junta lo que pasó y se lo pasa a los plugins.
    pub(super) fn tick_plugins(&mut self, ctx: &egui::Context) {
        if !self.plugins.loaded {
            self.load_plugins();
        }
        // Las alertas se sacan siempre (si no, se juntan).
        let alerts = crate::alerts::drain_feed();
        for a in &alerts {
            self.summary.count_alert(a.kind);
        }
        if self.plugins.list.is_empty() {
            return;
        }
        let view = self.plugin_view();
        for p in &self.plugins.list {
            p.set_view(&view);
        }
        let mut calls: Vec<(&'static str, Vec<String>)> = Vec::new();
        for a in alerts {
            calls.push(("al_alerta", vec![plugins::alert_kind(a.kind).into(), a.user, a.detail]));
        }
        // Mensajes nuevos del chat.
        if let Some(c) = &self.glass.chat {
            let count = c.shared.count.load(std::sync::atomic::Ordering::Relaxed);
            let new = count.saturating_sub(self.plugins.last_chat) as usize;
            if new > 0 {
                let msgs = c.shared.messages.lock().unwrap();
                let skip = msgs.len().saturating_sub(new.min(50));
                for m in msgs.iter().skip(skip) {
                    calls.push(("al_chat", vec![m.user.clone(), m.text.clone()]));
                }
            }
            self.plugins.last_chat = count;
        }
        if view.live != self.plugins.last_live {
            calls.push((if view.live { "al_en_vivo" } else { "al_terminar" }, vec![]));
            self.plugins.last_live = view.live;
        }
        let scene_id = self.air_scene().id;
        if self.plugins.last_scene != Some(scene_id) {
            calls.push(("al_escena", vec![view.scene.clone()]));
            self.plugins.last_scene = Some(scene_id);
        }
        let second = self.plugins.last_tick.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
        if second {
            self.plugins.last_tick = Some(Instant::now());
            calls.push(("cada_segundo", vec![]));
        }
        for (hook, args) in calls {
            for p in self.plugins.list.iter_mut() {
                call_with(p, hook, &args);
            }
        }
        if second {
            for p in &self.plugins.list {
                p.flush();
            }
        }
        self.apply_plugin_actions();
        // Para que «cada_segundo» ande aunque no se mueva nada en la pantalla.
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn apply_plugin_actions(&mut self) {
        let mut todo: Vec<(String, Action)> = Vec::new();
        for p in &self.plugins.list {
            for a in p.take_actions() {
                todo.push((p.name.clone(), a));
            }
        }
        // Tope por cuadro: un plugin no puede inundar de avisos.
        for (name, a) in todo.into_iter().take(20) {
            match a {
                Action::Toast(s) => self.info(format!("{name}: {s}")),
                Action::Sound(p) => crate::alerts::play_sound(&p.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(), 80),
                Action::Scene(s) => {
                    let want = s.trim().to_lowercase();
                    if let Some(i) = self.col.scenes.iter().position(|sc| sc.name.trim().to_lowercase() == want) {
                        if self.col.scenes[i].id != self.air_scene().id {
                            self.show_scene(i);
                        }
                    } else {
                        self.fail(tf!("{}: no hay una escena «{}»", name, s));
                    }
                }
                Action::Show(s, on) => {
                    let want = s.trim().to_lowercase();
                    let mut found = false;
                    let mut set = |s: &mut crate::scene::Scene| {
                        for it in s.items.iter_mut().filter(|it| it.name.trim().to_lowercase() == want) {
                            found = true;
                            it.visible = on;
                        }
                    };
                    // En el modo estudio, lo que muestra u oculta un plugin es para la gente.
                    let id = self.air_scene().id;
                    if let Some(s) = self.col.scenes.iter_mut().find(|s| s.id == id) {
                        set(s);
                    }
                    if let Some(s) = &mut self.air {
                        set(s);
                        self.engine.video.set_scene(s);
                    }
                    if found {
                        self.changed();
                    } else {
                        self.fail(tf!("{}: no hay una fuente «{}» en esta escena", name, s));
                    }
                }
                Action::Clip => self.save_clip(),
            }
        }
    }

    fn set_plugin_enabled(&mut self, id: &str, on: bool) {
        self.settings.plugins.retain(|p| p != id);
        if on {
            self.settings.plugins.push(id.to_string());
        }
        let _ = self.settings.save();
        self.load_plugins();
    }

    /// Ventanita 🧩 con los botones y datos de los plugins prendidos.
    pub(super) fn plugins_window(&mut self, ctx: &egui::Context) {
        if !self.plugins.panel_open {
            return;
        }
        let t = self.theme;
        let mut open = true;
        let mut pressed: Option<(usize, String)> = None;
        egui::Window::new(tr("🧩 Plugins")).open(&mut open).resizable(false).collapsible(true).default_width(260.0).default_pos(ctx.screen_rect().right_top() + Vec2::new(-300.0, 70.0)).show(ctx, |ui| {
            if self.plugins.list.is_empty() {
                ui.label(RichText::new(tr("No hay plugins prendidos.")).color(t.weak));
            }
            for (i, p) in self.plugins.list.iter().enumerate() {
                let (labels, buttons) = (p.labels(), p.buttons());
                ui.label(RichText::new(&p.name).strong());
                if p.disabled_by_errors {
                    ui.label(RichText::new(tr("Pausado por errores (mirá Ajustes → Plugins)")).size(12.0).color(t.live));
                }
                for (_, text) in labels {
                    ui.label(text);
                }
                if !buttons.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for (id, text) in buttons {
                            if ui.button(text).clicked() {
                                pressed = Some((i, id));
                            }
                        }
                    });
                }
                if labels_and_buttons_empty(p) {
                    ui.label(RichText::new(tr("Funciona solo, sin botones.")).size(12.0).color(t.weak));
                }
                ui.add_space(6.0);
            }
            ui.separator();
            if ui.small_button(tr("⚙ Administrar plugins")).clicked() {
                self.open_settings(9);
            }
        });
        self.plugins.panel_open = open;
        if let Some((i, id)) = pressed {
            if let Some(p) = self.plugins.list.get_mut(i) {
                p.call("al_boton", (id,));
            }
            self.apply_plugin_actions();
        }
    }

    /// Ajustes → Plugins.
    pub(super) fn plugins_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.label(RichText::new(tr("Los plugins agregan cosas a WALD: reaccionar a alertas y al chat, contadores, recordatorios, comandos…")).size(12.5).color(t.weak));
        ui.label(
            RichText::new(tr("Están encerrados: no pueden abrir tus archivos, usar internet, ver tus claves ni salir en vivo o terminar por vos. Solo pueden mostrar avisos, sonar, cambiar de escena, mostrar u ocultar fuentes, guardar clips y poner botones."))
                .size(12.0)
                .color(t.weak),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("📥  Instalar plugin…")).on_hover_text(tr("Elegí el plugin.rhai (o plugin.json) de la carpeta del plugin, o un .rhai suelto")).clicked() {
                if let Some(p) = host::pick_file(self.hwnd, tr("Plugins de WALD"), "*.rhai;plugin.json") {
                    match plugins::install(Path::new(&p)) {
                        Ok(id) => {
                            self.info(tf!("Plugin «{}» instalado y prendido", id));
                            self.set_plugin_enabled(&id, true);
                        }
                        Err(e) => self.fail(tf!("No se pudo instalar el plugin: {}", format!("{:#}", e))),
                    }
                }
            }
            if ui.button(tr("📂  Carpeta de plugins")).clicked() {
                let _ = std::fs::create_dir_all(plugins::dir());
                let _ = std::process::Command::new("explorer").arg(plugins::dir()).spawn();
            }
            if ui.button(tr("⟲  Recargar")).on_hover_text(tr("Vuelve a leer los plugins (después de editarlos)")).clicked() {
                self.load_plugins();
                self.info(tr("Plugins recargados"));
            }
        });
        ui.add_space(8.0);
        let ids = plugins::list();
        if ids.is_empty() {
            ui.label(RichText::new(tr("Todavía no hay plugins. Instalá uno o poné su carpeta adentro de «plugins».")).color(t.weak));
        }
        let mut toggle: Option<(String, bool)> = None;
        for id in ids {
            let on = self.plugin_enabled(&id);
            let loaded = self.plugins.list.iter().find(|p| p.id == id);
            let broken = self.plugins.broken.iter().find(|b| b.0 == id).map(|b| b.1.clone());
            egui::Frame::default().fill(t.panel).corner_radius(rr(10.0)).inner_margin(10.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mut v = on;
                    if panel::switch(ui, &mut v, t.accent).on_hover_text(if on { tr("Apagar") } else { tr("Prender") }).changed() {
                        toggle = Some((id.clone(), v));
                    }
                    let name = loaded.map(|p| p.name.clone()).unwrap_or_else(|| id.clone());
                    ui.label(RichText::new(name).strong().size(14.5));
                    if let Some(p) = loaded {
                        let by = [p.version.as_str(), p.author.as_str()].iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>().join(" · por ");
                        if !by.is_empty() {
                            ui.label(RichText::new(by).size(12.0).color(t.weak));
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("📂").on_hover_text(tr("Abrir la carpeta del plugin")).clicked() {
                            let _ = std::process::Command::new("explorer").arg(plugins::dir().join(&id)).spawn();
                        }
                    });
                });
                if let Some(p) = loaded {
                    if !p.description.is_empty() {
                        ui.label(RichText::new(&p.description).size(12.5));
                    }
                    let uses: Vec<&str> = plugins::HOOKS.iter().filter(|h| p.has(h.0)).map(|h| tr(h.1)).collect();
                    if !uses.is_empty() {
                        ui.label(RichText::new(tf!("Reacciona a: {}", uses.join(", "))).size(11.5).color(t.weak));
                    }
                    if p.disabled_by_errors {
                        ui.label(RichText::new(tr("Pausado por tener muchos errores seguidos. Arreglalo y tocá «Recargar».")).size(12.0).color(t.live));
                    }
                    let log = p.log();
                    if !log.is_empty() {
                        ui.collapsing(RichText::new(tf!("Mensajes ({})", log.len())).size(12.0), |ui| {
                            egui::ScrollArea::vertical().max_height(120.0).stick_to_bottom(true).show(ui, |ui| {
                                for l in log {
                                    ui.label(RichText::new(l).size(11.5).monospace());
                                }
                            });
                        });
                    }
                } else if let Some(e) = broken {
                    ui.label(RichText::new(tf!("No se pudo cargar: {}", e)).size(12.0).color(t.live));
                } else if !on {
                    ui.label(RichText::new(tr("Apagado")).size(12.0).color(t.weak));
                }
            });
            ui.add_space(4.0);
        }
        if let Some((id, v)) = toggle {
            self.set_plugin_enabled(&id, v);
        }
        ui.add_space(6.0);
        ui.label(RichText::new(tr("¿Querés hacer uno? En la carpeta «plugins» está el LEEME con todo lo que pueden hacer y ejemplos para copiar.")).size(12.0).color(t.weak));
    }
}

fn labels_and_buttons_empty(p: &Plugin) -> bool {
    p.labels().is_empty() && p.buttons().is_empty()
}

/// Llama a una función del plugin con 0 a 3 textos.
fn call_with(p: &mut Plugin, hook: &'static str, a: &[String]) {
    match a {
        [] => p.call(hook, ()),
        [x] => p.call(hook, (x.clone(),)),
        [x, y] => p.call(hook, (x.clone(), y.clone())),
        [x, y, z, ..] => p.call(hook, (x.clone(), y.clone(), z.clone())),
    }
}
