//! Escenas, carpetas y fuentes. Se guardan en `vivo-escenas.json`, al lado del ejecutable.
//!
//! Las posiciones están en píxeles del lienzo base (1920x1080); la salida se escala aparte.

use crate::i18n::tr;
use crate::config;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

pub const BASE_W: u32 = 1920;
pub const BASE_H: u32 = 1080;
/// Lienzo vertical (TikTok, Reels, Shorts).
pub const VBASE_W: u32 = 1080;
pub const VBASE_H: u32 = 1920;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn new_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tipo")]
pub enum Source {
    #[serde(rename = "pantalla")]
    Monitor { index: u32 },
    /// Ventana de una aplicación. Se vuelve a encontrar por ejecutable y título.
    #[serde(rename = "ventana")]
    Window { exe: String, title: String, cursor: bool },
    #[serde(rename = "camara")]
    Camera {
        name: String,
        link: String,
        #[serde(default, rename = "formato", skip_serializing_if = "CamMode::is_auto")]
        mode: CamMode,
    },
    #[serde(rename = "imagen")]
    Image { path: String },
    #[serde(rename = "color")]
    Color { rgba: [u8; 4] },
    /// Tarjeta de alertas de Kick (seguidores, subs, regalos…).
    #[serde(rename = "alertas")]
    Alerts {
        #[serde(default, rename = "estilo")]
        style: AlertStyle,
    },
    /// Página web con fondo transparente (alertas de Streamlabs, StreamElements, Botrix…).
    #[serde(rename = "navegador")]
    Browser { url: String, width: u32, height: u32 },
    /// Texto, cartel, cuenta regresiva o contador.
    #[serde(rename = "texto")]
    Text {
        #[serde(default, rename = "estilo")]
        style: TextStyle,
    },
    /// Video de un archivo (mp4, mov, webm…). El sonido va aparte, en el mezclador (`AudioKind::of_video`).
    #[serde(rename = "video")]
    Video {
        path: String,
        #[serde(default = "yes", rename = "repetir")]
        looped: bool,
    },
}

/// Cómo se ve una fuente de texto. Todo tiene valor por defecto.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    #[serde(default, rename = "texto")]
    pub text: String,
    /// Alto de la letra en píxeles del lienzo.
    #[serde(default = "text_size", rename = "tamano")]
    pub size: u32,
    #[serde(default = "text_color", rename = "color")]
    pub color: [u8; 4],
    /// Color del cartel de fondo; alfa 0 = sin cartel.
    #[serde(default, rename = "fondo")]
    pub bg: [u8; 4],
    #[serde(default = "yes", rename = "negrita")]
    pub bold: bool,
    #[serde(default, rename = "cursiva")]
    pub italic: bool,
    /// Borde negro alrededor de las letras (se lee arriba de cualquier imagen).
    #[serde(default = "yes", rename = "contorno")]
    pub outline: bool,
    /// Tipo de letra; vacío = Segoe UI.
    #[serde(default, rename = "letra")]
    pub font: String,
    /// 0 = texto, 1 = cuenta regresiva, 2 = contador.
    #[serde(default, rename = "modo")]
    pub mode: u8,
    /// Duración de la cuenta regresiva.
    #[serde(default = "five_min", rename = "segundos")]
    pub secs: u32,
    /// Qué dice cuando la cuenta llega a cero (vacío = 00:00).
    #[serde(default, rename = "al_terminar")]
    pub done_text: String,
    /// Número del contador.
    #[serde(default, rename = "cuenta")]
    pub count: i64,
}

/// Si un texto no mostraría nada.
pub fn text_is_empty(st: &TextStyle) -> bool {
    st.mode == 0 && st.text.trim().is_empty()
}

fn text_size() -> u32 {
    72
}
fn text_color() -> [u8; 4] {
    [255, 255, 255, 255]
}
fn five_min() -> u32 {
    300
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            text: String::new(),
            size: text_size(),
            color: text_color(),
            bg: [0, 0, 0, 0],
            bold: true,
            italic: false,
            outline: true,
            font: String::new(),
            mode: 0,
            secs: five_min(),
            done_text: String::new(),
            count: 0,
        }
    }
}

impl Source {
    /// Clave para compartir una misma captura entre varios elementos y escenas.
    pub fn key(&self) -> String {
        match self {
            Source::Monitor { index } => format!("pantalla:{index}"),
            Source::Window { exe, title, cursor } => format!("ventana:{exe}:{title}:{cursor}"),
            Source::Camera { link, mode, .. } if mode.is_auto() => format!("camara:{link}"),
            Source::Camera { link, mode, .. } => format!("camara:{link}:{}x{}@{}", mode.w, mode.h, mode.fps),
            Source::Image { path } => format!("imagen:{path}"),
            Source::Color { rgba } => format!("color:{rgba:?}"),
            Source::Alerts { style } => format!("alertas:{}", serde_json::to_string(style).unwrap_or_default()),
            Source::Browser { url, width, height } => format!("navegador:{url}:{width}x{height}"),
            Source::Text { style } => format!("texto:{}", serde_json::to_string(style).unwrap_or_default()),
            Source::Video { path, looped } => format!("video:{path}:{looped}"),
        }
    }

    /// Se le puede quitar un fondo de color.
    pub fn has_key(&self) -> bool {
        matches!(self, Source::Camera { .. } | Source::Video { .. })
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Source::Monitor { .. } => tr("Pantalla"),
            Source::Window { .. } => tr("Ventana"),
            Source::Camera { .. } => tr("Cámara"),
            Source::Image { .. } => tr("Imagen"),
            Source::Color { .. } => tr("Color"),
            Source::Alerts { .. } => tr("Alertas de Kick"),
            Source::Browser { .. } => tr("Navegador"),
            Source::Text { style } => match style.mode {
                1 => tr("Cuenta regresiva"),
                2 => tr("Contador"),
                _ if style.bg[3] > 0 => tr("Cartel"),
                _ => tr("Texto"),
            },
            Source::Video { .. } => tr("Video"),
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Source::Monitor { .. } => "🖥",
            Source::Window { .. } => "🗔",
            Source::Camera { .. } => "📷",
            Source::Image { .. } => "🖼",
            Source::Color { .. } => "⬛",
            Source::Alerts { .. } => "🔔",
            Source::Browser { .. } => "🌐",
            Source::Text { style } => match style.mode {
                1 => "⏱",
                2 => "#",
                _ => "T",
            },
            Source::Video { .. } => "🎞",
        }
    }
}

