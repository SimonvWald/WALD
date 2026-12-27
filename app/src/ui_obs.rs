//! Ajustes → OBS y Streamlabs: traer tus escenas y llevar las de WALD a OBS.
use crate::i18n::tr;
use crate::obs;
use super::*;

#[derive(Default)]
pub(super) struct State {
    /// Colecciones encontradas en la PC (se buscan al abrir la pestaña).
    pub found: Option<Vec<obs::Found>>,
    pub with_dest: bool,
    pub replace: bool,
    /// Resultado de lo último que se hizo, para mostrarlo en la pestaña.
    pub result: Option<(bool, String)>,
}

impl Vivo {
    pub(super) fn obs_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        if self.obs.found.is_none() {
            self.obs.found = Some(obs::find_collections());
            self.obs.with_dest = self.settings.dests.is_empty();
        }
        let found = self.obs.found.clone().unwrap_or_default();

        ui.label(RichText::new(tr("Traé tus escenas")).size(15.0).strong());
        ui.label(RichText::new(tr("WALD lee tu colección de escenas y arma lo mismo acá: pantallas, juegos y ventanas, cámaras, imágenes, colores, links de alertas y el audio. Tus escenas de ahora no se tocan, salvo que elijas reemplazarlas.")).color(t.weak));
        ui.add_space(6.0);
        let mut chosen: Option<std::path::PathBuf> = None;
        if found.is_empty() {
            ui.label(RichText::new(tr("No encontré OBS ni Streamlabs en esta PC. Si tenés el archivo de escenas, elegilo:")).color(t.weak));
        }
        for c in &found {
            egui::Frame::new().fill(t.widget.gamma_multiply(0.6)).corner_radius(rr(8.0)).inner_margin(egui::Margin::symmetric(10, 7)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let tag = egui::Frame::new().fill(if c.app == "OBS" { Color32::from_rgb(70, 80, 110) } else { Color32::from_rgb(40, 120, 100) }).corner_radius(rr(5.0)).inner_margin(egui::Margin::symmetric(6, 2));
                    tag.show(ui, |ui| ui.label(RichText::new(c.app).size(11.5).strong().color(Color32::WHITE)));
                    ui.label(RichText::new(&c.name).strong());
                    ui.label(RichText::new(tf!("{} escenas", c.scenes)).color(t.weak));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new(tr("Traer a WALD")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent)).clicked() {
                            chosen = Some(c.path.clone());
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            if ui.button(tr("📂  Elegir un archivo de escenas…")).clicked() {
                if let Some(p) = host::pick_file(self.hwnd, tr("Escenas de OBS o Streamlabs"), "*.json") {
                    chosen = Some(p.into());
                }
            }
        });
        ui.checkbox(&mut self.obs.replace, tr("Reemplazar mis escenas (si no, se agregan a la lista)"));
        if obs::obs_dir().is_some() {
            ui.checkbox(&mut self.obs.with_dest, tr("Traer también el servidor y la clave con los que transmitís en OBS"));
        }
        if let Some(p) = chosen {
            self.import_collection(&p);
        }
        if let Some((ok, msg)) = &self.obs.result {
            ui.add_space(6.0);
            let c = if *ok { Color32::from_rgb(90, 215, 130) } else { Color32::from_rgb(240, 110, 90) };
            egui::Frame::new().fill(c.gamma_multiply(0.12)).stroke(Stroke::new(1.0_f32, c.gamma_multiply(0.5))).corner_radius(rr(8.0)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(msg).color(t.text)).wrap());
            });
        }

        ui.add_space(14.0);
        ui.separator();
        ui.add_space(6.0);
        ui.label(RichText::new(tr("Llevá WALD a OBS")).size(15.0).strong());
        ui.label(RichText::new(tr("Arma una colección de escenas de OBS con tus escenas y tu audio. Streamlabs la puede traer desde OBS (Configuración → General → Importar desde OBS).")).color(t.weak));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(dir) = obs::obs_scenes_dir() {
                if ui.add(egui::Button::new(RichText::new(tr("📤  Exportar a OBS")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent)).clicked() {
                    let (name, path) = obs::free_obs_name(&dir);
                    self.export_collection(&name, &path, true);
                }
            }
            if ui.button(tr("💾  Guardar como archivo…")).clicked() {
                if let Some(p) = host::pick_save(self.hwnd, tr("Escenas de OBS"), "*.json", "WALD.json") {
                    let p = std::path::PathBuf::from(p);
                    let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("WALD").to_string();
                    self.export_collection(&name, &p, false);
                }
            }
        });
        ui.label(RichText::new(tr("Las alertas de Kick son de WALD: en OBS usá el link de alertas de Streamlabs o StreamElements.")).size(12.0).color(t.weak));
    }

    fn import_collection(&mut self, path: &std::path::Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                self.obs.result = Some((false, tf!("No se pudo leer el archivo: {}", e)));
                return;
            }
        };
        // Las posiciones de Streamlabs y OBS están en el lienzo de OBS.
        let canvas = obs::obs_canvas();
        let mut env = obs::Env::current();
        if env.cameras.is_empty() {
            env.cameras = self.cameras.clone();
        }
        let imp = match obs::import(&text, canvas, &env) {
            Ok(i) => i,
            Err(e) => {
                self.obs.result = Some((false, tf!("No se pudo traer: {}", e)));
                return;
            }
        };
        let first = if self.obs.replace { 0 } else { self.col.scenes.len() };
        if self.obs.replace {
            self.col.scenes.clear();
        }
        let n_scenes = imp.scenes.len();
        for mut s in imp.scenes {
            let base = s.name.clone();
            let mut i = 2;
            while self.col.scenes.iter().any(|x| x.name == s.name) {
                s.name = format!("{base} ({i})");
                i += 1;
            }
            self.col.scenes.push(s);
        }
        self.col.share_looks();
        let mut n_audio = 0;
        for a in imp.audio {
            // Nunca dos veces lo mismo (el sonido del escritorio duplicado se escucharía doble).
            let dup = self.col.audio.iter().any(|x| x.kind == a.kind || (matches!(a.kind, scene::AudioKind::Mic { .. }) && matches!(&x.kind, scene::AudioKind::Mic { device } if device.is_empty())));
            if !dup {
                self.col.audio.push(a);
                n_audio += 1;
            }
        }
        let devices = self.mic_list_now();
        fix_capture_cards(&mut self.col, &devices);
        self.col.current = first.min(self.col.scenes.len() - 1);
        self.selected = None;
        let mut msg = tf!("Listo: se trajeron {} escenas con {} fuentes y {} audios nuevos.", n_scenes, imp.items, n_audio);
        if self.obs.with_dest {
            match obs::obs_destination() {
                Some(d) if !self.settings.dests.iter().any(|x| x.url == d.url) => {
                    msg += &tf!(" También tu destino de {} (con su clave).", d.name);
                    self.settings.dests.push(d);
                    let _ = self.settings.save();
                }
                Some(d) => {
                    self.win_restore = Some(d.url);
                    msg += tr(" Tu destino de OBS ya estaba en WALD.");
                }
                None => {}
            }
        }
        if !imp.skipped.is_empty() {
            let list: Vec<String> = imp.skipped.iter().map(|(k, n)| if *n > 1 { format!("{k} ({n})") } else { k.clone() }).collect();
            msg += &tf!("\nNo se pudo traer (WALD todavía no lo tiene): {}.", list.join(", "));
        }
        msg += tr("\nRevisá cada escena: si algo quedó corrido, arrastralo en la vista previa.");
        self.changed();
        self.save_now();
        self.obs.result = Some((true, msg));
        self.info(tr("Escenas traídas"));
    }

    fn export_collection(&mut self, name: &str, path: &std::path::Path, into_obs: bool) {
        let canvas = if into_obs { obs::obs_canvas() } else { (scene::BASE_W as f32, scene::BASE_H as f32) };
        let e = obs::export(&self.col, name, canvas);
        match std::fs::write(path, &e.json) {
            Ok(()) => {
                let mut msg = if into_obs {
                    tf!("Listo: en OBS andá a «Colección de escenas» y elegí «{}» ({} escenas). Si OBS estaba abierto, cerralo y abrilo.", name, e.scenes)
                } else {
                    tf!("Guardado. En OBS: «Colección de escenas» → «Importar» y elegí {}.", path.display())
                };
                if !e.skipped.is_empty() {
                    let list: Vec<String> = e.skipped.iter().map(|(k, n)| format!("{k} ({n})")).collect();
                    msg += &tf!("\nQuedó afuera: {}.", list.join(", "));
                }
                self.obs.result = Some((true, msg));
                self.info(tr("Escenas exportadas"));
            }
            Err(err) => self.obs.result = Some((false, tf!("No se pudo guardar: {}", err))),
        }
    }
}
