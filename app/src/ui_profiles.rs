//! Perfiles listos: Gaming, Just Chatting e IRL. Cada uno agrega sus escenas armadas (sin borrar
//! las tuyas) y, si querés, la calidad de video que mejor le queda.
use crate::i18n::tr;
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Profile {
    Gaming,
    Chatting,
    Irl,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Gaming, Profile::Chatting, Profile::Irl];

    pub fn title(self) -> &'static str {
        match self {
            Profile::Gaming => tr("🎮  Gaming"),
            Profile::Chatting => tr("💬  Just Chatting"),
            Profile::Irl => tr("🚶  IRL"),
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Profile::Gaming => tr("Para jugar: se ve el juego a pantalla completa y tu cámara chiquita en una esquina, nada más."),
            Profile::Chatting => tr("Para charlar con el chat: tu cámara grande, y otra escena para mostrar algo de la pantalla."),
            Profile::Irl => tr("Para salir a la calle o mostrar algo con la cámara: la cámara ocupa todo y pide poco internet."),
        }
    }

    /// Escenas que agrega, en orden.
    pub fn scenes(self) -> &'static [&'static str] {
        match self {
            Profile::Gaming => &["Juego", "Empezando pronto", "Pausa"],
            Profile::Chatting => &["Charla", "Charla con pantalla", "Pausa"],
            Profile::Irl => &["IRL", "Pausa"],
        }
    }

    /// Ancho, alto y cuadros por segundo recomendados.
    pub fn video(self) -> (u32, u32, u32) {
        match self {
            Profile::Gaming => (1920, 1080, 60),
            Profile::Chatting => (1920, 1080, 30),
            Profile::Irl => (1280, 720, 30),
        }
    }
}

pub(super) struct State {
    pub open: bool,
    pub with_video: bool,
}

impl Default for State {
    fn default() -> Self {
        Self { open: false, with_video: true }
    }
}

const W: f32 = BASE_W as f32;
const H: f32 = BASE_H as f32;
const DARK: [u8; 4] = [18, 20, 30, 255];

fn item(name: &str, source: Source, rect: [f32; 4]) -> Item {
    Item { id: scene::new_id(), name: name.into(), source, visible: true, locked: false, folder: None, rect, crop: [0.0; 4], vrect: None, look: Default::default() }
}

/// Las escenas de un perfil. Devuelve también qué elementos hay que ajustar al tamaño real de su fuente.
pub(super) fn build(p: Profile, monitor: u32, cam: Option<&sources::CameraInfo>) -> (Vec<Scene>, Vec<u64>) {
    let mut fit = Vec::new();
    let alerts = |fit: &mut Vec<u64>| {
        let it = item(tr("Alertas"), Source::Alerts { style: Default::default() }, [(W - 640.0) / 2.0, 60.0, 640.0, 160.0]);
        fit.push(it.id);
        it
    };
    let camera = |rect: [f32; 4], adjust: bool, fit: &mut Vec<u64>| {
        cam.map(|c| {
            let it = item(&c.name, Source::Camera { name: c.name.clone(), link: c.link.clone(), mode: Default::default() }, rect);
            if adjust {
                fit.push(it.id);
            }
            it
        })
    };
    let screen = |fit: &mut Vec<u64>| {
        let it = item(tr("Pantalla"), Source::Monitor { index: monitor }, [0.0, 0.0, W, H]);
        fit.push(it.id);
        it
    };
    let bg = |rgba: [u8; 4]| item(tr("Fondo"), Source::Color { rgba }, [0.0, 0.0, W, H]);
    // Cámara grande centrada (16:9) y cámara en la esquina de abajo a la derecha.
    let big = [(W - 1280.0) / 2.0, (H - 720.0) / 2.0, 1280.0, 720.0];
    let corner = |cw: f32| [W - cw - 40.0, H - cw * 9.0 / 16.0 - 40.0, cw, cw * 9.0 / 16.0];

    let mut out = Vec::new();
    for name in p.scenes() {
        let mut s = Scene::new(tr(name));
        let mut items: Vec<Item> = Vec::new();
        match (p, *name) {
            (Profile::Gaming, "Juego") => {
                items.push(alerts(&mut fit));
                items.extend(camera(corner(480.0), true, &mut fit));
                items.push(screen(&mut fit));
            }
            (Profile::Gaming, "Empezando pronto") => {
                items.push(alerts(&mut fit));
                items.extend(camera(big, false, &mut fit));
                items.push(bg([30, 24, 60, 255]));
            }
            (Profile::Chatting, "Charla") => {
                items.push(alerts(&mut fit));
                items.extend(camera([0.0, 0.0, W, H], false, &mut fit));
                items.push(bg(DARK));
            }
            (Profile::Chatting, "Charla con pantalla") => {
                items.push(alerts(&mut fit));
                items.extend(camera(corner(640.0), false, &mut fit));
                items.push(screen(&mut fit));
            }
            (Profile::Irl, "IRL") => {
                items.push(alerts(&mut fit));
                items.extend(camera([0.0, 0.0, W, H], false, &mut fit));
                items.push(bg(DARK));
            }
            // «Pausa»: un fondo tranquilo y las alertas (así no te perdés ningún seguidor).
            _ => {
                items.push(alerts(&mut fit));
                items.push(bg([24, 30, 44, 255]));
            }
        }
        s.items = items;
        out.push(s);
    }
    (out, fit)
}

