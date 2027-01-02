//! Fuentes de video: pantalla (DXGI), ventana de una aplicación (Windows.Graphics.Capture),
//! cámara (Media Foundation), imagen (WIC) y color. Todas terminan en una textura BGRA de la GPU.

use crate::capture::Gpu;
use crate::gfx;
use crate::i18n::tr;
use crate::scene::{CamMode, Source};
use anyhow::{bail, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;

pub trait VideoSource {
    /// Trae el cuadro más nuevo, si hay. Devuelve si cambió algo de lo que se ve: cuando ninguna
    /// fuente cambió, el compositor no vuelve a dibujar.
    fn update(&mut self, gpu: &Gpu, cursor: bool) -> Result<bool>;
    /// Textura actual y su tamaño.
    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)>;
    /// Algo chico que va dibujado encima (el puntero del mouse, con alfa premultiplicado), en píxeles de la fuente.
    fn overlay(&self) -> Option<(&ID3D11ShaderResourceView, [f32; 4])> {
        None
    }
    /// Nadie está mirando ni transmitiendo: deja de capturar y guarda la última imagen. El próximo
    /// `update` la retoma. Devuelve false si esta fuente no descansa (hay que seguir actualizándola).
    fn rest(&mut self) -> bool {
        false
    }
    /// Un problema para contarle a la persona, aunque la fuente siga abierta.
    fn warning(&self) -> Option<&str> {
        None
    }
    /// Si la ve la gente o está solo en la preparación del modo estudio, donde no tiene que sonar nada.
    /// Empieza al aire.
    fn on_air(&mut self, _on: bool) {}
    /// Si el alfa de la textura no significa nada (se dibuja opaca).
    fn opaque(&self) -> bool {
        true
    }
    /// Si el color ya viene multiplicado por el alfa (páginas web).
    fn premultiplied(&self) -> bool {
        false
    }
}

pub fn open(gpu: &Gpu, source: &Source) -> Result<Box<dyn VideoSource>> {
    Ok(match source {
        Source::Monitor { index } => Box::new(MonitorSource::new(gpu, *index)?),
        Source::Window { exe, title, cursor } => {
            let list = SCAN.lock().unwrap().list.as_ref().map(|l| l.1.clone());
            Box::new(WindowSource::new(gpu, exe, title, *cursor, &list.unwrap_or_else(|| Arc::new(list_windows())))?)
        }
        Source::Camera { link, name, mode } => Box::new(CameraSource::new(gpu, link, name, *mode)?),
        Source::Image { path } if crate::media::is_animated_gif(path) => Box::new(crate::media::GifSource::new(path)),
        Source::Image { path } => Box::new(StaticSource::image(gpu, path)?),
        Source::Text { style } => Box::new(crate::media::TextSource::new(style.clone())),
        Source::Video { path, looped } => Box::new(crate::media::VideoFileSource::new(path, *looped)?),
        Source::Color { rgba } => Box::new(StaticSource::color(gpu, *rgba)?),
        Source::Alerts { style } => Box::new(crate::alerts::AlertSource::new(gpu, style.clone())?),
        Source::Browser { url, width, height } => Box::new(crate::browser::BrowserSource::new(gpu, url, *width, *height)?),
    })
}

struct Target {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    w: u32,
    h: u32,
}

impl Target {
    fn new(gpu: &Gpu, w: u32, h: u32, rt: bool) -> Result<Self> {
        let bind = if rt { D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET } else { D3D11_BIND_SHADER_RESOURCE };
        let tex = gfx::texture(&gpu.device, w.max(1), h.max(1), DXGI_FORMAT_B8G8R8A8_UNORM, bind, None)?;
        Ok(Self { srv: gfx::srv(&gpu.device, &tex)?, tex, w, h })
    }
}

// ---------- Pantalla ----------

/// Cursor leído de Windows en cada cuadro (posición y forma), así aparece aunque el
/// mouse esté quieto. La forma se convierte a BGRA solo cuando cambia.
#[derive(Default)]
struct Cursor {
    handle: isize,
    shape: Option<(ID3D11ShaderResourceView, u32, u32, i32, i32)>,
    /// Dónde va dibujado (en píxeles de la pantalla capturada); None si no se ve.
    rect: Option<[f32; 4]>,
}

impl Cursor {
    /// Lee el cursor y devuelve si cambió de lugar o de forma.
    fn refresh(&mut self, gpu: &Gpu, show: bool, origin: (i32, i32), size: (u32, u32)) -> bool {
        let before = (self.handle, self.rect);
        self.rect = if show { self.locate(gpu, origin, size) } else { None };
        before != (self.handle, self.rect)
    }

    fn locate(&mut self, gpu: &Gpu, origin: (i32, i32), size: (u32, u32)) -> Option<[f32; 4]> {
        unsafe {
            let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
            GetCursorInfo(&mut ci).ok()?;
            if ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.is_invalid() {
                return None;
            }
            if ci.hCursor.0 as isize != self.handle {
                self.handle = ci.hCursor.0 as isize;
                self.shape = cursor_shape(gpu, HICON(ci.hCursor.0)).ok();
            }
            let (_, w, h, hx, hy) = self.shape.as_ref()?;
            let x = (ci.ptScreenPos.x - origin.0 - hx) as f32;
            let y = (ci.ptScreenPos.y - origin.1 - hy) as f32;
            let r = [x, y, x + *w as f32, y + *h as f32];
            // En otra pantalla no se ve (y moverlo ahí no cuenta como cambio).
            (r[2] > 0.0 && r[3] > 0.0 && r[0] < size.0 as f32 && r[1] < size.1 as f32).then_some(r)
        }
    }
}

unsafe fn bitmap_bgra(hdc: HDC, bmp: HBITMAP) -> Option<(Vec<u8>, u32, u32)> {
    let mut bm = BITMAP::default();
    if GetObjectW(bmp, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth as u32, bm.bmHeight as u32);
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(h as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    let lines = GetDIBits(hdc, bmp, 0, h, Some(px.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
    (lines > 0).then_some((px, w, h))
}

/// Convierte un cursor de Windows a textura BGRA con alfa. Las partes que invierten
/// la pantalla (como el cursor de texto) se aproximan con negro opaco.
unsafe fn cursor_shape(gpu: &Gpu, icon: HICON) -> Result<(ID3D11ShaderResourceView, u32, u32, i32, i32)> {
    let mut ii = ICONINFO::default();
    GetIconInfo(icon, &mut ii)?;
    let hdc = GetDC(None);
    let color = if ii.hbmColor.is_invalid() { None } else { bitmap_bgra(hdc, ii.hbmColor) };
    let mask = bitmap_bgra(hdc, ii.hbmMask);
    ReleaseDC(None, hdc);
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(ii.hbmColor);
    }
    let _ = DeleteObject(ii.hbmMask);
    let (mask, mw, mh) = mask.context("cursor sin máscara")?;

    let (out, w, h) = match color {
        Some((mut px, w, h)) => {
            let has_alpha = px.chunks(4).any(|p| p[3] != 0);
            if !has_alpha {
                for (i, p) in px.chunks_mut(4).enumerate() {
                    let transparent = mask.get(i * 4).is_some_and(|m| *m != 0);
                    p[3] = if transparent { 0 } else { 255 };
                }
            }
            (px, w, h)
        }
        None => {
            let h = mh / 2;
            let mut px = vec![0u8; (mw * h * 4) as usize];
            for i in 0..(mw * h) as usize {
                let and = mask[i * 4] != 0;
                let xor = mask[(i + (mw * h) as usize) * 4] != 0;
                let p = match (and, xor) {
                    (false, false) => [0, 0, 0, 255],
                    (false, true) => [255, 255, 255, 255],
                    (true, false) => [0, 0, 0, 0],
                    (true, true) => [0, 0, 0, 255],
                };
                px[i * 4..i * 4 + 4].copy_from_slice(&p);
            }
            (px, mw, h)
        }
    };
    // Con el alfa premultiplicado el borde queda limpio aunque el puntero se dibuje achicado.
    let mut out = out;
    for p in out.chunks_exact_mut(4) {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = (*c as u32 * a / 255) as u8;
        }
    }
    let tex = gfx::texture(&gpu.device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, Some((&out, w * 4)))?;
    Ok((gfx::srv(&gpu.device, &tex)?, w, h, ii.xHotspot as i32, ii.yHotspot as i32))
}

fn find_output(gpu: &Gpu, index: u32) -> Result<IDXGIOutput> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut n = 0u32;
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let desc = adapter.GetDesc1()?;
            let luid = ((desc.AdapterLuid.HighPart as i64) << 32) | desc.AdapterLuid.LowPart as i64;
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if n == index {
                    if luid != gpu.luid {
                        bail!("la pantalla {} está conectada a otra placa de video", index + 1);
                    }
                    return Ok(output);
                }
                n += 1;
                o += 1;
            }
            a += 1;
        }
        bail!("no existe la pantalla {}", index + 1)
    }
}