/// Cómo se ven las alertas de Kick. Todo tiene valores por defecto, así que las escenas
/// guardadas antes siguen andando igual.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertStyle {
    /// 0 = tarjeta, 1 = contorno (fondo transparente), 2 = solo texto.
    #[serde(default, rename = "aspecto")]
    pub look: u8,
    /// Color de acento fijo; vacío = cada tipo de alerta con su color.
    #[serde(default, rename = "acento")]
    pub accent: Option<[u8; 3]>,
    #[serde(default = "alert_bg", rename = "fondo")]
    pub bg: [u8; 4],
    #[serde(default = "alert_text", rename = "texto")]
    pub text: [u8; 3],
    /// Segundos en pantalla.
    #[serde(default = "alert_secs", rename = "segundos")]
    pub secs: f32,
    #[serde(default = "yes", rename = "sonido")]
    pub sound: bool,
    /// Qué alertas se muestran: seguidor, sub, regalo, host, kicks, recompensa.
    #[serde(default = "alert_events", rename = "eventos")]
    pub events: [bool; 6],
    /// Títulos propios (vacío = el de siempre).
    #[serde(default, rename = "titulos")]
    pub titles: [String; 6],
    /// Música o sonido propio de cada tipo (mp3/wav); vacío = el «tic-tic» de WALD.
    #[serde(default, rename = "sonidos")]
    pub sounds: [String; 6],
    /// GIF de cada tipo (sale arriba de la tarjeta); vacío = sin GIF.
    #[serde(default, rename = "gifs")]
    pub gifs: [String; 6],
    /// Volumen del sonido, 0–100.
    #[serde(default = "alert_volume", rename = "volumen")]
    pub volume: u8,
}

impl AlertStyle {
    /// Con algún GIF la fuente es más alta (lugar para el GIF arriba de la tarjeta).
    pub fn has_gif(&self) -> bool {
        self.gifs.iter().any(|g| !g.trim().is_empty())
    }
}

fn alert_volume() -> u8 {
    80
}

fn alert_bg() -> [u8; 4] {
    [18, 20, 30, 238]
}
fn alert_text() -> [u8; 3] {
    [255, 255, 255]
}
fn alert_secs() -> f32 {
    5.0
}
fn alert_events() -> [bool; 6] {
    [true; 6]
}

impl Default for AlertStyle {
    fn default() -> Self {
        Self {
            look: 0,
            accent: None,
            bg: alert_bg(),
            text: alert_text(),
            secs: alert_secs(),
            sound: true,
            events: alert_events(),
            titles: Default::default(),
            sounds: Default::default(),
            gifs: Default::default(),
            volume: alert_volume(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub name: String,
    pub source: Source,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub folder: Option<u64>,
    /// x, y, ancho, alto en píxeles del lienzo base.
    pub rect: [f32; 4],
    /// Recorte en píxeles de la fuente: izquierda, arriba, derecha, abajo.
    #[serde(default)]
    pub crop: [f32; 4],
    /// Posición en el lienzo vertical. Sin definir, se calcula a partir de la horizontal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrect: Option<[f32; 4]>,
    /// Brillo, contraste y color (solo la cámara). Es de la cámara: vale igual en todas las escenas.
    #[serde(default, rename = "imagen", skip_serializing_if = "CamLook::is_neutral")]
    pub look: CamLook,
}

impl Item {
    /// Lo que suele ir de fondo: tapa entero lo que tenga abajo. Un PNG no cuenta, porque puede ser
    /// un marco transparente.
    pub fn is_backdrop(&self) -> bool {
        match &self.source {
            Source::Monitor { .. } | Source::Window { .. } | Source::Color { .. } | Source::Video { .. } => true,
            Source::Image { path } => {
                let p = path.to_lowercase();
                [".jpg", ".jpeg", ".bmp"].iter().any(|e| p.ends_with(e))
            }
            _ => false,
        }
    }

    /// Ocupa casi todo el lienzo.
    fn fills_canvas(&self) -> bool {
        (self.rect[2] * self.rect[3]).abs() >= (BASE_W * BASE_H) as f32 * 0.7
    }

    /// Cambia el tamaño de la página de un navegador: sigue en su lugar y con la misma escala.
    pub fn resize_page(&mut self, w: u32, h: u32) {
        let Source::Browser { width, height, .. } = &mut self.source else { return };
        let old = (*width as f32, *height as f32);
        (*width, *height) = (w, h);
        let seen = |w: f32, h: f32, c: &[f32; 4]| ((w - c[0] - c[2]).max(1.0), (h - c[1] - c[3]).max(1.0));
        let (ow, oh) = seen(old.0, old.1, &self.crop);
        if self.crop[0] + self.crop[2] >= w as f32 || self.crop[1] + self.crop[3] >= h as f32 {
            self.crop = [0.0; 4];
        }
        let (nw, nh) = seen(w as f32, h as f32, &self.crop);
        self.rect[2] = (self.rect[2] / ow * nw).round();
        self.rect[3] = (self.rect[3] / oh * nh).round();
    }
}

/// Dónde queda una fuente a la que se le cambió la ventana: si ocupaba la pantalla, la ocupa la nueva;
/// si estaba en un recuadro, la nueva entra entera en ese recuadro, centrada.
pub fn swap_rect(old: [f32; 4], w: u32, h: u32) -> [f32; 4] {
    if old[2].abs() >= BASE_W as f32 - 1.0 || old[3].abs() >= BASE_H as f32 - 1.0 {
        return fit(w, h);
    }
    contain(old, w, h)
}

/// Lo más grande que entra en el recuadro `b` sin deformarse. Respeta el espejado (medidas negativas).
pub fn contain(b: [f32; 4], w: u32, h: u32) -> [f32; 4] {
    let k = (b[2].abs() / w.max(1) as f32).min(b[3].abs() / h.max(1) as f32);
    let (nw, nh) = ((w as f32 * k).copysign(b[2]), (h as f32 * k).copysign(b[3]));
    [b[0] + (b[2] - nw) / 2.0, b[1] + (b[3] - nh) / 2.0, nw, nh]
}

/// Medidas más comunes para una página: (nombre, ancho, alto).
pub const PAGE_SIZES: [(&str, u32, u32); 3] = [("Chat", 400, 600), ("Alerta", 800, 600), ("Pantalla completa", 1920, 1080)];

/// Tamaño sugerido según el link: los chats van altos y angostos, los overlays ocupan todo.
pub fn page_size_for(url: &str) -> (u32, u32) {
    let u = url.to_lowercase();
    let i = if u.contains("chat") { 0 } else if u.contains("overlay") { 2 } else { 1 };
    (PAGE_SIZES[i].1, PAGE_SIZES[i].2)
}

/// Tamaño y cuadros por segundo que se le piden a una cámara. Lo que está en 0 lo elige WALD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CamMode {
    #[serde(rename = "ancho")]
    pub w: u32,
    #[serde(rename = "alto")]
    pub h: u32,
    pub fps: u32,
}

impl CamMode {
    pub fn is_auto(&self) -> bool {
        *self == Self::default()
    }
}

/// Ajustes de imagen de la cámara, de -100 a 100 (0 = como viene).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CamLook {
    #[serde(rename = "brillo")]
    pub brightness: i32,
    #[serde(rename = "contraste")]
    pub contrast: i32,
    #[serde(rename = "sombras")]
    pub shadows: i32,
    #[serde(rename = "color")]
    pub saturation: i32,
    #[serde(rename = "calidez")]
    pub warmth: i32,
    /// Pantalla verde. También sirve para los videos con fondo de un color.
    #[serde(rename = "fondo", skip_serializing_if = "Option::is_none")]
    pub chroma: Option<Chroma>,
}

/// Quitar el fondo de un color. Los tres ajustes van de 1 a 100.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chroma {
    pub color: [u8; 3],
    #[serde(rename = "alcance")]
    pub similarity: i32,
    #[serde(rename = "borde")]
    pub smoothness: i32,
    #[serde(rename = "reflejo")]
    pub spill: i32,
}

