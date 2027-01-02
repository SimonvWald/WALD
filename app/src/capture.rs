//! Dispositivo de la GPU y compositor: las fuentes de la escena se dibujan sobre un lienzo,
//! que se convierte a NV12 para el encoder. El cuadro nunca sale de la GPU.

use crate::clock;
use crate::gfx::{self, Quad};
use anyhow::{Context, Result};
use crossbeam_channel::{Sender, TrySendError};
use std::mem::ManuallyDrop;
use crate::scene::{Scene, Source, BASE_H, BASE_W, VBASE_H, VBASE_W};
use crate::sources::{self, VideoSource};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

pub static FRAMES_SENT: AtomicU64 = AtomicU64::new(0);
pub static FRAMES_SKIPPED: AtomicU64 = AtomicU64::new(0);

/// Texturas para el encoder: se arranca con pocas y se agregan solo si las tiene todas ocupadas
/// (en 1080p son 3 MB de memoria de video cada una).
const POOL_MIN: usize = 4;
const POOL_MAX: usize = 8;

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub output: IDXGIOutput,
    pub luid: i64,
    pub name: String,
}

// Las interfaces D3D11 se usan desde varios hilos con SetMultithreadProtected activado.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

pub struct MonitorInfo {
    pub name: String,
    pub width: i32,
    pub height: i32,
    /// La pantalla principal de Windows (la de la barra de tareas).
    pub primary: bool,
}

/// Número de la pantalla principal (0 si no se puede saber).
pub fn primary_monitor() -> u32 {
    list_monitors().iter().position(|m| m.primary).unwrap_or(0) as u32
}

pub fn list_monitors() -> Vec<MonitorInfo> {
    let mut out = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if let Ok(d) = output.GetDesc() {
                    let r = d.DesktopCoordinates;
                    let name = String::from_utf16_lossy(&d.DeviceName).trim_end_matches('\0').trim_start_matches("\\\\.\\").to_string();
                    out.push(MonitorInfo { name, width: r.right - r.left, height: r.bottom - r.top, primary: r.left == 0 && r.top == 0 });
                }
                o += 1;
            }
            a += 1;
        }
    }
    out
}

impl Gpu {
    pub fn new(monitor: u32) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut index = 0u32;
            let mut found = None;
            let mut first = None;
            let mut a = 0;
            'adapters: while let Ok(adapter) = factory.EnumAdapters1(a) {
                let mut o = 0;
                while let Ok(output) = adapter.EnumOutputs(o) {
                    if index == monitor {
                        found = Some((adapter.clone(), output));
                        break 'adapters;
                    }
                    first.get_or_insert_with(|| (adapter.clone(), output));
                    index += 1;
                    o += 1;
                }
                a += 1;
            }
            // Si se desenchufó el monitor elegido, WALD abre igual con el primero.
            if found.is_none() && first.is_some() {
                log::warn!("no está el monitor {}: se usa el primero", monitor + 1);
            }
            let (adapter, output) = found.or(first).with_context(|| format!("no existe el monitor {monitor} (hay {index})"))?;
            let desc = adapter.GetDesc1()?;
            let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();
            let luid = ((desc.AdapterLuid.HighPart as i64) << 32) | desc.AdapterLuid.LowPart as i64;

            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("no se pudo crear el dispositivo D3D11")?;
            let device = device.unwrap();
            let context = context.unwrap();
            let mt: ID3D11Multithread = device.cast()?;
            let _ = mt.SetMultithreadProtected(true);
            raise_gpu_priority(&device);
            Ok(Self { device, context, output, luid, name })
        }
    }
}

/// Con un juego exigiendo la placa, Windows reparte la GPU por partes iguales y la captura y
/// el encoder quedan haciendo fila detrás del juego: el stream se traba aunque sobre potencia.
/// Igual que OBS, WALD le pide a Windows que sus tareas de GPU pasen primero (son cortas, así
/// que al juego casi no le cambia nada).
fn raise_gpu_priority(device: &ID3D11Device) {
    unsafe {
        if let Ok(dxgi) = device.cast::<IDXGIDevice>() {
            match dxgi.SetGPUThreadPriority(7) {
                Ok(()) => log::info!("prioridad de GPU del dispositivo: máxima"),
                Err(e) => log::info!("prioridad de GPU del dispositivo: sin cambios ({e})"),
            }
        }
        use windows::core::s;
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let Ok(gdi) = LoadLibraryA(s!("gdi32.dll")) else { return };
        let Some(f) = GetProcAddress(gdi, s!("D3DKMTSetProcessSchedulingPriorityClass")) else { return };
        type SetClass = unsafe extern "system" fn(windows::Win32::Foundation::HANDLE, i32) -> i32;
        let set: SetClass = std::mem::transmute(f);
        // 4 = alta. «Tiempo real» (5) no se pide más: le puede sacar la GPU a todo lo demás
        // (incluido el anticheat del juego), y «alta» alcanza para que el stream no se trabe.
        for (class, name) in [(4, "alta")] {
            let st = set(GetCurrentProcess(), class);
            if st >= 0 {
                log::info!("prioridad de GPU del proceso: {name}");
                return;
            }
        }
        log::info!("prioridad de GPU del proceso: normal (Windows no dejó subirla)");
    }
}

pub struct Frame {
    pub tex: ID3D11Texture2D,
    pub ts: i64,
}

unsafe impl Send for Frame {}

