//! Aviso flotante «Clip guardado» que se ve aunque estés en el juego (ventana sin borde),
//! más un sonidito. Es una ventana común de Windows, siempre arriba, que no roba el foco,
//! no recibe clics y se cierra sola: no toca el juego.
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const W: i32 = 380;
const H: i32 = 74;
/// Distancia al borde de arriba cuando ya bajó.
const TOP: i32 = 28;
const SHOW_MS: f32 = 2800.0;
const IN_MS: f32 = 320.0;
const OUT_MS: f32 = 300.0;
const ALPHA: f32 = 240.0;

/// Aviso abierto ahora (para reemplazarlo si llega otro).
static CURRENT: AtomicIsize = AtomicIsize::new(0);

/// Muestra el aviso arriba al centro de la pantalla principal y hace sonar el «tic-tic».
pub fn clip_saved(title: &str, detail: &str, sound: bool) {
    if sound {
        unsafe {
            let _ = PlaySoundW(PCWSTR(clip_sound().as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
        }
    }
    let (title, detail) = (title.to_string(), detail.to_string());
    let _ = std::thread::Builder::new().name("aviso".into()).spawn(move || unsafe { show(&title, &detail) });
}

struct Texts {
    title: Vec<u16>,
    detail: Vec<u16>,
    start: std::time::Instant,
    x: i32,
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Pasa un poco del final y vuelve: da el efecto de «pop».
fn ease_out_back(t: f32) -> f32 {
    let (c1, c3) = (1.70158, 2.70158);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// Posición vertical, opacidad, escala de la tilde y parte de la barra que queda, según el tiempo.
fn frame_at(ms: f32) -> (i32, u8, f32, f32) {
    let (y, a) = if ms < IN_MS {
        let e = ease_out_cubic(ms / IN_MS);
        (-H as f32 + (TOP + H) as f32 * e, ALPHA * e)
    } else if ms > SHOW_MS - OUT_MS {
        let e = ease_out_cubic(((ms - (SHOW_MS - OUT_MS)) / OUT_MS).min(1.0));
        (TOP as f32 - 18.0 * e, ALPHA * (1.0 - e))
    } else {
        (TOP as f32, ALPHA)
    };
    let pop = if ms < 120.0 { 0.0 } else { ease_out_back(((ms - 120.0) / 380.0).min(1.0)) };
    let left = 1.0 - ((ms - IN_MS) / (SHOW_MS - OUT_MS - IN_MS)).clamp(0.0, 1.0);
    (y.round() as i32, a.clamp(0.0, 255.0) as u8, pop, left)
}

unsafe fn show(title: &str, detail: &str) {
    let old = CURRENT.swap(0, Ordering::SeqCst);
    if old != 0 {
        let _ = PostMessageW(HWND(old as _), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let class = w!("WaldAviso");
    let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: inst.into(), lpszClassName: class, hCursor: HCURSOR::default(), ..Default::default() };
    RegisterClassW(&wc);
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let x = (sw - W) / 2;
    let texts = Box::new(Texts {
        title: title.encode_utf16().collect(),
        detail: detail.encode_utf16().collect(),
        start: std::time::Instant::now(),
        x,
    });
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        class,
        w!("Clip guardado"),
        WS_POPUP,
        x,
        -H,
        W,
        H,
        None,
        None,
        inst,
        Some(Box::into_raw(texts) as *const _),
    ) else {
        return;
    };
    CURRENT.store(hwnd.0 as isize, Ordering::SeqCst);
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
    let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, 22, 22);
    SetWindowRgn(hwnd, rgn, true);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    // ~60 cuadros por segundo mientras dura la animación (es una ventanita chica: casi no gasta).
    SetTimer(hwnd, 1, 15, None);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    let _ = CURRENT.compare_exchange(hwnd.0 as isize, 0, Ordering::SeqCst, Ordering::SeqCst);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_TIMER => {
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Texts;
            let Some(t) = p.as_ref() else { return LRESULT(0) };
            let ms = t.start.elapsed().as_secs_f32() * 1000.0;
            if ms >= SHOW_MS {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            let (y, a, _, _) = frame_at(ms);
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, t.x, y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), a, LWA_ALPHA);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Texts;
            if !p.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(p));
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Texts;
            // Se dibuja en memoria y se copia de una: sin parpadeo.
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, W, H);
            let old = SelectObject(mem, bmp);
            paint(mem, p.as_ref());
            let _ = BitBlt(dc, 0, 0, W, H, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint(dc: HDC, texts: Option<&Texts>) {
    let rgb = |r: u8, g: u8, b: u8| COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16);
    let bg = CreateSolidBrush(rgb(20, 22, 30));
    FillRect(dc, &RECT { left: 0, top: 0, right: W, bottom: H }, bg);
    let _ = DeleteObject(bg);
    // Franja verde a la izquierda y el círculo con la tilde.
    let ms = texts.map_or(SHOW_MS, |t| t.start.elapsed().as_secs_f32() * 1000.0);
    let (_, _, pop, left) = frame_at(ms);
    let green = CreateSolidBrush(rgb(80, 215, 130));
    FillRect(dc, &RECT { left: 0, top: 0, right: 6, bottom: H }, green);
    // Barra de abajo que se achica: cuánto le queda al aviso.
    let bar = ((W - 6) as f32 * left) as i32;
    if bar > 0 {
        FillRect(dc, &RECT { left: 6, top: H - 3, right: 6 + bar, bottom: H }, green);
    }
    let old_b = SelectObject(dc, green);
    let pen = CreatePen(PS_NULL, 0, COLORREF(0));
    let old_p = SelectObject(dc, pen);
    // Círculo de la tilde que aparece con un «pop».
    let r = (18.0 * pop).round() as i32;
    if r > 0 {
        let _ = Ellipse(dc, 40 - r, 37 - r, 40 + r, 37 + r);
    }
    SelectObject(dc, old_p);
    SelectObject(dc, old_b);
    let _ = DeleteObject(pen);
    let _ = DeleteObject(green);
    SetBkMode(dc, TRANSPARENT);
    let font = |size: i32, weight: i32| CreateFontW(size, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Segoe UI"));
    // Tilde (cuando el círculo ya apareció)
    let f = font(if pop > 0.6 { 26 } else { 1 }, 800);
    let old = SelectObject(dc, f);
    SetTextColor(dc, rgb(14, 30, 20));
    let mut check: Vec<u16> = "✓".encode_utf16().collect();
    let mut r = RECT { left: 22, top: 19, right: 58, bottom: 55 };
    crate::media::draw_text(dc, &mut check, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    SelectObject(dc, old);
    let _ = DeleteObject(f);
    if let Some(t) = texts {
        let f = font(21, 700);
        let old = SelectObject(dc, f);
        SetTextColor(dc, rgb(245, 246, 250));
        let mut s = t.title.clone();
        let mut r = RECT { left: 72, top: 12, right: W - 14, bottom: 40 };
        crate::media::draw_text(dc, &mut s, &mut r, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        SelectObject(dc, old);
        let _ = DeleteObject(f);
        let f = font(15, 400);
        let old = SelectObject(dc, f);
        SetTextColor(dc, rgb(160, 166, 182));
        let mut s = t.detail.clone();
        let mut r = RECT { left: 72, top: 40, right: W - 14, bottom: 62 };
        crate::media::draw_text(dc, &mut s, &mut r, DT_LEFT | DT_SINGLELINE | DT_PATH_ELLIPSIS);
        SelectObject(dc, old);
        let _ = DeleteObject(f);
    }
}

/// «Tic-tic» corto y agudo, distinto al de las alertas (armado en memoria, sin archivos).
fn clip_sound() -> &'static [u8] {
    static WAV: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WAV.get_or_init(|| {
        let rate = 48_000u32;
        let len = rate as usize * 35 / 100;
        let mut pcm = Vec::with_capacity(len * 2);
        for i in 0..len {
            let t = i as f32 / rate as f32;
            let blip = |f: f32, start: f32| {
                if t < start {
                    0.0
                } else {
                    let tt = t - start;
                    (tt * f * std::f32::consts::TAU).sin() * (-tt * 22.0).exp() * (tt * 900.0).min(1.0)
                }
            };
            let v = 0.30 * (blip(1568.0, 0.0) + blip(2093.0, 0.085));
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
