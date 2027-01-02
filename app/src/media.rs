//! Fuentes «de diseño»: texto (también cartel, cuenta regresiva y contador), GIF animado y video.
//! El texto se dibuja con GDI; el GIF y el video se decodifican en otro hilo, así abrir una
//! fuente pesada nunca frena la imagen del stream.
use crate::capture::Gpu;
use crate::clock;
use crate::gfx;
use crate::scene::TextStyle;
use crate::sources::VideoSource;
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

/// Textura que se sube desde la CPU y se recrea si cambia el tamaño.
struct Tex {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    w: u32,
    h: u32,
}

impl Tex {
    fn upload(slot: &mut Option<Tex>, gpu: &Gpu, px: &[u8], w: u32, h: u32) -> Result<()> {
        if slot.as_ref().map(|t| (t.w, t.h)) != Some((w, h)) {
            let tex = gfx::texture(&gpu.device, w.max(1), h.max(1), DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, Some((px, w * 4)))?;
            *slot = Some(Tex { srv: gfx::srv(&gpu.device, &tex)?, tex, w, h });
            return Ok(());
        }
        let t = slot.as_ref().unwrap();
        unsafe { gpu.context.UpdateSubresource(&t.tex, 0, None, px.as_ptr() as *const _, w * 4, 0) };
        Ok(())
    }
}

// ---------- Texto, cartel, cuenta regresiva y contador ----------

/// Dibuja (o mide) un texto con Windows. Sin letras no hace nada: `DrawTextW` lee igual la memoria
/// de un texto vacío y el programa entero se cierra.
pub unsafe fn draw_text(dc: HDC, text: &mut [u16], rc: &mut windows::Win32::Foundation::RECT, flags: DRAW_TEXT_FORMAT) {
    if !text.is_empty() {
        DrawTextW(dc, text, rc, flags);
    }
}

/// Lo que dice el texto ahora. `{}` en el texto se reemplaza por el número o el tiempo;
/// si no está, se agrega al final.
pub fn text_now(st: &TextStyle, elapsed: Duration) -> String {
    let value = match st.mode {
        1 => {
            let left = (st.secs as u64).saturating_sub(elapsed.as_secs());
            if left == 0 && !st.done_text.trim().is_empty() {
                return st.done_text.clone();
            }
            if left >= 3600 {
                format!("{}:{:02}:{:02}", left / 3600, left / 60 % 60, left % 60)
            } else {
                format!("{:02}:{:02}", left / 60, left % 60)
            }
        }
        2 => st.count.to_string(),
        _ => return st.text.clone(),
    };
    if st.text.contains("{}") {
        st.text.replacen("{}", &value, 1)
    } else if st.text.trim().is_empty() {
        value
    } else {
        format!("{} {}", st.text.trim_end(), value)
    }
}

/// El mismo texto con los dígitos cambiados por el más ancho: así el tamaño no salta
/// mientras corre la cuenta.
fn widest(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_digit() { '8' } else { c }).collect()
}

/// «Engorda» la máscara de las letras: cada píxel toma el valor más alto en un círculo de radio `r`.
/// Va por filas enteras: mirar el círculo píxel por píxel frenaba la imagen varios segundos con letra grande.
fn fatten(mask: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    let mut out = vec![0u8; mask.len()];
    if w == 0 || h == 0 {
        return out;
    }
    let raise = |to: &mut [u8], from: &[u8]| to.iter_mut().zip(from).for_each(|(a, b)| *a = (*a).max(*b));
    // `wide`: lo más alto a `half` píxeles para cada costado. Se ensancha de a un píxel.
    let (mut wide, mut half) = (mask.to_vec(), 0);
    let mut row = vec![0u8; w];
    for dy in (0..=r).rev() {
        while (half + 1) * (half + 1) + dy * dy <= r * r {
            for line in wide.chunks_exact_mut(w) {
                row.copy_from_slice(line);
                raise(&mut line[1..], &row[..w - 1]);
                raise(&mut line[..w - 1], &row[1..]);
            }
            half += 1;
        }
        for y in 0..h.saturating_sub(dy) {
            raise(&mut out[y * w..][..w], &wide[(y + dy) * w..][..w]);
            raise(&mut out[(y + dy) * w..][..w], &wide[y * w..][..w]);
        }
    }
    out
}

