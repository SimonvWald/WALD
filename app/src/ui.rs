//! Interfaz: escenas, fuentes con carpetas, mezclador de audio y vista previa editable.
//! Dos diseños: «Clásico» (paneles abajo, al estilo de los programas de streaming de escritorio)
//! y «Estudio» (barra lateral, oscuro con acento verde agua).

use crate::update::Stage;
use crate::i18n::tr;
use crate::audio;
use crate::capture;
use crate::config::{self, Destination, Settings};
use crate::engine::{self, Engine, Stats};
use crate::host::{self, App, HostInfo};
use crate::media;
use crate::output;
use crate::scene::{self, AudioKind, AudioSource, Collection, Folder, Item, Scene, Source, BASE_H, BASE_W};
use crate::sources;
use anyhow::Result;
use egui::{Align, Color32, CornerRadius, FontFamily, FontId, Id, Key, Layout, Pos2, Rect, RichText, Sense, Stroke, TextStyle, TextureId, Ui, Vec2};
use std::collections::{HashMap, HashSet};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

#[path = "ui_glass.rs"]
mod glass;
#[path = "ui_panel.rs"]
mod panel;
#[path = "ui_themes.rs"]
mod themes;
#[path = "ui_plugins.rs"]
mod plug;
#[path = "ui_summary.rs"]
mod summary;
#[path = "ui_obs.rs"]
mod obs_tab;
#[path = "ui_mic.rs"]
mod ui_mic;
#[path = "ui_auto.rs"]
mod auto_scene;
#[path = "ui_profiles.rs"]
mod profiles;

// ---------- Temas ----------

#[derive(Clone, Copy)]
struct Theme {
    bg: Color32,
    panel: Color32,
    widget: Color32,
    hover: Color32,
    accent: Color32,
    text: Color32,
    weak: Color32,
    live: Color32,
}

const CLASICO: Theme = Theme {
    bg: Color32::from_rgb(24, 25, 30),
    panel: Color32::from_rgb(38, 40, 48),
    widget: Color32::from_rgb(54, 57, 68),
    hover: Color32::from_rgb(68, 72, 86),
    accent: Color32::from_rgb(72, 112, 228),
    text: Color32::from_rgb(226, 228, 235),
    weak: Color32::from_rgb(150, 154, 168),
    live: Color32::from_rgb(222, 62, 70),
};

const ESTUDIO: Theme = Theme {
    bg: Color32::from_rgb(9, 22, 29),
    panel: Color32::from_rgb(20, 36, 46),
    widget: Color32::from_rgb(33, 53, 66),
    hover: Color32::from_rgb(44, 69, 85),
    accent: Color32::from_rgb(46, 200, 166),
    text: Color32::from_rgb(232, 240, 244),
    weak: Color32::from_rgb(140, 163, 176),
    live: Color32::from_rgb(240, 80, 90),
};

/// Cuánto se redondean las esquinas (1 = como viene, 0 = cuadradas). Lo cambia el tema.
static ROUND: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Radio de esquina ajustado al tema.
fn rr(x: f32) -> f32 {
    x * f32::from_bits(ROUND.load(std::sync::atomic::Ordering::Relaxed))
}

fn set_round(k: f32) {
    ROUND.store(k.clamp(0.0, 2.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn cr(x: f32) -> CornerRadius {
    CornerRadius::same(rr(x).round().clamp(0.0, 255.0) as u8)
}

fn apply_theme(ctx: &egui::Context, t: &Theme) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = t.bg;
    v.window_fill = t.panel;
    v.extreme_bg_color = t.bg;
    v.faint_bg_color = t.panel;
    v.override_text_color = Some(t.text);
    v.selection.bg_fill = t.accent.gamma_multiply(0.55);
    v.selection.stroke = Stroke::new(1.0f32, t.text);
    v.hyperlink_color = t.accent;
    v.window_stroke = Stroke::new(1.0f32, t.widget);
    if t.panel.a() < 255 {
        // Con vidrio, las ventanas de diálogo van casi opacas para que se lean bien.
        let [r, g, b, _] = t.bg.to_srgba_unmultiplied();
        v.window_fill = Color32::from_rgba_unmultiplied(r.saturating_add(8), g.saturating_add(8), b.saturating_add(8), 245);
        v.window_stroke = Stroke::new(1.0f32, Color32::from_rgba_premultiplied(40, 40, 46, 46));
        v.window_corner_radius = cr(14.0);
    }
    v.window_corner_radius = cr(8.0);
    v.menu_corner_radius = cr(6.0);
    for (w, fill) in [
        (&mut v.widgets.noninteractive, t.panel),
        (&mut v.widgets.inactive, t.widget),
        (&mut v.widgets.hovered, t.hover),
        (&mut v.widgets.active, t.accent),
        (&mut v.widgets.open, t.hover),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = cr(5.0);
        w.fg_stroke.color = t.text;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0f32, t.widget);
    v.widgets.noninteractive.fg_stroke.color = t.weak;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0f32, t.accent.gamma_multiply(0.6));
    ctx.set_visuals(v);
}

/// Letras: Segoe UI (y sus símbolos y emojis). Un tema puede poner su propia letra adelante;
/// lo que esa letra no tenga (íconos, emojis) sale de Segoe.
/// Hay nombres en chino, japonés o coreano (escenas o fuentes): hace falta la letra que los tiene.
static CJK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF))
}

fn setup_fonts(ctx: &egui::Context) {
    setup_fonts_with(ctx, None);
}

/// Una letra de Windows, leída directo del archivo: Windows trae a la memoria solo los pedazos que
/// se usan. Cargarlas enteras ocupaba unos 30 MB (la de los emojis es enorme y egui la duplica).
fn system_font(path: &std::path::Path) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::*;
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileMappingW(file: HANDLE, security: *const core::ffi::c_void, protect: u32, high: u32, low: u32, name: *const u16) -> HANDLE;
    }
    static OPEN: std::sync::Mutex<Vec<(std::path::PathBuf, &'static [u8])>> = std::sync::Mutex::new(Vec::new());
    let mut open = OPEN.lock().unwrap();
    if let Some((_, b)) = open.iter().find(|(p, _)| p == path) {
        return Some(b);
    }
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len() as usize;
    if len == 0 {
        return None;
    }
    let bytes: &'static [u8] = unsafe {
        let map = CreateFileMappingW(HANDLE(file.as_raw_handle()), std::ptr::null(), PAGE_READONLY.0, 0, 0, std::ptr::null());
        if map.is_invalid() {
            return None;
        }
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
        let _ = CloseHandle(map);
        if view.Value.is_null() {
            return None;
        }
        // Queda abierta mientras viva el programa.
        std::slice::from_raw_parts(view.Value as *const u8, len)
    };
    open.push((path.into(), bytes));
    Some(bytes)
}

fn setup_fonts_with(ctx: &egui::Context, custom: Option<(Vec<u8>, f32)>) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::path::Path::new("C:\\Windows\\Fonts");
    let mut first = Vec::new();
    let mut last = Vec::new();
    // El chino necesita una letra con sus caracteres (pesa ~20 MB: se carga solo con ese idioma).
    let zh = crate::i18n::lang() == crate::i18n::Lang::Zh || CJK.load(std::sync::atomic::Ordering::Relaxed);
    for (name, file, front) in [("segoe", "segoeui.ttf", true), ("segoe-sym", "seguisym.ttf", false), ("segoe-emoji", "seguiemj.ttf", false), ("yahei", "msyh.ttc", false)] {
        if name == "yahei" && !zh {
            continue;
        }
        if let Some(bytes) = system_font(&dir.join(file)).filter(|b| themes::font_ok(b)) {
            fonts.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_static(bytes)));
            if front {
                first.push(name.to_string());
            } else {
                last.push(name.to_string());
            }
        }
    }
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        let list = fonts.families.entry(fam.clone()).or_default();
        if fam == FontFamily::Proportional {
            for (i, n) in first.iter().enumerate() {
                list.insert(i, n.clone());
            }
        }
        list.extend(last.iter().cloned());
    }
    if let Some((bytes, scale)) = custom.filter(|(b, _)| themes::font_ok(b)) {
        let data = egui::FontData::from_owned(bytes).tweak(egui::FontTweak { scale: scale.clamp(0.5, 1.6), ..Default::default() });
        fonts.font_data.insert("tema".into(), std::sync::Arc::new(data));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(fam).or_default().insert(0, "tema".into());
        }
    }
    ctx.set_fonts(fonts);
    ctx.style_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(19.0));
        s.spacing.item_spacing = Vec2::new(6.0, 5.0);
        s.spacing.button_padding = Vec2::new(9.0, 4.0);
        s.spacing.interact_size.y = 24.0;
    });
}

// ---------- Estado ----------

#[derive(Clone, Copy, PartialEq)]
enum AddKind {
    Monitor,
    Window,
    Camera,
    Image,
    Color,
    Alerts,
    Browser,
    Text,
    Video,
}

struct AddDialog {
    kind: AddKind,
    name: String,
    monitor: u32,
    window: Option<usize>,
    cursor: bool,
    camera: Option<usize>,
    image: String,
    color: [u8; 4],
    url: String,
    size: (u32, u32),
    /// Todavía no eligió el tamaño a mano: se sugiere según el link.
    size_auto: bool,
    text: scene::TextStyle,
    video: String,
    looped: bool,
    /// El video elegido tiene sonido, y si se agrega al mezclador.
    has_sound: bool,
    sound: bool,
}

/// Algo de la lista de fuentes que se puede arrastrar.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Item(u64),
    Folder(u64),
}

/// Un renglón dibujado de la lista de fuentes: qué es, en qué carpeta está y entre qué alturas.
#[derive(Clone, Copy, Debug)]
struct RowAt {
    row: Row,
    folder: Option<u64>,
    top: f32,
    bottom: f32,
}

/// Dónde cae lo que se arrastra: en qué carpeta y antes de qué (None = al final).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Slot {
    folder: Option<u64>,
    before: Option<Row>,
}

/// Dónde caería `drag` si se suelta a la altura `y`, y la altura de la línea que lo muestra.
fn drop_at(rows: &[RowAt], drag: Row, y: f32) -> Option<(Slot, f32)> {
    let last = rows.last()?;
    if let Row::Folder(_) = drag {
        // Una carpeta va entera antes o después de otra carpeta o de una fuente suelta.
        let block = |r: &RowAt| r.folder.map_or(r.row, Row::Folder);
        let i = rows.iter().position(|r| y < r.bottom).unwrap_or(rows.len() - 1);
        let key = block(&rows[i]);
        let (first, end) = (rows.iter().position(|r| block(r) == key)?, rows.iter().rposition(|r| block(r) == key)?);
        let (top, bottom) = (rows[first].top, rows[end].bottom);
        return Some(if y < (top + bottom) / 2.0 { (Slot { folder: None, before: Some(key) }, top) } else { (Slot { folder: None, before: rows.get(end + 1).map(block) }, bottom) });
    }
    // Debajo de todo: al final, fuera de las carpetas.
    if y >= last.bottom {
        return Some((Slot { folder: None, before: None }, last.bottom));
    }
    let i = rows.iter().position(|r| y < r.bottom)?;
    let (r, next) = (rows[i], rows.get(i + 1));
    if y < (r.top + r.bottom) / 2.0 {
        return Some((Slot { folder: r.folder, before: Some(r.row) }, r.top));
    }
    // La mitad de abajo de una carpeta es entrar en ella; la de una fuente, quedar después.
    let folder = if let Row::Folder(f) = r.row { Some(f) } else { r.folder };
    let before = next.filter(|n| folder.is_none() || n.folder == folder).map(|n| n.row);
    Some((Slot { folder, before }, r.bottom))
}

/// Los bloques de la lista con `drag` puesto en su lugar nuevo; None si queda donde estaba.
fn reorder(mut blocks: Vec<(Option<u64>, Vec<usize>)>, items: &[Item], drag: Row, to: Slot) -> Option<Vec<(Option<u64>, Vec<usize>)>> {
    if to.before == Some(drag) {
        return None;
    }
    let index = |id: u64| items.iter().position(|i| i.id == id);
    let moved = match drag {
        Row::Folder(f) => blocks.remove(blocks.iter().position(|b| b.0 == Some(f))?),
        Row::Item(id) => {
            let n = index(id)?;
            for b in &mut blocks {
                b.1.retain(|&i| i != n);
            }
            blocks.retain(|b| b.0.is_some() || !b.1.is_empty());
            if let Some(f) = to.folder {
                let b = blocks.iter_mut().find(|b| b.0 == Some(f))?;
                let at = match to.before {
                    Some(Row::Item(before)) => b.1.iter().position(|&i| Some(i) == index(before))?,
                    _ => b.1.len(),
                };
                b.1.insert(at, n);
                return Some(blocks);
            }
            (None, vec![n])
        }
    };
    let at = match to.before {
        Some(Row::Item(before)) => blocks.iter().position(|b| b.0.is_none() && b.1.first().copied() == index(before))?,
        Some(Row::Folder(f)) => blocks.iter().position(|b| b.0 == Some(f))?,
        None => blocks.len(),
    };
    blocks.insert(at, moved);
    Some(blocks)
}

/// Qué pasa con el sonido de un video de la escena.
/// Color de lo que está silenciado.
const MUTED: Color32 = Color32::from_rgb(235, 75, 75);

const VIDEO_SOUND_NOTE: &str = "Se escucha en el vivo, en la grabación y en tus parlantes mientras el video está en pantalla. Con 🎧, en el mezclador, elegís si lo oís vos.";

/// Aviso cuando la placa no puede comprimir el video.
const SOFT_NOTE: &str = "La placa de video no pudo comprimir, así que lo hace el procesador. Si hay otro programa grabando o transmitiendo, cerralo y empezá de nuevo. Si va a los saltos, bajá a 720p y 30 fps en Ajustes.";

struct DestEdit {
    name: String,
    platform: usize,
    server: String,
    key: String,
    show_key: bool,
    enabled: bool,
    vertical: bool,
    platform_name: String,
    /// El destino guardado del que salió (None: es nuevo).
    orig: Option<Destination>,
}

/// Qué le falta a un destino para poder guardarlo.
#[derive(PartialEq, Debug)]
enum Missing {
    Key,
    Server,
}

impl DestEdit {
    fn from(d: &Destination) -> Self {
        let platform = config::PLATFORMS
            .iter()
            .position(|(_, srv)| srv.len() > 8 && d.url.starts_with(srv))
            .unwrap_or(config::PLATFORMS.len() - 1);
        let (server, key) = match d.url.rsplit_once('/') {
            Some((s, k)) if s.contains("://") && s.split("://").nth(1).is_some_and(|r| r.contains('/')) => (s.to_string(), k.to_string()),
            _ => (d.url.clone(), String::new()),
        };
        let name = if d.name.is_empty() { config::PLATFORMS[platform].0.to_string() } else { d.name.clone() };
        Self { name, platform, server, key, show_key: false, enabled: d.enabled, vertical: d.vertical, platform_name: d.platform.clone(), orig: Some(d.clone()) }
    }

    fn to_dest(&self) -> Result<Destination, Missing> {
        let was = self.orig.as_ref().map(|o| (o, Self::from(o)));
        // Lo que no se tocó queda exactamente como estaba.
        let url = match &was {
            Some((o, e)) if e.server == self.server && e.key == self.key => o.url.clone(),
            _ if self.key.trim().is_empty() => return Err(Missing::Key),
            _ => {
                let url = config::join_url(&self.server, &self.key);
                if crate::rtmp::parse_url(&url).is_err() {
                    return Err(Missing::Server);
                }
                url
            }
        };
        let name = match &was {
            Some((o, e)) if e.name == self.name => o.name.clone(),
            _ => self.name.trim().to_string(),
        };
        let vertical = self.vertical || (was.is_none() && config::is_vertical_platform(&name));
        Ok(Destination { name, url, platform: self.platform_name.clone(), vertical, enabled: self.enabled })
    }
}

/// Saca los efectos de voz de las capturadoras del mezclador. Devuelve si cambió algo.
/// Un dispositivo desenchufado queda como está.
fn fix_capture_cards(col: &mut Collection, devices: &[audio::MicDevice]) -> bool {
    let mut any = false;
    for a in &mut col.audio {
        if let AudioKind::Mic { device } = &a.kind {
            if device.is_empty() {
                any |= a.set_capture_card(false);
                continue;
            }
            if let Some(m) = devices.iter().find(|m| m.id == *device) {
                any |= a.set_capture_card(audio::is_capture_card(&m.name));
            }
        }
    }
    any
}

/// Hay un destino guardado y prendido que se está cambiando y todavía le falta algo.
fn half_changed(edits: &[DestEdit]) -> bool {
    edits.iter().any(|e| e.enabled && e.orig.is_some() && e.to_dest().is_err())
}

/// Repone en la lista un destino guardado que se había quitado en la ventana.
fn restore_edit(url: &str, cur: &Settings, edits: &mut Vec<DestEdit>) {
    if !edits.iter().any(|e| e.to_dest().is_ok_and(|d| d.url == url) || e.orig.as_ref().is_some_and(|o| o.url == url)) {
        edits.extend(cur.dests.iter().find(|d| d.url == url).map(DestEdit::from));
    }
}

/// Pasa a la ventana de Ajustes lo que cambió por otro lado mientras estaba abierta (otra pestaña, un
/// perfil, los destinos de OBS, los interruptores de la pantalla principal). Sin esto, al guardar se
/// volvía a lo de antes. `base`: cómo estaban los ajustes la última vez que se miraron.
fn sync_edits(base: &mut Settings, cur: &Settings, s: &mut Settings, edits: &mut Vec<DestEdit>) {
    macro_rules! follow {
        ($($f:ident),*) => { $( if cur.$f != base.$f { s.$f = cur.$f; } )* };
    }
    follow!(width, height, fps, kbps, quality, cursor, move_hint_seen);
    if cur.dests != base.dests {
        for (i, d) in cur.dests.iter().enumerate() {
            // Puede haber dos con la misma dirección: el segundo va con el segundo.
            let nth = cur.dests[..i].iter().filter(|x| x.url == d.url).count();
            match base.dests.iter().filter(|b| b.url == d.url).nth(nth) {
                None => match edits.iter_mut().find(|e| e.orig.is_none() && e.to_dest().is_ok_and(|x| x.url == d.url)) {
                    // Ya se había escrito acá a mano: es el mismo.
                    Some(e) => e.orig = Some(d.clone()),
                    None => edits.push(DestEdit::from(d)),
                },
                Some(b) if b != d => {
                    if let Some(e) = edits.iter_mut().filter(|e| e.orig.as_ref().is_some_and(|o| o.url == d.url)).nth(nth) {
                        if b.enabled != d.enabled {
                            e.enabled = d.enabled;
                        }
                        if b.vertical != d.vertical {
                            e.vertical = d.vertical;
                        }
                        e.orig = Some(d.clone());
                    }
                }
                _ => {}
            }
        }
        edits.retain(|e| e.orig.as_ref().is_none_or(|o| cur.dests.iter().any(|d| d.url == o.url)));
    }
    *base = cur.clone();
}

enum Drag {
    None,
    Move { id: u64, start: [f32; 4], ptr: Pos2 },
    Resize { id: u64, handle: usize, start: [f32; 4], ptr: Pos2 },
}

enum Rename {
    Scene(usize, String),
    Item(u64, String),
    Folder(u64, String),
    Audio(u64, String),
}

struct Vivo {
    hwnd: HWND,
    settings: Settings,
    col: Collection,
    engine: Engine,
    theme: Theme,
    applied_layout: Option<u8>,
    /// Última vez que hubo que volver a empezar porque la placa dejó de comprimir.
    encoder_restart: Option<Instant>,
    /// Juegos que tapan otras fuentes a propósito: no se avisa más.
    cover_ok: HashSet<u64>,
    stats: Stats,
    last_stats: Instant,
    selected: Option<u64>,
    drag: Drag,
    rename: Option<Rename>,
    add: Option<AddDialog>,
    props: Option<u64>,
    /// Ventana para ajustar el micrófono solo.
    mic_tune: Option<ui_mic::State>,
    /// Tamaño de página a medio cambiar en Propiedades (se aplica con el botón).
    page_edit: Option<(u64, (u32, u32))>,
    settings_win: Option<(Settings, Vec<DestEdit>, u8)>,
    /// Los ajustes como estaban la última vez que los miró la ventana de Ajustes.
    win_base: Option<Settings>,
    /// Destino que se volvió a traer de OBS y tiene que estar en la lista de Ajustes.
    win_restore: Option<String>,
    updates: crate::update::Updates,
    windows: Vec<sources::WindowInfo>,
    cameras: Vec<sources::CameraInfo>,
    monitors: Vec<capture::MonitorInfo>,
    apps: (Instant, Vec<String>),
    mics: (Instant, Vec<audio::MicDevice>),
    pending_fit: HashSet<u64>,
    /// Lo que se está arrastrando en la lista de fuentes.
    dragging: Option<Row>,
    /// Textos que cambiaron de tamaño: se mantiene su escala y su lugar.
    text_scale: HashMap<u64, f32>,
    /// Fuentes a las que se les cambió la ventana: el recuadro que ocupaban.
    swap_box: HashMap<u64, [f32; 4]>,
    /// Ventanas abiertas, para elegir otra (se vuelve a mirar cada 2 segundos).
    window_list: (Instant, Vec<sources::WindowInfo>),
    /// La vista previa va más lenta a propósito (WALD atrás y sin transmitir).
    preview_saving: bool,
    /// Modo estudio: lo que ve la gente, tal como estaba al pasarlo al aire. Lo que se edita queda en
    /// `col` y no sale hasta «Pasar al aire».
    air: Option<Scene>,
    /// WALD está en modo eficiencia de Windows (mientras jugás sin transmitir).
    eco: bool,
    dirty: Option<Instant>,
    message: Option<(String, bool, Instant)>,
    error_box: Option<String>,
    /// El cartel de error es por un destino incompleto.
    missing_box: bool,
    /// Ya se avisó al cerrar que falta el servidor de un destino: la próxima vez cierra igual.
    close_warned: bool,
    confirm_exit: bool,
    allow_close: bool,
    stopping: Vec<JoinHandle<()>>,
    go_live: bool,
    glass: glass::GlassState,
    panel: panel::PanelState,
    themes: themes::State,
    plugins: plug::State,
    summary: summary::State,
    profiles: profiles::State,
    obs: obs_tab::State,
    auto: auto_scene::State,
}

const HANDLE_DIRS: [(i8, i8); 8] = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];

/// Dónde van las manijas de una fuente que en pantalla va de `a` a `b`. Las que caerían en el
/// borde o afuera de la vista previa se corren hacia adentro, para poder verlas y agarrarlas.
fn handle_points(a: Pos2, b: Pos2, area: Rect) -> [Pos2; 8] {
    let inner = area.shrink(8.0);
    let clamp = Rect::from_two_pos(a, b).intersects(area) && inner.is_positive();
    // Primero las esquinas: así las del medio quedan en el medio de lo que se ve y no se enciman.
    let (a, b) = if clamp { (inner.clamp(a), inner.clamp(b)) } else { (a, b) };
    HANDLE_DIRS.map(|(dx, dy)| Pos2::new(a.x + (b.x - a.x) * (dx as f32 + 1.0) / 2.0, a.y + (b.y - a.y) * (dy as f32 + 1.0) / 2.0))
}

/// Bordes (izquierda, arriba, derecha, abajo) de una fuente al arrastrar una manija `mx`, `my`.
fn resize_edges([x, y, w, h]: [f32; 4], (dx, dy): (i8, i8), mx: f32, my: f32, free: bool) -> [f32; 4] {
    let (mut l, mut t, mut r, mut b) = (x, y, x + w, y + h);
    if dx < 0 { l += mx } else if dx > 0 { r += mx }
    if dy < 0 { t += my } else if dy > 0 { b += my }
    if dx != 0 && dy != 0 && !free && w.abs() > 1.0 && h.abs() > 1.0 {
        // Manda el lado que más se movió: arrastrar solo de costado también tiene que achicar.
        let (sx, sy) = ((r - l) / w, (b - t) / h);
        let s = if (sx - 1.0).abs() >= (sy - 1.0).abs() { sx } else { sy };
        if dx < 0 { l = r - w * s } else { r = l + w * s }
        if dy < 0 { t = b - h * s } else { b = t + h * s }
    }
    [l, t, r, b]
}

