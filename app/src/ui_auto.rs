//! Ajustes → Escena automática: cuando abrís un juego, WALD pasa solo a la escena que elegiste.
//! Solo mira qué programas están abiertos (o cuál está adelante); no toca el juego.
use crate::i18n::tr;
use super::*;

pub(super) struct State {
    last: Instant,
    /// Escena de la regla que está activa ahora (None = ningún juego).
    active: Option<String>,
    /// Programas con ventana, para elegir el juego en la lista.
    pub windows: Option<Vec<String>>,
}

impl Default for State {
    fn default() -> Self {
        Self { last: Instant::now(), active: None, windows: None }
    }
}

/// Ejecutables de todos los procesos abiertos (en minúsculas).
fn running_exes() -> HashSet<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                out.insert(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Ejecutable de la ventana que está adelante; None si es WALD o no hay ninguna.
fn foreground_exe() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        crate::sources::exe_of_pid(pid).map(|e| e.to_lowercase())
    }
}

impl Vivo {
    /// Se llama en cada cuadro de la interfaz; revisa cada 2 segundos.
    pub(super) fn auto_scene_tick(&mut self) {
        if !self.settings.auto_scene || self.settings.auto_rules.is_empty() || self.auto.last.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.auto.last = Instant::now();
        let matched = if self.settings.auto_front {
            // Con WALD adelante no se cambia nada (estás mirando el panel).
            let Some(fg) = foreground_exe() else { return };
            self.settings.auto_rules.iter().find(|(exe, _)| exe.eq_ignore_ascii_case(&fg)).map(|r| r.1.clone())
        } else {
            let running = running_exes();
            self.settings.auto_rules.iter().find(|(exe, _)| running.contains(&exe.to_lowercase())).map(|r| r.1.clone())
        };
        // Solo se cambia cuando el juego se abre o se cierra: si cambiás de escena a mano, se respeta.
        if matched == self.auto.active {
            return;
        }
        let target = matched.clone().or_else(|| Some(self.settings.auto_back.clone()).filter(|s| !s.is_empty()));
        self.auto.active = matched;
        let Some(name) = target else { return };
        if let Some(i) = self.col.scenes.iter().position(|s| s.name == name) {
            if self.col.current != i {
                self.col.current = i;
                self.selected = None;
                self.changed();
                self.info(tf!("Escena automática: {}", name));
            }
        }
    }

    pub(super) fn auto_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let mut save = false;
        ui.label(RichText::new(tr("Cuando abrís un juego o un programa, WALD pasa solo a la escena que elijas. Cuando lo cerrás, puede volver a otra. Si cambiás de escena a mano, WALD no te la pisa.")).color(t.weak));
        ui.add_space(6.0);
        save |= ui.checkbox(&mut self.settings.auto_scene, RichText::new(tr("Cambiar de escena sola")).strong()).changed();
        ui.add_space(4.0);
        ui.add_enabled_ui(self.settings.auto_scene, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Se fija si el juego"));
                let opts = [tr("está abierto"), tr("está adelante (en pantalla)")];
                egui::ComboBox::from_id_salt("auto_modo").selected_text(opts[self.settings.auto_front as usize]).show_ui(ui, |ui| {
                    for (i, o) in opts.iter().enumerate() {
                        if ui.selectable_label(self.settings.auto_front as usize == i, *o).clicked() {
                            self.settings.auto_front = i == 1;
                            save = true;
                        }
                    }
                });
            });
            ui.add_space(6.0);
            let scenes: Vec<String> = self.col.scenes.iter().map(|s| s.name.clone()).collect();
            let mut remove = None;
            for (i, (exe, scene)) in self.settings.auto_rules.iter_mut().enumerate() {
                egui::Frame::new().fill(t.widget.gamma_multiply(0.6)).corner_radius(rr(8.0)).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("Con")).color(t.weak));
                        ui.label(RichText::new(exe.as_str()).strong());
                        ui.label(RichText::new(tr("→ pasar a")).color(t.weak));
                        egui::ComboBox::from_id_salt(("auto_escena", i)).selected_text(scene.as_str()).width(150.0).show_ui(ui, |ui| {
                            for s in &scenes {
                                if ui.selectable_label(scene == s, s).clicked() {
                                    *scene = s.clone();
                                    save = true;
                                }
                            }
                        });
                        if !scenes.contains(scene) {
                            ui.label(RichText::new(tr("⚠ esa escena ya no existe")).color(Color32::from_rgb(240, 180, 60)));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("✖").on_hover_text(tr("Quitar")).clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                });
                ui.add_space(3.0);
            }
            if let Some(i) = remove {
                self.settings.auto_rules.remove(i);
                save = true;
            }
            // Agregar: se elige entre los programas abiertos (el juego tiene que estar abierto).
            ui.horizontal(|ui| {
                let r = ui.menu_button(tr("＋ Agregar un juego o programa"), |ui| {
                    if self.auto.windows.is_none() {
                        let mut v: Vec<String> = crate::sources::list_windows().into_iter().map(|w| w.exe).filter(|e| !e.is_empty()).collect();
                        v.sort_by_key(|e| e.to_lowercase());
                        v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                        self.auto.windows = Some(v);
                    }
                    ui.label(RichText::new(tr("Programas abiertos ahora:")).size(12.0).color(t.weak));
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for exe in self.auto.windows.clone().unwrap_or_default() {
                            if ui.button(&exe).clicked() {
                                let first = self.col.scene().name.clone();
                                self.settings.auto_rules.push((exe.clone(), first));
                                save = true;
                                ui.close_menu();
                            }
                        }
                    });
                });
                if r.response.clicked() {
                    self.auto.windows = None;
                }
                if !self.settings.auto_rules.iter().any(|r| r.0.eq_ignore_ascii_case("VALORANT-Win64-Shipping.exe")) && ui.button(tr("🎮 Valorant")).on_hover_text(tr("Agrega Valorant aunque no esté abierto")).clicked() {
                    let first = self.col.scene().name.clone();
                    self.settings.auto_rules.push(("VALORANT-Win64-Shipping.exe".into(), first));
                    save = true;
                }
            });
            ui.label(RichText::new(tr("Abrí el juego antes, así aparece en la lista.")).size(12.0).color(t.weak));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(tr("Cuando lo cerrás, volver a"));
                let none = tr("(quedarse donde está)");
                let shown = if self.settings.auto_back.is_empty() { none.to_string() } else { self.settings.auto_back.clone() };
                egui::ComboBox::from_id_salt("auto_volver").selected_text(shown).width(170.0).show_ui(ui, |ui| {
                    if ui.selectable_label(self.settings.auto_back.is_empty(), none).clicked() {
                        self.settings.auto_back.clear();
                        save = true;
                    }
                    for s in &scenes {
                        if ui.selectable_label(&self.settings.auto_back == s, s).clicked() {
                            self.settings.auto_back = s.clone();
                            save = true;
                        }
                    }
                });
            });
        });
        ui.add_space(8.0);
        ui.label(RichText::new(tr("Solo mira qué programas están abiertos, como el Administrador de tareas. No toca el juego, así que es seguro con anticheats como Vanguard.")).size(12.0).color(t.weak));
        if save {
            self.auto.active = None;
            self.auto.last = Instant::now() - Duration::from_secs(5);
            let _ = self.settings.save();
        }
    }
}