fn duplicate(gpu: &Gpu, output: &IDXGIOutput) -> Result<(IDXGIOutputDuplication, u32, u32)> {
    unsafe {
        // DuplicateOutput1 entrega BGRA aunque el monitor esté en HDR.
        let modern = output.cast::<IDXGIOutput5>().and_then(|o5| o5.DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]));
        let dupl = match modern {
            Ok(d) => d,
            Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(&gpu.device)?,
        };
        let d = dupl.GetDesc();
        Ok((dupl, d.ModeDesc.Width, d.ModeDesc.Height))
    }
}

pub struct MonitorSource {
    output: IDXGIOutput,
    dupl: Option<IDXGIOutputDuplication>,
    desktop: Target,
    origin: (i32, i32),
    cursor: Cursor,
    retry_at: std::time::Instant,
    /// Todavía no llegó ninguna imagen desde que se empezó a duplicar.
    fresh: bool,
    /// Veces que Windows cortó la captura.
    losses: u32,
}

impl MonitorSource {
    fn new(gpu: &Gpu, index: u32) -> Result<Self> {
        let output = find_output(gpu, index)?;
        let (dupl, w, h) = duplicate(gpu, &output).context(tr("no se pudo capturar la pantalla"))?;
        let origin = unsafe { output.GetDesc().map(|d| (d.DesktopCoordinates.left, d.DesktopCoordinates.top)).unwrap_or((0, 0)) };
        log::info!("pantalla {}: {w}x{h}", index + 1);
        Ok(Self {
            desktop: Target::new(gpu, w, h, false)?,
            output,
            dupl: Some(dupl),
            origin,
            cursor: Cursor::default(),
            retry_at: std::time::Instant::now(),
            fresh: true,
            losses: 0,
        })
    }
}

impl VideoSource for MonitorSource {
    fn update(&mut self, gpu: &Gpu, cursor: bool) -> Result<bool> {
        if self.dupl.is_none() {
            // Cambio de resolución, pantalla de UAC, bloqueo, etc.: se vuelve a duplicar.
            if std::time::Instant::now() < self.retry_at {
                return Ok(false);
            }
            self.retry_at = std::time::Instant::now() + std::time::Duration::from_millis(500);
            let (d, w, h) = duplicate(gpu, &self.output).inspect_err(|_| self.losses += 1)?;
            if (w, h) != (self.desktop.w, self.desktop.h) {
                self.desktop = Target::new(gpu, w, h, false)?;
            }
            self.dupl = Some(d);
            self.fresh = true;
        }
        let dupl = self.dupl.as_ref().unwrap();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        let mut changed = false;
        // Sin espera: AcquireNextFrame con timeout retiene el lock del dispositivo y frena al encoder.
        // Solo al empezar (o al volver de un descanso) se espera un instante la primera imagen, para no
        // mostrar la que quedó de antes.
        let wait = if self.fresh { 30 } else { 0 };
        match unsafe { dupl.AcquireNextFrame(wait, &mut info, &mut res) } {
            Ok(()) => {
                if let Some(res) = res {
                    // LastPresentTime en 0: solo se movió el mouse, la imagen es la misma.
                    // El primer cuadro trae la imagen actual aunque la pantalla esté quieta:
                    // sin esto, un escritorio sin movimiento se ve negro hasta que algo cambie.
                    if info.LastPresentTime != 0 || self.fresh {
                        let t: ID3D11Texture2D = res.cast()?;
                        unsafe { gpu.context.CopyResource(&self.desktop.tex, &t) };
                        self.fresh = false;
                        changed = true;
                    }
                }
                let _ = unsafe { dupl.ReleaseFrame() };
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(e) => {
                self.losses += 1;
                // Con un juego en pantalla completa exclusiva se corta dos veces por segundo.
                if self.losses <= 3 {
                    log::warn!("captura de pantalla interrumpida ({}), reintentando", e.message());
                }
                self.dupl = None;
            }
        }
        changed |= self.cursor.refresh(gpu, cursor, self.origin, (self.desktop.w, self.desktop.h));
        Ok(changed)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        Some((&self.desktop.srv, self.desktop.w, self.desktop.h))
    }

    fn overlay(&self) -> Option<(&ID3D11ShaderResourceView, [f32; 4])> {
        let rect = self.cursor.rect?;
        self.cursor.shape.as_ref().map(|s| (&s.0, rect))
    }

    fn rest(&mut self) -> bool {
        if self.dupl.take().is_some() {
            self.retry_at = std::time::Instant::now();
        }
        true
    }
}

// ---------- Ventanas ----------

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub exe: String,
    pub pid: u32,
    pub class: String,
    /// Superficie en píxeles; 0 si está minimizada.
    pub area: i64,
}

pub fn exe_of_pid(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_string)
    }
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let out = &mut *(lp.0 as *mut Vec<WindowInfo>);
    if !IsWindowVisible(hwnd).as_bool() || !GetWindow(hwnd, GW_OWNER).unwrap_or_default().is_invalid() {
        return true.into();
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return true.into();
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
    if cloaked != 0 {
        return true.into();
    }
    let len = GetWindowTextLengthW(hwnd);
    if len == 0 {
        return true.into();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf);
    let title = String::from_utf16_lossy(&buf[..n as usize]);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == GetCurrentProcessId() {
        return true.into();
    }
    let exe = exe_of_pid(pid).unwrap_or_default();
    if exe.eq_ignore_ascii_case("explorer.exe") && title == "Program Manager" {
        return true.into();
    }
    let mut cls = [0u16; 256];
    let n = GetClassNameW(hwnd, &mut cls);
    let class = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
    let mut r = RECT::default();
    let area = if !IsIconic(hwnd).as_bool() && GetWindowRect(hwnd, &mut r).is_ok() { (r.right - r.left) as i64 * (r.bottom - r.top) as i64 } else { 0 };
    out.push(WindowInfo { hwnd: hwnd.0 as isize, title, exe, pid, class, area });
    true.into()
}