/// Manija más cercana al puntero. En las fuentes chicas se achica la zona, así queda lugar para moverlas.
fn pick_handle(points: &[Pos2; 8], p: Pos2) -> Option<usize> {
    let r = Rect::from_points(points);
    let reach = (r.width().min(r.height()) / 4.0).clamp(5.0, 13.0);
    let (i, d) = points.iter().map(|q| q.distance(p)).enumerate().min_by(|x, y| x.1.total_cmp(&y.1))?;
    (d < reach).then_some(i)
}

/// Tamaño de una página: medidas comunes o a mano. Devuelve si la persona eligió algo.
fn page_size_editor(ui: &mut Ui, size: &mut (u32, u32)) -> bool {
    let before = *size;
    let mut picked = false;
    ui.horizontal(|ui| {
        for (n, w, h) in scene::PAGE_SIZES {
            if ui.selectable_label(*size == (w, h), format!("{} · {w}×{h}", tr(n))).clicked() {
                *size = (w, h);
                picked = true;
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr("A medida:"));
        ui.add(egui::DragValue::new(&mut size.0).range(64..=3840).speed(2.0));
        ui.label("×");
        ui.add(egui::DragValue::new(&mut size.1).range(64..=2160).speed(2.0));
    });
    picked || *size != before
}

fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// El nombre de una carpeta, para los avisos.
fn folder_name(dir: &std::path::Path) -> String {
    dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}

impl Vivo {
    // ----- Sincronización con el motor -----

    fn changed(&mut self) {
        self.col.drop_unused_video_audio(self.air.as_ref());
        let video = &self.engine.video;
        match &self.air {
            None => {
                video.set_scene(self.col.scene());
                video.set_prep(None);
            }
            Some(_) => video.set_prep(Some(self.col.scene())),
        }
        self.sync_test_alerts();
        *self.engine.audio.sources.lock().unwrap() = std::sync::Arc::new(self.col.audio.clone());
        self.dirty.get_or_insert_with(Instant::now);
    }

    /// Las alertas de prueba van a la preparación, salvo que sean las mismas que están al aire.
    fn sync_test_alerts(&self) {
        let keys = |s: &Scene| -> Vec<String> { s.items.iter().filter(|i| s.shown(i) && matches!(i.source, Source::Alerts { .. })).map(|i| i.source.key()).collect() };
        let apart = self.air.as_ref().is_some_and(|air| {
            let air = keys(air);
            keys(self.col.scene()).iter().any(|k| !air.contains(k))
        });
        crate::alerts::TEST_PREP.store(apart, std::sync::atomic::Ordering::Relaxed);
    }

    /// La escena que ve la gente.
    fn air_scene(&self) -> &Scene {
        self.air.as_ref().unwrap_or_else(|| self.col.scene())
    }

    /// Modo estudio: lo que se preparó pasa a verlo la gente.
    fn take(&mut self) {
        if self.air.is_some() {
            self.put_on_air(self.col.scene().clone());
        }
    }

    fn put_on_air(&mut self, scene: Scene) {
        let video = &self.engine.video;
        video.set_scene(&scene);
        video.take.store(true, std::sync::atomic::Ordering::Relaxed);
        self.air = Some(scene);
        self.changed();
    }

    /// Muestra una escena a la gente: para los atajos, el cambio automático y los plugins. En el modo
    /// estudio sale al aire sin tocar lo que se está preparando.
    fn show_scene(&mut self, i: usize) {
        if self.air.is_some() {
            self.put_on_air(self.col.scenes[i].clone());
        } else {
            self.col.current = i;
            self.selected = None;
            self.changed();
        }
    }

    fn set_studio(&mut self, on: bool) {
        if on == self.air.is_some() {
            return;
        }
        if on {
            self.air = Some(self.col.scene().clone());
            self.info(tr("Modo estudio: lo que cambies a la izquierda no lo ve nadie hasta que toques «Pasar al aire»"));
        } else {
            self.message = None;
            // La gente sigue viendo la misma escena.
            let id = self.air.take().map(|s| s.id);
            if let Some(i) = self.col.scenes.iter().position(|s| Some(s.id) == id) {
                if self.col.current != i {
                    self.col.current = i;
                    self.selected = None;
                }
            }
        }
        self.settings.studio = on;
        let _ = self.settings.save();
        self.changed();
    }

    fn save_now(&mut self) {
        self.col.save();
        self.dirty = None;
    }

    fn info(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), false, Instant::now()));
    }

    fn fail(&mut self, text: impl Into<String>) {
        let t = text.into();
        log::warn!("{t}");
        self.error_box = Some(t);
        self.missing_box = false;
    }

    fn item(&self, id: u64) -> Option<&Item> {
        self.col.scene().items.iter().find(|i| i.id == id)
    }

    fn item_mut(&mut self, id: u64) -> Option<&mut Item> {
        self.col.scene_mut().items.iter_mut().find(|i| i.id == id)
    }

    /// Los fps para mostrar. Sin transmitir ni grabar son los de la vista previa, no los que se eligieron.
    fn fps_text(&self, fps: f64) -> String {
        if !self.engine.is_live() && !self.engine.is_recording() {
            tf!("Vista previa: {}", format!("{:.0}", fps))
        } else {
            format!("{:.0}", fps)
        }
    }

    fn fps_hover(&self) -> String {
        if !self.engine.is_live() && !self.engine.is_recording() {
            tr("Sin transmitir ni grabar, la vista previa va a 30 fps, y a 10 con WALD en segundo plano, para dejarle la PC al juego. Cuando transmitís o grabás, va a los fps que elegiste.").to_string()
        } else {
            tr("Cuadros por segundo").to_string()
        }
    }

    /// Suma o resta 1 a un contador (desde la lista de fuentes).
    fn bump_counter(&mut self, id: u64, by: i64) {
        let size = self.item(id).and_then(|i| self.source_size(&i.source));
        let Some(it) = self.item_mut(id) else { return };
        let Source::Text { style } = &mut it.source else { return };
        style.count += by;
        let h = it.rect[3];
        if let Some((_, oh)) = size {
            self.text_scale.insert(id, h / oh.max(1) as f32);
            self.pending_fit.insert(id);
        }
        self.changed();
    }

    fn source_size(&self, src: &Source) -> Option<(u32, u32)> {
        self.engine.video.sizes.lock().unwrap().get(&src.key()).copied()
    }

    fn source_error(&self, src: &Source) -> Option<String> {
        self.engine.video.errors.lock().unwrap().get(&src.key()).cloned()
    }

    // ----- Transmisión y grabación -----

    fn toggle_stream(&mut self) {
        if self.engine.is_live() {
            if let Some(h) = self.engine.stop_stream() {
                self.stopping.push(h);
            }
            self.info(tr("Transmisión terminada"));
            self.last_stats = Instant::now() - Duration::from_secs(5);
            return;
        }
        if self.commit_settings_win().0 {
            // Se estaba cambiando un destino: no se sale en vivo en el de antes.
            self.open_settings(0);
            return;
        }
        if self.settings.dests.is_empty() {
            self.open_settings(0);
            self.info(tr("Agregá un destino (Twitch, YouTube, Kick…) para transmitir"));
        } else {
            match self.engine.start_stream(&self.settings) {
                Ok(()) if self.engine.is_soft() => self.info(tr(SOFT_NOTE)),
                Ok(()) => self.info(tf!("Saliendo en vivo en {} destino(s)", self.settings.dests.len())),
                Err(e) => self.fail(tf!("No se pudo iniciar la transmisión: {}", format!("{:#}", e))),
            }
        }
        self.last_stats = Instant::now() - Duration::from_secs(5);
    }

    fn toggle_record(&mut self) {
        if self.engine.is_recording() {
            if let Some(h) = self.engine.stop_record() {
                self.stopping.push(h);
            }
            self.info(if self.settings.rec_format == "flv" {
                tf!("Grabación guardada en la carpeta «{}»", folder_name(&self.settings.recs_folder()))
            } else {
                tf!("Grabación guardada. En un momento queda lista en la carpeta «{}»", folder_name(&self.settings.recs_folder()))
            });
        } else {
            match self.engine.start_record(&self.settings, None) {
                Ok(_) if self.engine.is_soft() => self.info(tr(SOFT_NOTE)),
                Ok(p) => self.info(tf!("Grabando en {}", short(&p, 70))),
                Err(e) => self.fail(tf!("No se pudo grabar: {}", format!("{:#}", e))),
            }
        }
        self.last_stats = Instant::now() - Duration::from_secs(5);
    }

    /// La placa dejó de comprimir en el medio: se cierra lo que había, que queda guardado, y se
    /// empieza de nuevo. Si vuelve a pasar enseguida, se para y se avisa.
    fn restart_encoder(&mut self) {
        let (live, rec, replay) = (self.engine.is_live(), self.engine.is_recording(), self.engine.is_replay_on());
        if let Some(h) = self.engine.stop_live() {
            self.stopping.push(h);
        }
        self.last_stats = Instant::now() - Duration::from_secs(5);
        let again = self.encoder_restart.is_some_and(|t| t.elapsed() < Duration::from_secs(60));
        self.encoder_restart = Some(Instant::now());
        if again {
            self.fail(tr("La placa de video dejó de comprimir y se cortó. Lo grabado hasta ahí quedó guardado. Cerrá otros programas que graben o transmitan y probá de nuevo."));
            return;
        }
        let mut go = || -> Result<()> {
            if live {
                self.engine.start_stream(&self.settings)?;
            }
            if rec {
                self.engine.start_record(&self.settings, None)?;
            }
            if replay {
                self.engine.start_replay(&self.settings)?;
            }
            Ok(())
        };
        match go() {
            Ok(()) if rec => self.fail(tr("La placa de video dejó de comprimir. WALD empezó de nuevo solo y la grabación sigue en otro archivo.")),
            Ok(()) => self.fail(tr("La placa de video dejó de comprimir. WALD empezó de nuevo solo.")),
            Err(e) => self.fail(tf!("La placa de video dejó de comprimir y no se pudo volver a empezar: {}", format!("{:#}", e))),
        }
    }

    fn open_recordings(&mut self) {
        self.open_folder(self.settings.recs_folder());
    }

    fn open_folder(&mut self, dir: std::path::PathBuf) {
        let _ = std::fs::create_dir_all(&dir);
        let w: Vec<u16> = dir.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        unsafe {
            windows::Win32::UI::Shell::ShellExecuteW(
                None,
                windows::core::w!("open"),
                windows::core::PCWSTR(w.as_ptr()),
                None,
                None,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            );
        }
    }

    /// Ajustes → Apoyar WALD. Sin carteles que salten: solo se ve si la abrís.
    fn support_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.label(RichText::new(tr("WALD es gratis y lo va a seguir siendo.")).size(16.0).strong());
        ui.label(RichText::new(tr("Sin publicidad y sin pagar por funciones. Está hecho para que cualquiera pueda transmitir, aunque no tenga una PC muy potente.")).color(t.weak));
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Donar")).strong());
        if config::DONAR.is_empty() {
            ui.label(RichText::new(tr("Muy pronto vas a poder donar desde acá para que WALD siga creciendo.")).color(t.weak));
        } else {
            ui.label(RichText::new(tr("Si WALD te sirve, podés aportar lo que quieras. La plata va directo al proyecto.")).color(t.weak));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (name, url) in config::DONAR {
                    let b = egui::Button::new(RichText::new(format!("❤  {name}")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent).corner_radius(rr(9.0)).min_size(Vec2::new(0.0, 32.0));
                    if ui.add(b).on_hover_text(*url).clicked() {
                        crate::kick_api::open_browser(url);
                    }
                }
            });
        }
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Otras formas de ayudar")).strong());
        for line in [
            tr("• Contale a otros streamers que existe."),
            tr("• Hacé un tema o un plugin y compartilo con la comunidad."),
            tr("• Si algo falla o se te ocurre una idea, avisá."),
        ] {
            ui.label(line);
        }
        ui.add_space(12.0);
        ui.label(RichText::new(format!("WALD {}", env!("CARGO_PKG_VERSION"))).size(12.0).color(t.weak));
        if ui.checkbox(&mut self.settings.update_notice, tr("Avisarme cuando haya una versión nueva")).changed() {
            if let Err(e) = self.settings.save() {
                self.fail(tf!("No se pudo guardar vivo.ini: {}", e));
            }
        }
    }

    /// Cartel chico abajo a la derecha si salió una versión nueva. Nunca en vivo ni grabando.
    fn update_window(&mut self, ctx: &egui::Context) {
        if !self.settings.update_notice {
            return;
        }
        self.updates.tick();
        if self.engine.is_live() || self.engine.is_recording() {
            self.updates.ask_again = true;
            return;
        }
        if self.updates.later {
            return;
        }
        if let Err(e) = self.updates.poll() {
            self.update_failed(e);
            return;
        }
        let Some(v) = self.updates.found.as_ref().map(|r| r.version.clone()) else { return };
        // Bajó bien y no hubo un directo en el medio: se cierra, se actualiza y se vuelve a abrir.
        // Con Ajustes abierto no se reinicia solo: se podría estar cargando una clave.
        let mut go = matches!(self.updates.stage, Stage::Ready(_)) && !self.updates.ask_again && self.settings_win.is_none();
        let t = self.theme;
        egui::Window::new(tr("Hay una versión nueva de WALD")).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -16.0)).show(ctx, |ui| {
            ui.set_max_width(320.0);
            let main = |text: String| egui::Button::new(RichText::new(text).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent);
            match &self.updates.stage {
                Stage::Idle => {
                    ui.label(tf!("Ya salió WALD {}. Tocá «Actualizar»: se baja, se cierra y se vuelve a abrir solo. Tus escenas y ajustes quedan como están.", v));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(main(tr("Actualizar").into())).clicked() && !self.updates.start() {
                            crate::kick_api::open_browser(crate::update::PAGE);
                            self.updates.later = true;
                        }
                        if ui.button(tr("Ahora no")).clicked() {
                            self.updates.later = true;
                        }
                    });
                }
                Stage::Downloading { got, total, .. } => {
                    let k = got.load(std::sync::atomic::Ordering::Relaxed) as f32 / (*total).max(1) as f32;
                    ui.label(tf!("Bajando WALD {}…", v));
                    ui.add_space(6.0);
                    ui.add(egui::ProgressBar::new(k).show_percentage().desired_width(300.0));
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Stage::Ready(_) => {
                    ui.label(tf!("WALD {} ya está bajado. Falta cerrar y volver a abrir.", v));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        go |= ui.add(main(tr("Reiniciar y actualizar").into())).clicked();
                        if ui.button(tr("Ahora no")).clicked() {
                            self.updates.later = true;
                        }
                    });
                }
            }
        });
        if go && self.may_close() {
            if let Stage::Ready(msi) = std::mem::take(&mut self.updates.stage) {
                self.updates.later = true;
                match crate::update::apply(&msi) {
                    Ok(()) => {
                        self.save_now();
                        self.allow_close = true;
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                self.hwnd,
                                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                                windows::Win32::Foundation::WPARAM(0),
                                windows::Win32::Foundation::LPARAM(0),
                            );
                        }
                    }
                    Err(e) => self.update_failed(e),
                }
            }
        }
    }

    /// Si no se pudo actualizar solo, queda el camino de siempre: la página.
    fn update_failed(&mut self, e: anyhow::Error) {
        self.updates.later = true;
        self.fail(tf!("No se pudo actualizar solo: {}. Te abrimos la página para que la bajes.", format!("{e:#}")));
        crate::kick_api::open_browser(crate::update::PAGE);
    }

    fn open_settings(&mut self, tab: u8) {
        // Si ya está abierta solo cambia de sección: lo que se estaba escribiendo no se pierde.
        if let Some(w) = &mut self.settings_win {
            w.2 = tab;
            return;
        }
        let edits = self.settings.dests.iter().map(DestEdit::from).collect();
        self.win_base = Some(self.settings.clone());
        self.settings_win = Some((self.settings.clone(), edits, tab));
    }

    /// Guarda lo que se cambió en «Destinos» y «Video» (lo demás ya se guardó al tocarlo).
    /// `force`: escribe el archivo aunque no haya cambios (el botón «Guardar»).
    /// Devuelve los nombres de los destinos a los que les falta la clave o el servidor.
    fn store_edits(&mut self, s: &mut Settings, edits: &mut Vec<DestEdit>, force: bool) -> (Vec<String>, Vec<String>) {
        let mut base = self.win_base.take().unwrap_or_else(|| self.settings.clone());
        sync_edits(&mut base, &self.settings, s, edits);
        if let Some(url) = self.win_restore.take() {
            restore_edit(&url, &self.settings, edits);
        }
        let (mut no_key, mut no_server, mut dests) = (Vec::new(), Vec::new(), Vec::new());
        for e in edits.iter_mut() {
            match e.to_dest() {
                Ok(d) => {
                    e.orig = Some(d.clone());
                    dests.push(d);
                }
                Err(m) => {
                    // A medio escribir: el que ya estaba guardado queda como estaba.
                    dests.extend(e.orig.clone());
                    if m == Missing::Key { &mut no_key } else { &mut no_server }.push(e.name.clone());
                }
            }
        }
        let mut n = self.settings.clone();
        n.dests = dests;
        (n.width, n.height, n.fps, n.kbps, n.quality, n.cursor) = (s.width, s.height, s.fps, s.kbps, s.quality, s.cursor);
        n.fix_video();
        let c = &self.settings;
        let same = n.dests == c.dests && (n.width, n.height, n.fps, n.kbps, n.quality, n.cursor) == (c.width, c.height, c.fps, c.kbps, c.quality, c.cursor);
        if !same || force {
            self.engine.video.cursor.store(n.cursor, std::sync::atomic::Ordering::Relaxed);
            match n.save() {
                Ok(()) if no_key.is_empty() && no_server.is_empty() => self.info(tr("Ajustes guardados")),
                Ok(()) => {}
                Err(e) => self.fail(tf!("No se pudo guardar vivo.ini: {}", e)),
            }
            self.settings = n;
        }
        *s = self.settings.clone();
        self.win_base = Some(self.settings.clone());
        (no_key, no_server)
    }

    /// Guarda lo que esté a medio cargar en Ajustes sin cerrar la ventana.
    /// Avisa si hay algún destino incompleto. Devuelve si quedó a medio cambiar uno prendido que ya
    /// estaba guardado, y si se perdería una clave al cerrar.
    fn commit_settings_win(&mut self) -> (bool, bool) {
        let Some((mut s, mut edits, tab)) = self.settings_win.take() else { return (false, false) };
        let (no_key, no_server) = self.store_edits(&mut s, &mut edits, false);
        let changing = half_changed(&edits);
        self.settings_win = Some((s, edits, tab));
        self.warn_missing(&no_key, &no_server);
        (changing, !no_server.is_empty())
    }

    /// Guarda Ajustes antes de cerrar WALD. Si se perdería una clave recién pegada (falta el servidor),
    /// la primera vez devuelve false para que se vea el aviso.
    fn may_close(&mut self) -> bool {
        let (_, loses_key) = self.commit_settings_win();
        !loses_key || std::mem::replace(&mut self.close_warned, true)
    }

    fn warn_missing(&mut self, no_key: &[String], no_server: &[String]) {
        // El aviso de antes ya no va si se completó lo que faltaba.
        if std::mem::take(&mut self.missing_box) {
            self.error_box = None;
        }
        if !no_server.is_empty() {
            self.fail(tf!("Falta el servidor de {}. Pegá la dirección que te da la plataforma (empieza con rtmp:// o rtmps://) o quitá ese destino.", no_server.join(", ")));
        } else if !no_key.is_empty() {
            self.fail(tf!("Falta la clave de {}: ese cambio no se guardó. Pegala en Ajustes → Destinos.", no_key.join(", ")));
        }
        self.missing_box = !no_key.is_empty() || !no_server.is_empty();
        self.close_warned &= !no_server.is_empty();
    }

    // ----- Escenas -----

    fn add_scene(&mut self) {
        let n = self.col.scenes.len() + 1;
        let mut s = Scene::new(&tf!("Escena {}", n));
        while self.col.scenes.iter().any(|x| x.name == s.name) {
            s.name.push('*');
        }
        self.col.scenes.push(s);
        self.col.current = self.col.scenes.len() - 1;
        self.selected = None;
        self.changed();
    }

    fn duplicate_scene(&mut self, i: usize) {
        let mut s = self.col.scenes[i].clone();
        s.id = scene::new_id();
        s.name = tf!("{} (copia)", s.name);
        let mut map = std::collections::HashMap::new();
        for f in &mut s.folders {
            let n = scene::new_id();
            map.insert(f.id, n);
            f.id = n;
        }
        for it in &mut s.items {
            it.id = scene::new_id();
            it.folder = it.folder.and_then(|f| map.get(&f).copied());
        }
        self.col.scenes.insert(i + 1, s);
        self.col.current = i + 1;
        self.changed();
    }

    fn remove_scene(&mut self, i: usize) {
        if self.col.scenes.len() <= 1 {
            self.info(tr("Tiene que quedar al menos una escena"));
            return;
        }
        self.col.scenes.remove(i);
        self.col.current = self.col.current.min(self.col.scenes.len() - 1);
        self.selected = None;
        self.changed();
    }

    // ----- Fuentes -----

    fn open_add(&mut self, kind: AddKind) {
        match kind {
            AddKind::Window => self.windows = sources::list_windows(),
            AddKind::Camera => self.cameras = sources::list_cameras(),
            AddKind::Monitor => self.monitors = capture::list_monitors(),
            _ => {}
        }
        let name = match kind {
            AddKind::Monitor => tr("Pantalla"),
            AddKind::Window => tr("Ventana"),
            AddKind::Camera => tr("Cámara"),
            AddKind::Image => tr("Imagen"),
            AddKind::Color => tr("Color"),
            AddKind::Alerts => tr("Alertas de Kick"),
            AddKind::Browser => tr("Navegador"),
            AddKind::Text => tr("Texto"),
            AddKind::Video => tr("Video"),
        };
        let camera = (!self.cameras.is_empty()).then_some(0);
        let name = if kind == AddKind::Camera { self.cameras.first().map_or(name.to_string(), |c| c.name.clone()) } else { name.to_string() };
        self.add = Some(AddDialog { kind, name, monitor: capture::primary_monitor(), window: None, cursor: true, camera, image: String::new(), color: [40, 40, 48, 255], url: String::new(), size: scene::page_size_for(""), size_auto: true, text: Default::default(), video: String::new(), looped: true, has_sound: false, sound: true });
    }

    fn insert_item(&mut self, name: String, source: Source) {
        let rect = match &source {
            // La cámara entra chica, abajo a la derecha, como un recuadro de facecam.
            Source::Camera { .. } => [BASE_W as f32 - 520.0, BASE_H as f32 - 310.0, 480.0, 270.0],
            _ => [0.0, 0.0, BASE_W as f32, BASE_H as f32],
        };
        let id = scene::new_id();
        let item = Item { id, name, source, visible: true, locked: false, folder: None, rect, crop: [0.0; 4], vrect: None, look: Default::default() };
        let label = item.name.clone();
        if self.col.scene_mut().insert_new(item) {
            self.info(tf!("«{}» quedó debajo de las otras fuentes, así no las tapa. Para cambiar el orden, arrastrala en la lista", label));
        }
        self.col.share_looks();
        self.pending_fit.insert(id);
        self.selected = Some(id);
        self.changed();
    }

    fn remove_item(&mut self, id: u64) {
        self.col.scene_mut().items.retain(|i| i.id != id);
        if self.selected == Some(id) {
            self.selected = None;
        }
        if self.props == Some(id) {
            self.props = None;
        }
        self.changed();
    }

    fn add_folder(&mut self) {
        let n = self.col.scene().folders.len() + 1;
        let f = Folder { id: scene::new_id(), name: tf!("Carpeta {}", n), visible: true, open: true };
        let fid = f.id;
        self.col.scene_mut().folders.push(f);
        // Si hay una fuente elegida, entra en la carpeta nueva.
        if let Some(id) = self.selected {
            self.move_to_folder(id, Some(fid));
        }
        self.changed();
    }

    fn remove_folder(&mut self, fid: u64) {
        let s = self.col.scene_mut();
        s.folders.retain(|f| f.id != fid);
        for it in &mut s.items {
            if it.folder == Some(fid) {
                it.folder = None;
            }
        }
        self.changed();
    }

    /// Mueve una fuente a una carpeta y la deja junto a las demás de esa carpeta.
    fn move_to_folder(&mut self, id: u64, folder: Option<u64>) {
        let s = self.col.scene_mut();
        let Some(pos) = s.items.iter().position(|i| i.id == id) else { return };
        let mut it = s.items.remove(pos);
        it.folder = folder;
        let at = match folder {
            Some(f) => s.items.iter().rposition(|i| i.folder == Some(f)).map(|p| p + 1).unwrap_or(pos.min(s.items.len())),
            None => pos.min(s.items.len()),
        };
        s.items.insert(at, it);
        self.changed();
    }

    /// Bloques en el orden de la lista: una fuente suelta o una carpeta con las suyas.
    fn blocks(scene: &Scene) -> Vec<(Option<u64>, Vec<usize>)> {
        let mut out: Vec<(Option<u64>, Vec<usize>)> = Vec::new();
        for (i, it) in scene.items.iter().enumerate() {
            match it.folder.filter(|f| scene.folder(*f).is_some()) {
                Some(f) => match out.iter_mut().find(|b| b.0 == Some(f)) {
                    Some(b) => b.1.push(i),
                    None => out.push((Some(f), vec![i])),
                },
                None => out.push((None, vec![i])),
            }
        }
        for f in &scene.folders {
            if !out.iter().any(|b| b.0 == Some(f.id)) {
                out.push((Some(f.id), Vec::new()));
            }
        }
        out
    }

    fn rebuild(&mut self, blocks: Vec<(Option<u64>, Vec<usize>)>) {
        let s = self.col.scene_mut();
        let old = std::mem::take(&mut s.items);
        let mut slots: Vec<Option<Item>> = old.into_iter().map(Some).collect();
        for (_, idx) in &blocks {
            for &i in idx {
                if let Some(it) = slots[i].take() {
                    s.items.push(it);
                }
            }
        }
        let mut order = Vec::new();
        for (f, _) in &blocks {
            if let Some(f) = f {
                order.push(*f);
            }
        }
        s.folders.sort_by_key(|f| order.iter().position(|o| *o == f.id).unwrap_or(usize::MAX));
        self.changed();
    }

    /// Suelta en su lugar nuevo lo que se arrastró en la lista.
    fn drop_row(&mut self, drag: Row, to: Slot) {
        let scene = self.col.scene();
        let Some(blocks) = reorder(Self::blocks(scene), &scene.items, drag, to) else { return };
        if let Row::Item(id) = drag {
            if let Some(it) = self.item_mut(id) {
                it.folder = to.folder;
            }
        }
        self.rebuild(blocks);
    }

    /// Mientras se arrastra: la línea de dónde cae, el nombre junto al mouse y el desplazamiento de
    /// la lista cerca de los bordes. Al soltar, lo acomoda. Con Esc se cancela.
    fn drag_rows(&mut self, ui: &mut Ui, rows: &[RowAt]) {
        let Some(drag) = self.dragging else { return };
        let (pos, down, esc) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.key_pressed(egui::Key::Escape)));
        let clip = ui.clip_rect();
        // Muy lejos de la lista no se mueve nada.
        let target = pos.filter(|p| clip.expand(40.0).contains(*p)).and_then(|p| drop_at(rows, drag, p.y));
        if esc || !down {
            self.dragging = None;
            if let (false, Some((to, _))) = (esc, target) {
                self.drop_row(drag, to);
            }
            return;
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let Some(p) = pos else { return };
        if let Some((to, y)) = target {
            let x = ui.max_rect().left() + if to.folder.is_some() { 24.0 } else { 2.0 };
            let line = Rect::from_min_max(Pos2::new(x, y), Pos2::new(ui.max_rect().right() - 4.0, y + 3.0));
            ui.painter().rect_filled(line, rr(1.5), self.theme.accent);
        }
        let name = match drag {
            Row::Item(id) => self.item(id).map(|i| format!("{}  {}", i.source.icon(), i.name)),
            Row::Folder(id) => self.col.scene().folder(id).map(|f| format!("🗀  {}", f.name)),
        };
        let paint = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("arrastre")));
        let galley = paint.layout_no_wrap(short(&name.unwrap_or_default(), 32), TextStyle::Body.resolve(ui.style()), ui.visuals().strong_text_color());
        let at = Rect::from_min_size(p + Vec2::new(14.0, 6.0), galley.size() + Vec2::new(16.0, 8.0));
        paint.rect_filled(at, rr(4.0), ui.visuals().selection.bg_fill);
        paint.galley(at.min + Vec2::new(8.0, 4.0), galley, Color32::WHITE);
        let push = if p.y < clip.top() + 18.0 { 5.0 } else if p.y > clip.bottom() - 18.0 { -5.0 } else { 0.0 };
        if push != 0.0 {
            ui.scroll_with_delta(Vec2::new(0.0, push));
        }
        ui.ctx().request_repaint();
    }

    /// Sube (-1) o baja (+1) una fuente dentro de su grupo, o un bloque entero.
    fn move_item(&mut self, id: u64, dir: i32) {
        let scene = self.col.scene();
        let Some(pos) = scene.items.iter().position(|i| i.id == id) else { return };
        let folder = scene.items[pos].folder.filter(|f| scene.folder(*f).is_some());
        if folder.is_some() {
            let s = self.col.scene_mut();
            let mates: Vec<usize> = s.items.iter().enumerate().filter(|(_, i)| i.folder == folder).map(|(n, _)| n).collect();
            let k = mates.iter().position(|&n| n == pos).unwrap();
            let j = k as i32 + dir;
            if j >= 0 && (j as usize) < mates.len() {
                s.items.swap(pos, mates[j as usize]);
                self.changed();
            }
            return;
        }
        let mut blocks = Self::blocks(scene);
        let b = blocks.iter().position(|b| b.0.is_none() && b.1 == vec![pos]).unwrap();
        let j = b as i32 + dir;
        if j >= 0 && (j as usize) < blocks.len() {
            blocks.swap(b, j as usize);
            self.rebuild(blocks);
        }
    }

    fn move_folder(&mut self, fid: u64, dir: i32) {
        let mut blocks = Self::blocks(self.col.scene());
        let b = blocks.iter().position(|b| b.0 == Some(fid)).unwrap();
        let j = b as i32 + dir;
        if j >= 0 && (j as usize) < blocks.len() {
            blocks.swap(b, j as usize);
            self.rebuild(blocks);
        }
    }

    fn fit_item(&mut self, id: u64, stretch: bool) {
        let Some(it) = self.item(id) else { return };
        let (w, h) = self.source_size(&it.source).unwrap_or((BASE_W, BASE_H));
        let c = it.crop;
        let (w, h) = ((w as f32 - c[0] - c[2]).max(1.0) as u32, (h as f32 - c[1] - c[3]).max(1.0) as u32);
        let r = if stretch { [0.0, 0.0, BASE_W as f32, BASE_H as f32] } else { scene::fit(w, h) };
        if let Some(it) = self.item_mut(id) {
            it.rect = r;
        }
        self.changed();
    }

    fn center_item(&mut self, id: u64) {
        if let Some(it) = self.item_mut(id) {
            it.rect[0] = (BASE_W as f32 - it.rect[2]) / 2.0;
            it.rect[1] = (BASE_H as f32 - it.rect[3]) / 2.0;
        }
        self.changed();
    }

    /// Ajusta al tamaño real las fuentes recién agregadas, cuando ya se conoce.
    fn apply_pending_fit(&mut self) {
        if self.pending_fit.is_empty() {
            return;
        }
        let ids: Vec<u64> = self.pending_fit.iter().copied().collect();
        for id in ids {
            let Some(it) = self.item(id) else {
                self.pending_fit.remove(&id);
                continue;
            };
            let Some((w, h)) = self.source_size(&it.source) else { continue };
            let (src, rect) = (it.source.clone(), it.rect);
            // Hay juegos que arrancan con una ventana de 1x1: se espera a la de verdad.
            if matches!(src, Source::Window { .. }) && (w < 64 || h < 64) {
                continue;
            }
            if let Some(old) = self.swap_box.remove(&id) {
                if let Some(it) = self.item_mut(id) {
                    it.rect = scene::swap_rect(old, w, h);
                    it.vrect = it.vrect.map(|v| scene::contain(v, w, h));
                }
                self.pending_fit.remove(&id);
                self.changed();
                continue;
            }
            let r = match src {
                Source::Camera { .. } => {
                    let cw = 480.0;
                    let ch = cw * h as f32 / w.max(1) as f32;
                    [BASE_W as f32 - cw - 40.0, BASE_H as f32 - ch - 40.0, cw, ch]
                }
                Source::Color { .. } => [0.0, 0.0, BASE_W as f32, BASE_H as f32],
                Source::Alerts { .. } => [(BASE_W as f32 - w as f32) / 2.0, 60.0, w as f32, h as f32],
                Source::Browser { .. } if w <= BASE_W && h <= BASE_H => [(BASE_W - w) as f32 / 2.0, (BASE_H - h) as f32 / 2.0, w as f32, h as f32],
                Source::Image { .. } | Source::Video { .. } if w <= BASE_W && h <= BASE_H => {
                    [(BASE_W - w) as f32 / 2.0, (BASE_H - h) as f32 / 2.0, w as f32, h as f32]
                }
                // Un texto que cambió: queda en su lugar, con la misma escala.
                Source::Text { .. } if self.text_scale.contains_key(&id) => {
                    let k = self.text_scale.remove(&id).unwrap_or(1.0);
                    [rect[0], rect[1], w as f32 * k, h as f32 * k]
                }
                Source::Text { .. } => {
                    let (w, h) = (w.min(BASE_W) as f32, h.min(BASE_H) as f32);
                    [(BASE_W as f32 - w) / 2.0, (BASE_H as f32 - h) / 2.0, w, h]
                }
                _ => scene::fit(w, h),
            };
            if let Some(it) = self.item_mut(id) {
                it.rect = r;
            }
            self.pending_fit.remove(&id);
            self.changed();
        }
    }

    /// Las ventanas abiertas ahora.
    fn open_windows(&mut self) -> Vec<sources::WindowInfo> {
        if self.window_list.1.is_empty() || self.window_list.0.elapsed() > Duration::from_secs(2) {
            self.window_list = (Instant::now(), sources::list_windows());
        }
        self.window_list.1.clone()
    }

    /// Lista de ventanas para elegir. Devuelve la que se tocó, si no es la que ya está.
    fn window_choices(ui: &mut Ui, list: &[sources::WindowInfo], exe: &str, title: &str) -> Option<sources::WindowInfo> {
        let mut pick = None;
        for w in list {
            let current = w.exe.eq_ignore_ascii_case(exe) && w.title == title;
            let mut label = format!("{}   [{}]", short(&w.title, 46), w.exe);
            if w.area == 0 {
                label = format!("{label}  {}", tr("(minimizada)"));
            }
            if ui.selectable_label(current, label).clicked() {
                if !current {
                    pick = Some(w.clone());
                }
                ui.close_menu();
            }
        }
        if list.is_empty() {
            ui.label(tr("No hay otra ventana abierta"));
        }
        pick
    }

    /// Submenú para cambiar el juego o programa que muestra una fuente, sin borrarla.
    fn window_menu(&mut self, ui: &mut Ui, id: u64) {
        let Some(Source::Window { exe, title, .. }) = self.item(id).map(|i| i.source.clone()) else { return };
        let mut pick = None;
        ui.menu_button(tr("Cambiar juego o ventana"), |ui| {
            let list = self.open_windows();
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| pick = Self::window_choices(ui, &list, &exe, &title));
        });
        if let Some(w) = pick {
            self.swap_window(id, &w);
        }
    }

    /// La fuente pasa a mostrar otra ventana, en el mismo lugar.
    fn swap_window(&mut self, id: u64, w: &sources::WindowInfo) {
        let Some(it) = self.item_mut(id) else { return };
        let Source::Window { exe, title, .. } = &mut it.source else { return };
        // El nombre sigue a la ventana solo si nadie lo cambió a mano.
        let auto = it.name == short(title, 40);
        (*exe, *title) = (w.exe.clone(), w.title.clone());
        if auto {
            it.name = short(&w.title, 40);
        }
        it.crop = [0.0; 4];
        let rect = it.rect;
        // Si se cambia dos veces seguidas, vale el recuadro del principio.
        self.swap_box.entry(id).or_insert(rect);
        self.pending_fit.insert(id);
        self.changed();
    }

    // ----- Audio -----

    fn add_audio(&mut self, name: String, kind: AudioKind) {
        if self.col.audio.iter().any(|a| a.kind == kind) {
            self.info(tf!("«{}» ya está en el mezclador", name));
            return;
        }
        let fx = if matches!(kind, AudioKind::Mic { .. }) { scene::AudioFx::voice() } else { scene::AudioFx::default() };
        self.col.audio.push(AudioSource { id: scene::new_id(), name, kind, volume: 1.0, muted: false, fx, capture_card: false, listen: true });
        let devices = self.mic_list_now();
        fix_capture_cards(&mut self.col, &devices);
        self.changed();
    }

    /// Pone o saca del mezclador el sonido de un video de la escena.
    fn set_video_sound(&mut self, name: &str, path: &str, on: bool) {
        let kind = AudioKind::of_video(path);
        if !on {
            self.col.audio.retain(|a| a.kind != kind);
            self.changed();
        } else if !media::has_sound(path) {
            self.info(tr("Este video no tiene sonido."));
        } else if !self.col.audio.iter().any(|a| a.kind == kind) {
            self.add_audio(name.to_string(), kind);
        }
    }

    /// Micrófonos conectados, mirados recién.
    pub(crate) fn mic_list_now(&mut self) -> Vec<audio::MicDevice> {
        self.mics = (Instant::now(), audio::microphones());
        self.mics.1.clone()
    }

    /// Micrófonos conectados (se vuelve a mirar cada 3 s, por si enchufás uno).
    pub(crate) fn mic_list(&mut self) -> Vec<audio::MicDevice> {
        if self.mics.0.elapsed() > Duration::from_secs(3) || self.mics.1.is_empty() {
            self.mics = (Instant::now(), audio::microphones());
        }
        self.mics.1.clone()
    }

    /// Nombre del micrófono que usa una fuente de audio.
    pub(crate) fn mic_name(&mut self, device: &str) -> String {
        if device.is_empty() {
            let def = self.mic_list().first().map(|m| m.name.clone());
            return match def {
                Some(n) => tf!("Predeterminado de Windows ({})", n),
                None => tr("Predeterminado de Windows").into(),
            };
        }
        self.mic_list().into_iter().find(|m| m.id == device).map(|m| m.name).unwrap_or_else(|| tr("Micrófono desconectado").into())
    }

    /// Menú con los micrófonos: devuelve el id elegido ("" = predeterminado de Windows).
    pub(crate) fn mic_menu(&mut self, ui: &mut Ui, current: Option<&str>) -> Option<String> {
        let mut pick = None;
        let mark = |on: bool| if on { "✔ " } else { "    " };
        if ui.button(tf!("{}Predeterminado de Windows", mark(current == Some("")))).on_hover_text(tr("Sigue al que elijas en la configuración de sonido de Windows")).clicked() {
            pick = Some(String::new());
        }
        let list = self.mic_list();
        if list.is_empty() {
            ui.label(RichText::new(tr("No encontré micrófonos conectados")).size(12.0).color(self.theme.weak));
        }
        for m in list {
            if ui.button(format!("{}{}", mark(current == Some(m.id.as_str())), m.name)).clicked() {
                pick = Some(m.id.clone());
            }
        }
        if pick.is_some() {
            ui.close_menu();
        }
        pick
    }

    /// Cambia el dispositivo de un micrófono del mezclador (conserva volumen y efectos).
    pub(crate) fn set_mic_device(&mut self, id: u64, device: String) {
        let name = if device.is_empty() { None } else { self.mic_list().into_iter().find(|m| m.id == device).map(|m| m.name) };
        let taken = self.col.audio.iter().any(|a| a.id != id && a.kind == AudioKind::Mic { device: device.clone() });
        if taken {
            self.info(tr("Ese micrófono ya está en el mezclador"));
            return;
        }
        // Si el nombre era el automático (no lo renombraste vos), se actualiza al del micrófono nuevo.
        let old_auto = match self.col.audio.iter().find(|a| a.id == id).map(|a| a.kind.clone()) {
            Some(AudioKind::Mic { device: d }) if !d.is_empty() => self.mic_list().into_iter().find(|m| m.id == d).map(|m| short_name(&m.name)),
            _ => Some(tr("Micrófono").to_string()),
        };
        if let Some(a) = self.col.audio.iter_mut().find(|a| a.id == id) {
            let auto_name = old_auto.as_deref() == Some(a.name.as_str());
            a.kind = AudioKind::Mic { device };
            if auto_name {
                a.name = name.map(|n| short_name(&n)).unwrap_or_else(|| tr("Micrófono").into());
            }
            let n = a.name.clone();
            let devices = self.mic_list_now();
            fix_capture_cards(&mut self.col, &devices);
            self.changed();
            self.info(tf!("Ahora «{}» usa ese micrófono", n));
        }
    }

    fn app_list(&mut self) -> Vec<String> {
        if self.apps.0.elapsed() > Duration::from_secs(3) || self.apps.1.is_empty() {
            let mut list = audio::apps_with_audio();
            for w in sources::list_windows() {
                if !list.iter().any(|e| e.eq_ignore_ascii_case(&w.exe)) {
                    list.push(w.exe);
                }
            }
            list.retain(|e| !e.is_empty() && !e.eq_ignore_ascii_case("vivo.exe"));
            list.sort_by_key(|e| e.to_lowercase());
            self.apps = (Instant::now(), list);
        }
        self.apps.1.clone()
    }
}