impl Vivo {
    pub(super) fn profiles_window(&mut self, ctx: &egui::Context) {
        if !self.profiles.open {
            return;
        }
        let t = self.theme;
        let mut open = true;
        let mut go_obs = false;
        let mut chosen = None;
        egui::Window::new(tr("Perfiles listos"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(RichText::new(tr("Elegí cómo vas a stremear y WALD te arma las escenas. Tus escenas de ahora no se tocan: las nuevas se agregan a la lista y después las cambiás como quieras.")).color(t.weak));
                ui.add_space(8.0);
                for p in Profile::ALL {
                    egui::Frame::group(ui.style()).corner_radius(rr(10.0)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(p.title()).size(16.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add(egui::Button::new(RichText::new(tr("Usar este perfil")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent)).clicked() {
                                    chosen = Some(p);
                                }
                            });
                        });
                        ui.label(p.about());
                        let (w, h, fps) = p.video();
                        ui.label(RichText::new(tf!("Escenas: {}   ·   Video: {}x{} a {} cuadros por segundo", p.scenes().iter().map(|n| tr(n)).collect::<Vec<_>>().join(", "), w, h, fps)).size(12.5).color(t.weak));
                    });
                    ui.add_space(4.0);
                }
                ui.checkbox(&mut self.profiles.with_video, tr("Usar también la calidad de video del perfil"));
                if ui.link(tr("⇄  ¿Venís de OBS o Streamlabs? Traé tus escenas")).clicked() {
                    go_obs = true;
                }
                if self.cameras.is_empty() {
                    ui.label(RichText::new(tr("No encontré ninguna cámara conectada: las escenas se arman sin cámara y la podés agregar después con «+».")).size(12.5).color(Color32::from_rgb(240, 190, 90)));
                }
            });
        if let Some(p) = chosen {
            self.apply_profile(p);
            open = false;
        }
        if go_obs {
            open = false;
            self.open_settings(11);
        }
        self.profiles.open = open;
    }

    pub(super) fn apply_profile(&mut self, p: Profile) {
        let (scenes, fit) = build(p, capture::primary_monitor(), self.cameras.first());
        let first = self.col.scenes.len();
        // Si no tocaste nada (una sola escena con la pantalla), las nuevas la reemplazan.
        let untouched = self.col.scenes.len() == 1 && self.col.scenes[0].items.len() <= 1 && self.col.scenes[0].items.iter().all(|i| matches!(i.source, Source::Monitor { .. }));
        if untouched {
            self.col.scenes.clear();
        }
        for mut s in scenes {
            while self.col.scenes.iter().any(|x| x.name == s.name) {
                s.name = format!("{} ({})", s.name, p.title().split_whitespace().last().unwrap_or("perfil"));
                if self.col.scenes.iter().any(|x| x.name == s.name) {
                    s.name.push('*');
                }
            }
            self.col.scenes.push(s);
        }
        self.col.share_looks();
        self.col.current = if untouched { 0 } else { first };
        self.pending_fit.extend(fit);
        self.selected = None;
        let mut msg = tf!("Listo: se agregaron las escenas de {}", p.title().trim_start_matches(|c: char| !c.is_alphanumeric()));
        if self.profiles.with_video {
            let (w, h, fps) = p.video();
            let s = &mut self.settings;
            (s.width, s.height, s.fps) = (w, h, fps);
            s.kbps = config::suggested_kbps(w, h, fps).min(6000);
            s.fix_video();
            let _ = self.settings.save();
            msg += &tf!(" · video {}x{} a {}", w, h, fps);
            if self.engine.is_live() {
                msg += tr(" (se usa en el próximo stream)");
            }
        }
        self.changed();
        self.save_now();
        self.info(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perfiles_arman_sus_escenas() {
        for p in Profile::ALL {
            let (s, _) = build(p, 0, None);
            assert_eq!(s.len(), p.scenes().len());
            assert!(s.iter().all(|x| !x.items.is_empty()));
        }
        let cam = sources::CameraInfo { name: "Cámara".into(), link: "x".into() };
        let (s, fit) = build(Profile::Gaming, 0, Some(&cam));
        // Juego: alertas, cámara y pantalla; la cámara de la esquina se ajusta a su tamaño real.
        assert_eq!(s[0].items.len(), 3);
        assert!(fit.contains(&s[0].items[1].id));
        let (s, _) = build(Profile::Irl, 0, Some(&cam));
        assert_eq!(s[0].items[1].rect, [0.0, 0.0, 1920.0, 1080.0]);
    }
}