/// Dibuja el texto (y el cartel de fondo si tiene color) en BGRA con alfa directo.
pub fn render_text(st: &TextStyle, text: &str, measure: &str) -> (Vec<u8>, u32, u32) {
    let size = st.size.clamp(8, 400) as i32;
    let pad = if st.bg[3] > 0 { size / 2 + 4 } else { 4 };
    let outline = if st.outline { (size / 14).max(2) } else { 0 };
    unsafe {
        let dc = CreateCompatibleDC(None);
        let face = if st.font.trim().is_empty() { "Segoe UI".to_string() } else { st.font.trim().to_string() };
        let face_w: Vec<u16> = face.encode_utf16().chain(Some(0)).collect();
        let weight = if st.bold { 800 } else { 400 };
        let font = CreateFontW(-size, 0, 0, 0, weight, st.italic as u32, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_TT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, ANTIALIASED_QUALITY.0 as u32, (DEFAULT_PITCH.0 | FF_SWISS.0) as u32, PCWSTR(face_w.as_ptr()));
        let prev = SelectObject(dc, font);
        let flags = DT_NOPREFIX | DT_CENTER;
        // Medida: lo más grande entre el texto y el de referencia (el número más ancho).
        let (mut tw, mut th) = (1, 1);
        for m in [text, measure] {
            let m = if m.trim().is_empty() { " " } else { m };
            let mut mt: Vec<u16> = m.encode_utf16().collect();
            let mut rc = windows::Win32::Foundation::RECT { left: 0, top: 0, right: 4000, bottom: 4000 };
            draw_text(dc, &mut mt, &mut rc, flags | DT_CALCRECT);
            tw = tw.max((rc.right - rc.left).clamp(1, 3800));
            th = th.max((rc.bottom - rc.top).clamp(1, 3800));
        }
        let (w, h) = (tw + 2 * (pad + outline), th + 2 * (pad + outline));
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
        let mut mask = vec![0u8; (w * h) as usize];
        if let Ok(bmp) = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
            let mut t: Vec<u16> = text.encode_utf16().collect();
            let mut rc = windows::Win32::Foundation::RECT { left: pad + outline, top: pad + outline, right: w - pad - outline, bottom: h - pad - outline };
            draw_text(dc, &mut t, &mut rc, flags);
            let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            for (i, m) in mask.iter_mut().enumerate() {
                *m = src[i * 4 + 1];
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp);
        }
        SelectObject(dc, prev);
        let _ = DeleteObject(font);
        let _ = DeleteDC(dc);

        // Contorno: el texto «engordado» unos píxeles, en negro.
        let ring = (outline > 0).then(|| fatten(&mask, w as usize, h as usize, outline as usize));

        let [tr, tg, tb, ta] = st.color;
        let [br, bg, bb, ba] = st.bg;
        let radius = (size as f32 * 0.35).max(6.0);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                // Fondo del cartel con esquinas redondeadas.
                let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                if ba > 0 {
                    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let cx = fx.clamp(radius, w as f32 - radius);
                    let cy = fy.clamp(radius, h as f32 - radius);
                    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                    let shape = (radius - d + 0.5).clamp(0.0, 1.0);
                    (r, g, b, a) = (br as f32, bg as f32, bb as f32, ba as f32 * shape);
                }
                // Contorno negro, abajo del texto.
                if let Some(ring) = &ring {
                    let o = ring[i] as f32 / 255.0 * (ta as f32 / 255.0);
                    let na = o * 255.0 + a * (1.0 - o);
                    if na > 0.0 {
                        r = (0.0 * o * 255.0 + r * a * (1.0 - o)) / na;
                        g = (0.0 * o * 255.0 + g * a * (1.0 - o)) / na;
                        b = (0.0 * o * 255.0 + b * a * (1.0 - o)) / na;
                    }
                    a = na;
                }
                let c = mask[i] as f32 / 255.0 * (ta as f32 / 255.0);
                let na = c * 255.0 + a * (1.0 - c);
                if na > 0.0 {
                    r = (tr as f32 * c * 255.0 + r * a * (1.0 - c)) / na;
                    g = (tg as f32 * c * 255.0 + g * a * (1.0 - c)) / na;
                    b = (tb as f32 * c * 255.0 + b * a * (1.0 - c)) / na;
                }
                a = na;
                px[i * 4] = b.clamp(0.0, 255.0) as u8;
                px[i * 4 + 1] = g.clamp(0.0, 255.0) as u8;
                px[i * 4 + 2] = r.clamp(0.0, 255.0) as u8;
                px[i * 4 + 3] = a.clamp(0.0, 255.0) as u8;
            }
        }
        (px, w as u32, h as u32)
    }
}