/// A dónde van los frames mientras se está en vivo.
pub struct VideoSink {
    pub tx: Sender<Frame>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Lo que comparten el compositor, la interfaz y el motor.
pub struct Shared {
    pub stop: AtomicBool,
    pub sink: Mutex<Option<VideoSink>>,
    /// Encoder del lienzo vertical (TikTok), si hay un destino vertical en vivo.
    pub vsink: Mutex<Option<VideoSink>>,
    /// Encoder del clip vertical: recorta el medio del lienzo horizontal (9:16), mientras la repetición está prendida.
    pub csink: Mutex<Option<VideoSink>>,
    /// Cámara virtual, si está prendida.
    pub vcam: Mutex<Option<crate::camara::Shared>>,
    /// Algún programa está mirando la cámara virtual.
    pub vcam_watched: AtomicBool,
    /// Mostrar el lienzo vertical en la vista previa.
    pub vertical: AtomicBool,
    pub vpreview: Mutex<Option<ID3D11ShaderResourceView>>,
    /// Duración del fundido al cambiar de escena (0 = corte directo).
    pub transition_ms: AtomicU32,
    /// Escena que se está mostrando (la interfaz la reemplaza cuando cambia algo).
    pub scene: Mutex<Arc<Scene>>,
    /// Dibujar el cursor en las capturas de pantalla.
    pub cursor: AtomicBool,
    /// Ritmo de la vista previa cuando no se está transmitiendo.
    pub idle_fps: AtomicU32,
    /// Lado corto del lienzo: 1080 o 720 (más liviano).
    pub side: AtomicU32,
    /// El lienzo, para la vista previa de la interfaz (lo lee directo, sin copia: los dos dibujan
    /// bajo el mismo candado).
    pub preview: Mutex<Option<ID3D11ShaderResourceView>>,
    /// Modo estudio: la escena que se está preparando. Se dibuja aparte y nunca sale de la ventana.
    pub prep: Mutex<Option<Arc<Scene>>>,
    /// Los lienzos de la preparación: horizontal y vertical.
    pub prep_views: Mutex<[Option<ID3D11ShaderResourceView>; 2]>,
    /// Lo preparado acaba de pasar al aire: se funde aunque sea la misma escena con cambios.
    pub take: AtomicBool,
    /// La ventana se ve. Si no se ve y no se transmite, no se captura ni se dibuja nada.
    pub watching: AtomicBool,
    /// Sube cada vez que el lienzo se vuelve a dibujar (si no subió, la vista previa sigue igual).
    pub drawn: AtomicU64,
    /// Tamaño nativo de cada fuente abierta (por clave) y el error si no se pudo abrir.
    pub sizes: Mutex<HashMap<String, (u32, u32)>>,
    pub errors: Mutex<HashMap<String, String>>,
    /// Cuadros compuestos (para medir los fps de la vista previa).
    pub frames: AtomicU64,
}

unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    pub fn new(scene: Scene) -> Self {
        Self {
            stop: AtomicBool::new(false),
            sink: Mutex::new(None),
            vsink: Mutex::new(None),
            csink: Mutex::new(None),
            vcam: Mutex::new(None),
            vcam_watched: AtomicBool::new(false),
            vertical: AtomicBool::new(false),
            vpreview: Mutex::new(None),
            transition_ms: AtomicU32::new(300),
            scene: Mutex::new(Arc::new(scene)),
            cursor: AtomicBool::new(true),
            idle_fps: AtomicU32::new(30),
            side: AtomicU32::new(BASE_H),
            preview: Mutex::new(None),
            prep: Mutex::new(None),
            prep_views: Mutex::new([None, None]),
            take: AtomicBool::new(false),
            watching: AtomicBool::new(true),
            drawn: AtomicU64::new(0),
            sizes: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            frames: AtomicU64::new(0),
        }
    }

    pub fn set_scene(&self, scene: &Scene) {
        *self.scene.lock().unwrap() = Arc::new(scene.clone());
    }

    /// La escena en preparación; None apaga el modo estudio.
    pub fn set_prep(&self, scene: Option<&Scene>) {
        *self.prep.lock().unwrap() = scene.map(|s| Arc::new(s.clone()));
    }
}

/// Escala y convierte BGRA → NV12 (BT.709, rango limitado) con el video processor de la GPU.
struct Scaler {
    key: (u32, u32, u32, u32, u32),
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    outputs: Vec<Nv12>,
    /// La última que se mandó: si el lienzo no cambió, se manda otra vez sin convertir.
    last: Option<usize>,
    vdev: ID3D11VideoDevice,
    en: ID3D11VideoProcessorEnumerator,
}

/// Una textura lista para el encoder, con las referencias que tiene cuando nadie más la usa.
struct Nv12 {
    tex: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
    refs: u32,
}