/// Ventanas de aplicaciones que se pueden capturar.
pub fn list_windows() -> Vec<WindowInfo> {
    let mut out: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// La última lista de ventanas y cuándo se empezó a armar.
struct Scan {
    list: Option<(std::time::Instant, Arc<Vec<WindowInfo>>)>,
    running: bool,
}

static SCAN: Mutex<Scan> = Mutex::new(Scan { list: None, running: false });
#[cfg(test)]
static SLOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Las ventanas abiertas, en una lista armada después de `asked`. Con la PC muy cargada, recorrerlas
/// tarda segundos: lo hace otro hilo y, mientras tanto, devuelve None. El que dibuja nunca espera.
fn windows_since(asked: std::time::Instant) -> Option<Arc<Vec<WindowInfo>>> {
    let mut scan = SCAN.lock().unwrap();
    if let Some((_, list)) = scan.list.as_ref().filter(|l| l.0 >= asked) {
        return Some(list.clone());
    }
    if !scan.running {
        let work = || {
            let at = std::time::Instant::now();
            #[cfg(test)]
            std::thread::sleep(std::time::Duration::from_millis(SLOW_MS.load(Ordering::Relaxed)));
            let list = Arc::new(list_windows());
            *SCAN.lock().unwrap() = Scan { list: Some((at, list)), running: false };
        };
        scan.running = std::thread::Builder::new().name("ventanas".into()).spawn(work).is_ok();
    }
    None
}

/// Si ya se puede abrir la fuente sin frenar la imagen. A una ventana hay que buscarla primero.
pub fn ready(source: &Source, asked: std::time::Instant) -> bool {
    !matches!(source, Source::Window { .. }) || windows_since(asked).is_some()
}

/// La ventana a capturar de un programa: la que ya se venía capturando, la del mismo título o, si no
/// está, la más grande.
fn pick_window<'a>(list: &'a [WindowInfo], exe: &str, title: &str, last: isize) -> Option<&'a WindowInfo> {
    let mine = || list.iter().filter(|w| w.exe.eq_ignore_ascii_case(exe));
    mine().find(|w| w.hwnd == last).or_else(|| mine().filter(|w| w.title == title).max_by_key(|w| w.area)).or_else(|| mine().max_by_key(|w| w.area))
}

/// Muchos juegos abren primero una ventana de inicio y después otra, la del juego. Si la que se
/// captura está quieta y apareció otra del mismo programa, más grande y de otra clase, es esa. (Dos
/// ventanas de un navegador son de la misma clase: ahí no se cambia nada.)
fn game_window<'a>(list: &'a [WindowInfo], current: isize, known: &[isize]) -> Option<&'a WindowInfo> {
    let cur = list.iter().find(|w| w.hwnd == current)?;
    list.iter()
        .filter(|w| w.exe.eq_ignore_ascii_case(&cur.exe) && !known.contains(&w.hwnd) && w.class != cur.class && w.area > cur.area * 5 / 4)
        .max_by_key(|w| w.area)
}

/// Si la ventana está al frente y ocupa toda su pantalla, el número de esa pantalla.
fn fullscreen_output(hwnd: HWND) -> Option<u32> {
    unsafe {
        if GetForegroundWindow() != hwnd {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        // Lo caro es preguntarle a la placa: una ventana común ni llega a eso.
        let mut m = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let d = if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() { m.rcMonitor } else { return None };
        if r.left > d.left || r.top > d.top || r.right < d.right || r.bottom < d.bottom {
            return None;
        }
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let (mut n, mut a) = (0u32, 0);
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                let d = output.GetDesc().ok()?.DesktopCoordinates;
                if r.left <= d.left && r.top <= d.top && r.right >= d.right && r.bottom >= d.bottom {
                    return Some(n);
                }
                n += 1;
                o += 1;
            }
            a += 1;
        }
        None
    }
}

/// La pantalla entera, para los juegos en pantalla completa exclusiva: Windows no entrega la imagen
/// de su ventana, así que se vería congelada.
struct Full {
    src: MonitorSource,
    since: std::time::Instant,
    /// Imágenes distintas que llegaron; con pocas, el juego está quieto de verdad y no hace falta.
    changes: u32,
    active: bool,
}

/// Hay juegos (los que dibujan con OpenGL, como Stardew Valley) a los que la placa les da la pantalla
/// entera para ellos solos cuando su ventana mide justo lo mismo: Windows no puede capturar ni la
/// ventana ni la pantalla. Con un píxel más de alto, que queda afuera, vuelven al modo normal. Es
/// cambiarle el tamaño a una ventana: no se toca nada adentro del juego.
struct Stretched {
    hwnd: isize,
    /// Alto original: la fila de más no se muestra.
    height: u32,
    at: std::time::Instant,
    times: u32,
    /// Windows cortaba la captura de la pantalla: no es que el juego esté quieto.
    cut: bool,
}

/// Juegos con un anticheat estricto: a su ventana no se le cambia nada, solo se avisa.
fn hands_off(exe: &str) -> bool {
    let e = exe.to_lowercase();
    crate::optim::is_protected(&e) || ["valorant", "league of legends", "leagueclient", "tftclient"].iter().any(|n| e.starts_with(n))
}

/// Si la ventana mide exactamente lo mismo que su pantalla, su rectángulo.
fn fits_screen(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let mut m = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        (GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() && m.rcMonitor == r).then_some(r)
    }
}

/// Le suma a la ventana un píxel de alto, solo si mide exactamente lo mismo que su pantalla.
/// Devuelve el alto que tenía.
fn stretch(hwnd: HWND) -> Result<u32> {
    unsafe {
        let r = fits_screen(hwnd).context("la ventana no mide lo mismo que la pantalla")?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        SetWindowPos(hwnd, None, r.left, r.top, w, h + 1, SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS)?;
        Ok(h as u32)
    }
}

struct Wgc {
    hwnd: HWND,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    device: IDirect3DDevice,
    pool_size: SizeInt32,
}

pub struct WindowSource {
    exe: String,
    title: String,
    cursor: bool,
    wgc: Option<Wgc>,
    target: Option<Target>,
    retry_at: std::time::Instant,
    /// Última ventana capturada, y las que el programa ya tenía abiertas en ese momento.
    last: isize,
    known: Vec<isize>,
    /// Cuándo llegó la última imagen y cuándo se buscó por última vez otra ventana.
    last_frame: std::time::Instant,
    looked: std::time::Instant,
    full: Option<Full>,
    full_retry: std::time::Instant,
    stretched: Option<Stretched>,
    blocked: bool,
    #[cfg(test)]
    exclusive: Option<u32>,
    /// Desde cuándo espera una lista nueva de ventanas.
    asked: Option<std::time::Instant>,
}

/// Sin imágenes nuevas durante este tiempo, se mira si el juego está en otro lado.
const QUIET: std::time::Duration = std::time::Duration::from_millis(1500);

impl WindowSource {
    fn new(gpu: &Gpu, exe: &str, title: &str, cursor: bool, list: &[WindowInfo]) -> Result<Self> {
        let now = std::time::Instant::now();
        let mut s = Self {
            last: 0,
            known: Vec::new(),
            last_frame: now,
            looked: now,
            full: None,
            full_retry: now,
            stretched: None,
            blocked: false,
            #[cfg(test)]
            exclusive: None,
            asked: None,
            exe: exe.into(),
            title: title.into(),
            cursor,
            wgc: None,
            target: None,
            retry_at: std::time::Instant::now(),
        };
        s.connect(gpu, list)?;
        Ok(s)
    }

    fn connect(&mut self, gpu: &Gpu, list: &[WindowInfo]) -> Result<()> {
        let hwnd = pick_window(list, &self.exe, &self.title, self.last).with_context(|| tf!("la ventana de {} no está abierta", self.exe))?.hwnd;
        self.last = hwnd;
        self.known = list.iter().filter(|w| w.exe.eq_ignore_ascii_case(&self.exe)).map(|w| w.hwnd).collect();
        let hwnd = HWND(hwnd as *mut _);
        unsafe {
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForWindow(hwnd)?;
            let dxgi: IDXGIDevice = gpu.device.cast()?;
            let device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsCursorCaptureEnabled(self.cursor);
            // Windows 11: sin el borde amarillo alrededor de la ventana capturada.
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture()?;
            log::info!("capturando la ventana de {} ({}x{})", self.exe, size.Width, size.Height);
            self.wgc = Some(Wgc { hwnd, pool, session, device, pool_size: size });
        }
        self.last_frame = std::time::Instant::now();
        self.looked = self.last_frame;
        Ok(())
    }

