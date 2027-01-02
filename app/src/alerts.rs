//! Alertas: seguidores, subs, regalos, hosts y Kicks de Kick.
//! Llegan por el mismo websocket del chat. Se muestran en WALD, suenan (el sonido entra al
//! stream por «Sonido del escritorio») y, si la escena tiene la fuente «Alertas de Kick», salen
//! en el video como una tarjeta con fundido. Todo se dibuja con GDI: no carga ningún navegador.
use crate::i18n::tr;
use crate::capture::Gpu;
use crate::scene::AlertStyle;
use crate::gfx;
use crate::sources::VideoSource;
use anyhow::Result;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Follow,
    Sub,
    Gift,
    Host,
    Kicks,
    Reward,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Follow, Kind::Sub, Kind::Gift, Kind::Host, Kind::Kicks, Kind::Reward];

    pub fn index(self) -> usize {
        Kind::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }

    /// Nombre para los ajustes.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Follow => tr("Seguidores"),
            Kind::Sub => tr("Suscripciones"),
            Kind::Gift => tr("Subs de regalo"),
            Kind::Host => tr("Hosts"),
            Kind::Kicks => tr("Kicks"),
            Kind::Reward => tr("Recompensas"),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Follow => tr("NUEVO SEGUIDOR"),
            Kind::Sub => tr("NUEVA SUSCRIPCIÓN"),
            Kind::Gift => tr("SUBS DE REGALO"),
            Kind::Host => tr("TE HOSTEARON"),
            Kind::Kicks => tr("KICKS"),
            Kind::Reward => tr("RECOMPENSA"),
        }
    }

    /// Color de acento (RGB).
    pub fn color(self) -> [u8; 3] {
        match self {
            Kind::Follow => [83, 252, 24],
            Kind::Sub => [255, 196, 40],
            Kind::Gift => [255, 110, 180],
            Kind::Host => [120, 170, 255],
            Kind::Kicks => [83, 252, 24],
            Kind::Reward => [190, 140, 255],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Alert {
    pub kind: Kind,
    pub user: String,
    pub detail: String,
}

/// Cola para la fuente del video y lista para la interfaz.
static QUEUE: Mutex<VecDeque<Alert>> = Mutex::new(VecDeque::new());
static FEED: Mutex<VecDeque<Alert>> = Mutex::new(VecDeque::new());
/// Las de prueba, cuando se están acomodando alertas en la preparación del modo estudio.
static TESTS: Mutex<VecDeque<Alert>> = Mutex::new(VecDeque::new());
/// Las pruebas van a la preparación: las alertas de ahí no son las que están al aire.
pub static TEST_PREP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn push(a: Alert) {
    log::info!("alerta: {} {} {}", a.kind.title(), a.user, a.detail);
    let mut q = QUEUE.lock().unwrap();
    if q.len() < 50 {
        q.push_back(a.clone());
    }
    let mut feed = FEED.lock().unwrap();
    if feed.len() >= 100 {
        feed.pop_front();
    }
    feed.push_back(a);
}

/// Alertas nuevas para mostrar en la interfaz (las saca de la lista).
pub fn drain_feed() -> Vec<Alert> {
    FEED.lock().unwrap().drain(..).collect()
}

pub fn test() {
    test_kind(Kind::Follow);
}

/// Alerta de prueba de un tipo dado (para ver cómo queda cada una).
pub fn test_kind(kind: Kind) {
    let detail = match kind {
        Kind::Follow => tr("¡Gracias por seguir!"),
        Kind::Sub => tr("3 meses suscripto"),
        Kind::Gift => tr("regaló 5 subs"),
        Kind::Host => tr("con 42 espectadores"),
        Kind::Kicks => tr("mandó 100 Kicks"),
        Kind::Reward => tr("canjeó Hidratate"),
    };
    let a = Alert { kind, user: "UsuarioDePrueba".into(), detail: detail.into() };
    if TEST_PREP.load(std::sync::atomic::Ordering::Relaxed) {
        let mut q = TESTS.lock().unwrap();
        q.clear();
        q.push_back(a);
    } else {
        push(a);
    }
}

/// Traduce un evento del websocket de Kick. Los nombres los usa la web de Kick (no son una API
/// oficial), así que se leen con cuidado: si falta un dato, no hay alerta.
pub fn from_kick(event: &str, d: &serde_json::Value) -> Option<Alert> {
    let name = event.rsplit('\\').next().unwrap_or(event);
    let s = |v: &serde_json::Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let n = |v: &serde_json::Value| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()));
    let a = match name {
        "FollowersUpdated" => {
            if d["followed"].as_bool() == Some(false) {
                return None;
            }
            let user = s(&d["username"])?;
            Alert { kind: Kind::Follow, user, detail: tr("¡Gracias por seguir!").into() }
        }
        "SubscriptionEvent" | "ChannelSubscriptionEvent" | "LuckyUsersWhoGotGiftSubscriptionsEvent" if d["gifted_usernames"].is_null() => {
            let user = s(&d["username"]).or_else(|| d["usernames"].as_array().and_then(|a| a.first()).and_then(|v| s(v)))?;
            let months = n(&d["months"]).unwrap_or(1);
            Alert { kind: Kind::Sub, user, detail: if months > 1 { tf!("{} meses suscripto", months) } else { tr("¡Se suscribió!").into() } }
        }
        "GiftedSubscriptionsEvent" | "LuckyUsersWhoGotGiftSubscriptionsEvent" => {
            let count = d["gifted_usernames"].as_array().map(|a| a.len()).unwrap_or(1).max(1);
            let user = s(&d["gifter_username"]).unwrap_or_else(|| tr("Anónimo").into());
            Alert { kind: Kind::Gift, user, detail: if count == 1 { tr("regaló 1 sub").to_string() } else { tf!("regaló {} subs", count) } }
        }
        "StreamHostEvent" => {
            let user = s(&d["host_username"])?;
            let viewers = n(&d["number_viewers"]).unwrap_or(0);
            Alert { kind: Kind::Host, user, detail: tf!("con {} espectadores", viewers) }
        }
        "KicksGifted" => {
            let user = s(&d["sender"]["username"]).or_else(|| s(&d["username"]))?;
            let amount = n(&d["gift"]["amount"]).or_else(|| n(&d["amount"])).unwrap_or(0);
            Alert { kind: Kind::Kicks, user, detail: tf!("mandó {} Kicks", amount) }
        }
        "RewardRedeemedEvent" => {
            let user = s(&d["username"])?;
            let title = s(&d["reward_title"]).unwrap_or_else(|| tr("una recompensa").into());
            Alert { kind: Kind::Reward, user, detail: tf!("canjeó {}", title) }
        }
        _ => {
            let low = name.to_lowercase();
            if ["follow", "sub", "gift", "host", "raid", "kick", "reward"].iter().any(|k| low.contains(k)) && !low.contains("message") {
                let raw = d.to_string();
                log::info!("evento de Kick sin alerta: {event} {}", &raw[..raw.len().min(400)]);
            }
            return None;
        }
    };
    Some(a)
}