// ---------- Paneles ----------

fn dock_title(ui: &mut Ui, t: &Theme, title: &str) {
    ui.label(RichText::new(tr(title)).size(12.5).strong().color(t.weak));
    ui.add_space(2.0);
}

/// Fila elegible con el texto a la izquierda (las de egui lo centran cuando se estiran).
/// Cómo arranca cada tipo de texto nuevo.
fn text_preset(mode: u8) -> scene::TextStyle {
    let mut st = scene::TextStyle { mode, ..Default::default() };
    match mode {
        1 => {
            st.text = tr("Empezamos en").to_string();
            st.done_text = tr("¡Arrancamos!").to_string();
            st.bg = [18, 18, 26, 200];
        }
        2 => st.text = tr("Muertes: {}").to_string(),
        _ => {
            st.text = tr("VOLVEMOS EN 5 MINUTOS").to_string();
            st.bg = [18, 18, 26, 200];
        }
    }
    st
}

/// Editor de una fuente de texto (sirve para agregarla y en Propiedades).
fn text_style_editor(ui: &mut Ui, st: &mut scene::TextStyle, theme: &Theme) {
    ui.horizontal(|ui| {
        for (m, label) in [(0u8, tr("T  Texto o cartel")), (1, tr("⏱  Cuenta regresiva")), (2, tr("#  Contador"))] {
            if ui.selectable_label(st.mode == m, label).clicked() && st.mode != m {
                let keep = (st.size, st.color, st.font.clone(), st.bold, st.outline);
                *st = text_preset(m);
                (st.size, st.color, st.font, st.bold, st.outline) = keep;
            }
        }
    });
    let hint = match st.mode {
        1 => tr("Ej.: Empezamos en"),
        2 => tr("Ej.: Muertes: {}"),
        _ => tr("Ej.: VOLVEMOS EN 5 MINUTOS"),
    };
    ui.add(egui::TextEdit::multiline(&mut st.text).hint_text(hint).desired_rows(2).desired_width(380.0));
    match st.mode {
        1 => {
            ui.horizontal(|ui| {
                ui.label(tr("Dura"));
                let mut min = st.secs / 60;
                let mut sec = st.secs % 60;
                ui.add(egui::DragValue::new(&mut min).range(0..=600).suffix(" min"));
                ui.add(egui::DragValue::new(&mut sec).range(0..=59).suffix(" s"));
                st.secs = (min * 60 + sec).max(1);
            });
            ui.horizontal(|ui| {
                ui.label(tr("Al llegar a cero dice"));
                ui.add(egui::TextEdit::singleline(&mut st.done_text).hint_text("00:00").desired_width(200.0));
            });
            ui.label(RichText::new(tr("Empieza a contar cuando la escena aparece. El tiempo va donde pongas {} o al final.")).size(11.5).color(theme.weak));
        }
        2 => {
            ui.horizontal(|ui| {
                ui.label(tr("Va en"));
                ui.add(egui::DragValue::new(&mut st.count).speed(0.2));
                if ui.button("−").clicked() {
                    st.count -= 1;
                }
                if ui.button("+").clicked() {
                    st.count += 1;
                }
                if ui.button(tr("A cero")).clicked() {
                    st.count = 0;
                }
            });
            ui.label(RichText::new(tr("En vivo lo cambiás con + y − al lado del nombre, en la lista de fuentes. El número va donde pongas {}.")).size(11.5).color(theme.weak));
        }
        _ => {}
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(tr("Letra"));
        let fonts = ["Segoe UI", "Bahnschrift", "Impact", "Arial Black", "Arial", "Verdana", "Georgia", "Consolas", "Comic Sans MS"];
        let current = if st.font.trim().is_empty() { "Segoe UI".to_string() } else { st.font.clone() };
        egui::ComboBox::from_id_salt("letra_texto").selected_text(current).width(130.0).show_ui(ui, |ui| {
            for f in fonts {
                if ui.selectable_label(st.font == f || (st.font.is_empty() && f == "Segoe UI"), f).clicked() {
                    st.font = if f == "Segoe UI" { String::new() } else { f.to_string() };
                }
            }
        });
        ui.add(egui::DragValue::new(&mut st.size).range(12..=300).suffix(" px"));
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut st.bold, tr("Negrita"));
        ui.checkbox(&mut st.italic, tr("Cursiva"));
        ui.checkbox(&mut st.outline, tr("Borde negro"));
    });
    ui.horizontal(|ui| {
        ui.label(tr("Color"));
        let mut c = Color32::from_rgba_unmultiplied(st.color[0], st.color[1], st.color[2], st.color[3]);
        if ui.color_edit_button_srgba(&mut c).changed() {
            st.color = c.to_srgba_unmultiplied();
        }
        ui.add_space(12.0);
        let mut sign = st.bg[3] > 0;
        if ui.checkbox(&mut sign, tr("Cartel de fondo")).changed() {
            st.bg = if sign { [18, 18, 26, 200] } else { [st.bg[0], st.bg[1], st.bg[2], 0] };
        }
        if sign {
            let mut b = Color32::from_rgba_unmultiplied(st.bg[0], st.bg[1], st.bg[2], st.bg[3]);
            if ui.color_edit_button_srgba(&mut b).changed() {
                st.bg = b.to_srgba_unmultiplied();
                st.bg[3] = st.bg[3].max(1);
            }
        }
    });
}

fn row_button(ui: &mut Ui, width: f32, text: RichText, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(40.0), 24.0), Sense::click());
    let v = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, rr(4.0), v.selection.bg_fill);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, rr(4.0), v.widgets.hovered.weak_bg_fill);
    }
    let galley = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Truncate), rect.width() - 12.0, TextStyle::Body);
    let pos = Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, v.text_color());
    resp
}

/// «Micrófono (Realtek(R) Audio)» → «Micrófono»; «Auriculares (HyperX Cloud)» → «HyperX Cloud».
pub(crate) fn short_name(full: &str) -> String {
    let full = full.trim();
    let (head, inner) = match (full.find('('), full.rfind(')')) {
        (Some(a), Some(b)) if b > a => (full[..a].trim(), full[a + 1..b].trim()),
        _ => (full, ""),
    };
    let generic = [tr("micrófono"), "microfono", "microphone", "mic", "entrada", "input", "auriculares", "headset", tr("línea"), "line"];
    let pick = if !inner.is_empty() && generic.iter().any(|g| head.to_lowercase().starts_with(g)) { inner } else { head };
    let pick = if pick.is_empty() { full } else { pick };
    pick.chars().take(28).collect()
}