    fn close(&mut self) {
        self.full = None;
        if let Some(w) = self.wgc.take() {
            let _ = w.session.Close();
            let _ = w.pool.Close();
        }
    }

    /// Hace rato que la ventana no trae imágenes: busca la del juego si abrió otra y, si está en
    /// pantalla completa exclusiva, toma la imagen de la pantalla. Devuelve si cambió algo.
    fn unfreeze(&mut self, gpu: &Gpu, hwnd: HWND) -> bool {
        let now = std::time::Instant::now();
        if self.full.is_none() && now - self.looked > QUIET {
            if let Some(list) = windows_since(*self.asked.get_or_insert(now)) {
                (self.looked, self.asked) = (now, None);
                if let Some(w) = game_window(&list, self.last, &self.known) {
                    log::info!("{} abrió otra ventana: se captura «{}»", self.exe, w.title);
                    self.last = w.hwnd;
                    self.close();
                    self.retry_at = now;
                    return false;
                }
            }
        }
        let output = fullscreen_output(hwnd);
        #[cfg(test)]
        let output = self.exclusive.or(output);
        let Some(index) = output else {
            // Ya no está al frente en pantalla completa: vuelve la imagen de la ventana.
            return self.full.take().is_some_and(|f| f.active);
        };
        if self.full.is_none() {
            if now < self.full_retry {
                return false;
            }
            self.full_retry = now + std::time::Duration::from_secs(5);
            match MonitorSource::new(gpu, index) {
                Ok(src) => self.full = Some(Full { src, since: now, changes: 0, active: false }),
                Err(e) => {
                    log::debug!("pantalla completa de {}: {e:#}", self.exe);
                    self.release_screen(hwnd, true);
                }
            }
        }
        let Some(f) = &mut self.full else { return false };
        let changed = f.src.update(gpu, f.active && self.cursor).unwrap_or(false);
        // Un cambio de modo de pantalla la corta una vez; la pantalla exclusiva, siempre.
        if f.src.losses >= 3 && f.changes < 8 {
            self.full = None;
            self.release_screen(hwnd, true);
            return false;
        }
        if f.active {
            return changed;
        }
        f.changes += changed as u32;
        if f.changes >= 8 {
            log::info!("{} está en pantalla completa exclusiva: se captura la pantalla {}", self.exe, index + 1);
            f.active = true;
            return true;
        }
        if now - f.since > QUIET {
            // Tampoco llegan imágenes de la pantalla. Según la placa, Windows la corta más lento o no
            // avisa nada: no se distingue de un juego quieto, y sumarle el píxel no molesta.
            let cut = f.src.losses > 0;
            // Una ventana quieta pasa por acá cada 5 segundos: se anota solo la primera vez.
            let level = if self.stretched.is_none() { log::Level::Info } else { log::Level::Debug };
            log::log!(level, "{} no trae imágenes: {} cortes, {} cambios en la pantalla", self.exe, f.src.losses, f.changes);
            self.full = None;
            if cut || (fits_screen(hwnd).is_some() && !hands_off(&self.exe)) {
                self.release_screen(hwnd, cut);
            } else if let Some(s) = &mut self.stretched {
                s.cut = false;
            }
        }
        false
    }
}

impl WindowSource {
    /// Saca al juego de la pantalla exclusiva (ver `Stretched`). Si vuelve a ponerse igual, prueba
    /// pocas veces y espaciado, para no pelearse con él.
    fn release_screen(&mut self, hwnd: HWND, cut: bool) {
        let now = std::time::Instant::now();
        let id = hwnd.0 as isize;
        let (times, before) = match &self.stretched {
            // La vez anterior sirvió y el juego volvió a pantalla completa: se empieza de cero.
            Some(s) if s.hwnd == id && self.last_frame > s.at + QUIET => (1, s.height),
            Some(s) if s.hwnd == id && (s.times >= 3 || now - s.at < QUIET * 4) => return,
            Some(s) if s.hwnd == id => (s.times + 1, s.height),
            _ => (1, 0),
        };
        if hands_off(&self.exe) {
            self.stretched = Some(Stretched { hwnd: id, height: 0, at: now, times: 3, cut });
            return;
        }
        let height = match stretch(hwnd) {
            Ok(h) => {
                log::info!("{} tenía la pantalla para él solo: se le suma un píxel de alto para poder capturarlo", self.exe);
                h
            }
            Err(e) => {
                log::warn!("no se pudo sacar a {} de la pantalla completa exclusiva: {e:#}", self.exe);
                before
            }
        };
        self.stretched = Some(Stretched { hwnd: id, height, at: now, times, cut });
        if times > 1 {
            // Puede ser que el juego ya se haya soltado y la captura haya quedado muerta: se abre otra.
            self.close();
            self.retry_at = now;
        }
    }

    /// Se probó sacarlo y no llegó ninguna imagen desde entonces.
    fn is_blocked(&self, hwnd: HWND) -> bool {
        self.full.as_ref().is_none_or(|f| !f.active) && self.stretched.as_ref().is_some_and(|s| s.cut && s.hwnd == hwnd.0 as isize && s.at.elapsed() > QUIET * 2 && self.last_frame < s.at + QUIET)
    }
}

impl Drop for WindowSource {
    fn drop(&mut self) {
        self.close();
    }
}

impl VideoSource for WindowSource {
    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        if let Some(w) = &self.wgc {
            // Escondida también cuenta: es lo que hacen muchos juegos con su ventana de inicio.
            if !unsafe { IsWindowVisible(w.hwnd) }.as_bool() {
                log::info!("se cerró la ventana de {}", self.exe);
                self.close();
                self.retry_at = std::time::Instant::now();
            }
        }
        if self.wgc.is_none() {
            if std::time::Instant::now() < self.retry_at {
                return Ok(false);
            }
            let Some(list) = windows_since(*self.asked.get_or_insert_with(std::time::Instant::now)) else {
                return Ok(false);
            };
            self.asked = None;
            self.retry_at = std::time::Instant::now() + std::time::Duration::from_secs(2);
            if self.connect(gpu, &list).is_err() {
                // El programa se cerró: no queda la última imagen congelada tapando lo demás.
                return Ok(self.last_frame.elapsed() > QUIET * 2 && self.target.take().is_some());
            }
        }
        let w = self.wgc.as_mut().unwrap();
        let mut latest = None;
        while let Ok(f) = w.pool.TryGetNextFrame() {
            latest = Some(f);
        }
        #[cfg(test)]
        if self.exclusive.is_some() && self.target.is_some() {
            latest = None;
        }
        let Some(frame) = latest else {
            let hwnd = w.hwnd;
            if self.last_frame.elapsed() <= QUIET {
                return Ok(false);
            }
            let changed = self.unfreeze(gpu, hwnd);
            self.blocked = self.is_blocked(hwnd);
            return Ok(changed);
        };
        self.last_frame = std::time::Instant::now();
        self.full = None;
        self.blocked = false;
        let size = frame.ContentSize()?;
        let (cw, mut ch) = (size.Width.max(1) as u32, size.Height.max(1) as u32);
        if self.stretched.as_ref().is_some_and(|s| s.hwnd == w.hwnd.0 as isize && s.height + 1 == ch) {
            ch -= 1;
        }
        unsafe {
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let tex: ID3D11Texture2D = access.GetInterface()?;
            if self.target.as_ref().map(|t| (t.w, t.h)) != Some((cw, ch)) {
                self.target = Some(Target::new(gpu, cw, ch, false)?);
            }
            let t = self.target.as_ref().unwrap();
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let b = D3D11_BOX { left: 0, top: 0, front: 0, right: cw.min(desc.Width), bottom: ch.min(desc.Height), back: 1 };
            gpu.context.CopySubresourceRegion(&t.tex, 0, 0, 0, 0, &tex, 0, Some(&b));
        }
        let _ = frame.Close();
        // La ventana cambió de tamaño: el pool se rehace con el tamaño nuevo.
        if size.Width != w.pool_size.Width || size.Height != w.pool_size.Height {
            w.pool.Recreate(&w.device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
            w.pool_size = size;
        }
        Ok(true)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        if let Some(f) = self.full.as_ref().filter(|f| f.active) {
            return f.src.view();
        }
        self.target.as_ref().map(|t| (&t.srv, t.w, t.h))
    }