// ----- Sonido -----

/// Un «ding-dong» corto, armado en memoria como WAV (sin archivos de terceros).
fn chime() -> &'static [u8] {
    static WAV: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WAV.get_or_init(|| {
        let rate = 48_000u32;
        let len = rate as usize * 7 / 10;
        let mut pcm = Vec::with_capacity(len * 2);
        for i in 0..len {
            let t = i as f32 / rate as f32;
            let note = |f: f32, start: f32| {
                if t < start {
                    0.0
                } else {
                    let tt = t - start;
                    (tt * f * std::f32::consts::TAU).sin() * (-tt * 6.0).exp() * (tt * 400.0).min(1.0)
                }
            };
            let v = 0.32 * (note(1318.5, 0.0) + note(1760.0, 0.14));
            pcm.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
        let mut w = Vec::with_capacity(44 + pcm.len());
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        w.extend_from_slice(&pcm);
        w
    })
}

// ----- Sonido -----

enum Sound {
    Play(String, u8),
    Stop,
}

/// Toca un sonido de alerta (mp3, wav…; vacío = el «tic-tic») con volumen 0–100. Se toca por
/// la salida de Windows, así que entra al stream con «Sonido del escritorio».
pub fn play_sound(path: &str, volume: u8) {
    let path = if path.trim().is_empty() { chime_file() } else { path.trim().to_string() };
    send_sound(Sound::Play(path, volume.min(100)));
}