/// Ajustes de cómo se ven las alertas (se usa en Propiedades y en el panel «Alertas»).
fn alert_style_editor(ui: &mut Ui, st: &mut scene::AlertStyle, t: &Theme, hwnd: HWND) {
    use crate::alerts::Kind;
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Aspecto"));
        for (i, n) in [tr("Tarjeta"), tr("Contorno"), tr("Solo texto")].iter().enumerate() {
            ui.selectable_value(&mut st.look, i as u8, *n);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Colores"));
        let mut fixed = st.accent.is_some();
        if ui.checkbox(&mut fixed, tr("Mismo color para todas")).on_hover_text(tr("Si está apagado, cada alerta usa su color (verde seguidores, dorado subs…)")).changed() {
            st.accent = if fixed { Some([83, 252, 24]) } else { None };
        }
        if let Some(a) = &mut st.accent {
            let mut c = Color32::from_rgb(a[0], a[1], a[2]);
            if ui.color_edit_button_srgba(&mut c).on_hover_text(tr("Color de acento")).changed() {
                *a = [c.r(), c.g(), c.b()];
            }
        }
    });
    ui.horizontal(|ui| {
        if st.look != 2 {
            ui.label(tr("Fondo"));
            let mut c = Color32::from_rgba_unmultiplied(st.bg[0], st.bg[1], st.bg[2], st.bg[3]);
            if ui.color_edit_button_srgba(&mut c).changed() {
                st.bg = c.to_srgba_unmultiplied();
            }
        }
        ui.label(tr("Texto"));
        let mut c = Color32::from_rgb(st.text[0], st.text[1], st.text[2]);
        if ui.color_edit_button_srgba(&mut c).changed() {
            st.text = [c.r(), c.g(), c.b()];
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Duración"));
        // Mientras se arrastra se guarda aparte y se aplica al soltar (cambiar el estilo rearma la fuente).
        let key = ui.id().with("alerta-segundos");
        let mut secs = ui.ctx().data(|d| d.get_temp::<f32>(key)).unwrap_or(st.secs);
        let r = ui.add(egui::Slider::new(&mut secs, 2.0..=15.0).step_by(0.5).suffix(" s"));
        if r.dragged() {
            ui.ctx().data_mut(|d| d.insert_temp(key, secs));
        } else {
            ui.ctx().data_mut(|d| d.remove::<f32>(key));
            st.secs = secs;
        }
        ui.checkbox(&mut st.sound, tr("Sonido"));
    });
    if st.sound {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Volumen"));
            let key = ui.id().with("alerta-volumen");
            let mut v = ui.ctx().data(|d| d.get_temp::<u8>(key)).unwrap_or(st.volume);
            let r = ui.add(egui::Slider::new(&mut v, 0..=100).suffix(" %"));
            if r.dragged() {
                ui.ctx().data_mut(|d| d.insert_temp(key, v));
            } else {
                ui.ctx().data_mut(|d| d.remove::<u8>(key));
                st.volume = v;
            }
        });
    }
    ui.add_space(4.0);
    ui.label(RichText::new(tr("Qué alertas mostrar y con qué título")).size(12.0).color(t.weak));
    // Que se note que cada alerta puede tener su música y su GIF.
    egui::Frame::new().fill(t.accent.gamma_multiply(0.12)).stroke(Stroke::new(1.0_f32, t.accent.gamma_multiply(0.45))).corner_radius(rr(6.0)).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(tr("🎵 Podés ponerle a cada alerta tu propia música o sonido (mp3, wav) y un GIF animado que sale arriba de la tarjeta.")).size(12.5).color(t.text)).wrap());
    });
    ui.add_space(2.0);
    let file_name = |p: &str| {
        let n = std::path::Path::new(p).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        if n.chars().count() > 18 { format!("{}…", n.chars().take(17).collect::<String>()) } else { n }
    };
    for k in Kind::ALL {
        let i = k.index();
        egui::Frame::new().fill(t.widget.gamma_multiply(0.35)).corner_radius(rr(6.0)).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add_sized([130.0, 22.0], egui::Checkbox::new(&mut st.events[i], k.label()));
                let w = (ui.available_width() - 70.0).max(60.0);
                ui.add_sized([w, 22.0], egui::TextEdit::singleline(&mut st.titles[i]).hint_text(k.title()).char_limit(28));
                if ui.small_button(tr("Probar")).on_hover_text(tr("Manda una alerta de ejemplo")).clicked() {
                    crate::alerts::test_kind(k);
                }
            });
            if !st.events[i] {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.add_space(22.0);
                // Música propia.
                let has = !st.sounds[i].is_empty();
                let (txt, fill, color) = if has { (format!("🎵 {}", file_name(&st.sounds[i])), t.accent, Color32::BLACK) } else { (tr("🎵 Poner música").to_string(), t.widget, t.text) };
                let tip = if has { tr("Cambiar la música") } else { tr("Elegir una música o sonido (mp3, wav). Si no, suena el «tic-tic» de WALD") };
                if ui.add(egui::Button::new(RichText::new(txt).size(12.5).color(color)).fill(fill)).on_hover_text(tip).clicked() {
                    if let Some(p) = host::pick_file(hwnd, tr("Música y sonidos"), "*.mp3;*.wav;*.wma") {
                        st.sounds[i] = p;
                    }
                }
                if has {
                    if ui.small_button("▶").on_hover_text(tr("Escuchar")).clicked() {
                        crate::alerts::play_sound(&st.sounds[i], st.volume);
                    }
                    if ui.small_button("⏹").on_hover_text(tr("Parar")).clicked() {
                        crate::alerts::stop_sound();
                    }
                    if ui.small_button("✖").on_hover_text(tr("Volver al «tic-tic»")).clicked() {
                        st.sounds[i].clear();
                    }
                }
                ui.add_space(6.0);
                // GIF animado.
                let has = !st.gifs[i].is_empty();
                let (txt, fill, color) = if has { (format!("🖼 {}", file_name(&st.gifs[i])), t.accent, Color32::BLACK) } else { (tr("🖼 Poner GIF").to_string(), t.widget, t.text) };
                let tip = if has { tr("Cambiar el GIF") } else { tr("Elegir un GIF animado (sale arriba de la tarjeta)") };
                if ui.add(egui::Button::new(RichText::new(txt).size(12.5).color(color)).fill(fill)).on_hover_text(tip).clicked() {
                    if let Some(p) = host::pick_file(hwnd, tr("GIF animado"), "*.gif") {
                        st.gifs[i] = p;
                    }
                }
                if has && ui.small_button("✖").on_hover_text(tr("Quitar el GIF")).clicked() {
                    st.gifs[i].clear();
                }
            });
        });
        ui.add_space(3.0);
    }
}

/// Al poner o sacar el primer GIF la fuente cambia de alto: se agranda hacia arriba para que
/// la tarjeta quede en el mismo lugar.
fn fit_alert_rect(it: &mut scene::Item, had_gif: bool, has_gif: bool) {
    use crate::alerts::{CARD_H, GIF_H};
    if had_gif == has_gif {
        return;
    }
    let (from, to) = if has_gif { (CARD_H, GIF_H + CARD_H) } else { (GIF_H + CARD_H, CARD_H) };
    let k = to as f32 / from as f32;
    let fix = |r: [f32; 4]| [r[0], (r[1] - r[3] * (k - 1.0)).max(0.0), r[2], r[3] * k];
    it.rect = fix(it.rect);
    if let Some(v) = it.vrect {
        it.vrect = Some(fix(v));
    }
}

/// Pantalla verde: filas de la grilla de Propiedades.
fn chroma_editor(ui: &mut Ui, chroma: &mut Option<scene::Chroma>) {
    use scene::Chroma;
    ui.label(tr("Pantalla verde"));
    let mut on = chroma.is_some();
    if ui.checkbox(&mut on, tr("Quitar el fondo de color")).on_hover_text(tr("Si tenés una tela verde o azul detrás, deja ver lo que haya debajo en la lista")).changed() {
        *chroma = on.then(Chroma::default);
    }
    ui.end_row();
    let Some(c) = chroma else { return };
    ui.label(tr("Color del fondo"));
    ui.horizontal(|ui| {
        for (name, color) in [(tr("Verde"), Chroma::GREEN), (tr("Azul"), Chroma::BLUE)] {
            if ui.selectable_label(c.color == color, name).clicked() {
                c.color = color;
            }
        }
        ui.color_edit_button_srgb(&mut c.color).on_hover_text(tr("Otro color"));
    });
    ui.end_row();
    let base = Chroma::default();
    let rows: [(&str, &str, &mut i32, i32); 3] = [
        (tr("Cuánto quita"), tr("Subilo si queda fondo sin quitar. Bajalo si te borra partes a vos"), &mut c.similarity, base.similarity),
        (tr("Borde suave"), tr("Más alto: el contorno queda más difuso"), &mut c.smoothness, base.smoothness),
        (tr("Sacar reflejo"), tr("Quita el tinte que deja la tela en el pelo y la ropa"), &mut c.spill, base.spill),
    ];
    for (name, tip, v, back) in rows {
        ui.label(name).on_hover_text(tip);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = 200.0;
            if ui.add(egui::Slider::new(v, 1..=100)).on_hover_text(tip).double_clicked() {
                *v = back;
            }
        });
        ui.end_row();
    }
}

/// Brillo, contraste y color de la cámara: filas de la grilla de Propiedades.
/// Resolución y cuadros por segundo: solo lo que esa cámara ofrece. Devuelve lo elegido, si cambió.
fn cam_mode_editor(ui: &mut Ui, link: &str, mode: scene::CamMode, t: &Theme) -> Option<scene::CamMode> {
    let st = sources::cam_state(link).unwrap_or_default();
    let mut m = mode;
    let mut sizes: Vec<(u32, u32)> = st.modes.iter().filter(|n| n.h <= 1080 && n.h > 0).map(|n| (n.w, n.h)).collect();
    sizes.sort_by_key(|s| std::cmp::Reverse(s.0 * s.1));
    sizes.dedup();
    let rates = |m: scene::CamMode| {
        let mut v: Vec<u32> = st.modes.iter().filter(|n| n.fps > 0 && n.h <= 1080 && (m.h == 0 || (n.w, n.h) == (m.w, m.h))).map(|n| n.fps).collect();
        v.sort_by(|a, b| b.cmp(a));
        v.dedup();
        v
    };
    ui.label(tr("Resolución"));
    let shown = if m.h == 0 { tr("Automática").to_string() } else { format!("{} × {}", m.w, m.h) };
    egui::ComboBox::from_id_salt("cam_size").width(150.0).selected_text(shown).show_ui(ui, |ui| {
        if ui.selectable_label(m.h == 0, tr("Automática")).clicked() {
            (m.w, m.h) = (0, 0);
        }
        for (w, h) in &sizes {
            if ui.selectable_label((m.w, m.h) == (*w, *h), format!("{w} × {h}")).clicked() {
                (m.w, m.h) = (*w, *h);
            }
        }
    });
    ui.end_row();
    // Al cambiar de tamaño puede que ya no estén esos cuadros.
    if m != mode && m.fps > 0 && !rates(m).contains(&m.fps) {
        m.fps = 0;
    }
    ui.label(tr("Cuadros por segundo"));
    ui.vertical(|ui| {
        let list = rates(m);
        let shown = if m.fps == 0 { tr("Automáticos").to_string() } else { m.fps.to_string() };
        egui::ComboBox::from_id_salt("cam_fps").width(150.0).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(m.fps == 0, tr("Automáticos")).clicked() {
                m.fps = 0;
            }
            for f in &list {
                if ui.selectable_label(m.fps == *f, f.to_string()).clicked() {
                    m.fps = *f;
                }
            }
        });
        let small = |s: String| RichText::new(s).size(12.0).color(t.weak);
        match st.now {
            None => drop(ui.label(small(tr("Las opciones aparecen cuando la cámara está andando.").into()))),
            Some(n) => {
                let real = if st.real > 0.0 { tf!("Llegan {} por segundo.", format!("{:.0}", st.real)) } else { String::new() };
                ui.label(small(format!("{} × {} · {} fps. {real}", n.w, n.h, n.fps)));
                if st.real > 0.0 && st.real < n.fps as f32 * 0.8 {
                    ui.label(RichText::new(tr("Con poca luz muchas cámaras mandan menos cuadros: probá con más luz.")).size(12.0).color(Color32::from_rgb(240, 180, 60)));
                } else if list.first() == Some(&n.fps) && n.fps < 60 {
                    ui.label(small(tf!("Es lo máximo que da esta cámara en ese tamaño: {}.", n.fps)));
                }
            }
        }
    });
    ui.end_row();
    // Que se actualice lo que llega aunque no se mueva el mouse.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    (m != mode).then_some(m)
}

fn cam_look_editor(ui: &mut Ui, look: &mut scene::CamLook, t: &Theme) {
    let rows: [(&str, &str, &mut i32); 5] = [
        (tr("Brillo"), tr("Más claro o más oscuro"), &mut look.brightness),
        (tr("Contraste"), tr("Más diferencia entre lo claro y lo oscuro"), &mut look.contrast),
        (tr("Sombras"), tr("Aclara lo oscuro sin quemar lo claro: sirve si tenés poca luz"), &mut look.shadows),
        (tr("Intensidad del color"), tr("Todo a la izquierda: blanco y negro"), &mut look.saturation),
        (tr("Calidez"), tr("A la izquierda más azul, a la derecha más naranja"), &mut look.warmth),
    ];
    for (name, tip, v) in rows {
        ui.label(name).on_hover_text(tip);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = 200.0;
            // Doble clic: vuelve esa barra al medio.
            if ui.add(egui::Slider::new(v, -100..=100)).on_hover_text(tip).double_clicked() {
                *v = 0;
            }
        });
        ui.end_row();
    }
    ui.label("");
    ui.vertical(|ui| {
        let original = scene::CamLook { chroma: look.chroma, ..Default::default() };
        if ui.add_enabled(*look != original, egui::Button::new(tr("Volver a la imagen original"))).clicked() {
            *look = original;
        }
        ui.label(RichText::new(tr("Se usa en todas las escenas que tengan esta cámara.")).size(12.0).color(t.weak));
    });
    ui.end_row();
}

fn icon_button(ui: &mut Ui, icon: &str, tip: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(icon).size(15.0)).min_size(Vec2::new(28.0, 24.0))).on_hover_text(tip)
}

fn small_toggle(ui: &mut Ui, on: bool, icon_on: &str, icon_off: &str, tip: &str, t: &Theme) -> bool {
    let txt = RichText::new(if on { icon_on } else { icon_off }).size(13.0).color(if on { t.text } else { t.weak });
    ui.add(egui::Button::new(txt).frame(false).min_size(Vec2::new(20.0, 20.0))).on_hover_text(tip).clicked()
}