    fn warning(&self) -> Option<&str> {
        self.blocked.then(|| tr("El juego está en pantalla completa y Windows no deja capturarlo. En las opciones del juego, elegí modo ventana."))
    }

    fn overlay(&self) -> Option<(&ID3D11ShaderResourceView, [f32; 4])> {
        self.full.as_ref().filter(|f| f.active).and_then(|f| f.src.overlay())
    }

    fn rest(&mut self) -> bool {
        if self.wgc.is_some() {
            self.close();
            self.retry_at = std::time::Instant::now();
        }
        true
    }
}

// ---------- Cámaras ----------

#[derive(Clone, Debug)]
pub struct CameraInfo {
    pub name: String,
    pub link: String,
}

unsafe fn attr_string(a: &IMFActivate, key: &windows::core::GUID) -> String {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    if a.GetAllocatedString(key, &mut p, &mut len).is_err() || p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

unsafe fn enum_cameras() -> Result<Vec<(CameraInfo, IMFActivate)>> {
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.context("sin atributos")?;
    attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    MFEnumDeviceSources(&attrs, &mut list, &mut count)?;
    let mut out = Vec::new();
    if !list.is_null() {
        for item in std::slice::from_raw_parts_mut(list, count as usize) {
            if let Some(a) = item.take() {
                let info = CameraInfo {
                    name: attr_string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
                    link: attr_string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK),
                };
                out.push((info, a));
            }
        }
        CoTaskMemFree(Some(list as *const _));
    }
    Ok(out)
}

pub fn list_cameras() -> Vec<CameraInfo> {
    unsafe { enum_cameras().map(|v| v.into_iter().map(|(i, _)| i).collect()).unwrap_or_default() }
}

/// Un formato que ofrece la cámara.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Native {
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    /// Sin comprimir (NV12/YUY2): no hay que decodificar MJPEG.
    raw: bool,
}

/// Lo que se sabe de una cámara mientras está abierta, para mostrarlo en sus propiedades.
#[derive(Clone, Debug, Default)]
pub struct CamState {
    pub modes: Vec<Native>,
    /// El formato con el que se abrió.
    pub now: Option<Native>,
    /// Cuadros por segundo que llegan de verdad (0 = todavía no se midió).
    pub real: f32,
}

static CAM_STATE: Mutex<Vec<(String, CamState)>> = Mutex::new(Vec::new());

pub fn cam_state(link: &str) -> Option<CamState> {
    CAM_STATE.lock().unwrap().iter().find(|(l, _)| l == link).map(|(_, s)| s.clone())
}

fn set_cam_state(link: &str, f: impl FnOnce(&mut CamState)) {
    let mut all = CAM_STATE.lock().unwrap();
    let i = all.iter().position(|(l, _)| l == link).unwrap_or_else(|| {
        all.push((link.to_string(), CamState::default()));
        all.len() - 1
    });
    f(&mut all[i].1);
}

/// El formato que mejor cumple lo pedido. Si la cámara no tiene justo ese, el más parecido.
/// Sin pedir nada: 720p a 30 si existe (gasta menos), si no el más grande hasta 1080p.
pub fn pick_mode(list: &[Native], want: CamMode) -> Option<usize> {
    let area = |w: u32, h: u32| w as i64 * h as i64;
    let auto_size = |m: &Native| if m.h == 720 { 0 } else { 100_000_000 - area(m.w, m.h) };
    let fps_cost = |m: &Native| if want.fps > 0 { (m.fps as i64 - want.fps as i64).abs() } else { 30 - m.fps.min(30) as i64 };
    let ok = |m: &Native| m.w > 0 && m.h > 0 && (m.h <= 1080 || (m.w, m.h) == (want.w, want.h));
    let cost = |m: &Native| -> (i64, i64, bool) {
        if want.h > 0 {
            let exact = (m.w, m.h) == (want.w, want.h);
            ((area(m.w, m.h) - area(want.w, want.h)).abs() + !exact as i64, fps_cost(m), !m.raw)
        } else if want.fps > 0 {
            (fps_cost(m), auto_size(m), !m.raw)
        } else {
            // 100 millones de premio al 720p contra 10 millones por cada cuadro que falta para 30.
            let small = if m.h == 720 { 0 } else { 100_000_000 };
            (fps_cost(m) * 10_000_000 + small - area(m.w, m.h), 0, !m.raw)
        }
    };
    let best = |min: u32| list.iter().enumerate().filter(|(_, m)| ok(m) && m.fps >= min).min_by_key(|(_, m)| cost(m)).map(|(i, _)| i);
    // Eligiendo WALD, nada de menos de 24 cuadros.
    best(if want.is_auto() { 24 } else { 1 })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum CamFormat {
    Rgb32,
    Nv12,
    Yuy2,
}

struct CamFrame {
    data: Vec<u8>,
    w: u32,
    h: u32,
    format: CamFormat,
    seq: u64,
}

pub struct CameraSource {
    /// El hilo dejó la cámara sin que se lo pidieran.
    lost: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    frame: Arc<Mutex<Option<CamFrame>>>,
    /// Búfer devuelto por la interfaz para reusarlo (sin reservar memoria en cada cuadro).
    spare: Arc<Mutex<Vec<u8>>>,
    ready: Option<crossbeam_channel::Receiver<Result<()>>>,
    since: std::time::Instant,
    failed: Option<String>,
    link: String,
    name: String,
    mode: CamMode,
    target: Option<(Target, ID3D11RenderTargetView)>,
    planes: Vec<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    planes_key: (u32, u32, Option<CamFormat>),
    conv: Option<YuvConv>,
    seq: u64,
}

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Convierte YUV de la cámara a BGRA en la GPU (la CPU solo copia los bytes crudos).
struct YuvConv {
    vs: ID3D11VertexShader,
    nv12: ID3D11PixelShader,
    yuy2: ID3D11PixelShader,
}

impl YuvConv {
    fn new(device: &ID3D11Device) -> Result<Self> {
        Ok(Self {
            vs: gfx::vertex_shader(device, gfx::YUV_VS)?,
            nv12: gfx::pixel_shader(device, gfx::YUV_NV12)?,
            yuy2: gfx::pixel_shader(device, gfx::YUV_YUY2)?,
        })
    }
}

fn subtype_format(g: &windows::core::GUID) -> Option<CamFormat> {
    if *g == MFVideoFormat_NV12 {
        Some(CamFormat::Nv12)
    } else if *g == MFVideoFormat_YUY2 {
        Some(CamFormat::Yuy2)
    } else if *g == MFVideoFormat_RGB32 {
        Some(CamFormat::Rgb32)
    } else {
        None
    }
}

unsafe fn open_reader(link: &str, name: &str, mode: CamMode) -> Result<(IMFSourceReader, IMFMediaSource, u32, u32, CamFormat)> {
    let cams = enum_cameras()?;
    let (_, act) = cams
        .iter()
        .find(|(i, _)| i.link == link)
        .or_else(|| cams.iter().find(|(i, _)| i.name == name))
        .with_context(|| tf!("la cámara «{}» no está conectada", name))?;
    let source: IMFMediaSource = act.ActivateObject()?;
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.context("sin atributos")?;
    attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs)?;

    let (mut types, mut modes) = (Vec::new(), Vec::new());
    let mut i = 0;
    while let Ok(t) = reader.GetNativeMediaType(STREAM, i) {
        i += 1;
        let size = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
        let (w, h) = ((size >> 32) as u32, (size & 0xffff_ffff) as u32);
        let rate = t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
        let fps = if rate & 0xffff_ffff == 0 { 0.0 } else { (rate >> 32) as f64 / (rate & 0xffff_ffff) as f64 };
        let fmt = t.GetGUID(&MF_MT_SUBTYPE).ok().and_then(|g| subtype_format(&g));
        modes.push(Native { w, h, fps: fps.round() as u32, raw: matches!(fmt, Some(CamFormat::Nv12 | CamFormat::Yuy2)) });
        types.push((t, fmt));
    }
    let best = pick_mode(&modes, mode);
    let mut want = CamFormat::Nv12;
    if let Some(i) = best {
        let (t, fmt) = &types[i];
        reader.SetCurrentMediaType(STREAM, None, t)?;
        want = fmt.unwrap_or(CamFormat::Nv12);
    }
    let now = best.map(|i| modes[i]);
    set_cam_state(link, |s| *s = CamState { modes, now, real: 0.0 });
    let set = |f: CamFormat| -> windows::core::Result<()> {
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        let g = match f {
            CamFormat::Nv12 => MFVideoFormat_NV12,
            CamFormat::Yuy2 => MFVideoFormat_YUY2,
            CamFormat::Rgb32 => MFVideoFormat_RGB32,
        };
        out.SetGUID(&MF_MT_SUBTYPE, &g)?;
        reader.SetCurrentMediaType(STREAM, None, &out)
    };
    let format = [want, CamFormat::Nv12, CamFormat::Rgb32]
        .into_iter()
        .find(|f| set(*f).is_ok())
        .context(tr("la cámara no entrega un formato compatible"))?;
    let cur = reader.GetCurrentMediaType(STREAM)?;
    let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
    Ok((reader, source, (size >> 32) as u32, (size & 0xffff_ffff) as u32, format))
}