pub struct TextSource {
    style: TextStyle,
    start: Instant,
    shown: Option<String>,
    tex: Option<Tex>,
    /// El próximo texto, mientras se dibuja en otro hilo.
    next: Option<std::sync::mpsc::Receiver<Drawn>>,
}

/// Un texto ya dibujado (BGRA) y su tamaño.
type Drawn = (Vec<u8>, u32, u32);

impl TextSource {
    pub fn new(style: TextStyle) -> Self {
        Self { style, start: Instant::now(), shown: None, tex: None, next: None }
    }
}

impl VideoSource for TextSource {
    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        if let Some(rx) = &self.next {
            let drawn = match rx.try_recv() {
                Ok(d) => d,
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(false),
                Err(_) => {
                    self.next = None;
                    return Ok(false);
                }
            };
            self.next = None;
            Tex::upload(&mut self.tex, gpu, &drawn.0, drawn.1, drawn.2)?;
            return Ok(true);
        }
        let text = text_now(&self.style, self.start.elapsed());
        if self.shown.as_deref() == Some(text.as_str()) {
            return Ok(false);
        }
        // En la cuenta y el contador se mide con el número más ancho, para que no salte de tamaño.
        let measure = match self.style.mode {
            1 => widest(&text_now(&self.style, Duration::ZERO)),
            2 => {
                let mut s = self.style.clone();
                s.count = if s.count < 0 { -888 } else { 888 };
                widest(&text_now(&s, Duration::ZERO))
            }
            _ => String::new(),
        };
        self.shown = Some(text.clone());
        // Mientras hay algo a la vista (la cuenta regresiva), lo nuevo se dibuja aparte y la imagen no espera.
        if self.tex.is_some() {
            let (tx, rx) = std::sync::mpsc::channel();
            let style = self.style.clone();
            std::thread::Builder::new().name("texto".into()).spawn(move || {
                let _ = tx.send(render_text(&style, &text, &measure));
            })?;
            self.next = Some(rx);
            return Ok(false);
        }
        let (px, w, h) = render_text(&self.style, &text, &measure);
        Tex::upload(&mut self.tex, gpu, &px, w, h)?;
        Ok(true)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        self.tex.as_ref().map(|t| (&t.srv, t.w, t.h))
    }

    fn opaque(&self) -> bool {
        false
    }
}

// ---------- GIF animado ----------

/// Memoria máxima de un GIF de escena ya decodificado.
const GIF_BUDGET: usize = 160 << 20;
/// Lado más largo con que se decodifica un GIF de escena.
const GIF_MAX_SIDE: u32 = 1280;