/// Corta el sonido (cuando termina la alerta, por si era una canción larga).
pub fn stop_sound() {
    send_sound(Sound::Stop);
}

fn send_sound(cmd: Sound) {
    use std::sync::mpsc;
    static TX: Mutex<Option<mpsc::Sender<Sound>>> = Mutex::new(None);
    let mut tx = TX.lock().unwrap();
    if tx.is_none() {
        // Un hilo propio: MCI quiere que se abra y se cierre desde el mismo hilo.
        let (s, r) = mpsc::channel::<Sound>();
        let ok = std::thread::Builder::new()
            .name("alerta-sonido".into())
            .spawn(move || {
                let mut open = false;
                for cmd in r {
                    if open {
                        mci("close wald_alerta");
                        open = false;
                    }
                    if let Sound::Play(path, vol) = cmd {
                        // «mpegvideo» abre mp3, wav y wma, y deja cambiar el volumen.
                        if mci(&format!("open \"{path}\" type mpegvideo alias wald_alerta")) {
                            open = true;
                            mci(&format!("setaudio wald_alerta volume to {}", vol as u32 * 10));
                            if !mci("play wald_alerta") {
                                log::warn!("alerta: no se pudo tocar {path}");
                            }
                        } else {
                            log::warn!("alerta: no se pudo abrir el sonido {path}");
                        }
                    }
                }
            })
            .is_ok();
        if ok {
            *tx = Some(s);
        }
    }
    if let Some(t) = tx.as_ref() {
        let _ = t.send(cmd);
    }
}

fn mci(cmd: &str) -> bool {
    use windows::Win32::Media::Multimedia::mciSendStringW;
    let w: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
    unsafe { mciSendStringW(PCWSTR(w.as_ptr()), None, None) == 0 }
}

/// El «tic-tic» de WALD como archivo (así se le puede bajar el volumen igual que a los demás).
fn chime_file() -> String {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let p = std::env::temp_dir().join("wald-alerta.wav");
        let _ = std::fs::write(&p, chime());
        p.to_string_lossy().into_owned()
    })
    .clone()
}

// ----- GIF -----

/// Lugar para el GIF arriba de la tarjeta.
pub const GIF_H: u32 = 300;
const GIF_MAX_W: u32 = 600;
/// Memoria máxima de un GIF ya decodificado.
const GIF_BUDGET: usize = 24 << 20;

pub struct Gif {
    pub w: u32,
    pub h: u32,
    /// Cuadros en BGRA (alfa directo) con su duración en ms.
    frames: Vec<(Vec<u8>, u32)>,
    total_ms: u32,
}

impl Gif {
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn frame_pixels(&self, i: usize) -> &[u8] {
        &self.frames[i].0
    }

    pub fn frame_at(&self, ms: u32) -> usize {
        if self.total_ms == 0 {
            return 0;
        }
        let mut t = ms % self.total_ms;
        for (i, (_, d)) in self.frames.iter().enumerate() {
            if t < *d {
                return i;
            }
            t -= d;
        }
        0
    }
}

/// Decodifica un GIF achicado/agrandado para entrar en `max_w` × `max_h`. Si tiene demasiados
/// cuadros, se saltean algunos para no pasar de `GIF_BUDGET`.
pub fn decode_gif(path: &str, max_w: u32, max_h: u32) -> Result<Gif> {
    decode_gif_with(path, max_w, max_h, GIF_BUDGET)
}