/// Copia las filas de un cuadro a un búfer compacto (sin el relleno de cada fila).
unsafe fn copy_frame(buf: &IMFMediaBuffer, w: u32, h: u32, format: CamFormat, out: &mut Vec<u8>) -> bool {
    let row = match format {
        CamFormat::Nv12 => w as usize,
        CamFormat::Yuy2 => w as usize * 2,
        CamFormat::Rgb32 => w as usize * 4,
    };
    let rows = if format == CamFormat::Nv12 { h as usize + h as usize / 2 } else { h as usize };
    out.resize(row * rows, 0);
    let (mut base, mut pitch, mut locked2d) = (std::ptr::null_mut::<u8>(), row as isize, None);
    if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
        let mut p = 0i32;
        if b2.Lock2D(&mut base, &mut p).is_ok() {
            pitch = p as isize;
            locked2d = Some(b2);
        }
    }
    let mut len = 0u32;
    if locked2d.is_none() {
        if buf.Lock(&mut base, None, Some(&mut len)).is_err() {
            return false;
        }
        if (len as usize) < row * rows {
            let _ = buf.Unlock();
            return false;
        }
    }
    // RGB32 de Media Foundation viene de abajo hacia arriba cuando el paso es positivo en el búfer lineal.
    for y in 0..rows {
        std::ptr::copy_nonoverlapping(base.offset(y as isize * pitch), out[y * row..].as_mut_ptr(), row);
    }
    match locked2d {
        Some(b2) => {
            let _ = b2.Unlock2D();
        }
        None => {
            let _ = buf.Unlock();
        }
    }
    true
}

/// Cámaras que algún hilo tiene abiertas. Quien quiera la misma espera a que la suelten.
static CAMS_OPEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Mientras existe, la cámara es de este hilo.
struct CamTurn(String);

impl CamTurn {
    /// None si mientras esperaba dejaron de necesitarla.
    fn wait(link: &str, stop: &AtomicBool) -> Option<Self> {
        while !stop.load(Ordering::Relaxed) {
            {
                let mut open = CAMS_OPEN.lock().unwrap();
                if !open.iter().any(|l| l == link) {
                    open.push(link.to_string());
                    return Some(Self(link.to_string()));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }
}

impl Drop for CamTurn {
    fn drop(&mut self) {
        CAMS_OPEN.lock().unwrap().retain(|l| *l != self.0);
    }
}

impl CameraSource {
    /// No espera a la cámara: puede tardar varios segundos (o no contestar nunca) y mientras tanto
    /// el resto de la escena se tiene que seguir viendo. Lo que pase llega por `ready`.
    fn new(_gpu: &Gpu, link: &str, name: &str, mode: CamMode) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let frame: Arc<Mutex<Option<CamFrame>>> = Arc::new(Mutex::new(None));
        let spare = Arc::new(Mutex::new(Vec::new()));
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<()>>(1);
        let lost = Arc::new(AtomicBool::new(false));
        {
            let (stop, frame, spare, lost, link, name) = (stop.clone(), frame.clone(), spare.clone(), lost.clone(), link.to_string(), name.to_string());
            std::thread::Builder::new().name("camara".into()).spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let Some(_turn) = CamTurn::wait(&link, &stop) else { return };
                let (reader, source, w, h, format) = match open_reader(&link, &name, mode) {
                    Ok(x) => x,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                // Recién con el primer cuadro se sabe que anda: algunas abren bien y después no mandan nada.
                let mut waiting = Some(ready_tx);
                let mut seq = 0u64;
                let mut errors = 0;
                let (mut second, mut count) = (std::time::Instant::now(), 0u32);
                while !stop.load(Ordering::Relaxed) {
                    let mut flags = 0u32;
                    let mut sample = None;
                    if let Err(e) = reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)) {
                        // Otro programa la agarró o se desenchufó: se insiste 2 segundos y se suelta,
                        // para abrirla de nuevo desde cero.
                        errors += 1;
                        if errors >= 10 {
                            if let Some(tx) = waiting.take() {
                                let _ = tx.send(Err(anyhow::anyhow!("{} ({})", tf!("la cámara «{}» no se pudo abrir", name), e.message())));
                            }
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        continue;
                    }
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 || flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                        break;
                    }
                    errors = 0;
                    let Some(sample) = sample else { continue };
                    let Ok(buf) = sample.ConvertToContiguousBuffer() else { continue };
                    let mut data = std::mem::take(&mut *spare.lock().unwrap());
                    if !copy_frame(&buf, w, h, format, &mut data) {
                        continue;
                    }
                    seq += 1;
                    count += 1;
                    let took = second.elapsed().as_secs_f32();
                    if took >= 2.0 {
                        set_cam_state(&link, |s| s.real = count as f32 / took);
                        (second, count) = (std::time::Instant::now(), 0);
                    }
                    if let Some(tx) = waiting.take() {
                        // El arranque no cuenta para los cuadros por segundo.
                        (second, count) = (std::time::Instant::now(), 0);
                        let fps = cam_state(&link).and_then(|s| s.now).map_or(0, |n| n.fps);
                        log::info!("cámara «{name}»: {w}x{h} {fps} fps {format:?}");
                        let _ = tx.send(Ok(()));
                    }
                    let old = frame.lock().unwrap().replace(CamFrame { data, w, h, format, seq });
                    if let Some(old) = old {
                        *spare.lock().unwrap() = old.data;
                    }
                }
                let _ = source.Shutdown();
                lost.store(true, Ordering::Relaxed);
            })?;
        }
        Ok(Self { stop, lost, frame, spare, ready: Some(ready_rx), since: std::time::Instant::now(), failed: None, link: link.into(), name: name.into(), mode, target: None, planes: Vec::new(), planes_key: (0, 0, None), conv: None, seq: 0 })
    }
}