impl Vivo {
    fn scenes_panel(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let footer = 34.0;
        let list_h = (ui.available_height() - footer).max(40.0);
        egui::ScrollArea::vertical().id_salt("escenas").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            let mut action: Option<(usize, u8)> = None;
            for i in 0..self.col.scenes.len() {
                if let Some(Rename::Scene(ri, text)) = &mut self.rename {
                    if *ri == i {
                        let r = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
                        // Pedir el foco solo si no lo tiene: pedirlo siempre anulaba el Enter.
                        if !r.has_focus() && !r.lost_focus() {
                            r.request_focus();
                        }
                        if r.lost_focus() {
                            action = Some((i, 9));
                        }
                        continue;
                    }
                }
                let sel = i == self.col.current;
                let name = self.col.scenes[i].name.clone();
                let r = row_button(ui, ui.available_width(), RichText::new(name).color(t.text), sel);
                let on_air = self.air.as_ref().is_some_and(|a| a.id == self.col.scenes[i].id);
                if on_air {
                    ui.painter().circle_filled(Pos2::new(r.rect.right() - 11.0, r.rect.center().y), 4.0, t.live);
                }
                let r = if on_air { r.on_hover_text(tr("La está viendo la gente")) } else { r };
                if r.clicked() {
                    action = Some((i, 0));
                }
                if r.double_clicked() {
                    action = Some((i, 1));
                }
                r.context_menu(|ui| {
                    if self.air.is_some() && ui.button(tr("Pasar al aire")).clicked() {
                        action = Some((i, 4));
                        ui.close_menu();
                    }
                    if ui.button(tr("Renombrar")).clicked() {
                        action = Some((i, 1));
                        ui.close_menu();
                    }
                    if ui.button(tr("Duplicar")).clicked() {
                        action = Some((i, 2));
                        ui.close_menu();
                    }
                    if ui.button(tr("Eliminar")).clicked() {
                        action = Some((i, 3));
                        ui.close_menu();
                    }
                });
            }
            match action {
                Some((i, 0)) => {
                    if self.col.current != i {
                        self.col.current = i;
                        self.selected = None;
                        self.changed();
                    }
                }
                Some((i, 1)) => self.rename = Some(Rename::Scene(i, self.col.scenes[i].name.clone())),
                Some((i, 2)) => self.duplicate_scene(i),
                Some((i, 3)) => self.remove_scene(i),
                Some((i, 4)) => self.show_scene(i),
                Some((_, 9)) => {
                    if let Some(Rename::Scene(i, text)) = self.rename.take() {
                        if !text.trim().is_empty() {
                            self.col.scenes[i].name = text.trim().to_string();
                            self.changed();
                        }
                    }
                }
                _ => {}
            }
        });
        ui.horizontal(|ui| {
            if icon_button(ui, "+", tr("Agregar escena")).clicked() {
                self.add_scene();
            }
            if icon_button(ui, "−", tr("Eliminar escena")).clicked() {
                self.remove_scene(self.col.current);
            }
            let c = self.col.current;
            if icon_button(ui, "▲", tr("Subir")).clicked() && c > 0 {
                self.col.scenes.swap(c, c - 1);
                self.col.current -= 1;
                self.changed();
            }
            if icon_button(ui, "▼", tr("Bajar")).clicked() && c + 1 < self.col.scenes.len() {
                self.col.scenes.swap(c, c + 1);
                self.col.current += 1;
                self.changed();
            }
            if ui.add(egui::Button::new(RichText::new(tr("★ Perfiles")).size(12.5)).min_size(Vec2::new(0.0, 24.0))).on_hover_text(tr("Escenas listas para Gaming, Just Chatting o IRL")).clicked() {
                self.profiles.open = true;
            }
        });
    }

    fn add_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(290.0);
        let weak = self.theme.weak;
        let group = |ui: &mut Ui, s: &str| {
            ui.add_space(2.0);
            ui.label(RichText::new(s).size(11.5).strong().color(weak));
        };
        group(ui, tr("LO QUE SE CAPTURA"));
        for (kind, label) in [
            (AddKind::Monitor, tr("🖥  Pantalla completa")),
            (AddKind::Window, tr("🗔  Ventana de una aplicación")),
            (AddKind::Camera, tr("📷  Cámara")),
        ] {
            if ui.button(label).clicked() {
                self.open_add(kind);
                ui.close_menu();
            }
        }
        ui.separator();
        group(ui, tr("OVERLAYS Y DISEÑO"));
        for (kind, mode, label) in [
            (AddKind::Image, 0, tr("🖼  Imagen, foto o GIF")),
            (AddKind::Video, 0, tr("🎞  Video")),
            (AddKind::Text, 0, tr("T  Texto o cartel")),
            (AddKind::Text, 1, tr("⏱  Cuenta regresiva")),
            (AddKind::Text, 2, tr("#  Contador (muertes, kills…)")),
            (AddKind::Browser, 0, tr("🌐  Página web o chat (link)")),
            (AddKind::Alerts, 0, tr("🔔  Alertas de Kick")),
            (AddKind::Color, 0, tr("⬛  Color de fondo")),
        ] {
            if ui.button(label).clicked() {
                self.open_add(kind);
                if kind == AddKind::Text {
                    if let Some(d) = &mut self.add {
                        d.text = text_preset(mode);
                        d.name = match mode {
                            1 => tr("Cuenta regresiva"),
                            2 => tr("Contador"),
                            _ => tr("Texto"),
                        }
                        .to_string();
                    }
                }
                ui.close_menu();
            }
        }
        ui.label(RichText::new(tr("Lo que está más arriba en la lista se ve adelante. Se mueve y se agranda con el mouse en la vista previa.")).size(11.0).color(weak));
        ui.separator();
        if ui.button(tr("🗀  Carpeta")).clicked() {
            self.add_folder();
            ui.close_menu();
        }
    }

    fn item_row(&mut self, ui: &mut Ui, idx: usize, indent: bool, act: &mut Vec<(u64, u8, Option<u64>)>, rows: &mut Vec<RowAt>) {
        let t = self.theme;
        let it = self.col.scene().items[idx].clone();
        let sel = self.selected == Some(it.id);
        let err = self.source_error(&it.source);
        ui.horizontal(|ui| {
            if indent {
                ui.add_space(16.0);
            }
            if let Some(Rename::Item(rid, text)) = &mut self.rename {
                if *rid == it.id {
                    let r = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width() - 50.0));
                    // Pedir el foco solo si no lo tiene: pedirlo siempre anulaba el Enter.
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                    }
                    if r.lost_focus() {
                        act.push((it.id, 9, None));
                    }
                    return;
                }
            }
            let w = ui.available_width() - 48.0;
            let mut text = RichText::new(format!("{}  {}", it.source.icon(), it.name));
            if !self.col.scene().shown(&it) {
                text = text.color(t.weak);
            }
            let r = row_button(ui, w, text, sel).interact(Sense::click_and_drag());
            rows.push(RowAt { row: Row::Item(it.id), folder: if indent { it.folder } else { None }, top: r.rect.top(), bottom: r.rect.bottom() + ui.spacing().item_spacing.y });
            if r.drag_started() {
                self.dragging = Some(Row::Item(it.id));
                act.push((it.id, 0, None));
            }
            let r = match &err {
                Some(e) => r.on_hover_text(format!("⚠ {e}")),
                None => r.on_hover_text(it.source.kind_label()),
            };
            if r.clicked() {
                act.push((it.id, 0, None));
            }
            if r.double_clicked() {
                act.push((it.id, 7, None));
            }
            r.context_menu(|ui| {
                let label = if matches!(it.source, Source::Camera { .. }) { tr("FPS, color y pantalla verde…") } else { tr("Propiedades") };
                if ui.button(label).clicked() {
                    act.push((it.id, 7, None));
                    ui.close_menu();
                }
                self.window_menu(ui, it.id);
                if ui.button(tr("Renombrar")).clicked() {
                    act.push((it.id, 1, None));
                    ui.close_menu();
                }
                ui.menu_button(tr("Mover a carpeta"), |ui| {
                    if ui.button(tr("(sin carpeta)")).clicked() {
                        act.push((it.id, 4, None));
                        ui.close_menu();
                    }
                    for f in self.col.scene().folders.clone() {
                        if ui.button(format!("🗀 {}", f.name)).clicked() {
                            act.push((it.id, 4, Some(f.id)));
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
                if ui.button(tr("Ajustar a la pantalla")).clicked() {
                    act.push((it.id, 5, None));
                    ui.close_menu();
                }
                if ui.button(tr("Estirar a la pantalla")).clicked() {
                    act.push((it.id, 6, None));
                    ui.close_menu();
                }
                if ui.button(tr("Centrar")).clicked() {
                    act.push((it.id, 8, None));
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(tr("Eliminar")).clicked() {
                    act.push((it.id, 3, None));
                    ui.close_menu();
                }
            });
            if err.is_some() {
                ui.label(RichText::new("⚠").color(Color32::from_rgb(240, 180, 60)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_toggle(ui, !it.locked, "🔓", "🔒", tr("Bloquear"), &t) {
                    act.push((it.id, 10, None));
                }
                if small_toggle(ui, it.visible, "👁", "◌", tr("Mostrar u ocultar"), &t) {
                    act.push((it.id, 11, None));
                }
                // Contador: se cambia en vivo desde la lista.
                if matches!(&it.source, Source::Text { style } if style.mode == 2) {
                    if ui.small_button("+").on_hover_text(tr("Sumar 1")).clicked() {
                        act.push((it.id, 14, None));
                    }
                    if ui.small_button("−").on_hover_text(tr("Restar 1")).clicked() {
                        act.push((it.id, 15, None));
                    }
                }
            });
        });
    }

    /// El juego quedó encima de la cámara, el chat o las alertas: lo dice y ofrece bajarlo.
    fn covering_note(&mut self, ui: &mut Ui) {
        let Some((id, n)) = self.col.scene().covering().filter(|(id, _)| !self.cover_ok.contains(id)) else { return };
        let name = self.item(id).map(|i| i.name.clone()).unwrap_or_default();
        egui::Frame::new().fill(Color32::from_rgba_unmultiplied(240, 180, 60, 28)).corner_radius(rr(6.0)).inner_margin(6.0).show(ui, |ui| {
            let text = if n == 1 { tf!("«{}» está tapando una fuente", name) } else { tf!("«{}» está tapando {} fuentes", name, n) };
            ui.label(RichText::new(text).size(12.5).color(Color32::from_rgb(240, 180, 60)));
            ui.horizontal(|ui| {
                if ui.button(tr("Ponerlo abajo")).on_hover_text(tr("Las otras fuentes se van a ver encima del juego")).clicked() {
                    self.col.scene_mut().sink(id);
                    self.changed();
                }
                if ui.button(tr("Dejarlo así")).clicked() {
                    self.cover_ok.insert(id);
                }
            });
        });
    }

    fn sources_panel(&mut self, ui: &mut Ui) {
        self.covering_note(ui);
        let t = self.theme;
        let footer = 34.0;
        let list_h = (ui.available_height() - footer).max(40.0);
        let mut act: Vec<(u64, u8, Option<u64>)> = Vec::new();
        let mut fact: Vec<(u64, u8)> = Vec::new();
        let mut rows: Vec<RowAt> = Vec::new();
        egui::ScrollArea::vertical().id_salt("fuentes").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            if self.col.scene().items.is_empty() && self.col.scene().folders.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(tr("No hay fuentes. Tocá + para agregar tu pantalla, una ventana o la cámara.")).color(t.weak));
            }
            for (folder, idx) in Self::blocks(self.col.scene()) {
                match folder {
                    None => self.item_row(ui, idx[0], false, &mut act, &mut rows),
                    Some(fid) => {
                        let Some(f) = self.col.scene().folder(fid).cloned() else { continue };
                        ui.horizontal(|ui| {
                            if small_toggle(ui, f.open, "▾", "▸", tr("Abrir o cerrar"), &t) {
                                fact.push((fid, 0));
                            }
                            if let Some(Rename::Folder(rid, text)) = &mut self.rename {
                                if *rid == fid {
                                    let r = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width() - 50.0));
                                    // Pedir el foco solo si no lo tiene: pedirlo siempre anulaba el Enter.
                                    if !r.has_focus() && !r.lost_focus() {
                                        r.request_focus();
                                    }
                                    if r.lost_focus() {
                                        fact.push((fid, 9));
                                    }
                                    return;
                                }
                            }
                            let w = ui.available_width() - 28.0;
                            let mut text = RichText::new(format!("🗀  {}", f.name)).strong();
                            if !f.visible {
                                text = text.color(t.weak);
                            }
                            let r = row_button(ui, w, text, false).interact(Sense::click_and_drag());
                            rows.push(RowAt { row: Row::Folder(fid), folder: None, top: r.rect.top(), bottom: r.rect.bottom() + ui.spacing().item_spacing.y });
                            if r.drag_started() {
                                self.dragging = Some(Row::Folder(fid));
                            }
                            if r.clicked() {
                                fact.push((fid, 0));
                            }
                            if r.double_clicked() {
                                fact.push((fid, 1));
                            }
                            r.context_menu(|ui| {
                                if ui.button(tr("Renombrar")).clicked() {
                                    fact.push((fid, 1));
                                    ui.close_menu();
                                }
                                if ui.button(tr("Subir")).clicked() {
                                    fact.push((fid, 4));
                                    ui.close_menu();
                                }
                                if ui.button(tr("Bajar")).clicked() {
                                    fact.push((fid, 5));
                                    ui.close_menu();
                                }
                                if ui.button(tr("Eliminar carpeta (deja las fuentes)")).clicked() {
                                    fact.push((fid, 3));
                                    ui.close_menu();
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if small_toggle(ui, f.visible, "👁", "◌", tr("Mostrar u ocultar la carpeta"), &t) {
                                    fact.push((fid, 2));
                                }
                            });
                        });
                        if f.open {
                            if idx.is_empty() {
                                ui.horizontal(|ui| {
                                    ui.add_space(20.0);
                                    ui.add(egui::Label::new(RichText::new(tr("vacía: clic derecho en una fuente → Mover a carpeta")).size(12.0).color(t.weak)).wrap());
                                });
                            }
                            for i in idx {
                                self.item_row(ui, i, true, &mut act, &mut rows);
                            }
                        }
                    }
                }
            }
            self.drag_rows(ui, &rows);
        });
        ui.horizontal(|ui| {
            ui.menu_button(RichText::new("+").size(15.0), |ui| self.add_menu(ui)).response.on_hover_text(tr("Agregar fuente o carpeta"));
            if icon_button(ui, "−", tr("Eliminar la fuente elegida")).clicked() {
                if let Some(id) = self.selected {
                    act.push((id, 3, None));
                }
            }
            if icon_button(ui, "⚙", tr("Propiedades")).clicked() {
                if let Some(id) = self.selected {
                    act.push((id, 7, None));
                }
            }
            if icon_button(ui, "▲", tr("Subir")).clicked() {
                if let Some(id) = self.selected {
                    act.push((id, 12, None));
                }
            }
            if icon_button(ui, "▼", tr("Bajar")).clicked() {
                if let Some(id) = self.selected {
                    act.push((id, 13, None));
                }
            }
            if icon_button(ui, "🗀", tr("Nueva carpeta (con la fuente elegida adentro)")).clicked() {
                self.add_folder();
            }
        });

        for (id, a, f) in act {
            match a {
                0 => self.selected = Some(id),
                1 => self.rename = Some(Rename::Item(id, self.item(id).map(|i| i.name.clone()).unwrap_or_default())),
                3 => self.remove_item(id),
                4 => self.move_to_folder(id, f),
                5 => self.fit_item(id, false),
                6 => self.fit_item(id, true),
                7 => {
                    self.selected = Some(id);
                    self.props = Some(id);
                }
                8 => self.center_item(id),
                9 => {
                    if let Some(Rename::Item(id, text)) = self.rename.take() {
                        if let Some(it) = self.item_mut(id) {
                            if !text.trim().is_empty() {
                                it.name = text.trim().to_string();
                            }
                        }
                        self.changed();
                    }
                }
                10 => {
                    if let Some(it) = self.item_mut(id) {
                        it.locked = !it.locked;
                    }
                    self.changed();
                }
                11 => {
                    if let Some(it) = self.item_mut(id) {
                        it.visible = !it.visible;
                    }
                    self.changed();
                }
                12 => self.move_item(id, -1),
                13 => self.move_item(id, 1),
                14 | 15 => self.bump_counter(id, if a == 14 { 1 } else { -1 }),
                _ => {}
            }
        }
        for (fid, a) in fact {
            match a {
                0 => {
                    if let Some(f) = self.col.scene_mut().folders.iter_mut().find(|f| f.id == fid) {
                        f.open = !f.open;
                    }
                    self.dirty.get_or_insert_with(Instant::now);
                }
                1 => self.rename = Some(Rename::Folder(fid, self.col.scene().folder(fid).map(|f| f.name.clone()).unwrap_or_default())),
                2 => {
                    if let Some(f) = self.col.scene_mut().folders.iter_mut().find(|f| f.id == fid) {
                        f.visible = !f.visible;
                    }
                    self.changed();
                }
                3 => self.remove_folder(fid),
                4 => self.move_folder(fid, -1),
                5 => self.move_folder(fid, 1),
                9 => {
                    if let Some(Rename::Folder(fid, text)) = self.rename.take() {
                        if let Some(f) = self.col.scene_mut().folders.iter_mut().find(|f| f.id == fid) {
                            if !text.trim().is_empty() {
                                f.name = text.trim().to_string();
                            }
                        }
                        self.changed();
                    }
                }
                _ => {}
            }
        }
    }

    fn mixer_panel(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let footer = 34.0;
        let list_h = (ui.available_height() - footer).max(40.0);
        let mut remove = None;
        let mut rename_done = false;
        let mut changed = false;
        let mut pick_mic: Option<(u64, String)> = None;
        let mut tune = None;
        let mic_devices: Vec<String> = self.col.audio.iter().filter_map(|a| if let AudioKind::Mic { device } = &a.kind { Some(device.clone()) } else { None }).collect();
        let mut mic_names = std::collections::HashMap::new();
        for d in mic_devices {
            let n = self.mic_name(&d);
            mic_names.insert(d, n);
        }
        let mics_now = if mic_names.is_empty() { Vec::new() } else { self.mic_list() };
        egui::ScrollArea::vertical().id_salt("mezclador").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            if self.col.audio.is_empty() {
                ui.label(RichText::new(tr("Sin audio. Tocá + para agregar el micrófono, el escritorio o una aplicación.")).color(t.weak));
            }
            for a in self.col.audio.iter_mut() {
                let err = self.engine.audio.errors.lock().unwrap().get(&a.id).cloned();
                let db = self.engine.audio.level(a.id);
                ui.horizontal(|ui| {
                    let icon = match a.kind {
                        _ if a.kind.video().is_some() => "🎞",
                        AudioKind::Mic { .. } => "🎤",
                        AudioKind::Desktop => "🔈",
                        AudioKind::App { .. } => "🎮",
                    };
                    if let Some(Rename::Audio(rid, text)) = &mut self.rename {
                        if *rid == a.id {
                            let r = ui.add(egui::TextEdit::singleline(text).desired_width(160.0));
                            // Pedir el foco solo si no lo tiene: pedirlo siempre anulaba el Enter.
                            if !r.has_focus() && !r.lost_focus() {
                                r.request_focus();
                            }
                            if r.lost_focus() {
                                rename_done = true;
                            }
                            return;
                        }
                    }
                    // En un mezclador angosto el nombre se acorta: a la derecha van el volumen y los botones.
                    let narrow = ui.available_width() < 300.0;
                    let used = 104.0 + if Self::can_tune(a) { 72.0 } else { 0.0 } + if err.is_none() { 0.0 } else if narrow { 20.0 } else { 100.0 };
                    let r = ui.scope(|ui| {
                        ui.set_max_width((ui.available_width() - used).max(44.0));
                        ui.add(egui::Label::new(RichText::new(format!("{icon}  {}", a.name)).strong()).truncate())
                    });
                    let r = r.inner;
                    let tip = match &a.kind {
                        k if k.video().is_some() => tr(VIDEO_SOUND_NOTE).to_string(),
                        AudioKind::App { exe } => tf!("Solo el sonido de {}", exe),
                        AudioKind::Mic { device } => tf!("Usa: {}", mic_names.get(device).cloned().unwrap_or_default()),
                        AudioKind::Desktop => tr("Todo lo que suena en la computadora").into(),
                    };
                    let r = r.on_hover_text(tip).interact(Sense::click());
                    let id = a.id;
                    let name = a.name.clone();
                    r.context_menu(|ui| {
                        if ui.button(tr("Renombrar")).clicked() {
                            self.rename = Some(Rename::Audio(id, name.clone()));
                            ui.close_menu();
                        }
                        if ui.button(tr("Quitar del mezclador")).clicked() {
                            remove = Some(id);
                            ui.close_menu();
                        }
                    });
                    if let Some(e) = &err {
                        ui.label(RichText::new(if narrow { "⚠" } else { tr("⚠ no disponible") }).size(12.0).color(Color32::from_rgb(240, 180, 60))).on_hover_text(e);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mic_dev = if let AudioKind::Mic { device } = &a.kind { Some(device.clone()) } else { None };
                        ui.menu_button("⋮", |ui| {
                            if let Some(cur) = &mic_dev {
                                ui.label(RichText::new(tr("Qué micrófono usar")).size(12.0).color(t.weak));
                                let mark = |on: bool| if on { "✔ " } else { "    " };
                                if ui.button(tf!("{}Predeterminado de Windows", mark(cur.is_empty()))).clicked() {
                                    pick_mic = Some((id, String::new()));
                                    ui.close_menu();
                                }
                                for m in &mics_now {
                                    if ui.button(format!("{}{}", mark(*cur == m.id), m.name)).clicked() {
                                        pick_mic = Some((id, m.id.clone()));
                                        ui.close_menu();
                                    }
                                }
                                if mics_now.is_empty() {
                                    ui.label(RichText::new(tr("No encontré micrófonos conectados")).size(12.0).color(t.weak));
                                }
                                ui.separator();
                            }
                            if ui.button(tr("Renombrar")).clicked() {
                                self.rename = Some(Rename::Audio(id, name.clone()));
                                ui.close_menu();
                            }
                            if ui.button(tr("Quitar del mezclador")).clicked() {
                                remove = Some(id);
                                ui.close_menu();
                            }
                        })
                        .response
                        .on_hover_text(if mic_dev.is_some() { tr("Elegir micrófono, renombrar o quitar") } else { tr("Renombrar o quitar") });
                        if Self::can_tune(a) && ui.small_button(tr("Ajustar")).on_hover_text(tr("Hablás unos segundos y WALD deja tu voz al volumen justo")).clicked() {
                            tune = Some(a.id);
                        }
                        if a.muted {
                            ui.label(RichText::new(tr("Silenciado")).size(12.0).strong().color(MUTED));
                        } else {
                            let vol_db = if a.volume <= 0.0001 { "-∞".to_string() } else { format!("{:.1} dB", 20.0 * a.volume.log10()) };
                            ui.label(RichText::new(vol_db).size(12.0).color(t.weak));
                        }
                    });
                });
                // Medidor: de -60 dB a 0 dB, verde, amarillo y rojo como en cualquier mezclador.
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, rr(2.0), t.bg);
                let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
                let muted = a.muted;
                let seg = |s0: f32, s1: f32, c: Color32| {
                    let lo = s0.min(frac);
                    let hi = s1.min(frac);
                    if hi > lo {
                        let r = Rect::from_min_max(Pos2::new(rect.left() + rect.width() * lo, rect.top()), Pos2::new(rect.left() + rect.width() * hi, rect.bottom()));
                        p.rect_filled(r, rr(1.0), if muted { t.weak } else { c });
                    }
                    if s1 > frac {
                        let r = Rect::from_min_max(Pos2::new(rect.left() + rect.width() * hi.max(s0), rect.top()), Pos2::new(rect.left() + rect.width() * s1, rect.bottom()));
                        p.rect_filled(r, rr(1.0), c.gamma_multiply(0.15));
                    }
                };
                seg(0.0, 0.75, Color32::from_rgb(70, 200, 110));
                seg(0.75, 0.9, Color32::from_rgb(230, 200, 60));
                seg(0.9, 1.0, Color32::from_rgb(230, 70, 70));
                ui.horizontal(|ui| {
                    let mute_icon = if a.muted { "🔇" } else { "🔊" };
                    let mut button = egui::Button::new(RichText::new(mute_icon).size(14.0)).min_size(Vec2::new(28.0, 22.0));
                    if a.muted {
                        button = button.fill(MUTED.gamma_multiply(0.45)).stroke(Stroke::new(1.0f32, MUTED));
                    }
                    if ui.add(button).on_hover_text(if a.muted { tr("Está silenciado: no se escucha en el vivo ni en la grabación. Tocá para prenderlo") } else { tr("Silenciar") }).clicked() {
                        a.muted = !a.muted;
                        changed = true;
                    }
                    if a.kind.video().is_some() {
                        let on = a.listen;
                        let button = egui::Button::new(RichText::new("🎧").size(14.0).color(if on { t.text } else { t.weak })).selected(on).min_size(Vec2::new(28.0, 22.0));
                        if ui.add(button).on_hover_text(if on { tr("Lo escuchás en tus parlantes. Tocá para que suene solo en el vivo y en la grabación") } else { tr("Suena solo en el vivo y en la grabación. Tocá para escucharlo también en tus parlantes") }).clicked() {
                            a.listen = !on;
                            changed = true;
                        }
                    }
                    ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(60.0);
                    if ui.add(egui::Slider::new(&mut a.volume, 0.0..=2.0).show_value(false)).on_hover_text(tr("Volumen (el centro es 0 dB)")).changed() {
                        changed = true;
                    }
                });
                ui.add_space(6.0);
            }
        });
        if changed {
            self.changed();
        }
        if rename_done {
            if let Some(Rename::Audio(id, text)) = self.rename.take() {
                if let Some(a) = self.col.audio.iter_mut().find(|a| a.id == id) {
                    if !text.trim().is_empty() {
                        a.name = text.trim().to_string();
                    }
                }
                self.changed();
            }
        }
        if let Some(id) = remove {
            self.col.audio.retain(|a| a.id != id);
            self.changed();
        }
        if let Some(id) = tune {
            self.open_mic_tune(id);
        }
        if let Some((id, device)) = pick_mic {
            self.set_mic_device(id, device);
        }
        ui.horizontal(|ui| {
            ui.menu_button(RichText::new(tr("+ Agregar audio")).size(13.5), |ui| {
                ui.menu_button(tr("🎤  Micrófono"), |ui| {
                    ui.label(RichText::new(tr("Podés agregar varios micrófonos")).size(12.0).color(t.weak));
                    if let Some(device) = self.mic_menu(ui, None) {
                        let name = if device.is_empty() {
                            tr("Micrófono").to_string()
                        } else {
                            self.mic_list().into_iter().find(|m| m.id == device).map(|m| short_name(&m.name)).unwrap_or_else(|| tr("Micrófono").into())
                        };
                        self.add_audio(name, AudioKind::Mic { device });
                    }
                });
                if ui.button(tr("🔈  Sonido del escritorio (todo)")).clicked() {
                    self.add_audio(tr("Sonido del escritorio").into(), AudioKind::Desktop);
                    ui.close_menu();
                }
                ui.menu_button(tr("🎮  Sonido de una aplicación"), |ui| {
                    ui.label(RichText::new(tr("Solo el sonido de ese programa")).size(12.0).color(t.weak));
                    let apps = self.app_list();
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for exe in apps {
                            let label = exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
                            if ui.button(&label).clicked() {
                                self.add_audio(label, AudioKind::App { exe });
                                ui.close_menu();
                            }
                        }
                    });
                });
            });
        });
    }

    fn controls_panel(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let w = ui.available_width();
        let live = self.engine.is_live();
        let rec = self.engine.is_recording();
        let b = egui::Button::new(RichText::new(if live { tr("Detener transmisión") } else { tr("Iniciar transmisión") }).strong())
            .fill(if live { t.live } else { t.accent })
            .min_size(Vec2::new(w, 32.0));
        if ui.add(b).clicked() {
            self.toggle_stream();
        }
        let b = egui::Button::new(if rec { tr("Detener grabación") } else { tr("Iniciar grabación") })
            .fill(if rec { t.live.gamma_multiply(0.8) } else { t.widget })
            .min_size(Vec2::new(w, 30.0));
        if ui.add(b).clicked() {
            self.toggle_record();
        }
        if !crate::tienda::is_store() {
            self.vcam_button(ui, Vec2::new(w, 28.0), true);
        }
        if ui.add(egui::Button::new(tr("Ajustes")).min_size(Vec2::new(w, 28.0))).clicked() {
            self.open_settings(0);
        }
        if ui.add(egui::Button::new(tr("Abrir grabaciones")).min_size(Vec2::new(w, 28.0))).clicked() {
            self.open_recordings();
        }
        if ui.add(egui::Button::new(tr("Salir")).min_size(Vec2::new(w, 28.0))).clicked() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    self.hwnd,
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }

    /// Prende y apaga la cámara virtual. Sin lugar para el texto, queda solo el dibujo.
    fn vcam_button(&mut self, ui: &mut Ui, size: Vec2, full: bool) {
        let t = self.theme;
        let on = self.engine.video.vcam.lock().unwrap().is_some();
        let used = on && self.engine.video.vcam_watched.load(std::sync::atomic::Ordering::Relaxed);
        let label = match (full, on, used) {
            (false, ..) => "🎥",
            (_, false, _) => tr("🎥  Cámara virtual"),
            (_, _, false) => tr("🎥  Cámara prendida"),
            (_, _, true) => tr("🎥  Cámara en uso"),
        };
        let b = egui::Button::new(RichText::new(label).size(14.0).color(if on { t.accent } else { t.text }))
            .fill(if on { t.accent.gamma_multiply(0.18) } else { t.widget })
            .corner_radius(rr(10.0))
            .min_size(size);
        let tip = if on { tr("En Discord o Zoom elegí la cámara «WALD». Clic para apagarla") } else { tr("Usá tu escena como cámara en Discord, Zoom y otros programas") };
        if ui.add(b).on_hover_text(tip).clicked() {
            self.toggle_vcam();
        }
    }

    fn toggle_vcam(&mut self) {
        let mut slot = self.engine.video.vcam.lock().unwrap();
        if let Some(c) = slot.take() {
            c.off();
            drop(slot);
            self.info(tr("Cámara virtual apagada"));
            return;
        }
        let r = crate::camara::install().and_then(|()| Ok(crate::camara::Shared::open()?));
        match r {
            Ok(c) => {
                *slot = Some(c);
                drop(slot);
                if !self.settings.vcam_used {
                    self.settings.vcam_used = true;
                    let _ = self.settings.save();
                }
                self.info(tr("Cámara virtual prendida: en Discord o Zoom elegí la cámara «WALD». Si no aparece, salí del todo de ese programa (también del ícono al lado del reloj) y volvé a abrirlo."));
            }
            Err(e) => {
                drop(slot);
                self.fail(tf!("No se pudo prender la cámara virtual: {}", format!("{:#}", e)));
            }
        }
    }

    fn status_line(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let st = &self.stats;
        ui.horizontal(|ui| {
            if st.live {
                ui.label(RichText::new(tf!("● EN VIVO {}", fmt_time(st.elapsed))).strong().color(t.live));
                for d in &st.dests {
                    let c = match d.state {
                        output::STATE_LIVE => Color32::from_rgb(70, 200, 110),
                        output::STATE_DONE => t.weak,
                        _ => Color32::from_rgb(230, 190, 60),
                    };
                    let name = if d.name.is_empty() { "destino".to_string() } else { d.name.clone() };
                    ui.label(RichText::new(tf!("{}: {} {} kbps", name, engine::state_label(d.state), format!("{:.0}", d.kbps))).color(c));
                }
            }
            if st.recording {
                ui.label(RichText::new(tf!("⏺ REC {}", fmt_time(st.rec_elapsed))).strong().color(t.live));
            }
            if let Some((m, _, at)) = &self.message {
                if at.elapsed() < Duration::from_secs(6) {
                    ui.label(RichText::new(m).color(t.accent));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let fps = if st.live || st.recording { st.fps } else { st.canvas_fps };
                let fps_txt = self.fps_text(fps);
                ui.label(RichText::new(tf!("CPU {} %   ·   {} fps   ·   RAM {} MB", format!("{:.1}", st.cpu), fps_txt, format!("{:.0}", st.working_set_mb))).color(t.weak)).on_hover_text(self.fps_hover());
                if st.live || st.recording {
                    ui.label(RichText::new(tf!("{} kbps   ·   ", format!("{:.0}", st.video_kbps))).color(t.weak));
                    if !st.encoder.is_empty() {
                        ui.label(RichText::new(format!("{}   ·   ", st.encoder)).size(12.0).color(t.weak));
                    }
                }
            });
        });
    }

    // ----- Vista previa -----

    fn preview(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let avail = ui.available_rect_before_wrap();
        let aspect = BASE_W as f32 / BASE_H as f32;
        let mut w = avail.width();
        let mut h = w / aspect;
        if h > avail.height() {
            h = avail.height();
            w = h * aspect;
        }
        let rect = Rect::from_center_size(avail.center(), Vec2::new(w, h));
        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
        let painter = ui.painter_at(avail);
        painter.rect_filled(rect, rr(0.0), Color32::BLACK);
        painter.image(TextureId::User(if self.air.is_some() { 3 } else { 1 }), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        let scale = w / BASE_W as f32;
        let to_screen = |x: f32, y: f32| Pos2::new(rect.left() + x * scale, rect.top() + y * scale);
        let to_canvas = |p: Pos2| Pos2::new((p.x - rect.left()) / scale, (p.y - rect.top()) / scale);

        // Las alertas no se ven hasta que llega una: se marca su lugar (solo acá, no en el
        // stream) para poder agarrarlas y moverlas con el mouse.
        for it in self.col.scene().items.iter().filter(|i| self.col.scene().shown(i) && matches!(i.source, Source::Alerts { .. })) {
            let [x, y, w, h] = it.rect;
            let r = Rect::from_two_pos(to_screen(x, y), to_screen(x + w, y + h));
            let sel = self.selected == Some(it.id);
            let c = Color32::from_rgb(83, 252, 24);
            painter.rect_filled(r, rr(6.0), c.gamma_multiply(if sel { 0.14 } else { 0.06 }));
            let dash = egui::Shape::dashed_line(&[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()], Stroke::new(1.5f32, c.gamma_multiply(0.85)), 6.0, 4.0);
            painter.extend(dash);
            if r.height() > 22.0 && !crate::alerts::SHOWING.load(std::sync::atomic::Ordering::Relaxed) {
                painter.text(r.center(), egui::Align2::CENTER_CENTER, tf!("🔔 {} · arrastrá para mover", it.name), FontId::proportional((r.height() * 0.22).clamp(10.0, 15.0)), c);
            }
        }

        // Selección y manijas.
        let handles = |r: [f32; 4]| handle_points(to_screen(r[0], r[1]), to_screen(r[0] + r[2], r[1] + r[3]), avail);
        let hover = resp.hover_pos();
        let sel_item = self.selected.and_then(|id| self.item(id).cloned()).filter(|i| self.col.scene().shown(i));

        // Cursor según lo que hay debajo.
        if let (Some(p), Some(it)) = (hover, &sel_item) {
            if !it.locked {
                if let Some(h) = pick_handle(&handles(it.rect), p) {
                    let icon = match HANDLE_DIRS[h] {
                        (0, _) => egui::CursorIcon::ResizeVertical,
                        (_, 0) => egui::CursorIcon::ResizeHorizontal,
                        (dx, dy) if dx == dy => egui::CursorIcon::ResizeNwSe,
                        _ => egui::CursorIcon::ResizeNeSw,
                    };
                    ui.ctx().set_cursor_icon(icon);
                }
            }
        }

        let hit = |me: &Self, p: Pos2| -> Option<u64> {
            let c = to_canvas(p);
            me.col
                .scene()
                .items
                .iter()
                .filter(|i| me.col.scene().shown(i))
                .find(|i| {
                    let [x, y, w, h] = i.rect;
                    let (x0, x1) = (x.min(x + w), x.max(x + w));
                    let (y0, y1) = (y.min(y + h), y.max(y + h));
                    c.x >= x0 && c.x <= x1 && c.y >= y0 && c.y <= y1
                })
                .map(|i| i.id)
        };

        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.selected = hit(self, p);
            }
        }
        if resp.drag_started() {
            // Se usa donde se apretó el botón (no donde está ahora): con un movimiento rápido
            // el puntero ya puede estar fuera de lo que se quería agarrar.
            if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                self.drag = Drag::None;
                if let Some(it) = &sel_item {
                    if !it.locked {
                        if let Some(h) = pick_handle(&handles(it.rect), p) {
                            self.drag = Drag::Resize { id: it.id, handle: h, start: it.rect, ptr: p };
                        }
                    }
                }
                if matches!(self.drag, Drag::None) {
                    // Si se arrastra dentro de la elegida, se mueve esa aunque haya otra encima.
                    let id = match &sel_item {
                        Some(it) if hit(self, p).is_some() && {
                            let c = to_canvas(p);
                            let [x, y, w, h] = it.rect;
                            c.x >= x.min(x + w) && c.x <= x.max(x + w) && c.y >= y.min(y + h) && c.y <= y.max(y + h)
                        } =>
                        {
                            Some(it.id)
                        }
                        _ => hit(self, p),
                    };
                    self.selected = id;
                    if let Some(it) = id.and_then(|id| self.item(id)) {
                        if !it.locked {
                            self.drag = Drag::Move { id: it.id, start: it.rect, ptr: p };
                        }
                    }
                }
            }
        }
        if resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let snap = 12.0 / scale;
                match self.drag {
                    Drag::Move { id, start, ptr } => {
                        let mut x = start[0] + (p.x - ptr.x) / scale;
                        let mut y = start[1] + (p.y - ptr.y) / scale;
                        let (w, h) = (start[2], start[3]);
                        // Se pega a los bordes y al centro del lienzo.
                        for (v, size, edge) in [(&mut x, w, BASE_W as f32), (&mut y, h, BASE_H as f32)] {
                            if v.abs() < snap {
                                *v = 0.0;
                            } else if (*v + size - edge).abs() < snap {
                                *v = edge - size;
                            } else if (*v + size / 2.0 - edge / 2.0).abs() < snap {
                                *v = (edge - size) / 2.0;
                            }
                        }
                        if let Some(it) = self.item_mut(id) {
                            it.rect = [x.round(), y.round(), w, h];
                        }
                        self.changed();
                    }
                    Drag::Resize { id, handle, start, ptr } => {
                        let (dx, dy) = HANDLE_DIRS[handle];
                        let mx = (p.x - ptr.x) / scale;
                        let my = (p.y - ptr.y) / scale;
                        // En las esquinas se mantiene la proporción (con Shift se deforma libre).
                        let free = ui.input(|i| i.modifiers.shift);
                        let [mut l, mut tp, mut r, mut b] = resize_edges(start, (dx, dy), mx, my, free);
                        for (v, edge) in [(&mut l, 0.0), (&mut r, BASE_W as f32), (&mut tp, 0.0), (&mut b, BASE_H as f32)] {
                            if (*v - edge).abs() < snap {
                                *v = edge;
                            }
                        }
                        let nw = if (r - l).abs() < 8.0 { 8.0f32.copysign(r - l) } else { r - l };
                        let nh = if (b - tp).abs() < 8.0 { 8.0f32.copysign(b - tp) } else { b - tp };
                        if let Some(it) = self.item_mut(id) {
                            it.rect = [l.round(), tp.round(), nw.round(), nh.round()];
                        }
                        self.changed();
                    }
                    Drag::None => {}
                }
            }
        }
        if resp.drag_stopped() {
            if matches!(self.drag, Drag::Resize { .. }) && !self.settings.move_hint_seen {
                self.settings.move_hint_seen = true;
                let _ = self.settings.save();
            }
            self.drag = Drag::None;
        }
        resp.context_menu(|ui| {
            if let Some(id) = self.selected {
                let camera = matches!(self.item(id).map(|i| &i.source), Some(Source::Camera { .. }));
                if ui.button(if camera { tr("FPS, color y pantalla verde…") } else { tr("Propiedades") }).clicked() {
                    self.props = Some(id);
                    ui.close_menu();
                }
                self.window_menu(ui, id);
                if ui.button(tr("Ajustar a la pantalla")).clicked() {
                    self.fit_item(id, false);
                    ui.close_menu();
                }
                if ui.button(tr("Estirar a la pantalla")).clicked() {
                    self.fit_item(id, true);
                    ui.close_menu();
                }
                if ui.button(tr("Centrar")).clicked() {
                    self.center_item(id);
                    ui.close_menu();
                }
                if ui.button(tr("Eliminar")).clicked() {
                    self.remove_item(id);
                    ui.close_menu();
                }
                ui.separator();
            }
            ui.menu_button(tr("Agregar"), |ui| self.add_menu(ui));
        });

        // Teclado: flechas mueven, Supr elimina.
        if let Some(id) = self.selected {
            if !ui.ctx().wants_keyboard_input() && self.rename.is_none() {
                let (mut dx, mut dy) = (0.0, 0.0);
                ui.input(|i| {
                    let step = if i.modifiers.shift { 10.0 } else { 1.0 };
                    if i.key_pressed(Key::ArrowLeft) {
                        dx -= step;
                    }
                    if i.key_pressed(Key::ArrowRight) {
                        dx += step;
                    }
                    if i.key_pressed(Key::ArrowUp) {
                        dy -= step;
                    }
                    if i.key_pressed(Key::ArrowDown) {
                        dy += step;
                    }
                });
                if dx != 0.0 || dy != 0.0 {
                    if let Some(it) = self.item_mut(id) {
                        it.rect[0] += dx;
                        it.rect[1] += dy;
                    }
                    self.changed();
                }
                if ui.input(|i| i.key_pressed(Key::Delete)) {
                    self.remove_item(id);
                }
            }
        }

        // Contorno de la elegida.
        if let Some(it) = self.selected.and_then(|id| self.item(id).cloned()).filter(|i| self.col.scene().shown(i)) {
            let [x, y, w, h] = it.rect;
            let r = Rect::from_two_pos(to_screen(x, y), to_screen(x + w, y + h));
            let color = if it.locked { t.weak } else { Color32::from_rgb(230, 70, 70) };
            painter.rect_stroke(r.intersect(avail.shrink(1.0)), rr(0.0), Stroke::new(1.5f32, color), egui::StrokeKind::Middle);
            if !it.locked {
                for p in handles(it.rect) {
                    let q = Rect::from_center_size(p, Vec2::splat(11.0));
                    painter.rect_filled(q, rr(2.0), Color32::WHITE);
                    painter.rect_stroke(q, rr(2.0), Stroke::new(2.0f32, color), egui::StrokeKind::Inside);
                }
                // La primera vez se explica cómo se acomoda (solo se ve acá, no en el stream).
                if !self.settings.move_hint_seen && matches!(it.source, Source::Browser { .. }) && matches!(self.drag, Drag::None) {
                    let g = painter.layout(tr("Arrastrá un cuadradito para cambiar el tamaño, o el medio para moverla").to_string(), FontId::proportional(13.0), Color32::WHITE, (rect.width() - 60.0).max(80.0));
                    let bg = Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - 34.0 - g.size().y / 2.0), g.size() + Vec2::new(24.0, 14.0));
                    painter.rect_filled(bg, rr(8.0), Color32::from_black_alpha(215));
                    painter.galley(bg.center() - g.size() / 2.0, g, Color32::WHITE);
                }
            }
            if matches!(self.drag, Drag::Resize { .. } | Drag::Move { .. }) {
                let txt = format!("{:.0}, {:.0}   {:.0} × {:.0}", x, y, w.abs(), h.abs());
                painter.text(r.left_top() + Vec2::new(4.0, -16.0), egui::Align2::LEFT_TOP, txt, FontId::proportional(12.0), Color32::WHITE);
            }
        }
        // Avisos sobre la vista previa: fuentes que no se pudieron abrir.
        let errs: Vec<(String, String)> = self
            .col
            .scene()
            .items
            .iter()
            .filter(|i| self.col.scene().shown(i))
            .filter_map(|i| self.source_error(&i.source).map(|e| (i.name.clone(), e)))
            .collect();
        let mut bottom = rect.bottom() - 12.0;
        for (name, e) in &errs {
            let color = Color32::from_rgb(250, 200, 80);
            let g = painter.layout(format!("⚠ {name}: {}", short(e, 90)), FontId::proportional(13.0), color, (rect.width() - 20.0).max(60.0));
            bottom -= g.size().y;
            painter.galley(Pos2::new(rect.left() + 10.0, bottom), g, color);
            bottom -= 3.0;
        }
    }

    // ----- Ventanas -----

    fn add_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.add.take() else { return };
        let mut open = true;
        let mut done = false;
        let mut refresh = false;
        let title = match d.kind {
            AddKind::Monitor => tr("Agregar pantalla"),
            AddKind::Window => tr("Agregar ventana de una aplicación"),
            AddKind::Camera => tr("Agregar cámara"),
            AddKind::Image => tr("Agregar imagen"),
            AddKind::Color => tr("Agregar color"),
            AddKind::Alerts => tr("Agregar alertas de Kick"),
            AddKind::Browser => tr("Agregar página web o chat (link)"),
            AddKind::Text => match d.text.mode {
                1 => tr("Agregar cuenta regresiva"),
                2 => tr("Agregar contador"),
                _ => tr("Agregar texto o cartel"),
            },
            AddKind::Video => tr("Agregar video"),
        };
        egui::Window::new(title).open(&mut open).collapsible(false).resizable(false).default_width(460.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Nombre"));
                ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(300.0));
            });
            ui.separator();
            match d.kind {
                AddKind::Monitor => {
                    for (i, m) in self.monitors.iter().enumerate() {
                        ui.radio_value(&mut d.monitor, i as u32, tf!("Pantalla {} — {}x{}{}", i + 1, m.width, m.height, if m.primary { " (principal)" } else { "" }));
                    }
                    if self.monitors.is_empty() {
                        ui.radio_value(&mut d.monitor, 0, tr("Pantalla 1"));
                    }
                }
                AddKind::Window => {
                    ui.horizontal(|ui| {
                        ui.label(tr("Elegí la ventana que querés mostrar:"));
                        if ui.small_button(tr("⟳ Actualizar")).clicked() {
                            refresh = true;
                        }
                    });
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for (i, w) in self.windows.iter().enumerate() {
                            let label = format!("{}   [{}]", short(&w.title, 60), w.exe);
                            if ui.selectable_label(d.window == Some(i), label).clicked() {
                                d.window = Some(i);
                                d.name = short(&w.title, 40);
                            }
                        }
                    });
                    ui.checkbox(&mut d.cursor, tr("Mostrar el cursor del mouse"));
                    ui.label(RichText::new(tr("Se captura aunque la tapes con otra ventana. Si la cerrás, vuelve sola cuando la abras.")).size(12.0).color(self.theme.weak));
                }
                AddKind::Camera => {
                    if self.cameras.is_empty() {
                        ui.label(tr("No se encontró ninguna cámara conectada."));
                        if ui.button(tr("⟳ Buscar de nuevo")).clicked() {
                            refresh = true;
                        }
                    }
                    for (i, c) in self.cameras.iter().enumerate() {
                        if ui.radio(d.camera == Some(i), &c.name).clicked() {
                            d.camera = Some(i);
                            d.name = c.name.clone();
                        }
                    }
                }
                AddKind::Image => {
                    ui.horizontal(|ui| {
                        if ui.button(tr("Elegir archivo…")).clicked() {
                            if let Some(p) = host::pick_image(self.hwnd) {
                                if d.name == tr("Imagen") {
                                    d.name = std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(d.name.clone());
                                }
                                d.image = p;
                            }
                        }
                        ui.label(if d.image.is_empty() { "(ninguno)".to_string() } else { short(&d.image, 50) });
                    });
                    ui.label(RichText::new(tr("PNG con transparencia, JPG, BMP o GIF. Los GIF animados se mueven solos.")).size(12.0).color(self.theme.weak));
                    ui.label(RichText::new(tr("Para un overlay (marco de cámara, barra de abajo…) usá un PNG del tamaño de la pantalla con el medio transparente.")).size(12.0).color(self.theme.weak));
                }
                AddKind::Video => {
                    ui.horizontal(|ui| {
                        if ui.button(tr("Elegir video…")).clicked() {
                            if let Some(p) = host::pick_file(self.hwnd, "Videos", "*.mp4;*.mov;*.webm;*.mkv;*.avi;*.wmv;*.m4v") {
                                if d.name == tr("Video") {
                                    d.name = std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(d.name.clone());
                                }
                                d.has_sound = media::has_sound(&p);
                                d.video = p;
                            }
                        }
                        ui.label(if d.video.is_empty() { "(ninguno)".to_string() } else { short(&d.video, 50) });
                    });
                    ui.checkbox(&mut d.looped, tr("Repetir sin parar"));
                    if d.has_sound {
                        ui.checkbox(&mut d.sound, tr("Con sonido"));
                        ui.label(RichText::new(tr(VIDEO_SOUND_NOTE)).size(12.0).color(self.theme.weak));
                    } else if !d.video.is_empty() {
                        ui.label(RichText::new(tr("Este video no tiene sonido.")).size(12.0).color(self.theme.weak));
                    }
                    ui.label(RichText::new(tr("El formato más seguro es .mp4.")).size(12.0).color(self.theme.weak));
                }
                AddKind::Text => {
                    text_style_editor(ui, &mut d.text, &self.theme);
                }
                AddKind::Color => {
                    let mut c = Color32::from_rgba_unmultiplied(d.color[0], d.color[1], d.color[2], d.color[3]);
                    egui::color_picker::color_picker_color32(ui, &mut c, egui::color_picker::Alpha::OnlyBlend);
                    d.color = c.to_srgba_unmultiplied();
                }
                AddKind::Browser => {
                    ui.label(tr("Pegá el link del chat, la alerta o el widget (Kick, Streamlabs, StreamElements, Botrix…):"));
                    let link = ui.add(egui::TextEdit::singleline(&mut d.url).hint_text("https://…").desired_width(f32::INFINITY));
                    if link.changed() && d.size_auto {
                        d.size = scene::page_size_for(&d.url);
                    }
                    ui.label(tr("Tamaño de la página"));
                    if page_size_editor(ui, &mut d.size) {
                        d.size_auto = false;
                    }
                    ui.label(RichText::new(tr("La página se ve con fondo transparente y su sonido entra al stream por «Sonido del escritorio». Usa el motor de Edge que ya trae Windows: cada link abierto suma unos 100–200 MB de RAM.")).size(12.0).color(self.theme.weak));
                }
                AddKind::Alerts => {
                    ui.label(tr("Muestra una tarjeta con sonido cuando alguien te sigue, se suscribe, regala subs, te hostea o manda Kicks."));
                    ui.label(RichText::new(tr("Usa el canal que pusiste en el chat de la derecha. No carga ningún navegador: casi no consume.")).size(12.0).color(self.theme.weak));
                    if ui.button(tr("🔔 Probar una alerta")).clicked() {
                        crate::alerts::test();
                    }
                }
            }
            ui.separator();
            let ok = match d.kind {
                AddKind::Window => d.window.is_some(),
                AddKind::Camera => d.camera.is_some(),
                AddKind::Image => !d.image.is_empty(),
                AddKind::Video => !d.video.is_empty(),
                AddKind::Text => !scene::text_is_empty(&d.text),
                AddKind::Browser => d.url.trim().len() > 4,
                _ => true,
            };
            ui.horizontal(|ui| {
                if ui.add_enabled(ok, egui::Button::new(RichText::new(tr("Agregar")).strong()).fill(self.theme.accent)).clicked() {
                    done = true;
                }
            });
        });
        if refresh {
            match d.kind {
                AddKind::Window => {
                    self.windows = sources::list_windows();
                    d.window = None;
                }
                AddKind::Camera => self.cameras = sources::list_cameras(),
                _ => {}
            }
        }
        if done {
            let name = if d.name.trim().is_empty() { tr("Fuente").to_string() } else { d.name.trim().to_string() };
            let src = match d.kind {
                AddKind::Monitor => Some(Source::Monitor { index: d.monitor }),
                AddKind::Window => d.window.and_then(|i| self.windows.get(i)).map(|w| Source::Window { exe: w.exe.clone(), title: w.title.clone(), cursor: d.cursor }),
                AddKind::Camera => d.camera.and_then(|i| self.cameras.get(i)).map(|c| Source::Camera { name: c.name.clone(), link: c.link.clone(), mode: Default::default() }),
                AddKind::Image => Some(Source::Image { path: d.image.clone() }),
                AddKind::Color => Some(Source::Color { rgba: d.color }),
                AddKind::Alerts => Some(Source::Alerts { style: Default::default() }),
                AddKind::Browser => Some(Source::Browser { url: d.url.trim().to_string(), width: d.size.0, height: d.size.1 }),
                AddKind::Text => Some(Source::Text { style: d.text.clone() }),
                AddKind::Video => Some(Source::Video { path: d.video.clone(), looped: d.looped }),
            };
            if let Some(s) = src {
                let sound = matches!(d.kind, AddKind::Video) && d.has_sound && d.sound;
                self.insert_item(name.clone(), s);
                if sound {
                    self.set_video_sound(&name, &d.video, true);
                }
            }
        } else if open {
            self.add = Some(d);
        }
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.props else { return };
        let Some(mut it) = self.item(id).cloned() else {
            self.props = None;
            return;
        };
        let size = self.source_size(&it.source);
        let err = self.source_error(&it.source);
        let mut open = true;
        let mut action = 0;
        let mut new_page = None;
        let mut video_sound = None;
        let mut swap = None;
        let mut cam_mode = None;
        let windows = if matches!(it.source, Source::Window { .. }) { self.open_windows() } else { Vec::new() };
        let old_video = if let Source::Video { path, .. } = &it.source { Some(path.clone()) } else { None };
        let before = format!("{:?}", (&it.rect, &it.crop, &it.source, &it.name, &it.look));
        egui::Window::new(tf!("Propiedades — {}", it.name)).id(Id::new("props")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            // En una pantalla chica no entra todo (la cámara con pantalla verde): se desplaza.
            egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() - 170.0).max(160.0)).show(ui, |ui| {
                egui::Grid::new("props_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label(tr("Nombre"));
                    ui.text_edit_singleline(&mut it.name);
                    ui.end_row();
                    ui.label(tr("Tipo"));
                    ui.label(it.source.kind_label());
                    ui.end_row();
                    match &mut it.source {
                        Source::Window { exe, title, cursor } => {
                            ui.label(tr("Ventana"));
                            egui::ComboBox::from_id_salt("swap_window").width(330.0).selected_text(format!("{}  [{exe}]", short(title, 40))).show_ui(ui, |ui| swap = Self::window_choices(ui, &windows, exe, title));
                            ui.end_row();
                            ui.label(tr("Cursor"));
                            ui.checkbox(cursor, tr("Mostrar el cursor"));
                            ui.end_row();
                        }
                        Source::Camera { name, link, mode } => {
                            ui.label(tr("Dispositivo"));
                            ui.label(name.as_str());
                            ui.end_row();
                            cam_mode = cam_mode_editor(ui, link, *mode, &self.theme);
                            chroma_editor(ui, &mut it.look.chroma);
                            cam_look_editor(ui, &mut it.look, &self.theme);
                        }
                        Source::Image { path } => {
                            ui.label(tr("Archivo"));
                            ui.horizontal(|ui| {
                                ui.label(short(path, 40)).on_hover_text(path.as_str());
                                if ui.small_button(tr("Cambiar…")).clicked() {
                                    if let Some(p) = host::pick_image(self.hwnd) {
                                        *path = p;
                                    }
                                }
                            });
                            ui.end_row();
                        }
                        Source::Video { path, looped } => {
                            ui.label(tr("Archivo"));
                            ui.horizontal(|ui| {
                                ui.label(short(path, 40)).on_hover_text(path.as_str());
                                if ui.small_button(tr("Cambiar…")).clicked() {
                                    if let Some(p) = host::pick_file(self.hwnd, "Videos", "*.mp4;*.mov;*.webm;*.mkv;*.avi;*.wmv;*.m4v") {
                                        *path = p;
                                    }
                                }
                            });
                            ui.end_row();
                            ui.label("");
                            ui.checkbox(looped, tr("Repetir sin parar"));
                            ui.end_row();
                            ui.label("");
                            let mut on = self.col.audio.iter().any(|a| a.kind.video() == Some(path.as_str()));
                            if ui.checkbox(&mut on, tr("Con sonido")).on_hover_text(tr(VIDEO_SOUND_NOTE)).changed() {
                                video_sound = Some((path.clone(), on));
                            }
                            ui.end_row();
                            chroma_editor(ui, &mut it.look.chroma);
                        }
                        Source::Text { style } => {
                            ui.label(tr("Texto"));
                            ui.vertical(|ui| text_style_editor(ui, style, &self.theme));
                            ui.end_row();
                        }
                        Source::Browser { url, width, height } => {
                            ui.label(tr("Link"));
                            ui.label(short(url, 50)).on_hover_text(url.as_str());
                            ui.end_row();
                            ui.label(tr("Tamaño de la página"));
                            ui.vertical(|ui| {
                                let now = (*width, *height);
                                let mut s = self.page_edit.filter(|e| e.0 == id).map_or(now, |e| e.1);
                                page_size_editor(ui, &mut s);
                                self.page_edit = (s != now).then_some((id, s));
                                // Con botón: cada cambio vuelve a cargar la página.
                                if s != now && ui.button(tr("Aplicar (la página se vuelve a cargar)")).clicked() {
                                    new_page = Some(s);
                                    self.page_edit = None;
                                }
                            });
                            ui.end_row();
                        }
                        Source::Alerts { style } => {
                            ui.label(tr("Alertas"));
                            // Sin tope, la grilla crece sola en cada cuadro hasta salirse de la ventana.
                            ui.vertical(|ui| {
                                ui.set_max_width((ctx.screen_rect().width() - 200.0).clamp(360.0, 560.0));
                                alert_style_editor(ui, style, &self.theme, self.hwnd)
                            });
                            ui.end_row();
                        }
                        Source::Color { rgba } => {
                            ui.label(tr("Color"));
                            let mut c = Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]);
                            if ui.color_edit_button_srgba(&mut c).changed() {
                                *rgba = c.to_srgba_unmultiplied();
                            }
                            ui.end_row();
                        }
                        Source::Monitor { index } => {
                            ui.label(tr("Pantalla"));
                            ui.label(format!("{}", *index + 1));
                            ui.end_row();
                        }
                    }
                    ui.label(tr("Tamaño original"));
                    ui.label(size.map_or("—".into(), |(w, h)| format!("{w} × {h}")));
                    ui.end_row();
                    ui.label(tr("Posición"));
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut it.rect[0]).prefix("x ").speed(1.0));
                        ui.add(egui::DragValue::new(&mut it.rect[1]).prefix("y ").speed(1.0));
                    });
                    ui.end_row();
                    ui.label(tr("Tamaño"));
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut it.rect[2]).prefix(format!("{} ", tr("ancho"))).speed(1.0));
                        ui.add(egui::DragValue::new(&mut it.rect[3]).prefix(format!("{} ", tr("alto"))).speed(1.0));
                    });
                    ui.end_row();
                    ui.label(tr("Recorte"));
                    ui.horizontal(|ui| {
                        for (v, p) in it.crop.iter_mut().zip([tr("izq"), tr("arr"), tr("der"), tr("aba")]) {
                            ui.add(egui::DragValue::new(v).prefix(format!("{p} ")).speed(1.0).range(0.0..=8000.0));
                        }
                    });
                    ui.end_row();
                });
            });
            if let Some(e) = &err {
                ui.colored_label(Color32::from_rgb(240, 180, 60), format!("⚠ {e}"));
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(tr("Ajustar a la pantalla")).clicked() {
                    action = 1;
                }
                if ui.button(tr("Estirar")).clicked() {
                    action = 2;
                }
                if ui.button(tr("Centrar")).clicked() {
                    action = 3;
                }
                if ui.button(tr("Tamaño original")).clicked() {
                    action = 4;
                }
            });
        });
        if let Some(w) = swap {
            self.swap_window(id, &w);
            return;
        }
        // Como con la ventana: cambia en todas las escenas y la copia `it` queda vieja.
        if let (Some(mode), Source::Camera { link, .. }) = (cam_mode, &it.source) {
            let new = sources::cam_state(link).and_then(|s| sources::pick_mode(&s.modes, mode).map(|i| (s.modes[i].w, s.modes[i].h)));
            self.col.set_cam_mode(link, mode, size.zip(new));
            self.changed();
            return;
        }
        if let Some((w, h)) = new_page {
            it.resize_page(w, h);
        }
        // Al cambiar el archivo, el sonido sigue al video nuevo con el mismo volumen.
        if let (Some(old), Source::Video { path, .. }) = (&old_video, &it.source) {
            let taken = self.col.audio.iter().any(|a| a.kind.video() == Some(path.as_str()));
            if old != path && !taken && media::has_sound(path) {
                if let Some(a) = self.col.audio.iter_mut().find(|a| a.kind.video() == Some(old.as_str())) {
                    a.kind = AudioKind::of_video(path);
                }
            }
        }
        if let Some((path, on)) = video_sound {
            self.set_video_sound(&it.name, &path, on);
        }
        let had_gif = matches!(self.item(id).map(|i| &i.source), Some(Source::Alerts { style }) if style.has_gif());
        let has_gif = matches!(&it.source, Source::Alerts { style } if style.has_gif());
        fit_alert_rect(&mut it, had_gif, has_gif);
        // Si cambió un texto, se reacomoda a su nuevo tamaño sin moverse.
        if let (Some(Source::Text { .. }), Source::Text { .. }) = (self.item(id).map(|i| &i.source), &it.source) {
            if self.item(id).map(|i| &i.source) != Some(&it.source) {
                if let Some((_, oh)) = size {
                    self.text_scale.insert(id, it.rect[3] / oh.max(1) as f32);
                    self.pending_fit.insert(id);
                }
            }
        }
        if format!("{:?}", (&it.rect, &it.crop, &it.source, &it.name, &it.look)) != before {
            if let Some(dst) = self.item_mut(id) {
                *dst = it.clone();
            }
            if it.source.has_key() {
                self.col.set_look(&it.source.key(), it.look);
            }
            self.changed();
        }
        match action {
            1 => self.fit_item(id, false),
            2 => self.fit_item(id, true),
            3 => self.center_item(id),
            4 => {
                if let Some((w, h)) = size {
                    if let Some(dst) = self.item_mut(id) {
                        dst.rect[2] = w as f32 - dst.crop[0] - dst.crop[2];
                        dst.rect[3] = h as f32 - dst.crop[1] - dst.crop[3];
                    }
                    self.changed();
                }
            }
            _ => {}
        }
        if !open {
            self.props = None;
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some((mut s, mut edits, mut tab)) = self.settings_win.take() else { return };
        let mut open = true;
        let mut save = false;
        let t = self.theme;
        let busy = self.engine.is_live() || self.engine.is_recording();
        const SECTIONS: [(&str, &str); 13] = [
            ("📡", "Destinos"),
            ("🖵", "Video"),
            ("⚡", "Calidad y repetición"),
            ("🎤", "Micrófono"),
            ("🔔", "Alertas"),
            ("K", "Cuenta de Kick"),
            ("🚀", "Optimizar PC"),
            ("⌨", "Atajos"),
            ("🎨", "Apariencia"),
            ("🧩", "Plugins"),
            ("🎮", "Escena automática"),
            ("⇄", "OBS y Streamlabs"),
            ("❤", "Apoyar WALD"),
        ];
        let screen = ctx.screen_rect();
        let size = Vec2::new((screen.width() - 40.0).clamp(560.0, 900.0), (screen.height() - 60.0).clamp(380.0, 600.0));
        egui::Window::new(tr("Ajustes"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    // Secciones a la izquierda.
                    ui.vertical(|ui| {
                        ui.set_width(180.0);
                        for (i, (icon, name)) in SECTIONS.iter().enumerate() {
                            let on = tab == i as u8;
                            let b = egui::Button::new(RichText::new(format!("{icon}   {}", tr(name))).size(14.0).color(if on { t.text } else { t.weak }))
                                .fill(if on { t.hover } else { Color32::TRANSPARENT })
                                .corner_radius(rr(8.0))
                                .min_size(Vec2::new(176.0, 32.0));
                            if ui.add(b).clicked() {
                                tab = i as u8;
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        let h = ui.available_height().min(size.y) - if tab <= 1 { 44.0 } else { 0.0 };
                        ui.label(RichText::new(tr(SECTIONS[(tab as usize).min(12)].1)).size(18.0).strong());
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical().id_salt(("ajustes", tab)).max_height(h - 30.0).auto_shrink([false, false]).show(ui, |ui| {
                match tab {
                    0 => {
                        ui.label(RichText::new(tr("Transmitís a todos a la vez con un solo encode. Pegá el servidor y la clave que te da cada plataforma.")).color(t.weak));
                        ui.add_space(4.0);
                        let mut remove = None;
                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                            for (i, d) in edits.iter_mut().enumerate() {
                                egui::Frame::default().fill(t.bg).corner_radius(rr(6.0)).inner_margin(8.0).show(ui, |ui| {
                                    // Con borde: sin él, los campos parecían textos y no se veía dónde pegar la clave.
                                    let line = Stroke::new(1.0f32, t.weak.gamma_multiply(0.6));
                                    ui.visuals_mut().widgets.inactive.bg_stroke = line;
                                    ui.visuals_mut().extreme_bg_color = t.widget;
                                    egui::Grid::new(("dest", i)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                                        ui.label(tr("Plataforma"));
                                        ui.horizontal(|ui| {
                                            let before = d.platform;
                                            egui::ComboBox::from_id_salt(("plat", i)).selected_text(tr(config::PLATFORMS[d.platform].0)).show_ui(ui, |ui| {
                                                for (pi, (name, _)) in config::PLATFORMS.iter().enumerate() {
                                                    ui.selectable_value(&mut d.platform, pi, tr(name));
                                                }
                                            });
                                            if d.platform != before {
                                                let (pname, srv) = config::PLATFORMS[d.platform];
                                                if config::PLATFORMS.iter().any(|(n, _)| *n == d.name) || d.name.is_empty() {
                                                    d.name = pname.to_string();
                                                }
                                                d.server = srv.to_string();
                                                d.vertical = config::is_vertical_platform(pname);
                                                d.platform_name.clear();
                                            }
                                            ui.add(egui::TextEdit::singleline(&mut d.name).hint_text(tr("Nombre")).desired_width(140.0));
                                            if ui.button("🗑").on_hover_text(tr("Quitar destino")).clicked() {
                                                remove = Some(i);
                                            }
                                        });
                                        ui.end_row();
                                        ui.label(tr("Servidor"));
                                        ui.add(egui::TextEdit::singleline(&mut d.server).desired_width(420.0));
                                        ui.end_row();
                                        ui.label(tr("Clave"));
                                        ui.horizontal(|ui| {
                                            ui.add(egui::TextEdit::singleline(&mut d.key).password(!d.show_key).hint_text(RichText::new(tr("clave de transmisión")).color(t.weak)).desired_width(300.0));
                                            if ui.button(tr("Pegar")).clicked() {
                                                if let Some(k) = crate::host::clipboard_get().and_then(|k| k.trim().lines().next().map(|l| l.trim().to_string())).filter(|k| !k.is_empty()) {
                                                    d.key = k;
                                                }
                                            }
                                            if ui.button(if d.show_key { "🙈" } else { "👁" }).on_hover_text(tr("Mostrar u ocultar la clave")).clicked() {
                                                d.show_key = !d.show_key;
                                            }
                                        });
                                        ui.end_row();
                                    });
                                    if config::PLATFORMS[d.platform].0 == "Kick" {
                                        ui.label(RichText::new(tr("Kick: en kick.com → Configuración → Stream copiá «Stream URL» y «Stream Key». Funciona por RTMPS.")).size(12.0).color(t.weak));
                                    }
                                });
                                ui.add_space(4.0);
                            }
                        });
                        if let Some(i) = remove {
                            edits.remove(i);
                        }
                        ui.menu_button(tr("+ Agregar destino"), |ui| {
                            for (name, srv) in config::PLATFORMS {
                                if ui.button(*name).clicked() {
                                    edits.push(DestEdit {
                                        name: name.to_string(),
                                        platform: config::PLATFORMS.iter().position(|(n, _)| n == name).unwrap(),
                                        server: srv.to_string(),
                                        key: String::new(),
                                        show_key: true,
                                        enabled: true,
                                        vertical: config::is_vertical_platform(name),
                                        platform_name: String::new(),
                                        orig: None,
                                    });
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                    1 => {
                        if busy {
                            ui.colored_label(Color32::from_rgb(240, 180, 60), tr("Los cambios de video se aplican en la próxima transmisión o grabación."));
                        }
                        egui::Grid::new("video").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                            ui.label(tr("Resolución de salida"));
                            let preset = config::RESOLUTIONS.iter().find(|(w, h, _)| s.width == *w && s.height == *h);
                            let shown = preset.map_or(tf!("{}x{} (personalizada)", s.width, s.height), |(w, h, n)| format!("{w}x{h}  ·  {n}"));
                            egui::ComboBox::from_id_salt("res").selected_text(shown).width(220.0).show_ui(ui, |ui| {
                                for (w, h, n) in config::RESOLUTIONS {
                                    if ui.selectable_label(s.width == *w && s.height == *h, format!("{w}x{h}  ·  {n}")).clicked() {
                                        s.width = *w;
                                        s.height = *h;
                                    }
                                }
                            });
                            ui.end_row();
                            ui.label(tr("Ancho x alto"));
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut s.width).range(config::MIN_W..=config::MAX_W).speed(2));
                                ui.label("x");
                                ui.add(egui::DragValue::new(&mut s.height).range(config::MIN_H..=config::MAX_H).speed(2));
                                ui.label(RichText::new(tr("o escribí la tuya")).size(12.0).color(t.weak));
                            });
                            ui.end_row();
                            ui.label(tr("Tamaño del lienzo"));
                            ui.horizontal(|ui| {
                                for (h, n) in [(1080, "1080p"), (720, "720p")] {
                                    if ui.selectable_label(s.canvas_h == h, n).on_hover_text(tr("WALD arma la imagen a este tamaño antes de mandarla. En 720p la placa de video trabaja menos. Tus escenas quedan igual.")).clicked() {
                                        s.canvas_h = h;
                                    }
                                }
                                if s.canvas_h < s.height {
                                    ui.colored_label(Color32::from_rgb(240, 180, 60), tr("La salida es más grande: se va a ver borrosa"));
                                } else if s.canvas_h > 720 && s.height <= 720 {
                                    ui.label(RichText::new(tr("con salida 720p conviene 720p")).size(12.0).color(t.weak));
                                }
                            });
                            ui.end_row();
                            ui.label(tr("Cuadros por segundo"));
                            ui.horizontal(|ui| {
                                ui.add(egui::Slider::new(&mut s.fps, config::MIN_FPS..=config::MAX_FPS).suffix(" fps"));
                                for f in [30, 60] {
                                    if ui.selectable_label(s.fps == f, format!("{f}")).clicked() {
                                        s.fps = f;
                                    }
                                }
                            });
                            ui.end_row();
                            ui.label(tr("Bitrate de video"));
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut s.kbps).range(500..=20000).speed(50).suffix(" kbps"));
                                let rec = config::suggested_kbps(s.width, s.height, s.fps);
                                if s.kbps != rec && ui.small_button(tf!("Usar {} recomendados", rec)).on_hover_text(tr("Lo que conviene para esta resolución y estos cuadros por segundo")).clicked() {
                                    s.kbps = rec;
                                }
                            });
                            ui.end_row();
                            ui.label(tr("Calidad del encoder"));
                            egui::ComboBox::from_id_salt("q")
                                .selected_text(config::QUALITIES.iter().find(|(_, v)| *v == s.quality).map_or(tr("Alta"), |q| tr(q.0)))
                                .show_ui(ui, |ui| {
                                    for (n, v) in config::QUALITIES {
                                        ui.selectable_value(&mut s.quality, *v, tr(n));
                                    }
                                });
                            ui.end_row();
                            ui.label(tr("Cursor en la pantalla"));
                            ui.checkbox(&mut s.cursor, tr("Mostrar el cursor del mouse"));
                            ui.end_row();
                        });
                        ui.add_space(4.0);
                        let ratio = s.width as f32 / s.height.max(1) as f32;
                        if (ratio - 16.0 / 9.0).abs() > 0.03 {
                            ui.colored_label(Color32::from_rgb(240, 180, 60), tr("Esta medida no es 16:9: la imagen se va a ver estirada. Kick, Twitch y YouTube usan 16:9."));
                        }
                        ui.label(RichText::new(tr("Con una PC más justa, 720p o 30 fps alivian mucho. Si tu salida es 720p, poné también el lienzo en 720p. Kick y Twitch recomiendan 1080p30 a 6000 kbps o 720p60 a 4500 kbps.")).size(12.0).color(t.weak));
                    }
                    2 => {
                        ui.label(RichText::new(tr("Se aplica al toque y se guarda solo.")).size(12.0).color(t.weak));
                        ui.add_space(4.0);
                        self.quick_tab(ui);
                    }
                    3 => {
                        ui.label(RichText::new(tr("Elegí el micrófono y ajustá cómo suena. Se aplica al toque.")).size(12.0).color(t.weak));
                        ui.add_space(4.0);
                        ui.allocate_ui(Vec2::new(ui.available_width(), 300.0), |ui| self.eq_card(ui));
                    }
                    4 => self.alerts_tab(ui),
                    5 => {
                        let connected = !self.settings.kick_access.is_empty();
                        ui.label(RichText::new(tr("Conectar tu cuenta deja cambiar el título y la categoría desde WALD y ver los espectadores. La clave de stream se pone en «Destinos».")).color(t.weak));
                        ui.add_space(8.0);
                        if connected {
                            ui.label(RichText::new(tr("✔ Kick conectado")).color(Color32::from_rgb(120, 220, 160)));
                        } else {
                            ui.label(RichText::new(tr("Kick no está conectado")).color(t.weak));
                        }
                        if ui.button(if connected { tr("Volver a conectar Kick") } else { tr("Conectar Kick") }).clicked() {
                            self.glass.kick_setup = true;
                        }
                        ui.add_space(8.0);
                        let ch = if self.settings.kick_channel.is_empty() { "—".to_string() } else { format!("kick.com/{}", self.settings.kick_channel) };
                        ui.label(tf!("Chat que se muestra: {}", ch));
                        ui.label(RichText::new(tr("Se cambia desde el chat (💬 arriba a la derecha → «Cambiar canal»).")).size(12.0).color(t.weak));
                    }
                    6 => {
                        ui.label(RichText::new(tr("Deja la PC lista para jugar y transmitir. Todo se puede deshacer.")).size(12.0).color(t.weak));
                        ui.add_space(4.0);
                        let busy = self.glass.optim_all.is_some();
                        let b = egui::Button::new(RichText::new(if busy { tr("⚡  Optimizando…") } else { tr("⚡  Optimizar PC con un clic") }).strong().color(Color32::from_rgb(255, 214, 90)))
                            .fill(Color32::from_rgba_premultiplied(60, 48, 10, 90))
                            .corner_radius(rr(10.0))
                            .min_size(Vec2::new(0.0, 34.0));
                        if ui.add_enabled(!busy, b).on_hover_text(tr("Plan Alto rendimiento, Modo Juego, sin grabación de fondo de Xbox y juegos en ventana optimizados. Después te muestra qué programas conviene cerrar")).clicked() {
                            self.glass.optim_all = std::thread::Builder::new().name("optimizar".into()).spawn(crate::optim::optimize_all).ok();
                        }
                        ui.add_space(6.0);
                        self.optim_tab(ui);
                    }
                    7 => self.hotkeys_tab(ui),
                    8 => self.appearance_tab(ui),
                    9 => self.plugins_tab(ui),
                    10 => self.auto_tab(ui),
                    11 => self.obs_tab(ui),
                    12 => self.support_tab(ui),
                    _ => {}
                }
                        });
                        if tab <= 1 {
                            ui.separator();
                            ui.horizontal(|ui| {
                                if ui.add(egui::Button::new(RichText::new(tr("Guardar")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent).min_size(Vec2::new(110.0, 30.0))).clicked() {
                                    save = true;
                                }
                                ui.label(RichText::new(tr("Destinos y video también se guardan al cerrar esta ventana.")).size(12.0).color(t.weak));
                            });
                        }
                    });
                });
            });
        // Al cerrar también se guarda: si no, la clave recién pegada se perdía sin avisar.
        if save || !open {
            let (no_key, no_server) = self.store_edits(&mut s, &mut edits, save);
            // Si falta un servidor la ventana queda abierta: si no, se perdería la clave.
            open |= !no_server.is_empty();
            self.warn_missing(&no_key, &no_server);
        } else {
            let mut base = self.win_base.take().unwrap_or_else(|| self.settings.clone());
            sync_edits(&mut base, &self.settings, &mut s, &mut edits);
            self.win_base = Some(base);
            if let Some(url) = self.win_restore.take() {
                restore_edit(&url, &self.settings, &mut edits);
            }
        }
        if open {
            self.settings_win = Some((s, edits, tab));
        } else {
            self.win_base = None;
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.add_window(ctx);
        self.props_window(ctx);
        self.mic_window(ctx);
        self.settings_window(ctx);
        self.summary_tick();
        self.summary_windows(ctx);
        self.profiles_window(ctx);
        self.update_window(ctx);
        if let Some(e) = self.error_box.clone() {
            let mut close = false;
            egui::Window::new(tr("Atención")).order(egui::Order::Foreground).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(&e);
                ui.add_space(6.0);
                if ui.button(tr("Entendido")).clicked() {
                    close = true;
                }
            });
            if close {
                self.error_box = None;
                self.missing_box = false;
            }
        }
        if self.confirm_exit {
            let mut choice = 0;
            egui::Window::new(tr("¿Salir?")).order(egui::Order::Foreground).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                ui.label(tr("Estás transmitiendo o grabando. Si salís, se corta."));
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(tr("Cortar y salir")).fill(self.theme.live)).clicked() {
                        choice = 1;
                    }
                    if ui.button(tr("Seguir")).clicked() {
                        choice = 2;
                    }
                });
            });
            match choice {
                1 => {
                    self.confirm_exit = false;
                    self.allow_close = true;
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            self.hwnd,
                            windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                            windows::Win32::Foundation::WPARAM(0),
                            windows::Win32::Foundation::LPARAM(0),
                        );
                    }
                }
                2 => self.confirm_exit = false,
                _ => {}
            }
        }
    }

    // ----- Diseños -----

    fn dock(&mut self, ui: &mut Ui, title: &str, width: f32, height: f32, f: impl FnOnce(&mut Self, &mut Ui)) {
        let t = self.theme;
        ui.allocate_ui(Vec2::new(width, height), |ui| {
            egui::Frame::default().fill(t.panel).corner_radius(rr(6.0)).inner_margin(8.0).show(ui, |ui| {
                ui.set_width(width - 16.0);
                ui.set_height(height - 16.0);
                ui.vertical(|ui| {
                    dock_title(ui, &t, title);
                    f(self, ui);
                });
            });
        });
    }

    fn layout_clasico(&mut self, ctx: &egui::Context) {
        let t = self.theme;
        egui::TopBottomPanel::top("menu").frame(egui::Frame::default().fill(t.panel).inner_margin(egui::Margin::symmetric(8, 4))).show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button(tr("Archivo"), |ui| {
                    if ui.button(tr("Abrir grabaciones")).clicked() {
                        self.open_recordings();
                        ui.close_menu();
                    }
                    if ui.button(tr("Ajustes")).clicked() {
                        self.open_settings(0);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button(tr("Salir")).clicked() {
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                self.hwnd,
                                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                                windows::Win32::Foundation::WPARAM(0),
                                windows::Win32::Foundation::LPARAM(0),
                            );
                        }
                        ui.close_menu();
                    }
                });
                ui.menu_button(tr("Escena"), |ui| {
                    if ui.button(tr("Nueva escena")).clicked() {
                        self.add_scene();
                        ui.close_menu();
                    }
                    ui.menu_button(tr("Agregar fuente"), |ui| self.add_menu(ui));
                });
                ui.menu_button(tr("Ver"), |ui| {
                    if ui.radio(self.settings.layout == 0, tr("Diseño Clásico")).clicked() {
                        self.set_layout(0);
                        ui.close_menu();
                    }
                    if ui.radio(self.settings.layout == 1, tr("Diseño Estudio")).clicked() {
                        self.set_layout(1);
                        ui.close_menu();
                    }
                    if ui.radio(self.settings.layout == 2, tr("Diseño WALD (vidrio)")).clicked() {
                        self.set_layout(2);
                        ui.close_menu();
                    }
                    if ui.radio(self.settings.layout == 3, tr("Dashboard (paneles movibles)")).clicked() {
                        self.set_layout(3);
                        ui.close_menu();
                    }
                });
                ui.menu_button(tr("Destinos"), |ui| {
                    if ui.button(tr("Configurar destinos…")).clicked() {
                        self.open_settings(0);
                        ui.close_menu();
                    }
                });
            });
        });
        egui::TopBottomPanel::bottom("estado").frame(egui::Frame::default().fill(t.panel).inner_margin(egui::Margin::symmetric(10, 5))).show(ctx, |ui| self.status_line(ui));
        egui::TopBottomPanel::bottom("docks")
            .resizable(true)
            .default_height(270.0)
            .height_range(180.0..=520.0)
            .frame(egui::Frame::default().fill(t.bg).inner_margin(6.0))
            .show(ctx, |ui| {
                let total = ui.available_width();
                let h = ui.available_height();
                let gap = 6.0;
                let w = total - gap * 3.0;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    self.dock(ui, "ESCENAS", w * 0.18, h, |me, ui| me.scenes_panel(ui));
                    self.dock(ui, "FUENTES", w * 0.30, h, |me, ui| me.sources_panel(ui));
                    self.dock(ui, tr("MEZCLADOR DE AUDIO"), w * 0.34, h, |me, ui| me.mixer_panel(ui));
                    self.dock(ui, "CONTROLES", w * 0.18, h, |me, ui| me.controls_panel(ui));
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::default().fill(t.bg).inner_margin(6.0)).show(ctx, |ui| self.preview(ui));
    }

    fn layout_estudio(&mut self, ctx: &egui::Context) {
        let t = self.theme;
        egui::SidePanel::left("nav").exact_width(58.0).resizable(false).frame(egui::Frame::default().fill(t.panel).inner_margin(egui::Margin::symmetric(8, 12))).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("V").size(26.0).strong().color(t.accent));
                ui.add_space(14.0);
                let nav = |ui: &mut Ui, icon: &str, tip: &str, on: bool| {
                    ui.add(egui::Button::new(RichText::new(icon).size(20.0)).fill(if on { t.widget } else { Color32::TRANSPARENT }).min_size(Vec2::new(42.0, 38.0)))
                        .on_hover_text(tip)
                        .clicked()
                };
                nav(ui, "🎬", tr("Editor"), true);
                if nav(ui, "📡", tr("Destinos"), false) {
                    self.open_settings(0);
                }
                if nav(ui, "🎞", tr("Video"), false) {
                    self.open_settings(1);
                }
                if nav(ui, "📂", tr("Grabaciones"), false) {
                    self.open_recordings();
                }
                ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                    if nav(ui, "⚙", tr("Ajustes"), false) {
                        self.open_settings(2);
                    }
                    if nav(ui, "▦", tr("Cambiar al Dashboard (paneles movibles)"), false) {
                        self.set_layout(3);
                    }
                    if nav(ui, "◈", tr("Cambiar a diseño WALD (vidrio)"), false) {
                        self.set_layout(2);
                    }
                    if nav(ui, "◧", tr("Cambiar a diseño Clásico"), false) {
                        self.set_layout(0);
                    }
                });
            });
        });
        egui::TopBottomPanel::bottom("footer").exact_height(58.0).frame(egui::Frame::default().fill(t.panel).inner_margin(egui::Margin::symmetric(14, 10))).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                let st = &self.stats;
                let fps = if st.live || st.recording { st.fps } else { st.canvas_fps };
                ui.label(RichText::new(tf!("CPU {} %", format!("{:.1}", st.cpu))).color(t.weak));
                ui.label(RichText::new(format!("{} fps", self.fps_text(fps))).color(t.weak)).on_hover_text(self.fps_hover());
                ui.label(RichText::new(tf!("RAM {} MB", format!("{:.0}", st.working_set_mb))).color(t.weak));
                if st.live || st.recording {
                    ui.label(RichText::new(format!("{:.0} kbps", st.video_kbps)).color(t.weak));
                }
                if let Some((m, _, at)) = &self.message {
                    if at.elapsed() < Duration::from_secs(6) {
                        ui.label(RichText::new(m).color(t.accent));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let live = self.engine.is_live();
                    let rec = self.engine.is_recording();
                    let text = if live { tf!("Terminar   {}", fmt_time(self.stats.elapsed)) } else { tr("Salir en vivo").to_string() };
                    let b = egui::Button::new(RichText::new(text).size(16.0).strong().color(if live { Color32::WHITE } else { Color32::from_rgb(8, 30, 26) }))
                        .fill(if live { t.live } else { t.accent })
                        .corner_radius(rr(8.0))
                        .min_size(Vec2::new(170.0, 38.0));
                    if ui.add(b).clicked() {
                        self.toggle_stream();
                    }
                    let rtext = if rec { format!("⏹  {}", fmt_time(self.stats.rec_elapsed)) } else { tr("⏺  Grabar").to_string() };
                    let b = egui::Button::new(RichText::new(rtext).size(15.0).color(if rec { t.live } else { t.text }))
                        .fill(t.widget)
                        .corner_radius(rr(8.0))
                        .min_size(Vec2::new(120.0, 38.0));
                    if ui.add(b).on_hover_text(tr("Grabar en un archivo")).clicked() {
                        self.toggle_record();
                    }
                    if live {
                        for d in self.stats.dests.clone() {
                            let c = if d.state == output::STATE_LIVE { t.accent } else { Color32::from_rgb(230, 190, 60) };
                            ui.label(RichText::new(format!("● {}", if d.name.is_empty() { "destino" } else { &d.name })).color(c))
                                .on_hover_text(tf!("{} — {} kbps", engine::state_label(d.state), format!("{:.0}", d.kbps)));
                        }
                    }
                });
            });
        });
        egui::TopBottomPanel::bottom("editor")
            .resizable(true)
            .default_height(260.0)
            .height_range(180.0..=520.0)
            .frame(egui::Frame::default().fill(t.bg).inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 8 }))
            .show(ctx, |ui| {
                let total = ui.available_width();
                let h = ui.available_height();
                let gap = 8.0;
                let w = total - gap * 2.0;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    self.dock(ui, tr("Escenas"), w * 0.24, h, |me, ui| me.scenes_panel(ui));
                    self.dock(ui, tr("Fuentes"), w * 0.38, h, |me, ui| me.sources_panel(ui));
                    self.dock(ui, tr("Mezclador"), w * 0.38, h, |me, ui| me.mixer_panel(ui));
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::default().fill(t.bg).inner_margin(egui::Margin { left: 8, right: 8, top: 8, bottom: 4 })).show(ctx, |ui| {
            egui::Frame::default().fill(Color32::from_rgb(4, 12, 16)).corner_radius(rr(8.0)).inner_margin(6.0).show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.preview(ui);
            });
        });
    }

    fn set_layout(&mut self, l: u8) {
        self.settings.layout = l;
        let _ = self.settings.save();
    }
}