/// Tamaño de un GIF leyendo solo el encabezado.
pub fn gif_size(path: &str) -> Option<(u32, u32)> {
    let mut head = [0u8; 10];
    use std::io::Read;
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[..3] != b"GIF" {
        return None;
    }
    let w = u16::from_le_bytes([head[6], head[7]]) as u32;
    let h = u16::from_le_bytes([head[8], head[9]]) as u32;
    (w > 0 && h > 0).then_some((w, h))
}

/// Si el archivo es un GIF con más de un cuadro (los GIF quietos van como imagen común).
pub fn is_animated_gif(path: &str) -> bool {
    if !path.to_ascii_lowercase().ends_with(".gif") {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    let Ok(mut d) = opts.read_info(std::io::BufReader::new(file)) else { return false };
    let mut n = 0;
    while let Ok(Some(_)) = d.next_frame_info() {
        n += 1;
        if n > 1 {
            return true;
        }
    }
    false
}

pub struct GifSource {
    gif: Arc<Mutex<Option<Result<Arc<crate::alerts::Gif>, String>>>>,
    start: Instant,
    frame: Option<usize>,
    tex: Option<Tex>,
}

impl GifSource {
    pub fn new(path: &str) -> Self {
        let gif = Arc::new(Mutex::new(None));
        let (slot, p) = (gif.clone(), path.to_string());
        let _ = std::thread::Builder::new().name("gif".into()).spawn(move || {
            let (w, h) = gif_size(&p).unwrap_or((800, 600));
            let k = (GIF_MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
            let (mw, mh) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
            let r = crate::alerts::decode_gif_with(&p, mw, mh, GIF_BUDGET).map(Arc::new).map_err(|e| format!("{e:#}"));
            match &r {
                Ok(g) => log::info!("GIF {p}: {}×{}, {} cuadros", g.w, g.h, g.frame_count()),
                Err(e) => log::warn!("GIF {p}: {e}"),
            }
            *slot.lock().unwrap() = Some(r);
        });
        Self { gif, start: Instant::now(), frame: None, tex: None }
    }
}

impl VideoSource for GifSource {
    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        let g = match &*self.gif.lock().unwrap() {
            None => return Ok(false),
            Some(Err(e)) => anyhow::bail!("{e}"),
            Some(Ok(g)) => g.clone(),
        };
        let i = g.frame_at(self.start.elapsed().as_millis() as u32);
        if self.frame == Some(i) {
            return Ok(false);
        }
        self.frame = Some(i);
        Tex::upload(&mut self.tex, gpu, g.frame_pixels(i), g.w, g.h)?;
        Ok(true)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        self.tex.as_ref().map(|t| (&t.srv, t.w, t.h))
    }

    fn opaque(&self) -> bool {
        false
    }
}

// ---------- Video (mp4, mov, webm, avi…) ----------

struct Frame {
    px: Vec<u8>,
    w: u32,
    h: u32,
    seq: u64,
}

/// En qué momento va un video que se está viendo, para que su sonido lo siga.
struct Playing {
    path: String,
    /// Hora (reloj común) del principio del video; i64::MIN hasta el primer cuadro.
    start: AtomicI64,
    /// Última vez que la escena lo mostró: si deja de mostrarse, deja de sonar.
    seen: AtomicI64,
    /// Cambia cuando el video vuelve a empezar o se vuelve a sincronizar.
    turn: AtomicU64,
    /// Lo ve la gente. En la preparación del modo estudio no suena.
    air: AtomicBool,
}

static PLAYING: Mutex<Vec<Arc<Playing>>> = Mutex::new(Vec::new());

/// Cuánto puede pasar sin que la escena muestre el video antes de callarlo.
const HIDDEN: i64 = 4_000_000;

fn playing(path: &str) -> Option<Arc<Playing>> {
    let now = clock::now_hns();
    let list = PLAYING.lock().unwrap();
    list.iter()
        .filter(|p| p.path == path && p.air.load(Ordering::Relaxed) && p.start.load(Ordering::Relaxed) != i64::MIN && now - p.seen.load(Ordering::Relaxed) < HIDDEN)
        .max_by_key(|p| p.seen.load(Ordering::Relaxed))
        .cloned()
}

/// Lo que tarda un cuadro del video en llegar al lienzo (copiarlo, subirlo a la placa y esperar el
/// próximo cuadro de la escena), medido en una grabación: sin esto el sonido se adelanta a la imagen.
const IMAGE_DELAY: i64 = 750_000;

const ASTREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

/// Abre el sonido de un video, ya convertido a 48 kHz estéreo de 16 bits.
unsafe fn open_sound(path: &str) -> Result<IMFSourceReader> {
    let p: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let reader = MFCreateSourceReaderFromURL(PCWSTR(p.as_ptr()), None).with_context(|| crate::tf!("no se pudo abrir el video {}", path))?;
    let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    reader.SetStreamSelection(ASTREAM, true).context("este video no tiene sonido")?;
    let out = MFCreateMediaType()?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
    out.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
    out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4)?;
    reader.SetCurrentMediaType(ASTREAM, None, &out).context(crate::i18n::tr("Windows no sabe leer el sonido de este video (probá con un .mp4)"))?;
    Ok(reader)
}