impl Scaler {
    /// `crop`: parte del lienzo que se usa [x, y, ancho, alto]; sin él, el lienzo entero.
    fn new(gpu: &Gpu, src: &ID3D11Texture2D, key: (u32, u32, u32, u32, u32), crop: Option<[u32; 4]>) -> Result<Self> {
        let (in_w, in_h, out_w, out_h, fps) = key;
        unsafe {
            let vdev: ID3D11VideoDevice = gpu.device.cast()?;
            let vctx: ID3D11VideoContext = gpu.context.cast()?;
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let cdesc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: rate,
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
            };
            let en = vdev.CreateVideoProcessorEnumerator(&cdesc)?;
            let vp = vdev.CreateVideoProcessor(&en, 0)?;

            let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                },
            };
            let mut input = None;
            vdev.CreateVideoProcessorInputView(src, &en, &ivd, Some(&mut input))?;

            // Mantiene la proporción del monitor con barras negras si hace falta.
            let (src_w, src_h) = match crop {
                Some([cx, cy, cw, ch]) => {
                    let r = RECT { left: cx as i32, top: cy as i32, right: (cx + cw) as i32, bottom: (cy + ch) as i32 };
                    vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&r));
                    (cw, ch)
                }
                None => (in_w, in_h),
            };
            let [x, y, dw, dh] = letterbox(src_w, src_h, out_w, out_h);
            let rect = RECT { left: x as i32 & !1, top: y as i32 & !1, right: (x + dw) as i32 & !1, bottom: (y + dh) as i32 & !1 };
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&rect));
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 { YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 16.0 / 255.0, Cb: 0.5, Cr: 0.5, A: 1.0 } },
            };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, true, &black);
            if let Ok(v1) = vctx.cast::<ID3D11VideoContext1>() {
                v1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                v1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            }
            let mut s = Self { key, vctx, vp, input: input.unwrap(), outputs: Vec::with_capacity(POOL_MAX), last: None, vdev, en };
            for _ in 0..POOL_MIN {
                s.grow(gpu)?;
            }
            Ok(s)
        }
    }

    /// Agrega una textura al pool.
    fn grow(&mut self, gpu: &Gpu) -> Result<()> {
        let (_, _, w, h, _) = self.key;
        let tex = gfx::texture(&gpu.device, w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER, None)
            .or_else(|_| gfx::texture(&gpu.device, w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET, None))?;
        let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut view = None;
        unsafe { self.vdev.CreateVideoProcessorOutputView(&tex, &self.en, &ovd, Some(&mut view))? };
        self.outputs.push(Nv12 { refs: gfx::refs(&tex), tex, view: view.unwrap() });
        Ok(())
    }

    /// La siguiente textura que el encoder ya soltó. Si las tiene todas, agrega una.
    fn free_slot(&mut self, gpu: &Gpu) -> usize {
        let n = self.outputs.len();
        let start = self.last.map_or(0, |l| l + 1);
        let free = (0..n).map(|k| (start + k) % n).find(|&i| Some(i) != self.last && gfx::refs(&self.outputs[i].tex) <= self.outputs[i].refs);
        match free {
            Some(i) => i,
            None if n < POOL_MAX && self.grow(gpu).is_ok() => n,
            None => start % n,
        }
    }

    /// Convierte el lienzo y devuelve la textura para el encoder. Si el lienzo no cambió desde la
    /// última vez, devuelve la misma de antes.
    fn convert(&mut self, gpu: &Gpu, changed: bool) -> Result<ID3D11Texture2D> {
        if let (false, Some(l)) = (changed, self.last) {
            return Ok(self.outputs[l].tex.clone());
        }
        let i = self.free_slot(gpu);
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        }];
        let r = unsafe { self.vctx.VideoProcessorBlt(&self.vp, &self.outputs[i].view, 0, &streams) };
        unsafe { ManuallyDrop::drop(&mut streams[0].pInputSurface) };
        r?;
        self.last = Some(i);
        Ok(self.outputs[i].tex.clone())
    }
}

/// Franja 9:16 del medio de un lienzo horizontal: [x, y, ancho, alto], con medidas pares.
pub fn center_crop_9x16(w: u32, h: u32) -> [u32; 4] {
    let cw = ((h * 9 + 8) / 16).min(w) & !1;
    [((w - cw) / 2) & !1, 0, cw, h]
}

