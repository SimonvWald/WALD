//! Fuente de navegador: muestra una página web (alertas de Streamlabs, StreamElements, Botrix…)
//! con fondo transparente. Usa WebView2, el motor de Edge que ya trae Windows 11, sin ventana
//! visible: la página se dibuja en un Visual de composición y se captura con
//! Windows.Graphics.Capture, que entrega los cuadros con su transparencia.
//! El sonido de la página sale por los parlantes y entra al stream con «Sonido del escritorio».
//! Solo se carga si una escena tiene una fuente de navegador.
use crate::capture::Gpu;
use crate::gfx;
use crate::sources::VideoSource;
use anyhow::{anyhow, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CoreWebView2EnvironmentOptions, CreateCoreWebView2CompositionControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler};
use windows::core::{w, Interface, HRESULT, HSTRING, IUnknown, PCWSTR};
use windows::Foundation::Numerics::Vector2;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::UI::Composition::Compositor;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Cargador oficial de WebView2 (Microsoft, redistribuible). Se escribe al lado de WALD la
/// primera vez que hace falta, así WALD sigue siendo un solo .exe.
const LOADER: &[u8] = include_bytes!("../assets/WebView2Loader.dll");

type CreateEnv = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut std::ffi::c_void, *mut std::ffi::c_void) -> HRESULT;

struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}

pub struct BrowserSource {
    rx: Receiver<Result<SendBox<Direct3D11CaptureFramePool>>>,
    pool: Option<Direct3D11CaptureFramePool>,
    tex: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32, u32)>,
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    failed: bool,
}

impl BrowserSource {
    pub fn new(gpu: &Gpu, url: &str, width: u32, height: u32) -> Result<Self> {
        let url = normalize(url)?;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let device = SendBox(gpu.device.clone());
        let st = stop.clone();
        let muted = Arc::new(AtomicBool::new(false));
        let mt = muted.clone();
        let thread = std::thread::Builder::new().name("navegador".into()).spawn(move || {
            let device = device;
            if let Err(e) = run(device.0, &url, width.clamp(64, 3840) as i32, height.clamp(64, 2160) as i32, &st, &mt, &tx) {
                log::warn!("navegador: {e:#}");
                let _ = tx.send(Err(e));
            }
        })?;
        Ok(Self { rx, pool: None, tex: None, stop, muted, thread: Some(thread), failed: false })
    }
}

impl BrowserSource {
    /// El hilo de la página duerme hasta que pasa algo: así atiende ya lo que se le pidió.
    fn wake(&self) {
        use std::os::windows::io::AsRawHandle;
        let Some(t) = &self.thread else { return };
        unsafe {
            let id = windows::Win32::System::Threading::GetThreadId(HANDLE(t.as_raw_handle()));
            let _ = PostThreadMessageW(id, WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
}

fn normalize(url: &str) -> Result<String> {
    let u = url.trim();
    if u.is_empty() {
        anyhow::bail!("{}", crate::i18n::tr("falta el link"));
    }
    Ok(if u.contains("://") { u.to_string() } else { format!("https://{u}") })
}

fn loader_path() -> Result<std::path::PathBuf> {
    let p = crate::config::app_dir().join("WebView2Loader.dll");
    if std::fs::metadata(&p).map(|m| m.len() as usize) .ok() != Some(LOADER.len()) {
        std::fs::write(&p, LOADER).context("no se pudo preparar WebView2Loader.dll")?;
    }
    Ok(p)
}

/// Lejos de cualquier monitor.
const OFFSCREEN: i32 = -32000;

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

fn run(
    device: ID3D11Device,
    url: &str,
    w: i32,
    h: i32,
    stop: &AtomicBool,
    muted: &AtomicBool,
    tx: &mpsc::Sender<Result<SendBox<Direct3D11CaptureFramePool>>>,
) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let opts = DispatcherQueueOptions { dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA };
        let _dq = CreateDispatcherQueueController(opts)?;
        let compositor = Compositor::new()?;
        let root = compositor.CreateContainerVisual()?;
        root.SetSize(Vector2 { X: w as f32, Y: h as f32 })?;

        // Ventana oculta: WebView2 la necesita para sus mensajes, pero nunca se muestra. Va fuera de la
        // pantalla porque WebView2 pone encima una propia, transparente, que se quedaba con los clics.
        let hinst = GetModuleHandleW(None)?;
        let class = w!("WaldNavegador");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("WALD navegador"), WS_POPUP, OFFSCREEN, OFFSCREEN, w, h, None, None, hinst, None)?;

        let lib = LoadLibraryW(&HSTRING::from(loader_path()?.as_os_str())).context("no se pudo cargar WebView2")?;
        let f = GetProcAddress(lib, windows::core::s!("CreateCoreWebView2EnvironmentWithOptions")).ok_or_else(|| anyhow!("WebView2Loader.dll incompleto"))?;
        let create: CreateEnv = std::mem::transmute(f);
        let data = HSTRING::from(crate::config::app_dir().join("navegador").as_os_str());

        // Las páginas de alertas tienen que poder sonar solas: sin esto el motor espera un clic que
        // nadie le puede hacer, y las alertas salen mudas.
        let options = CoreWebView2EnvironmentOptions::default();
        options.set_additional_browser_arguments("--autoplay-policy=no-user-gesture-required".into());
        options.set_target_compatible_browser_version("100.0.1185.36".into());
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let options_raw = options.as_raw();

        let (etx, erx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                let h: ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler = handler;
                create(PCWSTR::null(), PCWSTR(data.as_ptr()), options_raw, h.into_raw()).ok().map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |err, env| {
                err?;
                let _ = etx.send(env);
                Ok(())
            }),
        )
        .map_err(|e| anyhow!("no se pudo abrir WebView2 ({e:?}). ¿Está instalado el «Microsoft Edge WebView2 Runtime»?"))?;
        let env: ICoreWebView2Environment = erx.recv()?.ok_or_else(|| anyhow!("WebView2 no respondió"))?;
        let env3: ICoreWebView2Environment3 = env.cast()?;