/// Igual que `decode_gif`, con un límite de memoria propio.
pub fn decode_gif_with(path: &str, max_w: u32, max_h: u32, budget: usize) -> Result<Gif> {
    let file = std::fs::File::open(path)?;
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut d = opts.read_info(std::io::BufReader::new(file))?;
    let (sw, sh) = (d.width() as usize, d.height() as usize);
    anyhow::ensure!(sw > 0 && sh > 0 && sw <= 4096 && sh <= 4096, "el GIF tiene un tamaño raro");
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32);
    let fw = ((sw as f32 * scale).round() as u32).clamp(1, max_w);
    let fh = ((sh as f32 * scale).round() as u32).clamp(1, max_h);
    let max_frames = (budget / (fw * fh * 4) as usize).max(1);
    let mut canvas = vec![0u8; sw * sh * 4];
    let mut frames: Vec<(Vec<u8>, u32)> = Vec::new();
    let (mut stride, mut index) = (1usize, 0usize);
    while let Some(f) = d.read_next_frame()? {
        let previous = (f.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        let (fx, fy, fwid, fhei) = (f.left as usize, f.top as usize, f.width as usize, f.height as usize);
        for y in 0..fhei {
            for x in 0..fwid {
                let (cx, cy) = (fx + x, fy + y);
                let s = (y * fwid + x) * 4;
                if cx >= sw || cy >= sh || s + 4 > f.buffer.len() || f.buffer[s + 3] == 0 {
                    continue;
                }
                let o = (cy * sw + cx) * 4;
                canvas[o..o + 4].copy_from_slice(&f.buffer[s..s + 4]);
            }
        }
        // Los navegadores toman 0 o 1 centésima como 100 ms.
        let delay = if f.delay <= 1 { 100 } else { f.delay as u32 * 10 };
        if index % stride == 0 {
            frames.push((scale_to_bgra(&canvas, sw, sh, fw as usize, fh as usize), delay));
        } else if let Some(last) = frames.last_mut() {
            last.1 += delay;
        }
        index += 1;
        if frames.len() > max_frames {
            // Demasiados cuadros: se juntan de a dos (la animación dura lo mismo).
            let old = std::mem::take(&mut frames);
            let mut it = old.into_iter();
            while let Some((px, d1)) = it.next() {
                let d2 = it.next().map_or(0, |(_, d)| d);
                frames.push((px, d1 + d2));
            }
            stride *= 2;
        }
        match f.dispose {
            gif::DisposalMethod::Background => {
                for y in fy..(fy + fhei).min(sh) {
                    for x in fx..(fx + fwid).min(sw) {
                        let o = (y * sw + x) * 4;
                        canvas[o..o + 4].fill(0);
                    }
                }
            }
            gif::DisposalMethod::Previous => {
                if let Some(p) = previous {
                    canvas = p;
                }
            }
            _ => {}
        }
        if index > 5000 {
            break;
        }
    }
    anyhow::ensure!(!frames.is_empty(), "el GIF no tiene cuadros");
    let total_ms = frames.iter().map(|f| f.1).sum();
    Ok(Gif { w: fw, h: fh, frames, total_ms })
}