/// Si el video tiene un sonido que WALD puede usar.
pub fn has_sound(path: &str) -> bool {
    unsafe { open_sound(path).is_ok() }
}

/// Sonido de un video de la escena: lo lee en su propio hilo, al compás de la imagen.
pub struct VideoSound {
    stop: Arc<AtomicBool>,
    /// Pedazos de sonido y la posición (muestras desde el inicio de WALD) en la que van.
    queue: Arc<Mutex<VecDeque<(i64, Vec<i16>)>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl VideoSound {
    pub fn open(path: &str) -> Result<Self> {
        anyhow::ensure!(std::path::Path::new(path).exists(), "{}", crate::tf!("no se encontró el video {}", path));
        let reader = SendReader(unsafe { open_sound(path)? });
        let stop = Arc::new(AtomicBool::new(false));
        let queue: Arc<Mutex<VecDeque<(i64, Vec<i16>)>>> = Default::default();
        let thread = {
            let (stop, queue, path) = (stop.clone(), queue.clone(), path.to_string());
            std::thread::Builder::new().name("sonido-video".into()).spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let reader = { reader }.0;
                // Vuelta del video que se está leyendo; None = en silencio, hay que ubicarse de nuevo.
                let mut turn = None;
                let (mut next, mut end) = (0i64, false);
                while !stop.load(Ordering::Relaxed) {
                    let Some(p) = playing(&path) else {
                        if turn.take().is_some() {
                            queue.lock().unwrap().clear();
                        }
                        std::thread::sleep(Duration::from_millis(30));
                        continue;
                    };
                    let (t, start) = (p.turn.load(Ordering::Acquire), p.start.load(Ordering::Relaxed) + IMAGE_DELAY);
                    let now = clock::now_hns();
                    if turn != Some(t) {
                        next = (now - start).max(0);
                        let pos = windows::core::PROPVARIANT::from(next);
                        end = reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &pos).is_err();
                        turn = Some(t);
                    }
                    // Se lee un poco por adelantado, así un disco lento no corta el sonido.
                    if end || start + next > now + 3_000_000 {
                        std::thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                    let (mut flags, mut ts, mut sample) = (0u32, 0i64, None);
                    if reader.ReadSample(ASTREAM, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).is_err() || flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                        end = true;
                        continue;
                    }
                    let Some(pcm) = sample.and_then(|s: IMFSample| s.ConvertToContiguousBuffer().ok()).and_then(|b| pcm16(&b)) else { continue };
                    next = ts + pcm.len() as i64 / 2 * 10_000_000 / 48_000;
                    queue.lock().unwrap().push_back((((start + ts) as i128 * 48_000 / 10_000_000) as i64, pcm));
                }
            })?
        };
        Ok(Self { stop, queue, thread: Some(thread) })
    }

    /// El próximo pedazo que ya tendría que haber sonado para la posición `now`.
    pub fn next(&self, now: i64) -> Option<(i64, Vec<i16>)> {
        let mut q = self.queue.lock().unwrap();
        q.front().is_some_and(|(pos, pcm)| pos + pcm.len() as i64 / 2 <= now).then(|| q.pop_front()).flatten()
    }
}