        let (ctx_, crx) = mpsc::channel();
        CreateCoreWebView2CompositionControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| env3.CreateCoreWebView2CompositionController(hwnd, &handler).map_err(webview2_com::Error::WindowsError)),
            Box::new(move |err, c| {
                err?;
                let _ = ctx_.send(c);
                Ok(())
            }),
        )
        .map_err(|e| anyhow!("WebView2 no pudo crear la vista ({e:?})"))?;
        let comp: ICoreWebView2CompositionController = crx.recv()?.ok_or_else(|| anyhow!("WebView2 no respondió"))?;
        comp.SetRootVisualTarget(&root.cast::<IUnknown>()?)?;
        let ctl: ICoreWebView2Controller = comp.cast()?;
        // Con la ventana fuera de la pantalla, WebView2 tomaría la escala de otro monitor.
        if let Ok(c3) = ctl.cast::<ICoreWebView2Controller3>() {
            let _ = c3.SetShouldDetectMonitorScaleChanges(false);
            let _ = c3.SetRasterizationScale(windows::Win32::UI::HiDpi::GetDpiForSystem() as f64 / 96.0);
        }
        ctl.SetBounds(RECT { left: 0, top: 0, right: w, bottom: h })?;
        ctl.SetIsVisible(true)?;
        ctl.cast::<ICoreWebView2Controller2>()?.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 })?;
        let wv = ctl.CoreWebView2()?;
        if let Ok(s) = wv.Settings() {
            let _ = s.SetAreDefaultContextMenusEnabled(false);
            let _ = s.SetIsStatusBarEnabled(false);
        }
        // En la preparación del modo estudio la página no suena.
        let sound = wv.cast::<ICoreWebView2_8>().ok();
        let mut quiet = false;
        let mut hush = || {
            let want = muted.load(Ordering::Relaxed);
            if want != quiet {
                quiet = want;
                if let Some(s) = &sound {
                    let _ = s.SetIsMuted(want);
                }
            }
        };
        hush();
        wv.Navigate(&HSTRING::from(url))?;
        log::info!("navegador: abriendo {}", site_only(url));

        let dxgi: IDXGIDevice = device.cast()?;
        let d3d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
        let item = GraphicsCaptureItem::CreateFromVisual(&root)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, SizeInt32 { Width: w, Height: h })?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;
        let _ = tx.send(Ok(SendBox(pool)));

        while !stop.load(Ordering::Relaxed) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            hush();
            // Duerme hasta que la página mande algo (antes se despertaba 125 veces por segundo).
            MsgWaitForMultipleObjectsEx(None, 250, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
        let _ = session.Close();
        let _ = ctl.Close();
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

impl VideoSource for BrowserSource {
    fn on_air(&mut self, on: bool) {
        self.muted.store(!on, Ordering::Relaxed);
        self.wake();
    }

    fn update(&mut self, gpu: &Gpu, _cursor: bool) -> Result<bool> {
        if self.pool.is_none() && !self.failed {
            match self.rx.try_recv() {
                Ok(Ok(p)) => self.pool = Some(p.0),
                Ok(Err(e)) => {
                    self.failed = true;
                    return Err(e);
                }
                Err(_) => return Ok(false),
            }
        }
        let Some(pool) = &self.pool else { return Ok(false) };
        let Ok(frame) = pool.TryGetNextFrame() else { return Ok(false) };
        unsafe {
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let src: ID3D11Texture2D = access.GetInterface()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut desc);
            if self.tex.as_ref().map(|t| (t.2, t.3)) != Some((desc.Width, desc.Height)) {
                let tex = gfx::texture(&gpu.device, desc.Width, desc.Height, desc.Format, D3D11_BIND_SHADER_RESOURCE, None)?;
                let srv = gfx::srv(&gpu.device, &tex)?;
                self.tex = Some((tex, srv, desc.Width, desc.Height));
            }
            gpu.context.CopyResource(&self.tex.as_ref().unwrap().0, &src);
        }
        let _ = frame.Close();
        Ok(true)
    }

    fn view(&self) -> Option<(&ID3D11ShaderResourceView, u32, u32)> {
        self.tex.as_ref().map(|t| (&t.1, t.2, t.3))
    }

    fn opaque(&self) -> bool {
        false
    }

    fn premultiplied(&self) -> bool {
        true
    }
}

impl Drop for BrowserSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(p) = self.pool.take() {
            let _ = p.Close();
        }
        // Despierta al hilo para que termine ya.
        self.wake();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Solo el sitio: la ruta de Streamlabs, StreamElements y otros lleva la clave de las alertas.
fn site_only(url: &str) -> &str {
    match url.split_once("://") {
        Some(("http" | "https", rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            host.rsplit('@').next().unwrap_or(host)
        }
        _ => "archivo local",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn registro_sin_claves() {
        assert_eq!(super::site_only("https://streamlabs.com/alert-box/v3/CLAVE?x=1"), "streamlabs.com");
        assert_eq!(super::site_only("https://u:p@sitio.com?token=CLAVE"), "sitio.com");
        assert_eq!(super::site_only("file:///C:/a.html"), "archivo local");
    }
}