impl Vivo {
    /// Lo que corre siempre, se vea o no la ventana.
    fn tick(&mut self, ctx: &egui::Context, host: &mut HostInfo) {
        self.load_theme();
        let cjk = self.col.scenes.iter().any(|s| has_cjk(&s.name) || s.items.iter().any(|i| has_cjk(&i.name))) || self.col.audio.iter().any(|a| has_cjk(&a.name));
        if cjk != CJK.swap(cjk, std::sync::atomic::Ordering::Relaxed) {
            self.themes.dirty = true;
        }
        if self.applied_layout != Some(self.settings.layout) || self.themes.dirty {
            self.theme = match (&self.themes.active, self.settings.layout) {
                (Some(t), _) => t.to_theme(),
                (None, 1) => ESTUDIO,
                (None, 2 | 3) => glass::VIDRIO,
                (None, _) => CLASICO,
            };
            set_round(self.themes.active.as_ref().map(|t| t.corners).unwrap_or(1.0));
            apply_theme(ctx, &self.theme);
            // Letra del tema (solo si cambió: rehacer las letras cuesta).
            let font = self.themes.active.as_ref().and_then(|t| t.font_bytes().map(|b| (t.font.clone(), t.font_scale, b)));
            let key = font.as_ref().map(|(n, s, _)| format!("{n}@{s}")).unwrap_or_default() + crate::i18n::lang().code() + if cjk { "+cjk" } else { "" };
            if key != self.themes.font_key {
                setup_fonts_with(ctx, font.map(|(_, s, b)| (b, s)));
                self.themes.font_key = key;
            }
            self.applied_layout = Some(self.settings.layout);
            self.themes.dirty = false;
        }
        host::set_preview(host, self.engine.video.preview.lock().unwrap().clone(), BASE_W, BASE_H);
        host.vpreview = self.engine.video.vpreview.lock().unwrap().clone();
        host.prep = self.engine.video.prep_views.lock().unwrap().clone();
        let bg = self.theme.bg;
        host.clear = if let Some(t) = &self.themes.active {
            t.clear()
        } else if self.settings.layout >= 2 {
            [0.02, 0.024, 0.04, 0.32]
        } else {
            [bg.r() as f32 / 255.0, bg.g() as f32 / 255.0, bg.b() as f32 / 255.0, 1.0]
        };
        self.tick_extras(host);
        self.tick_plugins(ctx);
        // Mientras jugás (WALD en segundo plano) la interfaz se redibuja poco, y si además el juego
        // la tapa no se dibuja nada: menos trabajo para la GPU que comparte con el juego.
        let focused = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == self.hwnd;
        let video = &self.engine.video;
        let busy = self.engine.is_live() || self.engine.is_recording() || video.vcam_watched.load(std::sync::atomic::Ordering::Relaxed);
        host.frame_ms = if focused { 33 } else { 250 };
        video.watching.store(!host.hidden, std::sync::atomic::Ordering::Relaxed);
        video.idle_fps.store(if host.hidden { 5 } else if focused || busy { 30 } else { 10 }, std::sync::atomic::Ordering::Relaxed);
        video.side.store(self.settings.canvas_h, std::sync::atomic::Ordering::Relaxed);
        self.preview_saving = !focused && !busy;
        self.engine.audio.listening.store(focused, std::sync::atomic::Ordering::Relaxed);
        // Si comprime el procesador (la repetición prendida), el modo eficiencia dejaría los clips a los saltos.
        let eco = self.preview_saving && !self.engine.is_soft();
        if self.eco != eco {
            self.eco = eco;
            crate::engine::set_eco(eco);
        }
        // Si fue porque la placa dejó de comprimir, ya hay un cartel que lo explica mejor.
        let explained = self.encoder_restart.is_some_and(|t| t.elapsed() < Duration::from_secs(15));
        if crate::output::EMPTY_RECORDING.swap(false, std::sync::atomic::Ordering::SeqCst) && !explained {
            self.fail(tr("No se guardó la grabación: no llegó ningún cuadro de video."));
        }
        if let Some(e) = crate::output::CONVERT_ERROR.lock().unwrap().take() {
            self.fail(tf!("La grabación quedó guardada en FLV: no se pudo pasar al formato elegido ({}).", e));
        }
        if self.engine.encoder_failed() {
            self.restart_encoder();
        }
        if self.last_stats.elapsed() >= Duration::from_secs(1) {
            self.stats = self.engine.stats();
            self.last_stats = Instant::now();
            self.stopping.retain(|h| !h.is_finished());
        }
        if self.go_live {
            self.go_live = false;
            self.toggle_stream();
        }
        self.apply_pending_fit();
        self.auto_scene_tick();
        if self.dirty.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) && matches!(self.drag, Drag::None) {
            self.save_now();
        }
    }
}