impl Default for Chroma {
    fn default() -> Self {
        Self { color: Self::GREEN, similarity: 42, smoothness: 8, spill: 10 }
    }
}

impl Chroma {
    pub const GREEN: [u8; 3] = [0, 255, 0];
    pub const BLUE: [u8; 3] = [0, 0, 255];

    pub fn shader(&self) -> crate::gfx::Key {
        let [r, g, b] = self.color.map(|v| v as f32 / 255.0);
        let k = |v: i32| v.clamp(1, 100) as f32 / 100.0;
        crate::gfx::Key {
            chroma: [-0.100644 * r - 0.338572 * g + 0.439216 * b, 0.439216 * r - 0.398942 * g - 0.040274 * b],
            similarity: k(self.similarity),
            smoothness: k(self.smoothness),
            spill: k(self.spill),
        }
    }
}

impl CamLook {
    pub fn is_neutral(&self) -> bool {
        *self == Self::default()
    }

    /// Los números para la placa de video; None si no hay nada que cambiar.
    pub fn shader(&self) -> Option<crate::gfx::Look> {
        if (Self { chroma: None, ..*self }).is_neutral() {
            return None;
        }
        let k = |v: i32| v.clamp(-100, 100) as f32 / 100.0;
        Some(crate::gfx::Look {
            brightness: k(self.brightness) * 0.4,
            contrast: 1.0 + k(self.contrast) * if self.contrast > 0 { 1.0 } else { 0.7 },
            saturation: 1.0 + k(self.saturation),
            warmth: k(self.warmth),
            gamma: 2f32.powf(-k(self.shadows)),
        })
    }
}