/// Escala RGBA → BGRA con interpolación bilineal.
fn scale_to_bgra(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    let (kx, ky) = (sw as f32 / dw as f32, sh as f32 / dh as f32);
    for y in 0..dh {
        let fy = ((y as f32 + 0.5) * ky - 0.5).clamp(0.0, (sh - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(sh - 1);
        for x in 0..dw {
            let fx = ((x as f32 + 0.5) * kx - 0.5).clamp(0.0, (sw - 1) as f32);
            let (x0, tx) = (fx as usize, fx.fract());
            let x1 = (x0 + 1).min(sw - 1);
            let px = |xx: usize, yy: usize, c: usize| src[(yy * sw + xx) * 4 + c] as f32;
            let o = (y * dw + x) * 4;
            for (c, oc) in [(2usize, 0usize), (1, 1), (0, 2), (3, 3)] {
                let top = px(x0, y0, c) * (1.0 - tx) + px(x1, y0, c) * tx;
                let bot = px(x0, y1, c) * (1.0 - tx) + px(x1, y1, c) * tx;
                out[o + oc] = (top * (1.0 - ty) + bot * ty).round() as u8;
            }
        }
    }
    out
}

/// GIFs ya decodificados (los últimos 3) y los que se están cargando.
static GIFS: Mutex<Vec<(String, std::sync::Arc<Gif>)>> = Mutex::new(Vec::new());
static GIF_LOADING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// El GIF si ya está listo; si no, lo empieza a cargar en otro hilo.
fn gif_for(path: &str) -> Option<std::sync::Arc<Gif>> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    if let Some((_, g)) = GIFS.lock().unwrap().iter().find(|(p, _)| p == path) {
        return Some(g.clone());
    }
    let mut loading = GIF_LOADING.lock().unwrap();
    if !loading.iter().any(|p| p == path) {
        loading.push(path.to_string());
        let p = path.to_string();
        let _ = std::thread::Builder::new().name("alerta-gif".into()).spawn(move || match decode_gif(&p, GIF_MAX_W, GIF_H) {
            Ok(g) => {
                log::info!("alerta: GIF {p} listo ({} cuadros, {}×{})", g.frames.len(), g.w, g.h);
                let mut gifs = GIFS.lock().unwrap();
                gifs.push((p.clone(), std::sync::Arc::new(g)));
                while gifs.len() > 3 {
                    gifs.remove(0);
                }
                GIF_LOADING.lock().unwrap().retain(|x| x != &p);
            }
            // Queda en «cargando» para no reintentar en cada cuadro.
            Err(e) => log::warn!("alerta: no se pudo abrir el GIF {p}: {e:#}"),
        });
    }
    None
}

// ----- Tarjeta -----

pub const CARD_W: u32 = 900;
pub const CARD_H: u32 = 200;

/// Dibuja la tarjeta en BGRA con alfa directo.
fn render(a: &Alert, st: &AlertStyle) -> Vec<u8> {
    let (w, h) = (CARD_W as i32, CARD_H as i32);
    let title = st.titles[a.kind.index()].trim();
    let title = if title.is_empty() { a.kind.title().to_string() } else { title.to_uppercase() };
    let mask = text_mask(&title, a, w, h);
    let [ar, ag, ab] = st.accent.unwrap_or(a.kind.color());
    let [br, bgc, bb, ba] = st.bg;
    let [tr, tg, tb] = st.text;
    let mut px = vec![0u8; (w * h * 4) as usize];
    let radius = 30.0f32;
    for y in 0..h {
        for x in 0..w {
            // Esquinas redondeadas con borde suave.
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.clamp(radius, w as f32 - radius);
            let cy = fy.clamp(radius, h as f32 - radius);
            let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let shape = (radius - dist + 0.5).clamp(0.0, 1.0);
            if shape <= 0.0 {
                continue;
            }
            let m = mask[(y * w + x) as usize];
            let (tc, tv) = (m.0 as f32 / 255.0, m.1);
            // tv: 0 = título (color de acento), 1 = nombre, 2 = detalle (un poco más apagado)
            let (txr, txg, txb) = match tv {
                0 => (ar as f32, ag as f32, ab as f32),
                1 => (tr as f32, tg as f32, tb as f32),
                _ => (tr as f32 * 0.8, tg as f32 * 0.8, tb as f32 * 0.86),
            };
            // Fondo según el aspecto elegido.
            let (mut r, mut g, mut b, mut alpha) = match st.look {
                // Tarjeta: fondo con un brillo del color de la alerta y barra de acento.
                0 => {
                    let glow = (1.0 - x as f32 / w as f32).powi(2) * 0.35;
                    if x < 12 {
                        (ar as f32, ag as f32, ab as f32, ba as f32)
                    } else {
                        (br as f32 + ar as f32 * glow, bgc as f32 + ag as f32 * glow, bb as f32 + ab as f32 * glow, ba as f32)
                    }
                }
                // Contorno: solo un borde del color de acento.
                1 => {
                    if radius - dist < 5.0 || x < 5 || y < 5 || x >= w - 5 || y >= h - 5 {
                        (ar as f32, ag as f32, ab as f32, 255.0)
                    } else {
                        (br as f32, bgc as f32, bb as f32, (ba as f32 * 0.35).min(90.0))
                    }
                }
                // Solo texto: fondo transparente.
                _ => (0.0, 0.0, 0.0, 0.0),
            };
            r = r.min(255.0) * (1.0 - tc) + txr * tc;
            g = g.min(255.0) * (1.0 - tc) + txg * tc;
            b = b.min(255.0) * (1.0 - tc) + txb * tc;
            // El texto siempre se ve entero, aunque el fondo sea transparente.
            alpha = alpha * (1.0 - tc) + 255.0 * tc;
            let i = ((y * w + x) * 4) as usize;
            px[i] = b as u8;
            px[i + 1] = g as u8;
            px[i + 2] = r as u8;
            px[i + 3] = (shape * alpha) as u8;
        }
    }
    px
}

/// Cobertura del texto por píxel y qué renglón es (para colorearlo).
fn text_mask(title: &str, a: &Alert, w: i32, h: i32) -> Vec<(u8, u8)> {
    let mut out = vec![(0u8, 0u8); (w * h) as usize];
    unsafe {
        let dc = CreateCompatibleDC(None);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return out;
        };
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
        let lines: [(&str, i32, i32, i32); 3] = [(title, 30, 800, 34), (&a.user, 66, 900, 72), (&a.detail, 30, 500, 146)];
        let total = (w * h) as usize;
        for (idx, (text, size, weight, top)) in lines.iter().enumerate() {
            // Borra el lienzo y dibuja un renglón por vez para saber de cuál es cada píxel.
            std::ptr::write_bytes(bits as *mut u8, 0, total * 4);
            let face: Vec<u16> = "Segoe UI".encode_utf16().chain(Some(0)).collect();
            let font = CreateFontW(-size, 0, 0, 0, *weight, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_TT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, ANTIALIASED_QUALITY.0 as u32, (DEFAULT_PITCH.0 | FF_SWISS.0) as u32, PCWSTR(face.as_ptr()));
            let prev = SelectObject(dc, font);
            let mut t: Vec<u16> = text.chars().take(40).collect::<String>().encode_utf16().collect();
            let mut rc = windows::Win32::Foundation::RECT { left: 40, top: *top - size / 2 - 4, right: w - 30, bottom: *top + size / 2 + 12 };
            crate::media::draw_text(dc, &mut t, &mut rc, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
            SelectObject(dc, prev);
            let _ = DeleteObject(font);
            let src = std::slice::from_raw_parts(bits as *const u8, total * 4);
            for (i, o) in out.iter_mut().enumerate() {
                let c = src[i * 4 + 1];
                if c > o.0 {
                    *o = (c, idx as u8);
                }
            }
        }
        SelectObject(dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
    out
}

// ----- Fuente para el video -----

const FADE: f32 = 0.35;

/// Hay una alerta en pantalla (la interfaz deja de dibujar el aviso «arrastrá para mover»).
pub static SHOWING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct AlertSource {
    style: AlertStyle,
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    /// Alto de la textura: la tarjeta sola, o con lugar para el GIF arriba.
    tex_h: u32,
    current: Option<Showing>,
    shown_alpha: f32,
    scratch: Vec<u8>,
    air: bool,
}

struct Showing {
    card: Vec<u8>,
    start: Instant,
    gif_path: String,
    gif: Option<std::sync::Arc<Gif>>,
    gif_frame: Option<usize>,
    custom_sound: bool,
}

impl AlertSource {
    pub fn new(gpu: &Gpu, style: AlertStyle) -> Result<Self> {
        let tex_h = if style.has_gif() { GIF_H + CARD_H } else { CARD_H };
        let tex = gfx::texture(&gpu.device, CARD_W, tex_h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, None)?;
        // Se dejan listos los GIFs para que la primera alerta no salga sin él.
        for g in &style.gifs {
            gif_for(g);
        }
        // Los cambios de alfa se suben con UpdateSubresource, así que la textura es DEFAULT.
        Ok(Self { style, srv: gfx::srv(&gpu.device, &tex)?, tex, tex_h, current: None, shown_alpha: -1.0, scratch: Vec::new(), air: true })
    }

    /// Sube un rectángulo de píxeles (BGRA) multiplicando el alfa.
    fn upload(&mut self, gpu: &Gpu, px: Option<&[u8]>, x: u32, y: u32, w: u32, h: u32, alpha: f32) {
        self.scratch.clear();
        match px {
            Some(px) if alpha > 0.0 => self.scratch.extend(px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], (p[3] as f32 * alpha) as u8])),
            _ => self.scratch.resize((w * h * 4) as usize, 0),
        }
        let bx = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        unsafe { gpu.context.UpdateSubresource(&self.tex, 0, Some(&bx), self.scratch.as_ptr() as *const _, w * 4, 0) };
    }
}