/// Rectángulo [x, y, ancho, alto] que encaja `in` dentro de `out` manteniendo la proporción.
fn letterbox(in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> [f32; 4] {
    let scale = (out_w as f32 / in_w as f32).min(out_h as f32 / in_h as f32);
    let (dw, dh) = ((in_w as f32 * scale).round(), (in_h as f32 * scale).round());
    [((out_w as f32 - dw) / 2.0).round(), ((out_h as f32 - dh) / 2.0).round(), dw, dh]
}

// ---------- Compositor ----------

struct Open {
    src: Box<dyn VideoSource>,
    last_used: u64,
    /// Tamaño que ya se le informó a la interfaz.
    size: Option<(u32, u32)>,
    /// Ya se avisó el problema que cuenta la fuente.
    warned: bool,
    /// Está en la escena que ve la gente (si no, solo en la preparación).
    air: bool,
    /// Trajo algo nuevo en esta vuelta.
    fresh: bool,
}

/// La escena con las claves de sus fuentes ya armadas: armarlas cuesta (los textos y las alertas
/// pasan por JSON) y solo cambian cuando cambia la escena.
struct Plan {
    scene: Arc<Scene>,
    /// Elementos visibles, en el orden de la lista: su posición y la clave de su fuente.
    items: Vec<(usize, String)>,
}

impl Plan {
    fn new(scene: Arc<Scene>) -> Self {
        let items = scene.items.iter().enumerate().filter(|(_, i)| scene.shown(i)).map(|(n, i)| (n, i.source.key())).collect();
        Self { scene, items }
    }

    /// El plan de la preparación. Una cámara no puede dar dos formatos a la vez: mientras la misma
    /// esté al aire con otro, se usa la del aire.
    fn prep(scene: Arc<Scene>, air: &Plan) -> Self {
        let mut p = Self::new(scene);
        for (n, key) in &mut p.items {
            let Source::Camera { link, .. } = &p.scene.items[*n].source else { continue };
            let same = |(m, _): &&(usize, String)| matches!(&air.scene.items[*m].source, Source::Camera { link: l, .. } if l == link);
            if let Some((_, k)) = air.items.iter().find(same) {
                key.clone_from(k);
            }
        }
        p
    }

    fn has(&self, key: &str) -> bool {
        self.items.iter().any(|(_, k)| k == key)
    }
}

/// Los lienzos de la preparación del modo estudio. Existen solo mientras está prendido.
struct Prep {
    main: Canvas,
    vert: Option<Canvas>,
}

/// Cada cuánto se dibuja la preparación, como mucho: 30 veces por segundo, aunque el vivo vaya a 60.
const PREP_STEP: i64 = 10_000_000 / 30;

/// Un lienzo (horizontal o vertical) y su conversión a NV12.
struct Canvas {
    vertical: bool,
    /// Tamaño de la imagen. Las posiciones de la escena van siempre en 1920x1080 (o 1080x1920).
    w: u32,
    h: u32,
    base: (u32, u32),
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    /// Último cuadro de la escena anterior, para la transición. Existe solo mientras dura el
    /// fundido: son 8 MB de memoria de video que el resto del tiempo quedan para el juego.
    from: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    scaler: Option<Scaler>,
    /// Conversión del recorte vertical para el clip (solo el lienzo horizontal).
    cscaler: Option<Scaler>,
}

impl Canvas {
    /// `side`: el lado corto de la imagen, 1080 o 720 (más liviano).
    fn new(gpu: &Gpu, vertical: bool, side: u32) -> Result<(Self, ID3D11ShaderResourceView)> {
        let base = if vertical { (VBASE_W, VBASE_H) } else { (BASE_W, BASE_H) };
        let (w, h) = (base.0 * side / BASE_H, base.1 * side / BASE_H);
        let bind = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
        let tex = gfx::texture(&gpu.device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, bind, None)?;
        let rtv = gfx::rtv(&gpu.device, &tex)?;
        let srv = gfx::srv(&gpu.device, &tex)?;
        Ok((Self { vertical, w, h, base, tex, rtv, from: None, scaler: None, cscaler: None }, srv))
    }

    fn draw(&self, gpu: &Gpu, quad: &Quad, plan: &Plan, open: &HashMap<String, Open>, fade: Option<f32>) {
        unsafe { gpu.context.ClearRenderTargetView(&self.rtv, &[0.0, 0.0, 0.0, 1.0]) };
        for (n, key) in plan.items.iter().rev() {
            let item = &plan.scene.items[*n];
            let Some(o) = open.get(key) else { continue };
            let Some((srv, w, h)) = o.src.view() else { continue };
            let [x, y, iw, ih] = item.rect_in(self.vertical);
            let c = item.crop;
            let (w, h) = (w as f32, h as f32);
            let uv = [c[0] / w, c[1] / h, 1.0 - c[2] / w, 1.0 - c[3] / h];
            if uv[2] <= uv[0] || uv[3] <= uv[1] || iw.abs() < 1.0 || ih.abs() < 1.0 {
                continue;
            }
            let opaque = o.src.opaque();
            quad.premul.set(o.src.premultiplied());
            quad.look.set(if matches!(item.source, Source::Camera { .. }) { item.look.shader() } else { None });
            let key = if item.source.has_key() { item.look.chroma.map(|c| c.shader()) } else { None };
            quad.key.set(key);
            quad.draw_ex(&gpu.context, &self.rtv, self.base, (self.w, self.h), srv, [x, y, x + iw, y + ih], uv, !opaque || key.is_some(), opaque);
            quad.look.set(None);
            quad.key.set(None);
            // El puntero del mouse, encima de su pantalla y con la misma posición, escala y recorte.
            if let Some((srv, r)) = o.src.overlay() {
                if let Some((rect, cuv)) = overlay_rect(r, [w, h], uv, [x, y, iw, ih]) {
                    quad.premul.set(true);
                    quad.draw_ex(&gpu.context, &self.rtv, self.base, (self.w, self.h), srv, rect, cuv, true, false);
                }
            }
        }
        quad.premul.set(false);
        // Transición: la escena anterior se desvanece encima de la nueva.
        if let (Some(a), Some((_, from_srv))) = (fade, &self.from) {
            let full = [0.0, 0.0, self.base.0 as f32, self.base.1 as f32];
            quad.draw_alpha(&gpu.context, &self.rtv, self.base, (self.w, self.h), from_srv, full, [0.0, 0.0, 1.0, 1.0], true, true, a);
        }
    }

    /// Guarda el cuadro actual para fundirlo con la escena nueva (crea la textura si hace falta).
    fn keep_for_fade(&mut self, gpu: &Gpu) -> Result<()> {
        if self.from.is_none() {
            let t = gfx::texture(&gpu.device, self.w, self.h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, None)?;
            let srv = gfx::srv(&gpu.device, &t)?;
            self.from = Some((t, srv));
        }
        if let Some((t, _)) = &self.from {
            unsafe { gpu.context.CopyResource(t, &self.tex) };
        }
        Ok(())
    }

    /// Manda el cuadro al encoder de este lienzo, si hay uno.
    fn send(&mut self, gpu: &Gpu, sink: &Mutex<Option<VideoSink>>, ts: i64, primary: bool, changed: bool) -> Result<()> {
        feed(gpu, &self.tex, self.w, self.h, &mut self.scaler, None, sink, ts, primary, changed)
    }

    /// Manda el medio del lienzo (9:16) al encoder del clip vertical, si está prendido.
    fn send_clip(&mut self, gpu: &Gpu, sink: &Mutex<Option<VideoSink>>, ts: i64, changed: bool) -> Result<()> {
        let crop = center_crop_9x16(self.w, self.h);
        feed(gpu, &self.tex, self.w, self.h, &mut self.cscaler, Some(crop), sink, ts, false, changed)
    }
}

/// Dónde va en el lienzo algo que está en el rectángulo `r` (en píxeles) de una fuente de tamaño
/// `size`, de la que se ve la parte `uv` en `dst` ([x, y, ancho, alto], negativos si está espejada).
/// Devuelve el rectángulo en el lienzo y qué parte de la imagen chica entra; None si quedó afuera.
fn overlay_rect(r: [f32; 4], size: [f32; 2], uv: [f32; 4], dst: [f32; 4]) -> Option<([f32; 4], [f32; 4])> {
    let (mut rect, mut cuv) = ([0.0; 4], [0.0; 4]);
    for a in 0..2 {
        let (lo, hi) = (uv[a] * size[a], uv[a + 2] * size[a]);
        let (c0, c1) = (r[a].max(lo), r[a + 2].min(hi));
        if c1 <= c0 {
            return None;
        }
        let place = |v: f32| dst[a] + (v - lo) / (hi - lo) * dst[a + 2];
        (rect[a], rect[a + 2]) = (place(c0), place(c1));
        let len = r[a + 2] - r[a];
        (cuv[a], cuv[a + 2]) = ((c0 - r[a]) / len, (c1 - r[a]) / len);
    }
    Some((rect, cuv))
}

/// La salida a la cámara virtual. Existe solo mientras algún programa la mira.
struct CamOut {
    scaler: Scaler,
    /// Copia que puede leer el procesador. Se lee en la vuelta siguiente, para no frenar a la placa.
    staging: ID3D11Texture2D,
    pending: bool,
    changed: bool,
    sent: bool,
    due: i64,
}

impl CamOut {
    fn new(gpu: &Gpu, c: &Canvas) -> Result<Self> {
        let (w, h) = (crate::camara::W as u32, crate::camara::H as u32);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut staging))? };
        let scaler = Scaler::new(gpu, &c.tex, (c.w, c.h, w, h, crate::camara::FPS as u32), None)?;
        // Los programas leen las cámaras con la receta de color BT.601, aunque sean HD.
        if let Ok(v1) = scaler.vctx.cast::<ID3D11VideoContext1>() {
            unsafe { v1.VideoProcessorSetOutputColorSpace1(&scaler.vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601) };
        }
        Ok(Self { scaler, staging: staging.unwrap(), pending: false, changed: true, sent: false, due: 0 })
    }

    /// Hasta 30 cuadros por segundo. Si la escena no cambió, no se convierte ni se copia nada.
    fn send(&mut self, gpu: &Gpu, out: &crate::camara::Shared, ts: i64, changed: bool) -> Result<()> {
        const STEP: i64 = 10_000_000 / crate::camara::FPS;
        self.changed |= changed;
        // Con margen: a 30 fps justos, un cuadro que llega apenas antes no se saltea.
        if ts < self.due - STEP / 4 {
            return Ok(());
        }
        self.due = (self.due + STEP).max(ts);
        if self.pending {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if unsafe { gpu.context.Map(&self.staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)) }.is_err() {
                return Ok(()); // la placa todavía no terminó: se lee en la próxima
            }
            let (w, h, pitch) = (crate::camara::W, crate::camara::H, m.RowPitch as usize);
            let src = unsafe { std::slice::from_raw_parts(m.pData as *const u8, pitch * h * 3 / 2) };
            out.write(|d| {
                for (d, s) in d.chunks_exact_mut(w).zip(src.chunks(pitch)) {
                    d.copy_from_slice(&s[..w]);
                }
            });
            unsafe { gpu.context.Unmap(&self.staging, 0) };
            (self.pending, self.sent) = (false, true);
        } else if self.sent {
            out.beat();
        }
        if self.changed {
            let tex = self.scaler.convert(gpu, true)?;
            unsafe {
                gpu.context.CopyResource(&self.staging, &tex);
                gpu.context.Flush();
            }
            (self.pending, self.changed) = (true, false);
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn feed(gpu: &Gpu, src: &ID3D11Texture2D, w: u32, h: u32, slot: &mut Option<Scaler>, crop: Option<[u32; 4]>, sink: &Mutex<Option<VideoSink>>, ts: i64, primary: bool, changed: bool) -> Result<()> {
    {
        let mut sink = sink.lock().unwrap();
        let Some(s) = sink.as_ref() else {
            *slot = None;
            return Ok(());
        };
        let key = (w, h, s.width, s.height, s.fps);
        if slot.as_ref().map(|sc| sc.key) != Some(key) {
            *slot = Some(Scaler::new(gpu, src, key, crop)?);
        }
        let tex = slot.as_mut().unwrap().convert(gpu, changed)?;
        match s.tx.try_send(Frame { tex, ts }) {
            Ok(()) => {
                if primary {
                    FRAMES_SENT.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(TrySendError::Full(_)) => {
                if primary {
                    FRAMES_SKIPPED.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(TrySendError::Disconnected(_)) => *sink = None,
        }
        Ok(())
    }
}

/// Arma cada cuadro: las fuentes visibles de la escena, de abajo hacia arriba, sobre el lienzo
/// horizontal y, si hace falta, también sobre el vertical (cada uno con su propia distribución).
pub fn run(gpu: &Gpu, shared: &Shared) -> Result<()> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let quad = Quad::new(&gpu.device)?;
    let mut side = shared.side.load(Ordering::Relaxed);
    let (mut main, psrv) = Canvas::new(gpu, false, side)?;
    *shared.preview.lock().unwrap() = Some(psrv);
    let mut vert: Option<Canvas> = None;
    let mut open: HashMap<String, Open> = HashMap::new();
    let mut failed: HashMap<String, std::time::Instant> = HashMap::new();
    let mut tick: u64 = 0;
    let mut last_scene: Option<u64> = None;
    let mut fade_start: Option<std::time::Instant> = None;
    let mut plan = Plan::new(shared.scene.lock().unwrap().clone());
    let mut cam_out: Option<CamOut> = None;
    let mut prep_plan: Option<Plan> = None;
    let mut prep: Option<Prep> = None;
    let (mut prep_dirty, mut prep_due) = (true, 0i64);
    let mut asked: HashMap<String, std::time::Instant> = HashMap::new();
    // Hay que volver a dibujar aunque ninguna fuente traiga algo nuevo.
    let mut dirty = true;

    let mut next = clock::now_hns();
    while !shared.stop.load(Ordering::Relaxed) {
        let cam = shared.vcam.lock().unwrap().as_ref().is_some_and(|c| c.watched());
        shared.vcam_watched.store(cam, Ordering::Relaxed);
        let idle = || shared.idle_fps.load(Ordering::Relaxed).max(if cam { crate::camara::FPS as u32 } else { 1 });
        let fps = shared.sink.lock().unwrap().as_ref().map_or_else(idle, |s| s.fps.max(1));
        let interval = 10_000_000 / fps as i64;
        let wait = next - clock::now_hns();
        if wait > 0 {
            std::thread::sleep(std::time::Duration::from_nanos(wait as u64 * 100));
        }
        let now = clock::now_hns();
        tick += 1;
        {
            let scene = shared.scene.lock().unwrap();
            if !Arc::ptr_eq(&scene, &plan.scene) {
                let scene = scene.clone();
                plan = Plan::new(scene);
                dirty = true;
                prep_plan = None;
            }
        }
        match &*shared.prep.lock().unwrap() {
            None => prep_plan = None,
            Some(s) if prep_plan.as_ref().is_some_and(|p| Arc::ptr_eq(s, &p.scene)) => {}
            Some(s) => {
                prep_plan = Some(Plan::prep(s.clone(), &plan));
                prep_dirty = true;
            }
        }
        let cursor = shared.cursor.load(Ordering::Relaxed);

        // Cambió el tamaño del lienzo: se arma de nuevo con la misma escena.
        let want_side = shared.side.load(Ordering::Relaxed);
        if want_side != side {
            let (c, srv) = Canvas::new(gpu, false, want_side)?;
            *shared.preview.lock().unwrap() = Some(srv);
            *shared.vpreview.lock().unwrap() = None;
            (main, vert, cam_out, side) = (c, None, None, want_side);
            (last_scene, fade_start, dirty) = (None, None, true);
            prep = None;
        }

        // El lienzo vertical existe solo mientras se usa (vista previa o un destino vertical).
        let want_vert = shared.vertical.load(Ordering::Relaxed) || shared.vsink.lock().unwrap().is_some();
        if want_vert && vert.is_none() {
            let (c, srv) = Canvas::new(gpu, true, side)?;
            *shared.vpreview.lock().unwrap() = Some(srv);
            vert = Some(c);
            dirty = true;
        } else if !want_vert && vert.is_some() {
            *shared.vpreview.lock().unwrap() = None;
            vert = None;
        }

        if prep_plan.is_none() && prep.take().is_some() {
            *shared.prep_views.lock().unwrap() = [None, None];
        }
        let want_pvert = shared.vertical.load(Ordering::Relaxed);
        if prep_plan.is_some() && prep.as_ref().is_none_or(|p| p.vert.is_some() != want_pvert) && failed.get("").is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(3)) {
            // Sin memoria de video para la preparación, el vivo sigue igual.
            let canvases = || -> Result<_> { Ok((Canvas::new(gpu, false, side)?, if want_pvert { Some(Canvas::new(gpu, true, side)?) } else { None })) };
            match canvases() {
                Ok(((main, h), vert)) => {
                    let (vert, v) = vert.unzip();
                    *shared.prep_views.lock().unwrap() = [Some(h), v];
                    prep = Some(Prep { main, vert });
                    prep_dirty = true;
                }
                Err(e) => {
                    log::warn!("modo estudio: {e:#}");
                    failed.insert(String::new(), std::time::Instant::now());
                }
            }
        }

        // Nadie mira la ventana y no se transmite ni se graba: las capturas descansan (Windows deja
        // de copiar la pantalla para WALD) y no se dibuja nada.
        let rest = !cam
            && !shared.watching.load(Ordering::Relaxed)
            && [&shared.sink, &shared.vsink, &shared.csink].iter().all(|s| s.lock().unwrap().is_none());

        // Abre lo que falta (reintenta cada 3 s lo que falló) y actualiza cada fuente una vez.
        // Primero lo que está al aire. La preparación, solo mientras se ve la ventana.
        let shown = prep_plan.as_ref().filter(|_| shared.watching.load(Ordering::Relaxed));
        for (p, n, key) in std::iter::once(&plan).chain(shown).flat_map(|p| p.items.iter().map(move |(n, key)| (p, n, key))) {
            let item = &p.scene.items[*n];
            if !open.contains_key(key) {
                if failed.get(key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3)) {
                    continue;
                }
                // La misma cámara con otro formato: se suelta ya la anterior, si no la nueva la esperaría 5 s.
                if let Source::Camera { link, .. } = &item.source {
                    let (auto, other) = (format!("camara:{link}"), format!("camara:{link}:"));
                    open.retain(|k, o| o.last_used == tick || !(*k == auto || k.starts_with(&other)));
                }
                if !sources::ready(&item.source, *asked.entry(key.clone()).or_insert_with(std::time::Instant::now)) {
                    continue;
                }
                asked.remove(key);
                let t0 = std::time::Instant::now();
                let opened = sources::open(gpu, &item.source);
                if t0.elapsed().as_millis() > 150 {
                    log::warn!("«{}» tardó {} ms en abrir y frenó la imagen", item.source.kind_label(), t0.elapsed().as_millis());
                }
                match opened {
                    Ok(mut src) => {
                        failed.remove(key);
                        shared.errors.lock().unwrap().remove(key);
                        let air = plan.has(key);
                        if !air {
                            src.on_air(false);
                        }
                        open.insert(key.clone(), Open { src, last_used: 0, size: None, warned: false, air, fresh: false });
                        (dirty, prep_dirty) = (true, true);
                    }
                    Err(e) => {
                        // Se reintenta cada 3 s: se anota solo cuando cambia.
                        let why = format!("{e:#}");
                        if shared.errors.lock().unwrap().insert(key.clone(), why.clone()).as_ref() != Some(&why) {
                            log::warn!("{}: {why}", item.name);
                        }
                        failed.insert(key.clone(), std::time::Instant::now());
                        continue;
                    }
                }
            }
            let o = open.get_mut(key).unwrap();
            if o.last_used != tick {
                o.last_used = tick;
                o.fresh = false;
                let air = plan.has(key);
                if air != o.air {
                    o.air = air;
                    o.src.on_air(air);
                }
                if rest && o.src.rest() {
                    continue;
                }
                match o.src.update(gpu, cursor) {
                    Ok(changed) => o.fresh = changed,
                    Err(e) => log::debug!("{}: {e:#}", item.name),
                }
                let warning = o.src.warning();
                if warning.is_some() != o.warned {
                    o.warned = !o.warned;
                    let mut errors = shared.errors.lock().unwrap();
                    match warning {
                        Some(w) => drop(errors.insert(key.clone(), w.into())),
                        None => drop(errors.remove(key)),
                    }
                }
                let size = o.src.view().map(|(_, w, h)| (w, h));
                if size.is_some() && size != o.size {
                    o.size = size;
                    shared.sizes.lock().unwrap().insert(key.clone(), size.unwrap());
                }
            }
        }
        let fresh = |p: &Plan| p.items.iter().any(|(_, k)| open.get(k).is_some_and(|o| o.fresh && o.last_used == tick));
        dirty |= fresh(&plan);
        prep_dirty |= shown.is_some_and(fresh);
        // Cierra lo que no se usa hace más de 5 s (por ejemplo, la cámara de otra escena).
        let keep = (5 * fps) as u64;
        open.retain(|_, o| tick - o.last_used < keep);

        shared.frames.fetch_add(1, Ordering::Relaxed);
        if !cam {
            cam_out = None;
        }
        if rest {
            // Al volver se dibuja todo de nuevo, sin fundido.
            (dirty, prep_dirty) = (true, true);
            last_scene = None;
            fade_start = None;
            main.scaler = None;
            main.cscaler = None;
            if let Some(v) = &mut vert {
                v.scaler = None;
            }
        } else {
            let trans_ms = shared.transition_ms.load(Ordering::Relaxed);
            // Solo el dibujo va bajo el candado: abrir fuentes o crear recursos no frena a la interfaz ni al encoder.
            let gpu_lock = gfx::GpuLock::new(&gpu.device);
            let take = shared.take.swap(false, Ordering::Relaxed);
            if last_scene.is_some_and(|s| take || s != plan.scene.id) && trans_ms > 0 {
                // Cambió la escena: se guarda el último cuadro para fundirlo con la nueva.
                // Si no hay memoria para la copia, el cambio es directo (sin fundido).
                let ok = main.keep_for_fade(gpu).and_then(|_| vert.as_mut().map_or(Ok(()), |v| v.keep_for_fade(gpu)));
                match ok {
                    Ok(()) => fade_start = Some(std::time::Instant::now()),
                    Err(e) => log::warn!("fundido: {e:#}"),
                }
            }
            last_scene = Some(plan.scene.id);
            // Mientras dura el fundido se dibuja siempre, y una vez más al terminar.
            dirty |= fade_start.is_some();
            let fade = fade_start.and_then(|t| {
                let a = 1.0 - t.elapsed().as_secs_f32() * 1000.0 / trans_ms.max(1) as f32;
                (a > 0.0).then_some(a)
            });
            if fade.is_none() {
                fade_start = None;
                main.from = None;
                if let Some(v) = &mut vert {
                    v.from = None;
                }
            }
            if dirty {
                main.draw(gpu, &quad, &plan, &open, fade);
                if let Some(v) = &vert {
                    v.draw(gpu, &quad, &plan, &open, fade);
                }
                shared.drawn.fetch_add(1, Ordering::Relaxed);
            }
            main.send(gpu, &shared.sink, next, true, dirty)?;
            main.send_clip(gpu, &shared.csink, next, dirty)?;
            if let Some(v) = &mut vert {
                v.send(gpu, &shared.vsink, next, false, dirty)?;
            }
            if cam {
                if let Some(out) = shared.vcam.lock().unwrap().as_ref() {
                    if cam_out.is_none() {
                        cam_out = Some(CamOut::new(gpu, &main)?);
                    }
                    if let Some(c) = &mut cam_out {
                        c.send(gpu, out, next, dirty)?;
                    }
                }
            }
            // La preparación va después de mandar el cuadro del vivo, para no demorarlo.
            let mut drew = dirty;
            if let (true, Some(p), Some(c)) = (prep_dirty && now >= prep_due, shown, &prep) {
                c.main.draw(gpu, &quad, p, &open, None);
                if let Some(v) = &c.vert {
                    v.draw(gpu, &quad, p, &open, None);
                }
                // Con margen: un cuadro que llega apenas antes no se saltea.
                (prep_dirty, prep_due, drew) = (false, now + PREP_STEP * 3 / 4, true);
                shared.drawn.fetch_add(1, Ordering::Relaxed);
            }
            // Manda los comandos a la GPU ya: si no, el encoder espera el siguiente lote.
            if drew {
                unsafe { gpu.context.Flush() };
            }
            dirty = false;
            drop(gpu_lock);
        }

        next += interval;
        if now - next > interval * 4 {
            next = now + interval;
        }
    }
    *shared.preview.lock().unwrap() = None;
    *shared.vpreview.lock().unwrap() = None;
    *shared.prep_views.lock().unwrap() = [None, None];
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La preparación del modo estudio no le cambia el formato a una cámara que está al aire.
    #[test]
    fn preparar_no_toca_la_camara_al_aire() {
        use crate::scene::{CamMode, Item};
        let cam = |link: &str, fps: u32| Source::Camera { name: link.into(), link: link.into(), mode: CamMode { w: 1280, h: 720, fps } };
        let scene = |cams: &[Source]| {
            let mut s = Scene::new("s");
            s.items = cams.iter().map(|c| Item { id: 1, name: String::new(), source: c.clone(), visible: true, locked: false, folder: None, rect: [0.0; 4], crop: [0.0; 4], vrect: None, look: Default::default() }).collect();
            Arc::new(s)
        };
        let air = Plan::new(scene(&[cam("a", 30)]));
        let prep = Plan::prep(scene(&[cam("a", 60), cam("b", 60)]), &air);
        assert_eq!(prep.items[0].1, air.items[0].1, "la misma cámara va con el formato del aire");
        assert_eq!(prep.items[1].1, cam("b", 60).key());
        // Al pasarla al aire, manda el formato nuevo.
        assert_eq!(Plan::new(prep.scene.clone()).items[0].1, cam("a", 60).key());
    }

    /// En la escena, los ajustes de imagen cambian la cámara y nada más. Usa la placa de verdad.
    #[test]
    #[ignore]
    fn imagen_de_camara_en_la_escena() {
        use crate::scene::{CamLook, Item};
        let gpu = Gpu::new(0).unwrap();
        let (canvas, _) = Canvas::new(&gpu, false, BASE_H).unwrap();
        let quad = Quad::new(&gpu.device).unwrap();
        let half = |x: f32, source: Source| Item { id: 1, name: String::new(), source, visible: true, locked: false, folder: None, rect: [x, 0.0, 960.0, 1080.0], crop: [0.0; 4], vrect: None, look: CamLook { brightness: 50, saturation: -100, ..Default::default() } };
        let color = Source::Color { rgba: [150, 100, 60, 255] };
        let cam = Source::Camera { name: "c".into(), link: "x".into(), mode: Default::default() };
        let mut scene = Scene::new("s");
        scene.items = vec![half(0.0, cam.clone()), half(960.0, color.clone())];
        let open: HashMap<String, Open> = [&cam, &color].into_iter().map(|s| (s.key(), Open { src: sources::open(&gpu, &color).unwrap(), last_used: 0, size: None, warned: false, air: true, fresh: false })).collect();
        canvas.draw(&gpu, &quad, &Plan::new(Arc::new(scene)), &open, None);
        let px = |x: u32| unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            canvas.tex.GetDesc(&mut d);
            (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
            let mut st = None;
            gpu.device.CreateTexture2D(&d, None, Some(&mut st)).unwrap();
            let st = st.unwrap();
            gpu.context.CopyResource(&st, &canvas.tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let p = std::slice::from_raw_parts((m.pData as *const u8).add((m.RowPitch * 500 + x * 4) as usize), 3).to_vec();
            gpu.context.Unmap(&st, 0);
            p
        };
        let (c, o) = (px(400), px(1500));
        println!("cámara {c:?}, al lado {o:?}");
        assert_eq!(o, [60, 100, 150]);
        assert!(c[0].abs_diff(c[2]) <= 1 && c[1] > 130, "{c:?}");
    }

    /// En 720p la escena tiene que quedar igual que en 1080p, más chica: mismas posiciones.
    #[test]
    #[ignore]
    fn lienzo_chico_misma_escena() {
        use crate::scene::Item;
        let gpu = Gpu::new(0).unwrap();
        let quad = Quad::new(&gpu.device).unwrap();
        let color = |r: u8| Source::Color { rgba: [r, 100, 60, 255] };
        let item = |s: &Source, rect: [f32; 4]| Item { id: 1, name: String::new(), source: s.clone(), visible: true, locked: false, folder: None, rect, crop: [0.0; 4], vrect: None, look: Default::default() };
        let (a, b) = (color(200), color(20));
        let mut scene = Scene::new("s");
        scene.items = vec![item(&a, [1400.0, 770.0, 480.0, 270.0]), item(&b, [0.0, 0.0, 1920.0, 1080.0])];
        let open: HashMap<String, Open> = [&a, &b].into_iter().map(|s| (s.key(), Open { src: sources::open(&gpu, s).unwrap(), last_used: 0, size: None, warned: false, air: true, fresh: false })).collect();
        let plan = Plan::new(Arc::new(scene));
        for (vertical, side) in [(false, 1080), (false, 720), (true, 720)] {
            let (c, _) = Canvas::new(&gpu, vertical, side).unwrap();
            assert_eq!(c.w.min(c.h), side);
            c.draw(&gpu, &quad, &plan, &open, None);
            let red = |x: f32, y: f32| unsafe {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                c.tex.GetDesc(&mut d);
                (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
                let mut st = None;
                gpu.device.CreateTexture2D(&d, None, Some(&mut st)).unwrap();
                let st = st.unwrap();
                gpu.context.CopyResource(&st, &c.tex);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                gpu.context.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                let k = side as f32 / 1080.0;
                let p = *(m.pData as *const u8).add(m.RowPitch as usize * (y * k) as usize + (x * k) as usize * 4 + 2);
                gpu.context.Unmap(&st, 0);
                p
            };
            if !vertical {
                // Adentro y afuera de las cuatro puntas de la cámara.
                for (x, y) in [(1406.0, 776.0), (1874.0, 1034.0)] {
                    assert_eq!(red(x, y), 200, "{side} {x} {y}");
                }
                for (x, y) in [(1394.0, 900.0), (1886.0, 900.0), (1600.0, 764.0), (1600.0, 1046.0)] {
                    assert_eq!(red(x, y), 20, "{side} {x} {y}");
                }
            }
        }
    }

    /// El puntero tiene que caer en el mismo punto que cuando se dibujaba sobre la captura.
    #[test]
    fn puntero_en_su_lugar() {
        let full = [0.0, 0.0, 1.0, 1.0];
        // Pantalla 1920x1080 en un lienzo igual: mismo lugar y tamaño.
        let (r, uv) = overlay_rect([100.0, 50.0, 132.0, 82.0], [1920.0, 1080.0], full, [0.0, 0.0, 1920.0, 1080.0]).unwrap();
        assert_eq!((r, uv), ([100.0, 50.0, 132.0, 82.0], full));
        // Pantalla 2560x1440 achicada a la mitad y corrida.
        let (r, _) = overlay_rect([200.0, 100.0, 232.0, 132.0], [2560.0, 1440.0], full, [10.0, 20.0, 1280.0, 720.0]).unwrap();
        assert_eq!(r, [110.0, 70.0, 126.0, 86.0]);
        // Media salida por la izquierda: se dibuja solo la mitad que entra.
        let (r, uv) = overlay_rect([-16.0, 0.0, 16.0, 32.0], [1920.0, 1080.0], full, [0.0, 0.0, 1920.0, 1080.0]).unwrap();
        assert_eq!((r, uv), ([0.0, 0.0, 16.0, 32.0], [0.5, 0.0, 1.0, 1.0]));
        // Espejada: el puntero se espeja con ella.
        let (r, _) = overlay_rect([0.0, 0.0, 32.0, 32.0], [1920.0, 1080.0], full, [1920.0, 0.0, -1920.0, 1080.0]).unwrap();
        assert_eq!(r, [1920.0, 0.0, 1888.0, 32.0]);
        // En la parte recortada no se ve.
        assert!(overlay_rect([0.0, 0.0, 32.0, 32.0], [1920.0, 1080.0], [0.5, 0.0, 1.0, 1.0], [0.0, 0.0, 960.0, 1080.0]).is_none());
    }
}