impl Drop for CameraSource {
    fn drop(&mut self) {
        // Sin esperar al hilo: si la cámara no contesta, trabaría la imagen. Termina solo y la suelta.
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl CameraSource {
    /// Mira cómo va la apertura. Si falló, prueba otra vez cada 3 segundos.
    fn check(&mut self, gpu: &Gpu) -> Result<()> {
        use crossbeam_channel::TryRecvError;
        if let Some(rx) = &self.ready {
            match rx.try_recv() {
                Ok(Ok(())) => (self.ready, self.failed) = (None, None),
                Ok(Err(e)) => self.fail(format!("{e:#}")),
                Err(TryRecvError::Disconnected) => self.fail(tf!("la cámara «{}» no se pudo abrir", self.name)),
                Err(TryRecvError::Empty) if self.failed.is_none() && self.since.elapsed().as_secs() >= 10 => {
                    log::warn!("la cámara «{}» no respondió", self.name);
                    self.failed = Some(tf!("la cámara «{}» no respondió", self.name));
                }
                Err(TryRecvError::Empty) => {}
            }
        } else if self.failed.is_none() && self.lost.load(Ordering::Relaxed) {
            self.fail(tf!("la cámara «{}» dejó de enviar imagen", self.name));
        } else if self.failed.is_some() && self.since.elapsed().as_secs() >= 3 {
            let failed = self.failed.take();
            let (link, name) = (self.link.clone(), self.name.clone());
            *self = Self::new(gpu, &link, &name, self.mode)?;
            // El aviso queda hasta que la cámara ande.
            self.failed = failed;
        }
        Ok(())
    }

    fn fail(&mut self, why: String) {
        if self.failed.as_ref() != Some(&why) {
            log::warn!("{why}");
        }
        (self.ready, self.failed, self.since) = (None, Some(why), std::time::Instant::now());
    }
}

impl VideoSource for CameraSource {
    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        self.check(gpu)?;
        let Some(f) = self.frame.lock().unwrap().take() else { return Ok(false) };
        if f.seq == self.seq {
            return Ok(false);
        }
        self.seq = f.seq;
        let (w, h) = (f.w, f.h);
        if self.target.as_ref().map(|t| (t.0.w, t.0.h)) != Some((w, h)) {
            let t = Target::new(gpu, w, h, true)?;
            let rtv = gfx::rtv(&gpu.device, &t.tex)?;
            self.target = Some((t, rtv));
        }
        let dev = &gpu.device;
        let ctx = &gpu.context;
        if self.planes_key != (w, h, Some(f.format)) {
            let srv = |fmt, pw, ph| -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
                let tex = gfx::texture(dev, pw, ph, fmt, D3D11_BIND_SHADER_RESOURCE, None)?;
                Ok((tex.clone(), gfx::srv(dev, &tex)?))
            };
            self.planes = match f.format {
                CamFormat::Nv12 => vec![srv(DXGI_FORMAT_R8_UNORM, w, h)?, srv(DXGI_FORMAT_R8G8_UNORM, w / 2, h / 2)?],
                CamFormat::Yuy2 => vec![srv(DXGI_FORMAT_R8G8B8A8_UNORM, w / 2, h)?],
                CamFormat::Rgb32 => Vec::new(),
            };
            self.planes_key = (w, h, Some(f.format));
        }
        let (target, rtv) = self.target.as_ref().unwrap();
        unsafe {
            match f.format {
                CamFormat::Rgb32 => ctx.UpdateSubresource(&target.tex, 0, None, f.data.as_ptr() as *const _, w * 4, 0),
                CamFormat::Nv12 | CamFormat::Yuy2 => {
                    if self.conv.is_none() {
                        self.conv = Some(YuvConv::new(dev)?);
                    }
                    let conv = self.conv.as_ref().unwrap();
                    let ps = if f.format == CamFormat::Nv12 {
                        let ysize = (w * h) as usize;
                        ctx.UpdateSubresource(&self.planes[0].0, 0, None, f.data.as_ptr() as *const _, w, 0);
                        ctx.UpdateSubresource(&self.planes[1].0, 0, None, f.data[ysize..].as_ptr() as *const _, w, 0);
                        &conv.nv12
                    } else {
                        ctx.UpdateSubresource(&self.planes[0].0, 0, None, f.data.as_ptr() as *const _, w * 2, 0);
                        &conv.yuy2
                    };
                    let views: Vec<Option<ID3D11ShaderResourceView>> = self.planes.iter().map(|p| Some(p.1.clone())).collect();
                    let _lock = gfx::GpuLock::new(dev);
                    ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                    ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
                    ctx.IASetInputLayout(None);
                    ctx.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    ctx.VSSetShader(&conv.vs, None);
                    ctx.PSSetShader(ps, None);
                    ctx.PSSetShaderResources(0, Some(&views));
                    ctx.OMSetBlendState(None, None, 0xffff_ffff);
                    ctx.RSSetState(None);
                    ctx.Draw(3, 0);
                    ctx.PSSetShaderResources(0, Some(&[None, None]));
                    ctx.OMSetRenderTargets(None, None);
                }
            }
        }
        // El búfer vuelve al hilo de la cámara para el próximo cuadro.
        *self.spare.lock().unwrap() = f.data;
        Ok(true)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        self.target.as_ref().map(|t| (&t.0.srv, t.0.w, t.0.h))
    }

    fn warning(&self) -> Option<&str> {
        self.failed.as_deref()
    }
}

// ---------- Imagen y color ----------

pub struct StaticSource {
    target: Target,
    opaque: bool,
}

impl StaticSource {
    fn image(gpu: &Gpu, path: &str) -> Result<Self> {
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let p: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
            let dec = wic
                .CreateDecoderFromFilename(PCWSTR(p.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
                .with_context(|| tf!("no se pudo abrir la imagen {}", path))?;
            let frame = dec.GetFrame(0)?;
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut w, mut h) = (0u32, 0u32);
            conv.GetSize(&mut w, &mut h)?;
            let mut px = vec![0u8; (w * h * 4) as usize];
            conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
            let tex = gfx::texture(&gpu.device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, Some((&px, w * 4)))?;
            Ok(Self { target: Target { srv: gfx::srv(&gpu.device, &tex)?, tex, w, h }, opaque: false })
        }
    }

    fn color(gpu: &Gpu, rgba: [u8; 4]) -> Result<Self> {
        let px = [rgba[2], rgba[1], rgba[0], rgba[3]];
        let tex = gfx::texture(&gpu.device, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, Some((&px, 4)))?;
        Ok(Self { target: Target { srv: gfx::srv(&gpu.device, &tex)?, tex, w: 1, h: 1 }, opaque: rgba[3] == 255 })
    }
}

impl VideoSource for StaticSource {
    fn update(&mut self, _gpu: &Gpu, _cursor: bool) -> Result<bool> {
        Ok(false)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        Some((&self.target.srv, self.target.w, self.target.h))
    }