impl VideoSource for AlertSource {
    fn on_air(&mut self, on: bool) {
        self.air = on;
    }

    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        let hold = self.style.secs.clamp(1.0, 30.0);
        let done = self.current.as_ref().is_some_and(|c| c.start.elapsed() > Duration::from_secs_f32(hold + 2.0 * FADE));
        if done || self.current.is_none() {
            if self.current.take().is_some_and(|c| c.custom_sound) {
                stop_sound();
            }
            loop {
                // Una alerta de verdad es para la gente: la preparación no se la queda.
                let queue = if self.air { &QUEUE } else { &TESTS };
                let Some(a) = queue.lock().unwrap().pop_front() else { break };
                let k = a.kind.index();
                // Los tipos apagados en los ajustes se saltean.
                if !self.style.events[k] {
                    continue;
                }
                // En la preparación no suena: la gente lo escucharía por «Sonido del escritorio».
                let sound = self.style.sound && self.air;
                if sound {
                    play_sound(&self.style.sounds[k], self.style.volume);
                }
                let gif_path = if self.tex_h > CARD_H { self.style.gifs[k].trim().to_string() } else { String::new() };
                self.current = Some(Showing {
                    card: render(&a, &self.style),
                    start: Instant::now(),
                    gif: gif_for(&gif_path),
                    gif_path,
                    gif_frame: None,
                    custom_sound: sound && !self.style.sounds[k].trim().is_empty(),
                });
                self.shown_alpha = -1.0;
                // Se limpia el lugar del GIF (puede haber quedado el de la alerta anterior).
                if self.tex_h > CARD_H {
                    self.upload(gpu, None, 0, 0, CARD_W, GIF_H, 0.0);
                }
                break;
            }
        }
        let alpha = match &self.current {
            None => 0.0,
            Some(c) => {
                let s = c.start.elapsed().as_secs_f32();
                if s < FADE {
                    s / FADE
                } else if s < FADE + hold {
                    1.0
                } else {
                    (1.0 - (s - FADE - hold) / FADE).max(0.0)
                }
            }
        };
        let fading = (alpha - self.shown_alpha).abs() > 0.01;
        let card_y = self.tex_h - CARD_H;
        // La tarjeta solo se vuelve a subir cuando cambia la opacidad (durante los fundidos).
        if fading {
            let card = self.current.as_ref().map(|c| c.card.clone());
            self.upload(gpu, card.as_deref(), 0, card_y, CARD_W, CARD_H, alpha);
            if self.current.is_none() && self.tex_h > CARD_H {
                self.upload(gpu, None, 0, 0, CARD_W, GIF_H, 0.0);
            }
            self.shown_alpha = alpha;
        }
        // El GIF: se sube solo el cuadro nuevo, y solo su rectángulo.
        let mut changed = fading;
        let mut gif_up = None;
        if let Some(c) = self.current.as_mut() {
            if c.gif.is_none() && !c.gif_path.is_empty() {
                c.gif = gif_for(&c.gif_path);
            }
            if let Some(g) = &c.gif {
                let i = g.frame_at(c.start.elapsed().as_millis() as u32);
                if fading || c.gif_frame != Some(i) {
                    c.gif_frame = Some(i);
                    gif_up = Some((g.clone(), i));
                }
            }
        }
        if let Some((g, i)) = gif_up {
            let (x, y) = ((CARD_W - g.w) / 2, GIF_H - g.h);
            self.upload(gpu, Some(&g.frames[i].0), x, y, g.w, g.h, alpha);
            changed = true;
        }
        Ok(changed)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        SHOWING.store(self.shown_alpha > 0.0, std::sync::atomic::Ordering::Relaxed);
        (self.shown_alpha > 0.0).then_some((&self.srv, CARD_W, self.tex_h))
    }

    fn opaque(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerta_sin_letras() {
        // Un texto vacío cerraba WALD entero.
        let a = Alert { kind: Kind::Follow, user: String::new(), detail: String::new() };
        assert!(text_mask("", &a, 640, 160).iter().all(|m| m.0 == 0));
    }

    #[test]
    fn eventos_de_kick() {
        let f = from_kick("App\\Events\\FollowersUpdated", &serde_json::json!({"followersCount": 10, "username": "pepe", "followed": true})).unwrap();
        assert_eq!((f.kind, f.user.as_str()), (Kind::Follow, "pepe"));
        assert!(from_kick("App\\Events\\FollowersUpdated", &serde_json::json!({"followersCount": 10, "username": null})).is_none());
        let s = from_kick("App\\Events\\SubscriptionEvent", &serde_json::json!({"chatroom_id": 1, "username": "ana", "months": 3})).unwrap();
        assert_eq!((s.kind, s.detail.as_str()), (Kind::Sub, "3 meses suscripto"));
        let g = from_kick("App\\Events\\GiftedSubscriptionsEvent", &serde_json::json!({"gifted_usernames": ["a", "b"], "gifter_username": "rico"})).unwrap();
        assert_eq!((g.kind, g.detail.as_str()), (Kind::Gift, "regaló 2 subs"));
        assert!(from_kick("App\\Events\\ChatMessageEvent", &serde_json::json!({})).is_none());
        assert!(chime().len() > 44);
    }

    #[test]
    fn gif_animado() {
        // GIF de 20×10 con 3 cuadros (rojo, verde, azul) de 50 ms.
        let path = std::env::temp_dir().join("wald-prueba.gif");
        {
            let f = std::fs::File::create(&path).unwrap();
            let pal = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0];
            let mut e = gif::Encoder::new(f, 20, 10, &pal).unwrap();
            for c in 0..3u8 {
                let mut fr = gif::Frame::default();
                fr.width = 20;
                fr.height = 10;
                fr.delay = 5;
                fr.buffer = std::borrow::Cow::Owned(vec![c; 200]);
                e.write_frame(&fr).unwrap();
            }
        }
        let g = decode_gif(path.to_str().unwrap(), GIF_MAX_W, GIF_H).unwrap();
        // Se agranda para entrar en el lugar (alto 300 manda: 600×300).
        assert_eq!((g.w, g.h, g.frames.len(), g.total_ms), (600, 300, 3, 150));
        assert_eq!(g.frame_at(60), 1);
        // BGRA: el segundo cuadro es verde.
        assert_eq!(&g.frames[1].0[..4], &[0, 255, 0, 255]);
        let _ = std::fs::remove_file(path);
    }
}