impl Drop for VideoSound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// El lector se crea en un hilo y se usa en otro (los dos son MTA).
struct SendReader(IMFSourceReader);
unsafe impl Send for SendReader {}

unsafe fn pcm16(buf: &IMFMediaBuffer) -> Option<Vec<i16>> {
    let (mut p, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
    buf.Lock(&mut p, None, Some(&mut len)).ok()?;
    let mut out = vec![0i16; len as usize / 4 * 2];
    std::ptr::copy_nonoverlapping(p, out.as_mut_ptr() as *mut u8, out.len() * 2);
    let _ = buf.Unlock();
    Some(out)
}

pub struct VideoFileSource {
    path: String,
    looped: bool,
    playing: Arc<Playing>,
    stop: Arc<AtomicBool>,
    frame: Arc<Mutex<Option<Frame>>>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    seq: u64,
    tex: Option<Tex>,
}

const VSTREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

unsafe fn open_video(path: &str) -> Result<(IMFSourceReader, u32, u32, i32)> {
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.context("sin atributos")?;
    attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
    let p: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let reader = MFCreateSourceReaderFromURL(PCWSTR(p.as_ptr()), &attrs).with_context(|| crate::tf!("no se pudo abrir el video {}", path))?;
    let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
    reader.SetStreamSelection(VSTREAM, true).context(crate::i18n::tr("el archivo no tiene video"))?;
    let out = MFCreateMediaType()?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader.SetCurrentMediaType(VSTREAM, None, &out).context(crate::i18n::tr("Windows no sabe leer este video (probá con un .mp4)"))?;
    let cur = reader.GetCurrentMediaType(VSTREAM)?;
    let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (w, h) = ((size >> 32) as u32, (size & 0xffff_ffff) as u32);
    anyhow::ensure!(w > 0 && h > 0 && w <= 4096 && h <= 4096, "el video tiene un tamaño raro");
    // RGB32 suele venir de abajo hacia arriba (paso negativo).
    let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(-(w as i32 * 4));
    Ok((reader, w, h, stride))
}

/// Copia un cuadro RGB32 a BGRA de arriba hacia abajo, con el alfa en 255.
unsafe fn copy_rgb32(buf: &IMFMediaBuffer, w: u32, h: u32, stride: i32, out: &mut Vec<u8>) -> bool {
    let row = w as usize * 4;
    out.resize(row * h as usize, 0);
    let (mut base, mut pitch) = (std::ptr::null_mut::<u8>(), stride as isize);
    let b2 = buf.cast::<IMF2DBuffer>().ok();
    let mut locked2d = false;
    if let Some(b2) = &b2 {
        let mut p = 0i32;
        if b2.Lock2D(&mut base, &mut p).is_ok() {
            pitch = p as isize;
            locked2d = true;
        }
    }
    if !locked2d {
        let mut len = 0u32;
        if buf.Lock(&mut base, None, Some(&mut len)).is_err() {
            return false;
        }
        if (len as usize) < row * h as usize {
            let _ = buf.Unlock();
            return false;
        }
        if pitch < 0 {
            // Búfer lineal de abajo hacia arriba: la primera fila de la imagen es la última del búfer.
            base = base.add(row * (h as usize - 1));
        }
    }
    for y in 0..h as usize {
        let src = base.offset(y as isize * pitch);
        std::ptr::copy_nonoverlapping(src, out[y * row..].as_mut_ptr(), row);
    }
    for a in out.iter_mut().skip(3).step_by(4) {
        *a = 255;
    }
    if locked2d {
        let _ = b2.unwrap().Unlock2D();
    } else {
        let _ = buf.Unlock();
    }
    true
}

impl VideoFileSource {
    pub fn new(path: &str, looped: bool) -> Result<Self> {
        anyhow::ensure!(std::path::Path::new(path).exists(), "{}", crate::tf!("no se encontró el video {}", path));
        let stop = Arc::new(AtomicBool::new(false));
        let frame: Arc<Mutex<Option<Frame>>> = Arc::new(Mutex::new(None));
        let error = Arc::new(Mutex::new(None));
        let playing = Arc::new(Playing { path: path.into(), start: AtomicI64::new(i64::MIN), seen: AtomicI64::new(clock::now_hns()), turn: AtomicU64::new(0), air: AtomicBool::new(true) });
        PLAYING.lock().unwrap().push(playing.clone());
        let thread = {
            let (stop, frame, error, path, play) = (stop.clone(), frame.clone(), error.clone(), path.to_string(), playing.clone());
            std::thread::Builder::new().name("video".into()).spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let (reader, w, h, stride) = match open_video(&path) {
                    Ok(x) => x,
                    Err(e) => {
                        log::warn!("{e:#}");
                        *error.lock().unwrap() = Some(format!("{e:#}"));
                        return;
                    }
                };
                log::info!("video {path}: {w}x{h}");
                let mut start = Instant::now();
                // Avisa al sonido desde dónde va el video.
                let sync = |start: Instant| {
                    play.start.store(clock::now_hns() - start.elapsed().as_nanos() as i64 / 100, Ordering::Relaxed);
                    play.turn.fetch_add(1, Ordering::Release);
                };
                sync(start);
                let mut seq = 0u64;
                let mut buf = Vec::new();
                while !stop.load(Ordering::Relaxed) {
                    let (mut flags, mut ts) = (0u32, 0i64);
                    let mut sample = None;
                    if reader.ReadSample(VSTREAM, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).is_err() || flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                        *error.lock().unwrap() = Some("el video dejó de leerse".into());
                        break;
                    }
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        if !looped {
                            break;
                        }
                        let zero = windows::core::PROPVARIANT::from(0i64);
                        if reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &zero).is_err() {
                            break;
                        }
                        start = Instant::now();
                        sync(start);
                        continue;
                    }
                    let Some(sample) = sample else { continue };
                    // Espera hasta el momento del cuadro (así el video va a velocidad normal).
                    let due = start + Duration::from_nanos(ts.max(0) as u64 * 100);
                    loop {
                        let now = Instant::now();
                        if now >= due || stop.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep((due - now).min(Duration::from_millis(50)));
                    }
                    // Si la PC se atrasó mucho (por ejemplo, la escena estuvo pausada), se vuelve a sincronizar.
                    if Instant::now() > due + Duration::from_millis(500) {
                        start = Instant::now() - Duration::from_nanos(ts.max(0) as u64 * 100);
                        sync(start);
                    }
                    let Ok(mb) = sample.ConvertToContiguousBuffer() else { continue };
                    if !copy_rgb32(&mb, w, h, stride, &mut buf) {
                        continue;
                    }
                    seq += 1;
                    let old = frame.lock().unwrap().replace(Frame { px: std::mem::take(&mut buf), w, h, seq });
                    if let Some(old) = old {
                        buf = old.px;
                    }
                }
            })?
        };
        Ok(Self { path: path.into(), looped, playing, stop, frame, error, thread: Some(thread), seq: 0, tex: None })
    }
}