    fn opaque(&self) -> bool {
        self.opaque
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Aunque recorrer las ventanas tarde, el hilo que dibuja no espera, y la lista que recibe es nueva.
    #[test]
    fn buscar_ventanas_no_frena_la_imagen() {
        SLOW_MS.store(700, Ordering::Relaxed);
        let asked = std::time::Instant::now();
        let source = Source::Window { exe: "no-existe.exe".into(), title: String::new(), cursor: false };
        let (mut worst, mut ticks) = (std::time::Duration::ZERO, 0);
        while !ready(&source, asked) {
            let t = std::time::Instant::now();
            let _ = ready(&source, asked);
            worst = worst.max(t.elapsed());
            ticks += 1;
            assert!(asked.elapsed() < std::time::Duration::from_secs(20), "la lista no llegó nunca");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        SLOW_MS.store(0, Ordering::Relaxed);
        assert!(ticks > 20 && worst < std::time::Duration::from_millis(100), "esperó {worst:?} en {ticks} vueltas");
        assert!(SCAN.lock().unwrap().list.as_ref().unwrap().0 >= asked);
        // Otra búsqueda no se conforma con la lista vieja.
        assert!(!ready(&source, std::time::Instant::now()));
        assert!(ready(&Source::Color { rgba: [0; 4] }, std::time::Instant::now()));
    }

    fn w(hwnd: isize, exe: &str, title: &str, class: &str, area: i64) -> WindowInfo {
        WindowInfo { hwnd, title: title.into(), exe: exe.into(), pid: 1, class: class.into(), area }
    }

    #[test]
    fn elige_la_ventana_del_juego() {
        let splash = w(1, "Juego.exe", "Inicio", "Splash", 150_000);
        let game = w(2, "juego.exe", "Juego", "UnrealWindow", 2_000_000);
        let other = w(3, "otro.exe", "Inicio", "X", 9_000_000);
        // Antes de abrir el juego: la elegida. Con la de inicio cerrada: la del juego.
        let list = [other.clone(), splash.clone()];
        assert_eq!(pick_window(&list, "juego.exe", "Inicio", 0).unwrap().hwnd, 1);
        let list = [other.clone(), w(4, "juego.exe", "Consola", "C", 100), game.clone()];
        assert_eq!(pick_window(&list, "juego.exe", "Inicio", 1).unwrap().hwnd, 2);
        // La que ya se capturaba manda aunque cambie el título o haya otra más grande.
        assert_eq!(pick_window(&list, "juego.exe", "Inicio", 4).unwrap().hwnd, 4);
        assert!(pick_window(&list, "nada.exe", "Inicio", 0).is_none());
        // Las dos a la vista: se pasa a la nueva, más grande y de otra clase.
        let list = [splash.clone(), game.clone(), other];
        assert_eq!(game_window(&list, 1, &[1]).unwrap().hwnd, 2);
        // Ya estaba abierta cuando se eligió la otra: se respeta la elección.
        assert!(game_window(&list, 1, &[1, 2]).is_none());
        // Dos ventanas de un navegador (misma clase), o una más chica: no se cambia.
        let list = [w(1, "chrome.exe", "a", "Chrome", 500), w(2, "chrome.exe", "b", "Chrome", 9000), w(3, "chrome.exe", "menú", "M", 100)];
        assert!(game_window(&list, 1, &[1]).is_none());
    }

    /// Necesita una ventana de python «Inicio» que se mueva en la pantalla WALD_PRUEBA_PANTALLA.
    #[test]
    fn no_se_toca_a_los_juegos_de_riot() {
        for e in ["VALORANT-Win64-Shipping.exe", "League of Legends.exe", "TFTClient-Win64-Shipping.exe"] {
            assert!(hands_off(e), "{e}");
        }
        assert!(!hands_off("Stardew Valley.exe") && !hands_off("StardewModdingAPI.exe"));
    }

    #[test]
    #[ignore]
    fn pantalla_completa_exclusiva() {
        crate::clock::init();
        let index: u32 = std::env::var("WALD_PRUEBA_PANTALLA").unwrap().parse().unwrap();
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
        let gpu = Gpu::new(0).unwrap();
        let mut s = WindowSource::new(&gpu, "python.exe", "Inicio", false, &list_windows()).unwrap();
        s.exclusive = Some(index);
        let t = std::time::Instant::now();
        let mut at = None;
        while t.elapsed().as_secs() < 8 {
            let _ = s.update(&gpu, false);
            if at.is_none() && s.full.as_ref().is_some_and(|f| f.active) {
                at = Some(t.elapsed());
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        println!("pasó a la pantalla a los {at:?}, tamaño {:?}", s.view().map(|v| (v.1, v.2)));
        assert!(at.is_some());
        assert!(s.view().unwrap().1 >= 1280);
        s.exclusive = None;
        for _ in 0..30 {
            let _ = s.update(&gpu, false);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        assert!(s.full.is_none(), "al traer imágenes vuelve a la ventana");
    }

    #[test]
    fn elige_el_formato_de_la_camara() {
        let n = |w, h, fps, raw| Native { w, h, fps, raw };
        // Una webcam común: sin comprimir solo da 10 cuadros en 720p.
        let list = [n(640, 480, 30, true), n(1280, 720, 10, true), n(640, 480, 60, false), n(1280, 720, 30, false), n(1280, 720, 60, false), n(1920, 1080, 30, false), n(3840, 2160, 30, false)];
        let pick = |w, h, fps| pick_mode(&list, CamMode { w, h, fps }).map(|i| (list[i].w, list[i].h, list[i].fps));
        assert_eq!(pick(0, 0, 0), Some((1280, 720, 30)));
        assert_eq!(pick(0, 0, 60), Some((1280, 720, 60)), "solo los cuadros");
        assert_eq!(pick(1920, 1080, 0), Some((1920, 1080, 30)), "solo el tamaño");
        assert_eq!(pick(640, 480, 60), Some((640, 480, 60)));
        assert_eq!(pick(1280, 720, 10), Some((1280, 720, 10)));
        // Lo que no tiene: lo más parecido.
        assert_eq!(pick(1280, 720, 50), Some((1280, 720, 60)));
        assert_eq!(pick(1920, 1080, 60), Some((1920, 1080, 30)));
        assert_eq!(pick_mode(&[], CamMode::default()), None);
        assert_eq!(pick_mode(&[n(1280, 720, 10, true)], CamMode::default()), None, "que decida la cámara");
        // A igualdad, sin comprimir.
        assert_eq!(pick_mode(&[n(1280, 720, 30, false), n(1280, 720, 30, true)], CamMode::default()), Some(1));
    }

    /// Una cámara ocupada o que no está no frena el dibujo: se abre en su propio hilo.
    #[test]
    #[ignore = "usa la placa de video"]
    fn la_camara_no_frena_la_escena() {
        let gpu = Gpu::new(0).unwrap();
        // Ocupada: otro la tiene y no la suelta.
        let turn = CamTurn::wait("ocupada", &AtomicBool::new(false)).unwrap();
        let t = std::time::Instant::now();
        let mut c = CameraSource::new(&gpu, "ocupada", "Prueba", CamMode::default()).unwrap();
        for _ in 0..30 {
            assert!(!c.update(&gpu, false).unwrap());
        }
        drop(c);
        assert!(t.elapsed().as_millis() < 100, "frenó {:?}", t.elapsed());
        drop(turn);
        // No existe: avisa y sigue probando, sin frenar.
        let mut c = CameraSource::new(&gpu, "no-existe", "Prueba", CamMode::default()).unwrap();
        let (start, mut worst) = (std::time::Instant::now(), std::time::Duration::ZERO);
        while c.warning().is_none() && start.elapsed().as_secs() < 9 {
            let t = std::time::Instant::now();
            c.update(&gpu, false).unwrap();
            worst = worst.max(t.elapsed());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(c.warning().is_some() && worst.as_millis() < 50, "{worst:?} {:?}", c.warning());
    }
}