impl Item {
    /// Rectángulo en el lienzo pedido.
    pub fn rect_in(&self, vertical: bool) -> [f32; 4] {
        if !vertical {
            return self.rect;
        }
        if let Some(r) = self.vrect {
            return r;
        }
        let [x, y, w, h] = self.rect;
        let full = x <= 0.5 && y <= 0.5 && w >= BASE_W as f32 - 1.0 && h >= BASE_H as f32 - 1.0;
        match self.source {
            // Un fondo de color llena todo el vertical.
            Source::Color { .. } if full => [0.0, 0.0, VBASE_W as f32, VBASE_H as f32],
            // La cámara va arriba, a lo ancho, como en la mayoría de los streams verticales de juegos.
            Source::Camera { .. } => {
                let ch = VBASE_W as f32 * h.abs() / w.abs().max(1.0);
                [0.0, 60.0, VBASE_W as f32, ch]
            }
            // Lo demás: toda la escena horizontal, achicada en una franja en el medio.
            _ => {
                let s = VBASE_W as f32 / BASE_W as f32;
                let top = (VBASE_H as f32 - BASE_H as f32 * s) / 2.0 + 120.0;
                [x * s, top + y * s, w * s, h * s]
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default = "yes")]
    pub open: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scene {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub folders: Vec<Folder>,
    /// En el orden de la lista: el primero queda arriba de todo.
    #[serde(default)]
    pub items: Vec<Item>,
}

impl Scene {
    pub fn new(name: &str) -> Self {
        Self { id: new_id(), name: name.into(), folders: Vec::new(), items: Vec::new() }
    }

    pub fn folder(&self, id: u64) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// Visible de verdad: el elemento y su carpeta.
    pub fn shown(&self, item: &Item) -> bool {
        item.visible && item.folder.and_then(|f| self.folder(f)).map_or(true, |f| f.visible)
    }

    /// Agrega una fuente nueva en su capa. Un juego, una pantalla o un fondo entra por debajo de la
    /// cámara, los textos y las alertas, pero encima de los fondos que ya había; el resto, arriba de
    /// todo. Devuelve si quedó debajo de otra.
    pub fn insert_new(&mut self, item: Item) -> bool {
        let mut at = 0;
        if item.is_backdrop() {
            at = self.items.iter().position(|i| i.is_backdrop() && i.fills_canvas()).unwrap_or(self.items.len());
            // Sin partir una carpeta al medio: las fuentes de una carpeta van siempre juntas.
            while at > 0 && at < self.items.len() && self.items[at].folder.is_some() && self.items[at - 1].folder == self.items[at].folder {
                at -= 1;
            }
        }
        self.items.insert(at, item);
        at > 0
    }

    /// El juego o la pantalla que tapa a otras fuentes (cámara, chat, alertas…), y a cuántas.
    pub fn covering(&self) -> Option<(u64, usize)> {
        let shown: Vec<&Item> = self.items.iter().filter(|i| self.shown(i)).collect();
        let at = shown.iter().position(|i| matches!(i.source, Source::Window { .. } | Source::Monitor { .. }) && i.fills_canvas())?;
        let n = shown[at + 1..].iter().filter(|i| !i.is_backdrop()).count();
        (n > 0).then_some((shown[at].id, n))
    }

    /// Manda una fuente debajo de todas las que van encima de un juego.
    pub fn sink(&mut self, id: u64) {
        let Some(from) = self.items.iter().position(|i| i.id == id) else { return };
        let mut item = self.items.remove(from);
        item.folder = None;
        let mut at = self.items.iter().rposition(|i| !i.is_backdrop()).map_or(0, |n| n + 1);
        while at > 0 && at < self.items.len() && self.items[at].folder.is_some() && self.items[at - 1].folder == self.items[at].folder {
            at += 1;
        }
        self.items.insert(at, item);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tipo")]
pub enum AudioKind {
    /// Un micrófono. `device` es el id de Windows del dispositivo; vacío = el predeterminado.
    #[serde(rename = "microfono")]
    Mic {
        #[serde(default, rename = "dispositivo", skip_serializing_if = "String::is_empty")]
        device: String,
    },
    #[serde(rename = "escritorio")]
    Desktop,
    /// Solo el sonido de un programa (y sus procesos hijos), por nombre del ejecutable.
    #[serde(rename = "aplicacion")]
    App { exe: String },
}

impl AudioKind {
    /// El sonido de un video de la escena. Se guarda como una aplicación llamada «video:RUTA» (un
    /// ejecutable no puede tener dos puntos): así un WALD anterior abre igual las escenas.
    pub fn of_video(path: &str) -> Self {
        AudioKind::App { exe: format!("video:{path}") }
    }

    /// Ruta del video, si es el sonido de un video.
    pub fn video(&self) -> Option<&str> {
        match self {
            AudioKind::App { exe } => exe.strip_prefix("video:"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioSource {
    pub id: u64,
    pub name: String,
    pub kind: AudioKind,
    /// Ganancia lineal (1.0 = sin cambio).
    #[serde(default = "one")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    /// Efectos (se usan en el micrófono).
    #[serde(default)]
    pub fx: AudioFx,
    /// Ya se vio que es una capturadora y se le sacaron los efectos de voz (una sola vez: después
    /// manda lo que elija la persona).
    #[serde(default, rename = "capturadora", skip_serializing_if = "std::ops::Not::not")]
    pub capture_card: bool,
    /// El sonido de un video: si además suena en los parlantes de quien usa WALD.
    #[serde(default = "yes", rename = "en_parlantes", skip_serializing_if = "Clone::clone")]
    pub listen: bool,
}

impl AudioSource {
    /// Los efectos de voz arruinan el sonido de un juego: una capturadora va sin ellos. `card`: si el
    /// dispositivo que usa ahora es una capturadora. Devuelve si cambió algo.
    pub fn set_capture_card(&mut self, card: bool) -> bool {
        if card == self.capture_card {
            return false;
        }
        self.capture_card = card;
        let (from, to) = if card { (AudioFx::voice(), AudioFx::default()) } else { (AudioFx::default(), AudioFx::voice()) };
        // Si los ajustó a mano, quedan como los dejó.
        if self.fx == from {
            self.fx = to;
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioFx {
    /// Supresión de ruido (RNNoise).
    #[serde(default)]
    pub denoise: bool,
    /// Ganancia de cada banda del ecualizador, en dB (-12 a +12).
    #[serde(default)]
    pub eq: [f32; 5],
    /// Compuerta de ruido y su umbral en dBFS.
    #[serde(default)]
    pub gate: bool,
    #[serde(default = "gate_default")]
    pub gate_db: f32,
    /// Ganancia del micrófono en dB, antes de los demás efectos (la elige el ajuste automático).
    #[serde(default, rename = "ganancia_db", skip_serializing_if = "is_zero")]
    pub gain_db: f32,
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

fn gate_default() -> f32 {
    -45.0
}

impl Default for AudioFx {
    fn default() -> Self {
        Self { denoise: false, eq: [0.0; 5], gate: false, gate_db: gate_default(), gain_db: 0.0 }
    }
}

impl AudioFx {
    /// Lo recomendado para un micrófono: sin ruido de fondo y la voz un poco más clara.
    pub fn voice() -> Self {
        Self { denoise: true, eq: [-2.0, -1.0, 0.0, 2.5, 1.0], gate: false, gate_db: gate_default(), gain_db: 0.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Collection {
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub current: usize,
    #[serde(default)]
    pub audio: Vec<AudioSource>,
}

fn yes() -> bool {
    true
}

fn one() -> f32 {
    1.0
}

impl Default for Collection {
    fn default() -> Self {
        let mut scene = Scene::new("Escena");
        scene.items.push(Item {
            id: new_id(),
            name: "Pantalla".into(),
            // La pantalla principal: la primera de la lista puede ser una secundaria quieta.
            source: Source::Monitor { index: crate::capture::primary_monitor() },
            visible: true,
            locked: false,
            folder: None,
            rect: [0.0, 0.0, BASE_W as f32, BASE_H as f32],
            crop: [0.0; 4],
            vrect: None,
            look: CamLook::default(),
        });
        Self {
            scenes: vec![scene],
            current: 0,
            audio: vec![
                AudioSource { id: new_id(), name: tr("Sonido del escritorio").into(), kind: AudioKind::Desktop, volume: 1.0, muted: false, fx: AudioFx::default(), capture_card: false, listen: true },
                AudioSource { id: new_id(), name: tr("Micrófono").into(), kind: AudioKind::Mic { device: String::new() }, volume: 1.0, muted: false, fx: AudioFx::voice(), capture_card: false, listen: true },
            ],
        }
    }
}

impl Collection {
    /// Le pone a la cámara `key` estos ajustes de imagen en todas las escenas.
    pub fn set_look(&mut self, key: &str, look: CamLook) {
        for i in self.scenes.iter_mut().flat_map(|s| &mut s.items).filter(|i| i.source.key() == key) {
            i.look = look;
        }
    }

    /// Saca del mezclador el sonido de los videos que ya no están en ninguna escena, ni en la que está al aire.
    pub fn drop_unused_video_audio(&mut self, air: Option<&Scene>) {
        let used = |p: &str| self.scenes.iter().chain(air).flat_map(|s| &s.items).any(|i| matches!(&i.source, Source::Video { path, .. } if path == p));
        let gone: Vec<u64> = self.audio.iter().filter(|a| a.kind.video().is_some_and(|p| !used(p))).map(|a| a.id).collect();
        self.audio.retain(|a| !gone.contains(&a.id));
    }

    /// Cambia el formato de una cámara en todas las escenas: es un solo aparato y no puede dar dos a la vez.
    /// `sizes`: medidas de la imagen antes y después, para que no quede estirada ni cambie el recorte.
    pub fn set_cam_mode(&mut self, cam: &str, mode: CamMode, sizes: Option<((u32, u32), (u32, u32))>) {
        for i in self.scenes.iter_mut().flat_map(|s| &mut s.items) {
            let Source::Camera { link, mode: m, .. } = &mut i.source else { continue };
            if link != cam {
                continue;
            }
            *m = mode;
            let Some((old, new)) = sizes.filter(|(o, n)| o != n && o.0 > 0 && o.1 > 0) else { continue };
            let (kx, ky) = (new.0 as f32 / old.0 as f32, new.1 as f32 / old.1 as f32);
            i.crop = [i.crop[0] * kx, i.crop[1] * ky, i.crop[2] * kx, i.crop[3] * ky];
            if (kx / ky - 1.0).abs() > 0.01 {
                let w = (new.0 as f32 - i.crop[0] - i.crop[2]).max(1.0) as u32;
                let h = (new.1 as f32 - i.crop[1] - i.crop[3]).max(1.0) as u32;
                i.rect = contain(i.rect, w, h);
                i.vrect = i.vrect.map(|v| contain(v, w, h));
            }
        }
    }

    /// Las cámaras recién agregadas toman los ajustes que ya tenían en otra escena.
    pub fn share_looks(&mut self) {
        let modes: Vec<(String, CamMode)> = self.scenes.iter().flat_map(|s| &s.items).filter_map(|i| match &i.source {
            Source::Camera { link, mode, .. } if !mode.is_auto() => Some((link.clone(), *mode)),
            _ => None,
        }).collect();
        for (link, mode) in modes {
            self.set_cam_mode(&link, mode, None);
        }
        let set: Vec<(String, CamLook)> = self.scenes.iter().flat_map(|s| &s.items).filter(|i| !i.look.is_neutral()).map(|i| (i.source.key(), i.look)).collect();
        for (key, look) in set {
            self.set_look(&key, look);
        }
    }

    pub fn path() -> std::path::PathBuf {
        config::app_dir().join("vivo-escenas.json")
    }

    pub fn load() -> Self {
        let mut c = Self::load_from(&Self::path());
        if c.scenes.is_empty() {
            c.scenes.push(Scene::new("Escena"));
        }
        c.current = c.current.min(c.scenes.len() - 1);
        // Los ids nuevos siguen después del mayor guardado.
        let max = c
            .scenes
            .iter()
            .flat_map(|s| std::iter::once(s.id).chain(s.items.iter().map(|i| i.id)).chain(s.folders.iter().map(|f| f.id)))
            .chain(c.audio.iter().map(|a| a.id))
            .max()
            .unwrap_or(0);
        NEXT_ID.fetch_max(max + 1, Ordering::Relaxed);
        c
    }

    /// Lee las escenas. Si el archivo está dañado rescata lo que se entienda, o usa el respaldo del
    /// último arranque; el dañado queda guardado al lado.
    fn load_from(path: &std::path::Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else { return Self::default() };
        let text = String::from_utf8_lossy(&bytes);
        let backup = config::backup_path(path);
        let why = match serde_json::from_str::<Self>(&text) {
            Ok(c) => {
                if !c.scenes.is_empty() {
                    let _ = std::fs::copy(path, &backup);
                }
                return c;
            }
            Err(e) => e,
        };
        log::warn!("vivo-escenas.json: {why}");
        let _ = std::fs::copy(path, path.with_file_name("vivo-escenas-dañado.json"));
        if let Some(c) = Self::rescue(&text) {
            log::warn!("escenas dañadas: se recuperaron {}", c.scenes.len());
            return c;
        }
        let old = std::fs::read_to_string(&backup).ok().and_then(|t| serde_json::from_str::<Self>(&t).ok());
        log::warn!("escenas dañadas: {}", if old.is_some() { "se usó el respaldo" } else { "no había respaldo" });
        old.unwrap_or_default()
    }

    /// Una fuente que no se entiende (dañada, o de un WALD más nuevo) no tiene que llevarse a las demás.
    fn rescue(text: &str) -> Option<Self> {
        fn each<T: serde::de::DeserializeOwned>(v: &serde_json::Value) -> Vec<T> {
            v.as_array().into_iter().flatten().filter_map(|x| serde_json::from_value(x.clone()).ok()).collect()
        }
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let scenes: Vec<Scene> = v["scenes"]
            .as_array()?
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_object())
            .map(|(i, s)| Scene {
                id: s["id"].as_u64().unwrap_or(1_000_000 + i as u64),
                name: s["name"].as_str().map_or_else(|| format!("{} {}", tr("Escena"), i + 1), str::to_string),
                folders: each(&s["folders"]),
                items: each(&s["items"]),
            })
            .collect();
        (!scenes.is_empty()).then(|| Self { scenes, current: v["current"].as_u64().unwrap_or(0) as usize, audio: each(&v["audio"]) })
    }

    pub fn save(&self) {
        match serde_json::to_string_pretty(self) {
            Ok(t) => {
                if let Err(e) = config::write_whole(&Self::path(), &t) {
                    log::warn!("no se pudieron guardar las escenas: {e}");
                }
            }
            Err(e) => log::warn!("no se pudieron guardar las escenas: {e}"),
        }
    }

    pub fn scene(&self) -> &Scene {
        &self.scenes[self.current.min(self.scenes.len() - 1)]
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        let i = self.current.min(self.scenes.len() - 1);
        &mut self.scenes[i]
    }
}

/// Ajusta un tamaño dentro del lienzo base, centrado y sin deformar.
pub fn fit(w: u32, h: u32) -> [f32; 4] {
    if w == 0 || h == 0 {
        return [0.0, 0.0, BASE_W as f32, BASE_H as f32];
    }
    let s = (BASE_W as f32 / w as f32).min(BASE_H as f32 / h as f32);
    let (dw, dh) = (w as f32 * s, h as f32 * s);
    [(BASE_W as f32 - dw) / 2.0, (BASE_H as f32 - dh) / 2.0, dw, dh]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(id: u64, source: Source, rect: [f32; 4], folder: Option<u64>) -> Item {
        Item { id, name: id.to_string(), source, visible: true, locked: false, folder, rect, crop: [0.0; 4], vrect: None, look: Default::default() }
    }

    #[test]
    fn un_archivo_danado_no_borra_las_escenas() {
        let dir = std::env::temp_dir().join(format!("wald-escenas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("vivo-escenas.json");
        assert_eq!(Collection::load_from(&p).scenes.len(), Collection::default().scenes.len());
        let mut s = Scene::new("Juego");
        s.items = vec![it(1, Source::Color { rgba: [1, 2, 3, 4] }, [0.0, 0.0, 9.0, 9.0], None), it(2, Source::Monitor { index: 0 }, [0.0, 0.0, 9.0, 9.0], None)];
        let c = Collection { scenes: vec![s, Scene::new("Pausa")], current: 1, audio: vec![] };
        let good = serde_json::to_string_pretty(&c).unwrap();
        config::write_whole(&p, &good).unwrap();
        assert_eq!(Collection::load_from(&p).scenes.len(), 2);
        // Cortado por la mitad, vacío o lleno de ceros: vuelve el respaldo.
        for bad in [good[..good.len() / 2].as_bytes().to_vec(), vec![], vec![0; 400]] {
            std::fs::write(&p, bad).unwrap();
            let r = Collection::load_from(&p);
            assert_eq!((r.scenes.len(), r.scenes[0].items.len(), r.current), (2, 2, 1));
        }
        // Una fuente de un WALD más nuevo: se pierde esa sola.
        let mut v: serde_json::Value = serde_json::from_str(&good).unwrap();
        v["scenes"][0]["items"][0]["source"] = serde_json::json!({"tipo": "holograma"});
        std::fs::write(&p, v.to_string()).unwrap();
        let r = Collection::load_from(&p);
        assert_eq!((r.scenes.len(), r.scenes[0].items.len(), r.scenes[0].items[0].id), (2, 1, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn el_juego_entra_debajo_de_lo_demas() {
        const FULL: [f32; 4] = [0.0, 0.0, 1920.0, 1080.0];
        let game = |id| it(id, Source::Window { exe: "juego.exe".into(), title: "J".into(), cursor: false }, FULL, None);
        let cam = |id, f| it(id, Source::Camera { name: "c".into(), link: "x".into(), mode: CamMode::default() }, [1400.0, 770.0, 480.0, 270.0], f);
        let png = |id| it(id, Source::Image { path: "C:/marco.PNG".into() }, FULL, None);
        let jpg = |id| it(id, Source::Image { path: "C:/fondo.JPG".into() }, FULL, None);
        let ids = |s: &Scene| s.items.iter().map(|i| i.id).collect::<Vec<_>>();
        let mut s = Scene::new("s");
        s.items = vec![cam(1, None), png(2)];
        // Primero la cámara y el marco, después el juego: queda debajo de los dos.
        assert!(s.insert_new(game(3)));
        assert_eq!(ids(&s), [1, 2, 3]);
        // Otro juego: encima del anterior, debajo del resto.
        assert!(s.insert_new(game(4)));
        assert_eq!(ids(&s), [1, 2, 4, 3]);
        // Una foto de fondo también; una cámara va arriba de todo.
        s.insert_new(jpg(5));
        assert!(!s.insert_new(cam(6, None)));
        assert_eq!(ids(&s), [6, 1, 2, 5, 4, 3]);
        // Con el fondo dentro de una carpeta, entra antes de la carpeta y no la parte.
        s.items = vec![cam(1, None), cam(2, Some(9)), { let mut g = game(3); g.folder = Some(9); g }];
        s.insert_new(game(4));
        assert_eq!(ids(&s), [1, 4, 2, 3]);
        // En una escena vacía no hay nada que tapar.
        s.items.clear();
        assert!(!s.insert_new(game(1)));
    }

    #[test]
    fn sonido_de_un_video() {
        let k = AudioKind::of_video("C:\\v\\espera.mp4");
        assert_eq!(k.video(), Some("C:\\v\\espera.mp4"));
        assert_eq!(AudioKind::App { exe: "Discord.exe".into() }.video(), None);
        // Un WALD anterior lo lee como una aplicación que no está abierta.
        assert!(serde_json::to_string(&k).unwrap().contains("\"tipo\":\"aplicacion\""));
        let mut c = Collection::default();
        let a = |id, kind| AudioSource { id, name: String::new(), kind, volume: 1.0, muted: false, fx: Default::default(), capture_card: false, listen: true };
        c.audio = vec![a(1, AudioKind::Desktop), a(2, k)];
        c.scenes.push(Scene::new("otra"));
        c.scenes.last_mut().unwrap().items.push(it(7, Source::Video { path: "C:\\v\\espera.mp4".into(), looped: true }, [0.0, 0.0, 1920.0, 1080.0], None));
        c.drop_unused_video_audio(None);
        assert_eq!(c.audio.len(), 2);
        // Borrado en la preparación del modo estudio, pero la gente lo sigue viendo: sigue sonando.
        let air = c.scenes.last().cloned();
        c.scenes.last_mut().unwrap().items.clear();
        c.drop_unused_video_audio(air.as_ref());
        assert_eq!(c.audio.len(), 2);
        c.drop_unused_video_audio(None);
        assert_eq!(c.audio.iter().map(|a| a.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn tamano_de_pagina() {
        assert_eq!(page_size_for("https://kick.com/popout/alguien/chat"), (400, 600));
        assert_eq!(page_size_for("https://streamelements.com/overlay/abc"), (1920, 1080));
        assert_eq!(page_size_for("https://streamlabs.com/alert-box/v3/abc"), (800, 600));
        let mut it = Item { id: 1, name: "Web".into(), source: Source::Browser { url: "x".into(), width: 1920, height: 1080 }, visible: true, locked: false, folder: None, rect: [100.0, 50.0, 960.0, 540.0], crop: [0.0; 4], vrect: None, look: Default::default() };
        it.resize_page(400, 600);
        assert_eq!(it.rect, [100.0, 50.0, 200.0, 300.0]);
        assert_eq!(it.source, Source::Browser { url: "x".into(), width: 400, height: 600 });
        // Un recorte más grande que la página nueva se saca; la escala se mantiene.
        it.crop = [300.0, 0.0, 0.0, 0.0];
        it.rect[2] = 50.0;
        it.resize_page(200, 600);
        assert_eq!((it.crop, it.rect[2]), ([0.0; 4], 100.0));
    }

    /// El formato de la cámara vale en todas las escenas, no la deforma y las escenas viejas se leen igual.
    #[test]
    fn el_formato_de_la_camara_vale_en_todas_las_escenas() {
        let cam = |link: &str, rect: [f32; 4]| Item { id: new_id(), name: "c".into(), source: Source::Camera { name: "c".into(), link: link.into(), mode: CamMode::default() }, visible: true, locked: false, folder: None, rect, crop: [0.0; 4], vrect: None, look: CamLook::default() };
        let mut col = Collection::default();
        col.scenes.truncate(1);
        col.scenes[0].items = vec![cam("a", [100.0, 100.0, 480.0, 270.0]), cam("b", [0.0, 0.0, 480.0, 270.0])];
        let mut other = col.scenes[0].clone();
        other.items = vec![cam("a", [0.0, 0.0, 1920.0, 1080.0])];
        other.items[0].crop = [128.0, 0.0, 0.0, 72.0];
        col.scenes.push(other);
        let mode = CamMode { w: 1920, h: 1080, fps: 60 };
        col.set_cam_mode("a", mode, Some(((1280, 720), (1920, 1080))));
        assert_eq!(col.scenes[0].items[0].source.key(), "camara:a:1920x1080@60");
        assert_eq!(col.scenes[0].items[0].rect, [100.0, 100.0, 480.0, 270.0]);
        assert_eq!(col.scenes[1].items[0].crop, [192.0, 0.0, 0.0, 108.0]);
        assert_eq!(col.scenes[0].items[1].source.key(), "camara:b");
        // De 16:9 a 4:3: entra entera en el mismo lugar, sin estirarse.
        col.set_cam_mode("a", CamMode { w: 640, h: 480, fps: 30 }, Some(((1920, 1080), (640, 480))));
        let r = col.scenes[0].items[0].rect;
        assert!((r[2] / r[3] - 4.0 / 3.0).abs() < 0.01 && r[3] == 270.0, "{r:?}");
        // La misma cámara agregada en otra escena toma el formato elegido.
        col.scenes[1].items.push(cam("a", [0.0; 4]));
        col.share_looks();
        assert!(col.scenes[1].items[1].source.key().ends_with("640x480@30"));
        // Ida y vuelta por el archivo; sin formato elegido queda como en las versiones anteriores.
        let s = serde_json::to_string(&col.scenes[0].items).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Item>>(&s).unwrap()[0].source, col.scenes[0].items[0].source);
        assert_eq!(serde_json::to_string(&Source::Camera { name: "c".into(), link: "x".into(), mode: CamMode::default() }).unwrap(), r#"{"tipo":"camara","name":"c","link":"x"}"#);
        assert!(serde_json::from_str::<Source>(r#"{"tipo":"camara","name":"c","link":"x"}"#).is_ok());
    }

    #[test]
    fn la_imagen_de_la_camara_vale_en_todas_las_escenas() {
        let cam = |link: &str| Item { id: new_id(), name: "c".into(), source: Source::Camera { name: "c".into(), link: link.into(), mode: CamMode::default() }, visible: true, locked: false, folder: None, rect: [0.0; 4], crop: [0.0; 4], vrect: None, look: CamLook::default() };
        let mut col = Collection::default();
        col.scenes[0].items.insert(0, cam("a"));
        // Lo que se guardó antes de la pantalla verde se sigue leyendo, y no se agrega nada si no se usa.
        let old: CamLook = serde_json::from_str(r#"{"brillo":20,"calidez":-10}"#).unwrap();
        assert_eq!(old, CamLook { brightness: 20, warmth: -10, ..Default::default() });
        assert!(!serde_json::to_string(&old).unwrap().contains("fondo"));
        let key = CamLook { chroma: Some(Chroma { similarity: 55, ..Default::default() }), ..old };
        assert_eq!(serde_json::from_str::<CamLook>(&serde_json::to_string(&key).unwrap()).unwrap(), key);
        assert!(CamLook { chroma: key.chroma, ..Default::default() }.shader().is_none(), "la pantalla verde sola no toca los colores");
        let look = CamLook { brightness: 20, warmth: -10, ..Default::default() };
        col.set_look("camara:a", look);
        // Se guarda, y lo que se guardó con una versión anterior (sin el campo) se sigue leyendo.
        let t = serde_json::to_string(&col.scenes[0].items[0]).unwrap();
        assert!(t.contains("\"brillo\":20"), "{t}");
        assert_eq!(serde_json::from_str::<Item>(&t).unwrap().look, look);
        assert!(!serde_json::to_string(&col.scenes[0].items[1]).unwrap().contains("imagen\":{"));
        // Escenas nuevas: la misma cámara hereda, otra no.
        let mut s = Scene::new("Otra");
        s.items = vec![cam("a"), cam("b")];
        col.scenes.push(s);
        col.share_looks();
        assert_eq!(col.scenes[1].items[0].look, look);
        assert!(col.scenes[1].items[1].look.is_neutral());
        // Volver a la original, en todas.
        col.set_look("camara:a", CamLook::default());
        assert!(col.scenes.iter().flat_map(|s| &s.items).all(|i| i.look.is_neutral()));
    }

    #[test]
    fn el_juego_que_tapa_va_abajo() {
        let it = |id, source: Source, folder| Item { id, name: String::new(), source, visible: true, locked: false, folder, rect: [0.0, 0.0, 1920.0, 1080.0], crop: [0.0; 4], vrect: None, look: Default::default() };
        let game = Source::Window { exe: "juego.exe".into(), title: String::new(), cursor: false };
        let cam = || Source::Camera { name: String::new(), link: String::new(), mode: CamMode::default() };
        let mut s = Scene::new("a");
        s.folders.push(Folder { id: 50, name: String::new(), visible: true, open: true });
        s.items = vec![it(1, game, None), it(2, cam(), None), it(3, cam(), Some(50)), it(4, cam(), Some(50)), it(5, Source::Color { rgba: [0; 4] }, None)];
        assert_eq!(s.covering(), Some((1, 3)));
        s.sink(1);
        assert_eq!(s.items.iter().map(|i| i.id).collect::<Vec<_>>(), [2, 3, 4, 1, 5]);
        assert_eq!(s.covering(), None);
        // Escondido no tapa nada, y achicado tampoco.
        s.items.swap(0, 3);
        assert!(s.covering().is_some());
        s.items[0].visible = false;
        assert_eq!(s.covering(), None);
        s.items[0].visible = true;
        s.items[0].rect = [0.0, 0.0, 800.0, 450.0];
        assert_eq!(s.covering(), None);
    }

    #[test]
    fn los_parlantes_se_guardan_solo_si_se_apagan() {
        let mut a: AudioSource = serde_json::from_str(r#"{"id":1,"name":"v","kind":{"tipo":"escritorio"}}"#).unwrap();
        assert!(a.listen);
        assert!(serde_json::to_value(&a).unwrap().get("en_parlantes").is_none());
        a.listen = false;
        let b: AudioSource = serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        assert!(!b.listen);
    }

    #[test]
    fn la_capturadora_va_sin_efectos_de_voz() {
        // Como la guardaba la 1.0.7: sin el campo nuevo y con los efectos de micrófono.
        let mut v = serde_json::to_value(AudioSource { id: 1, name: "Capturadora".into(), kind: AudioKind::Mic { device: "x".into() }, volume: 1.0, muted: false, fx: AudioFx::voice(), capture_card: false, listen: true }).unwrap();
        assert!(v.get("capturadora").is_none());
        let mut a: AudioSource = serde_json::from_value(v.clone()).unwrap();
        assert!(a.set_capture_card(true));
        assert_eq!(a.fx, AudioFx::default());
        // Una sola vez: si la persona los prende, quedan prendidos, también después de guardar y abrir.
        a.fx = AudioFx::voice();
        v = serde_json::to_value(&a).unwrap();
        a = serde_json::from_value(v).unwrap();
        assert!(!a.set_capture_card(true));
        assert_eq!(a.fx, AudioFx::voice());
        // Si pasa a usar un micrófono de verdad, vuelven los de voz.
        a.fx = AudioFx::default();
        assert!(a.set_capture_card(false));
        assert_eq!(a.fx, AudioFx::voice());
        // Lo ajustado a mano no se toca.
        a.fx.gate = true;
        a.set_capture_card(true);
        assert!(a.fx.gate && a.fx.denoise);
    }

    #[test]
    fn cambiar_de_ventana_respeta_el_lugar() {
        // Ocupaba la pantalla: la nueva también, con barras si es más cuadrada.
        assert_eq!(swap_rect([0.0, 0.0, 1920.0, 1080.0], 1280, 720), [0.0, 0.0, 1920.0, 1080.0]);
        assert_eq!(swap_rect([240.0, 0.0, 1440.0, 1080.0], 2560, 1440), [0.0, 0.0, 1920.0, 1080.0]);
        // Estaba en un recuadro: entra ahí, centrada y sin deformarse.
        assert_eq!(swap_rect([100.0, 100.0, 800.0, 400.0], 800, 800), [300.0, 100.0, 400.0, 400.0]);
        // Espejada: sigue espejada.
        assert_eq!(swap_rect([900.0, 100.0, -800.0, 400.0], 800, 800), [700.0, 100.0, -400.0, 400.0]);
    }
}