impl Drop for VideoFileSource {
    fn drop(&mut self) {
        PLAYING.lock().unwrap().retain(|p| !Arc::ptr_eq(p, &self.playing));
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl VideoSource for VideoFileSource {
    fn on_air(&mut self, on: bool) {
        if on && !self.playing.air.load(Ordering::Relaxed) {
            // Recién sale al aire: la gente lo ve desde el principio. El anterior se cierra solo, sin
            // esperarlo, para no frenar la imagen.
            if let Ok(new) = Self::new(&self.path, self.looped) {
                std::mem::replace(self, new).thread = None;
                return;
            }
        }
        self.playing.air.store(on, Ordering::Relaxed);
    }

    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        self.playing.seen.store(clock::now_hns(), Ordering::Relaxed);
        if let Some(e) = self.error.lock().unwrap().clone() {
            if self.tex.is_none() {
                anyhow::bail!("{e}");
            }
        }
        let f = self.frame.lock().unwrap().take();
        let Some(f) = f else { return Ok(false) };
        if f.seq == self.seq {
            return Ok(false);
        }
        self.seq = f.seq;
        Tex::upload(&mut self.tex, gpu, &f.px, f.w, f.h)?;
        Ok(true)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        self.tex.as_ref().map(|t| (&t.srv, t.w, t.h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borde_de_las_letras() {
        // Igual que mirar el círculo entero alrededor de cada píxel, también en los bordes y en imágenes finitas.
        let mut seed = 7u32;
        for (w, h, r) in [(1usize, 1usize, 3usize), (1, 9, 2), (9, 1, 4), (2, 2, 21), (37, 23, 1), (40, 31, 5), (23, 50, 21)] {
            let mask: Vec<u8> = (0..w * h)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    if seed >> 16 & 7 == 0 { (seed >> 20) as u8 } else { 0 }
                })
                .collect();
            let slow: Vec<u8> = (0..w * h)
                .map(|i| {
                    let (x, y) = ((i % w) as i32, (i / w) as i32);
                    let near = |j: &usize| {
                        let (dx, dy) = ((j % w) as i32 - x, (j / w) as i32 - y);
                        dx * dx + dy * dy <= (r * r) as i32
                    };
                    (0..w * h).filter(near).map(|j| mask[j]).max().unwrap()
                })
                .collect();
            assert!(fatten(&mask, w, h, r) == slow, "{w}×{h} radio {r}");
        }
    }

    #[test]
    fn letra_enorme_sin_demora() {
        for text in ["VOLVEMOS EN 5 MINUTOS", "UNO\nDOS\nTRES\nCUATRO", "", "i"] {
            for size in [12, 72, 300, 400] {
                let st = TextStyle { text: text.into(), size, bg: [18, 18, 26, 200], ..Default::default() };
                let t = Instant::now();
                let (px, w, h) = render_text(&st, text, "");
                println!("letra de {size}, {w}×{h}: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(px.len(), (w * h * 4) as usize);
                #[cfg(not(debug_assertions))]
                assert!(t.elapsed() < Duration::from_secs(3), "tardó {:?}", t.elapsed());
            }
        }
    }

    #[test]
    fn textos_que_cambian() {
        let mut st = TextStyle::default();
        st.text = "Empezamos en".into();
        st.mode = 1;
        st.secs = 300;
        assert_eq!(text_now(&st, Duration::ZERO), "Empezamos en 05:00");
        assert_eq!(text_now(&st, Duration::from_secs(61)), "Empezamos en 03:59");
        st.done_text = "¡Ya arrancamos!".into();
        assert_eq!(text_now(&st, Duration::from_secs(400)), "¡Ya arrancamos!");
        st.mode = 2;
        st.text = "Muertes: {}".into();
        st.count = 7;
        assert_eq!(text_now(&st, Duration::ZERO), "Muertes: 7");
        let (px, w, h) = render_text(&st, "Muertes: 7", "Muertes: 888");
        assert!(w > 50 && h > 20 && px.len() == (w * h * 4) as usize);
        assert!(px.chunks(4).any(|p| p[3] > 200), "el texto se dibujó");
    }
}