impl App for Vivo {
    fn ui(&mut self, ctx: &egui::Context, host: &mut HostInfo) {
        self.tick(ctx, host);
        match self.settings.layout {
            1 => self.layout_estudio(ctx),
            2 => self.layout_vidrio(ctx),
            3 => self.layout_panel(ctx),
            _ => self.layout_clasico(ctx),
        }
        self.dialogs(ctx);
        if self.allow_close && self.confirm_exit {
            host.close = true;
        }
    }

    fn idle(&mut self, ctx: &egui::Context, host: &mut HostInfo) {
        self.tick(ctx, host);
        if self.settings.layout >= 2 {
            self.kick_poll();
            self.live_poll();
        }
        self.summary_tick();
    }

    fn canvas_version(&self) -> u64 {
        self.engine.video.drawn.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn on_close(&mut self) -> bool {
        if !self.may_close() && !self.allow_close {
            return false;
        }
        if (self.engine.is_live() || self.engine.is_recording()) && !self.allow_close {
            self.confirm_exit = true;
            return false;
        }
        if let Some(h) = self.engine.stop_live() {
            self.stopping.push(h);
        }
        self.save_now();
        true
    }

    fn on_end_session(&mut self) {
        self.commit_settings_win();
        self.save_now();
    }
}

impl Drop for Vivo {
    fn drop(&mut self) {
        if let Some(h) = self.engine.stop_live() {
            self.stopping.push(h);
        }
        for h in self.stopping.drain(..) {
            let _ = h.join();
        }
    }
}

pub fn run(go_live: bool) -> Result<()> {
    let settings = Settings::load();
    crate::i18n::set(crate::i18n::Lang::from_code(&settings.lang).unwrap_or_else(crate::i18n::Lang::system));
    // Primera vez que se abre WALD: se ofrecen los perfiles listos.
    let first_run = !Collection::path().exists();
    let mut col = Collection::load();
    // Las capturadoras que se agregaron con una versión anterior quedaron con efectos de voz.
    if fix_capture_cards(&mut col, &audio::microphones()) {
        col.save();
    }
    // Una actualización con el instalador borra la cámara virtual: a quien la usa se le vuelve a poner.
    if settings.vcam_used && !crate::tienda::is_store() {
        std::thread::spawn(|| {
            if let Err(e) = crate::camara::install() {
                log::warn!("cámara virtual: {e:#}");
            }
        });
    }
    let mut engine = Engine::new(&settings, &col)?;
    let air = settings.studio.then(|| col.scene().clone());
    if air.is_some() {
        engine.video.set_prep(Some(col.scene()));
    }
    crate::mp4::clean_parts(&settings.recs_folder());
    if settings.replay_auto {
        if let Err(e) = engine.start_replay(&settings) {
            log::warn!("repetición: {e:#}");
        }
    }
    let device = engine.gpu.device.clone();
    let theme = match settings.layout {
        1 => ESTUDIO,
        2 => glass::VIDRIO,
        3 => glass::VIDRIO,
        _ => CLASICO,
    };
    let clear = {
        let c = theme.bg;
        [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0]
    };
    host::run(
        "WALD",
        &device,
        clear,
        |hwnd| Vivo {
            hwnd,
            settings,
            col,
            engine,
            theme,
            applied_layout: None,
            encoder_restart: None,
            cover_ok: HashSet::new(),
            stats: Stats::default(),
            last_stats: Instant::now() - Duration::from_secs(5),
            selected: None,
            drag: Drag::None,
            rename: None,
            add: None,
            props: None,
            mic_tune: None,
            page_edit: None,
            settings_win: None,
            win_base: None,
            win_restore: None,
            updates: Default::default(),
            windows: Vec::new(),
            cameras: Vec::new(),
            monitors: Vec::new(),
            apps: (Instant::now(), Vec::new()),
            mics: (Instant::now(), Vec::new()),
            pending_fit: HashSet::new(),
            dragging: None,
            text_scale: HashMap::new(),
            swap_box: HashMap::new(),
            window_list: (Instant::now(), Vec::new()),
            preview_saving: false,
            air,
            eco: false,
            dirty: None,
            message: None,
            error_box: None,
            missing_box: false,
            close_warned: false,
            confirm_exit: false,
            allow_close: false,
            stopping: Vec::new(),
            go_live,
            glass: Default::default(),
            panel: Default::default(),
            themes: Default::default(),
            plugins: Default::default(),
            summary: Default::default(),
            profiles: profiles::State { open: first_run, ..Default::default() },
            obs: Default::default(),
            auto: Default::default(),
        },
        setup_fonts,
    )
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    fn dest(name: &str, url: &str) -> Destination {
        Destination::new(name, url)
    }

    /// Abrir y cerrar Ajustes sin tocar nada no cambia ningún destino, por raro que sea.
    #[test]
    fn sin_tocar_queda_igual() {
        let mut a = dest("Mi TikTok", "rtmp://push.tiktok.com/game/abc?x=1");
        (a.vertical, a.enabled, a.platform) = (true, false, "TikTok".into());
        let mut b = dest("TikTok", "rtmps://otro.com/app/k/con/barras");
        b.platform = "Kick".into();
        for d in [a, b, dest("", "rtmp://sin.clave/app"), dest("Kick", "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app/sk_1")] {
            assert_eq!(DestEdit::from(&d).to_dest(), Ok(d));
        }
    }

    #[test]
    fn cambiar_la_clave_conserva_lo_demas() {
        let mut d = dest("Mi TikTok", "rtmp://push.tiktok.com/game/abc");
        (d.vertical, d.enabled) = (true, false);
        let mut e = DestEdit::from(&d);
        e.key = "nueva".into();
        let n = e.to_dest().unwrap();
        assert_eq!((n.url.as_str(), n.vertical, n.enabled), ("rtmp://push.tiktok.com/game/nueva", true, false));
        e.key.clear();
        assert_eq!(e.to_dest(), Err(Missing::Key));
        // Apagado no molesta; prendido y a medio cambiar, no se sale en vivo.
        assert!(!half_changed(std::slice::from_ref(&e)));
        e.enabled = true;
        assert!(half_changed(std::slice::from_ref(&e)));
        e.orig = None;
        assert!(!half_changed(std::slice::from_ref(&e)));
        (e.server, e.key) = ("rtmp://".into(), "abc".into());
        assert_eq!(e.to_dest(), Err(Missing::Server));
    }

    /// Lo que cambia por otro lado con Ajustes abierto no se pisa al cerrar.
    #[test]
    fn no_pisa_cambios_de_afuera() {
        let mut cur = Settings::default();
        cur.dests = vec![dest("Kick", "rtmps://a.com/app/k1"), dest("Twitch", "rtmps://b.com/app/k2")];
        let mut base = cur.clone();
        let mut s = cur.clone();
        let mut edits: Vec<DestEdit> = cur.dests.iter().map(DestEdit::from).collect();
        // En la ventana: cambia los kbps y escribe otra clave en Twitch.
        s.kbps = 4321;
        edits[1].key = "k3".into();
        // Afuera: 60 fps en «Calidad», Kick apagado y un destino traído de OBS.
        cur.fps = 60;
        cur.dests[0].enabled = false;
        cur.dests.push(dest("YouTube", "rtmps://c.com/live2/k4"));
        sync_edits(&mut base, &cur, &mut s, &mut edits);
        assert_eq!((s.fps, s.kbps), (60, 4321));
        let out: Vec<Destination> = edits.iter().map(|e| e.to_dest().unwrap()).collect();
        assert_eq!(out.len(), 3);
        assert!(!out[0].enabled);
        assert_eq!(out[1].url, "rtmps://b.com/app/k3");
        assert_eq!(out[2].url, "rtmps://c.com/live2/k4");
        // Traer de OBS uno que ya se había escrito a mano no lo duplica.
        let mut a_mano = DestEdit::from(&dest("Twitch", "rtmps://d.com/app/k5"));
        a_mano.orig = None;
        edits.push(a_mano);
        cur.dests.push(dest("OBS", "rtmps://d.com/app/k5"));
        sync_edits(&mut base, &cur, &mut s, &mut edits);
        assert_eq!(edits.len(), 4);
        // Dos con la misma dirección: prender el segundo no toca al primero.
        cur.dests.push(dest("Kick vertical", "rtmps://a.com/app/k1"));
        sync_edits(&mut base, &cur, &mut s, &mut edits);
        cur.dests[4].vertical = true;
        sync_edits(&mut base, &cur, &mut s, &mut edits);
        assert_eq!((edits.len(), edits[0].vertical, edits[4].vertical), (5, false, true));
        cur.dests.truncate(3);
        sync_edits(&mut base, &cur, &mut s, &mut edits);
        edits.truncate(3);
        // Uno que se quitó en la ventana y se vuelve a traer.
        edits.remove(2);
        restore_edit("rtmps://c.com/live2/k4", &cur, &mut edits);
        assert_eq!(edits.len(), 3);
        // Uno que se quitó afuera también se va.
        cur.dests.remove(0);
        sync_edits(&mut base, &cur, &mut s, &mut edits);
        assert_eq!(edits.len(), 2);
    }
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    /// Lista: 1 suelta, carpeta 90 (2 y 3), 4 suelta, carpeta 91 cerrada (5). Renglones de 10 de alto.
    #[test]
    fn arrastrar_en_la_lista() {
        let item = |id: u64, folder| Item { id, name: String::new(), source: Source::Color { rgba: [0; 4] }, visible: true, locked: false, folder, rect: [0.0; 4], crop: [0.0; 4], vrect: None, look: Default::default() };
        let items = [item(1, None), item(2, Some(90)), item(3, Some(90)), item(4, None), item(5, Some(91))];
        let blocks = || vec![(None, vec![0]), (Some(90), vec![1, 2]), (None, vec![3]), (Some(91), vec![4])];
        let keys = [(Row::Item(1), None), (Row::Folder(90), None), (Row::Item(2), Some(90)), (Row::Item(3), Some(90)), (Row::Item(4), None), (Row::Folder(91), None)];
        let rows: Vec<RowAt> = keys.iter().enumerate().map(|(n, k)| RowAt { row: k.0, folder: k.1, top: n as f32 * 10.0, bottom: n as f32 * 10.0 + 10.0 }).collect();
        // Suelta `drag` a la altura `y`; devuelve su carpeta nueva y cómo queda la lista.
        let go = |drag, y| {
            let (to, _) = drop_at(&rows, drag, y).unwrap();
            reorder(blocks(), &items, drag, to).map(|b| (to.folder, b))
        };
        // Bajar la primera hasta abajo de todo.
        assert_eq!(go(Row::Item(1), 75.0), Some((None, vec![(Some(90), vec![1, 2]), (None, vec![3]), (Some(91), vec![4]), (None, vec![0])])));
        // Bajarla justo debajo de la 4 y subir la 4 arriba de todo.
        assert_eq!(go(Row::Item(1), 48.0), Some((None, vec![(Some(90), vec![1, 2]), (None, vec![3]), (None, vec![0]), (Some(91), vec![4])])));
        assert_eq!(go(Row::Item(4), 2.0), Some((None, vec![(None, vec![3]), (None, vec![0]), (Some(90), vec![1, 2]), (Some(91), vec![4])])));
        // Entrar en una carpeta: primera, al medio, última y en una cerrada.
        assert_eq!(go(Row::Item(1), 18.0).unwrap(), (Some(90), vec![(Some(90), vec![0, 1, 2]), (None, vec![3]), (Some(91), vec![4])]));
        assert_eq!(go(Row::Item(1), 28.0).unwrap(), (Some(90), vec![(Some(90), vec![1, 0, 2]), (None, vec![3]), (Some(91), vec![4])]));
        assert_eq!(go(Row::Item(1), 38.0).unwrap(), (Some(90), vec![(Some(90), vec![1, 2, 0]), (None, vec![3]), (Some(91), vec![4])]));
        assert_eq!(go(Row::Item(1), 58.0).unwrap(), (Some(91), vec![(Some(90), vec![1, 2]), (None, vec![3]), (Some(91), vec![4, 0])]));
        // Salir de la carpeta y cambiar el orden adentro.
        assert_eq!(go(Row::Item(2), 42.0).unwrap(), (None, vec![(None, vec![0]), (Some(90), vec![2]), (None, vec![1]), (None, vec![3]), (Some(91), vec![4])]));
        assert_eq!(go(Row::Item(3), 22.0).unwrap(), (Some(90), vec![(None, vec![0]), (Some(90), vec![2, 1]), (None, vec![3]), (Some(91), vec![4])]));
        // Soltarla donde estaba no cambia nada.
        assert!(go(Row::Item(3), 32.0).is_none() && go(Row::Item(3), 28.0).is_none());
        // Una carpeta se mueve entera y nunca entra en otra.
        assert_eq!(go(Row::Folder(91), 18.0).unwrap().1, vec![(None, vec![0]), (Some(91), vec![4]), (Some(90), vec![1, 2]), (None, vec![3])]);
        assert_eq!(go(Row::Folder(90), 75.0).unwrap().1, vec![(None, vec![0]), (None, vec![3]), (Some(91), vec![4]), (Some(90), vec![1, 2])]);
        assert!(go(Row::Folder(90), 22.0).is_none());
        assert!(drop_at(&[], Row::Item(1), 5.0).is_none());
    }

    #[test]
    fn la_esquina_achica_en_cualquier_direccion() {
        let full = [0.0, 0.0, 1920.0, 1080.0];
        let half = [0.0, 0.0, 960.0, 540.0];
        // Solo de costado, solo para arriba y en diagonal: siempre achica y mantiene la proporción.
        assert_eq!(resize_edges(full, (1, 1), -960.0, 0.0, false), half);
        assert_eq!(resize_edges(full, (1, 1), 0.0, -540.0, false), half);
        assert_eq!(resize_edges(full, (1, 1), -960.0, -540.0, false), half);
        assert_eq!(resize_edges(full, (-1, -1), 960.0, 0.0, false), [960.0, 540.0, 1920.0, 1080.0]);
        // Agrandar también, y con Shift cada lado va por su cuenta.
        assert_eq!(resize_edges(half, (1, 1), 960.0, 10.0, false), full);
        assert_eq!(resize_edges(full, (1, 1), -960.0, 0.0, true), [0.0, 0.0, 960.0, 1080.0]);
        // Las de los costados mueven un solo borde.
        assert_eq!(resize_edges(full, (1, 0), -100.0, 50.0, false), [0.0, 0.0, 1820.0, 1080.0]);
    }

    /// Con la fuente ocupando toda la vista previa, las manijas quedan adentro y se pueden agarrar.
    #[test]
    fn manijas_a_la_vista() {
        let area = Rect::from_min_max(Pos2::ZERO, Pos2::new(960.0, 540.0));
        let full = handle_points(area.min, area.max, area);
        assert!(full.iter().all(|p| area.shrink(7.0).contains(*p)));
        assert_eq!(pick_handle(&full, Pos2::new(954.0, 534.0)), Some(4));
        assert_eq!(pick_handle(&full, area.center()), None);
        // Más grande que la vista previa: igual se llega a la esquina.
        let big = handle_points(Pos2::new(-500.0, -500.0), Pos2::new(3000.0, 3000.0), area);
        assert_eq!(pick_handle(&big, Pos2::new(950.0, 530.0)), Some(4));
        // Las de adentro no se corren, y en una chica el medio sirve para mover.
        let small = handle_points(Pos2::new(100.0, 100.0), Pos2::new(130.0, 130.0), area);
        assert_eq!(small[0], Pos2::new(100.0, 100.0));
        assert_eq!(pick_handle(&small, Pos2::new(115.0, 115.0)), None);
    }
}
