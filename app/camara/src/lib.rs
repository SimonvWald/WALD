//! Cámara virtual de WALD. Es un filtro de DirectShow que Discord, Zoom, Chrome y otros programas
//! cargan como si fuera una cámara: lee la imagen que WALD deja en la memoria compartida. No toca la
//! red, el disco ni ningún otro programa.

mod comun;

use comun::{Shared, FPS, H, W};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_core::IUnknownImpl;
use windows::core::{implement, IUnknown, Interface, Result, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::DirectShow::*;
use windows::Win32::Media::KernelStreaming::{IKsPropertySet, IKsPropertySet_Impl};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Media::IReferenceClock;
use windows::Win32::System::Com::*;

/// La cámara de WALD (el mismo número está en `camara.rs` de WALD).
pub const CLSID_CAMERA: GUID = GUID::from_u128(0x7b1c5a52_3f0e_4d7a_9b64_57414c440001);

const FRAME_TIME: i64 = 10_000_000 / FPS;
const NAME: &str = "WALD";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- Formatos ----------

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Nv12,
    Yuy2,
}
const FORMATS: [Format; 2] = [Format::Nv12, Format::Yuy2];

impl Format {
    fn guid(self) -> GUID {
        match self {
            Format::Nv12 => MEDIASUBTYPE_NV12,
            Format::Yuy2 => MEDIASUBTYPE_YUY2,
        }
    }
    fn bits(self) -> u16 {
        match self {
            Format::Nv12 => 12,
            Format::Yuy2 => 16,
        }
    }
    fn size(self) -> usize {
        W * H * self.bits() as usize / 8
    }
}

fn header(f: Format) -> VIDEOINFOHEADER {
    let g = f.guid();
    VIDEOINFOHEADER {
        dwBitRate: (f.size() * 8) as u32 * FPS as u32,
        AvgTimePerFrame: FRAME_TIME,
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W as i32,
            biHeight: H as i32,
            biPlanes: 1,
            biBitCount: f.bits(),
            biCompression: g.data1, // el FOURCC es el principio del GUID
            biSizeImage: f.size() as u32,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Llena `mt` con el formato; su bloque queda en memoria de COM, que libera quien lo recibe.
unsafe fn fill_type(mt: *mut AM_MEDIA_TYPE, f: Format) -> Result<()> {
    let n = std::mem::size_of::<VIDEOINFOHEADER>();
    let p = CoTaskMemAlloc(n) as *mut VIDEOINFOHEADER;
    if p.is_null() {
        return Err(E_OUTOFMEMORY.into());
    }
    p.write(header(f));
    mt.write(AM_MEDIA_TYPE {
        majortype: MEDIATYPE_Video,
        subtype: f.guid(),
        bFixedSizeSamples: true.into(),
        bTemporalCompression: false.into(),
        lSampleSize: f.size() as u32,
        formattype: FORMAT_VideoInfo,
        pUnk: ManuallyDrop::new(None),
        cbFormat: n as u32,
        pbFormat: p as *mut u8,
    });
    Ok(())
}

unsafe fn new_type(f: Format) -> Result<*mut AM_MEDIA_TYPE> {
    let p = CoTaskMemAlloc(std::mem::size_of::<AM_MEDIA_TYPE>()) as *mut AM_MEDIA_TYPE;
    if p.is_null() {
        return Err(E_OUTOFMEMORY.into());
    }
    fill_type(p, f)?;
    Ok(p)
}

/// Un formato que vive mientras se lo ofrece a otro filtro.
struct Offer(AM_MEDIA_TYPE);
impl Offer {
    fn new(f: Format) -> Result<Self> {
        let mut mt = std::mem::MaybeUninit::uninit();
        unsafe {
            fill_type(mt.as_mut_ptr(), f)?;
            Ok(Self(mt.assume_init()))
        }
    }
}
impl Drop for Offer {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.pbFormat as *const _)) };
    }
}

/// El formato nuestro que corresponde a `mt`; los campos en cero valen para cualquiera.
unsafe fn matching(mt: *const AM_MEDIA_TYPE, f: Format) -> bool {
    let Some(mt) = mt.as_ref() else { return true };
    let any = GUID::zeroed();
    if (mt.majortype != any && mt.majortype != MEDIATYPE_Video) || (mt.subtype != any && mt.subtype != f.guid()) || (mt.formattype != any && mt.formattype != FORMAT_VideoInfo) {
        return false;
    }
    if mt.formattype == FORMAT_VideoInfo && !mt.pbFormat.is_null() && mt.cbFormat as usize >= std::mem::size_of::<VIDEOINFOHEADER>() {
        let v = (mt.pbFormat as *const VIDEOINFOHEADER).read_unaligned();
        return v.bmiHeader.biWidth == W as i32 && v.bmiHeader.biHeight.abs() == H as i32;
    }
    true
}

fn com_string(s: &str) -> Result<PWSTR> {
    let v: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let p = CoTaskMemAlloc(v.len() * 2) as *mut u16;
        if p.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        std::ptr::copy_nonoverlapping(v.as_ptr(), p, v.len());
        Ok(PWSTR(p))
    }
}

fn wide_name<const N: usize>(s: &str) -> [u16; N] {
    let mut a = [0u16; N];
    for (d, c) in a.iter_mut().take(N - 1).zip(s.encode_utf16()) {
        *d = c;
    }
    a
}

// ---------- Imagen ----------

/// Cartel para cuando WALD está cerrado o tiene la cámara apagada.
fn placeholder() -> Vec<u8> {
    let mut nv12 = vec![0u8; comun::FRAME];
    unsafe {
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: W as i32, biHeight: -(H as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp);
            let back = CreateSolidBrush(COLORREF(0x2a211d));
            FillRect(dc, &RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 }, back);
            let _ = DeleteObject(back);
            SetBkMode(dc, TRANSPARENT);
            for (text, size, weight, top, color) in [("WALD", 130, 800, 230, 0xffffffu32), ("Cámara virtual apagada", 44, 400, 390, 0xc8c0b8), ("Virtual camera is off", 30, 400, 455, 0x908880)] {
                let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
                let font = CreateFontW(-size, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 4, 0, PCWSTR(face.as_ptr()));
                let prev = SelectObject(dc, font);
                SetTextColor(dc, COLORREF(color));
                let mut t: Vec<u16> = text.encode_utf16().collect();
                let mut r = RECT { left: 0, top, right: W as i32, bottom: top + size * 2 };
                DrawTextW(dc, &mut t, &mut r, DT_CENTER | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(dc, prev);
                let _ = DeleteObject(font);
            }
            let _ = GdiFlush();
            let px = std::slice::from_raw_parts(bits as *const u8, W * H * 4);
            let (y, uv) = nv12.split_at_mut(W * H);
            for (d, p) in y.iter_mut().zip(px.chunks_exact(4)) {
                *d = (16 + (p[0] as i32 * 25 + p[1] as i32 * 129 + p[2] as i32 * 66) / 256) as u8;
            }
            for r in 0..H / 2 {
                for c in 0..W / 2 {
                    let p = &px[(r * 2 * W + c * 2) * 4..];
                    let (b, g, rr) = (p[0] as i32, p[1] as i32, p[2] as i32);
                    uv[r * W + c * 2] = (128 + (112 * b - 74 * g - 38 * rr) / 256) as u8;
                    uv[r * W + c * 2 + 1] = (128 + (112 * rr - 94 * g - 18 * b) / 256) as u8;
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp);
        }
        let _ = DeleteDC(dc);
    }
    nv12
}

fn to_yuy2(nv12: &[u8], out: &mut [u8]) {
    let (y, uv) = nv12.split_at(W * H);
    for r in 0..H {
        let (ly, luv) = (&y[r * W..][..W], &uv[r / 2 * W..][..W]);
        for ((d, a), c) in out[r * W * 2..][..W * 2].chunks_exact_mut(4).zip(ly.chunks_exact(2)).zip(luv.chunks_exact(2)) {
            d.copy_from_slice(&[a[0], c[0], a[1], c[1]]);
        }
    }
}

// ---------- Estado común del filtro y su salida ----------

const STOPPED: u8 = 0;
const PAUSED: u8 = 1;
const RUNNING: u8 = 2;

struct Link {
    to: IPin,
    input: IMemInputPin,
    alloc: IMemAllocator,
    format: Format,
}

struct State {
    state: AtomicU8,
    start: AtomicI64,
    clock: Mutex<Option<IReferenceClock>>,
    /// El grafo es dueño del filtro: se guarda sin contarlo, como pide DirectShow.
    graph: Mutex<usize>,
    name: Mutex<[u16; 128]>,
    /// El filtro, también sin contarlo (0 cuando ya no existe).
    filter: Mutex<usize>,
    link: Mutex<Option<Link>>,
    chosen: Mutex<Format>,
    quit: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}
unsafe impl Send for State {}
unsafe impl Sync for State {}

/// Las interfaces de DirectShow no tienen hilo propio: se pueden usar desde el que manda la imagen.
struct Pipe(IMemInputPin, IMemAllocator);
unsafe impl Send for Pipe {}

impl State {
    fn begin(self: &Arc<Self>) -> Result<()> {
        let mut t = lock(&self.thread);
        if t.is_some() {
            return Ok(());
        }
        let link = lock(&self.link);
        let Some(l) = link.as_ref() else { return Ok(()) };
        unsafe { l.alloc.Commit()? };
        self.quit.store(false, Ordering::Release);
        let (me, pipe, format) = (self.clone(), Pipe(l.input.clone(), l.alloc.clone()), l.format);
        *t = std::thread::Builder::new().name("camara-wald".into()).spawn(move || me.pump(pipe, format)).ok();
        Ok(())
    }

    fn end(&self) {
        self.quit.store(true, Ordering::Release);
        let t = lock(&self.thread).take();
        // Sin memoria reservada, el hilo no se queda esperando un lugar libre.
        if let Some(l) = lock(&self.link).as_ref() {
            let _ = unsafe { l.alloc.Decommit() };
        }
        if let Some(t) = t {
            let _ = t.join();
        }
    }

    fn pump(&self, pipe: Pipe, format: Format) {
        let Pipe(input, alloc) = pipe;
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let shared = Shared::open().ok();
        let off = placeholder();
        let mut frame = vec![0u8; comun::FRAME];
        let begin = Instant::now();
        const FRAME: Duration = Duration::from_nanos(FRAME_TIME as u64 * 100);
        let (mut due, mut seen) = (Duration::ZERO, 0u32);
        while !self.quit.load(Ordering::Acquire) {
            // Cada cuadro sale apenas WALD lo escribe. Si no hay uno nuevo (la escena está quieta o
            // WALD está cerrado), se repite el último y se mantiene el ritmo.
            let now = begin.elapsed();
            let count = shared.as_ref().map_or(0, |s| s.count());
            if count != seen && now + FRAME / 2 >= due {
                due = now + FRAME;
            } else if now >= due + FRAME / 4 {
                due = (due + FRAME).max(now);
            } else {
                std::thread::sleep(if now + FRAME / 2 < due { due - now - FRAME / 2 } else { Duration::from_millis(3) });
                continue;
            }
            seen = count;
            if self.state.load(Ordering::Acquire) != RUNNING {
                continue;
            }
            let live = shared.as_ref().is_some_and(|s| s.read(&mut frame));
            let img = if live { &frame } else { &off };
            unsafe {
                let mut s: Option<IMediaSample> = None;
                if alloc.GetBuffer(&mut s, None, None, 0).is_err() {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let Some(s) = s else { continue };
                let (Ok(p), size) = (s.GetPointer(), format.size()) else { continue };
                if p.is_null() || (s.GetSize() as usize) < size {
                    continue;
                }
                let out = std::slice::from_raw_parts_mut(p, size);
                match format {
                    Format::Nv12 => out.copy_from_slice(img),
                    Format::Yuy2 => to_yuy2(img, out),
                }
                let _ = s.SetActualDataLength(size as i32);
                let clock = lock(&self.clock).clone();
                let t = clock.and_then(|c| c.GetTime().ok()).map_or(begin.elapsed().as_nanos() as i64 / 100, |t| t - self.start.load(Ordering::Acquire)).max(0);
                let end = t + FRAME_TIME;
                let _ = s.SetTime(Some(&t), Some(&end));
                let _ = s.SetSyncPoint(true);
                let _ = input.Receive(&s);
            }
        }
        unsafe { CoUninitialize() };
    }
}

// ---------- Filtro ----------

#[implement(IBaseFilter)]
struct Camera {
    st: Arc<State>,
    pin: IPin,
}

fn new_camera() -> IBaseFilter {
    let st = Arc::new(State {
        state: AtomicU8::new(STOPPED),
        start: AtomicI64::new(0),
        clock: Mutex::new(None),
        graph: Mutex::new(0),
        name: Mutex::new(wide_name(NAME)),
        filter: Mutex::new(0),
        link: Mutex::new(None),
        chosen: Mutex::new(Format::Nv12),
        quit: AtomicBool::new(false),
        thread: Mutex::new(None),
    });
    let pin: IPin = Output { st: st.clone() }.into();
    let f: IBaseFilter = Camera { st: st.clone(), pin }.into();
    *lock(&st.filter) = f.as_raw() as usize;
    f
}

impl Drop for Camera {
    fn drop(&mut self) {
        *lock(&self.st.filter) = 0;
        self.st.end();
    }
}

impl IPersist_Impl for Camera_Impl {
    fn GetClassID(&self) -> Result<GUID> {
        Ok(CLSID_CAMERA)
    }
}

impl IMediaFilter_Impl for Camera_Impl {
    fn Stop(&self) -> Result<()> {
        self.st.state.store(STOPPED, Ordering::Release);
        self.st.end();
        Ok(())
    }
    fn Pause(&self) -> Result<()> {
        self.st.state.store(PAUSED, Ordering::Release);
        self.st.begin()
    }
    fn Run(&self, tstart: i64) -> Result<()> {
        self.st.start.store(tstart, Ordering::Release);
        self.st.begin()?;
        self.st.state.store(RUNNING, Ordering::Release);
        Ok(())
    }
    fn GetState(&self, _ms: u32) -> Result<FILTER_STATE> {
        Ok(FILTER_STATE(self.st.state.load(Ordering::Acquire) as i32))
    }
    fn SetSyncSource(&self, clock: Option<&IReferenceClock>) -> Result<()> {
        *lock(&self.st.clock) = clock.cloned();
        Ok(())
    }
    fn GetSyncSource(&self) -> Result<IReferenceClock> {
        lock(&self.st.clock).clone().ok_or_else(|| E_FAIL.into())
    }
}

impl IBaseFilter_Impl for Camera_Impl {
    fn EnumPins(&self) -> Result<IEnumPins> {
        Ok(Pins { pin: self.pin.clone(), at: Mutex::new(0) }.into())
    }
    fn FindPin(&self, id: &PCWSTR) -> Result<IPin> {
        if !id.is_null() && unsafe { id.to_string() }.is_ok_and(|s| s == NAME) {
            Ok(self.pin.clone())
        } else {
            Err(VFW_E_NOT_FOUND.into())
        }
    }
    fn QueryFilterInfo(&self, out: *mut FILTER_INFO) -> Result<()> {
        if out.is_null() {
            return Err(E_POINTER.into());
        }
        let raw = *lock(&self.st.graph) as *mut core::ffi::c_void;
        // Quien pregunta recibe el grafo ya contado y lo suelta después.
        let graph = unsafe { IFilterGraph::from_raw_borrowed(&raw) }.cloned();
        unsafe { out.write(FILTER_INFO { achName: *lock(&self.st.name), pGraph: ManuallyDrop::new(graph) }) };
        Ok(())
    }
    fn JoinFilterGraph(&self, graph: Option<&IFilterGraph>, name: &PCWSTR) -> Result<()> {
        *lock(&self.st.graph) = graph.map_or(0, |g| g.as_raw() as usize);
        if !name.is_null() {
            *lock(&self.st.name) = wide_name(&unsafe { name.to_string() }.unwrap_or_default());
        }
        Ok(())
    }
    fn QueryVendorInfo(&self) -> Result<PWSTR> {
        com_string(NAME)
    }
}

// ---------- Salida ----------

#[implement(IPin, IAMStreamConfig, IKsPropertySet)]
struct Output {
    st: Arc<State>,
}

impl Output_Impl {
    fn try_connect(&self, to: &IPin, f: Format) -> Result<()> {
        unsafe {
            let mt = Offer::new(f)?;
            let me: IPin = self.to_interface();
            to.ReceiveConnection(&me, &mt.0)?;
            let link = (|| {
                let input: IMemInputPin = to.cast()?;
                let mut last = E_FAIL.into();
                // Primero la memoria que ofrece el otro filtro; si no sirve, la de Windows.
                for own in [false, true] {
                    let alloc = if own { CoCreateInstance::<_, IMemAllocator>(&CLSID_MemoryAllocator, None, CLSCTX_INPROC_SERVER) } else { input.GetAllocator() };
                    let r = alloc.and_then(|a| {
                        let need = input.GetAllocatorRequirements().unwrap_or_default();
                        let p = ALLOCATOR_PROPERTIES { cBuffers: need.cBuffers.max(3), cbBuffer: need.cbBuffer.max(f.size() as i32), cbAlign: need.cbAlign.max(1), cbPrefix: need.cbPrefix.max(0) };
                        let got = a.SetProperties(&p)?;
                        if (got.cbBuffer as usize) < f.size() {
                            return Err(E_FAIL.into());
                        }
                        input.NotifyAllocator(&a, false)?;
                        Ok(a)
                    });
                    match r {
                        Ok(alloc) => return Ok(Link { to: to.clone(), input, alloc, format: f }),
                        Err(e) => last = e,
                    }
                }
                Err::<Link, windows::core::Error>(last)
            })();
            match link {
                Ok(l) => {
                    *lock(&self.st.link) = Some(l);
                    Ok(())
                }
                Err(e) => {
                    let _ = to.Disconnect();
                    Err(e)
                }
            }
        }
    }
}

impl IPin_Impl for Output_Impl {
    fn Connect(&self, to: Option<&IPin>, mt: *const AM_MEDIA_TYPE) -> Result<()> {
        let to = to.ok_or(E_POINTER)?;
        if lock(&self.st.link).is_some() {
            return Err(VFW_E_ALREADY_CONNECTED.into());
        }
        if self.st.state.load(Ordering::Acquire) != STOPPED {
            return Err(VFW_E_NOT_STOPPED.into());
        }
        let first = *lock(&self.st.chosen);
        for f in std::iter::once(first).chain(FORMATS.into_iter().filter(|f| *f != first)) {
            if unsafe { matching(mt, f) } && self.try_connect(to, f).is_ok() {
                return Ok(());
            }
        }
        Err(VFW_E_NO_ACCEPTABLE_TYPES.into())
    }
    fn ReceiveConnection(&self, _from: Option<&IPin>, _mt: *const AM_MEDIA_TYPE) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn Disconnect(&self) -> Result<()> {
        if self.st.state.load(Ordering::Acquire) != STOPPED {
            return Err(VFW_E_NOT_STOPPED.into());
        }
        *lock(&self.st.link) = None;
        Ok(())
    }
    fn ConnectedTo(&self) -> Result<IPin> {
        lock(&self.st.link).as_ref().map(|l| l.to.clone()).ok_or_else(|| VFW_E_NOT_CONNECTED.into())
    }
    fn ConnectionMediaType(&self, mt: *mut AM_MEDIA_TYPE) -> Result<()> {
        if mt.is_null() {
            return Err(E_POINTER.into());
        }
        match lock(&self.st.link).as_ref() {
            Some(l) => unsafe { fill_type(mt, l.format) },
            None => {
                unsafe { mt.write_bytes(0, 1) };
                Err(VFW_E_NOT_CONNECTED.into())
            }
        }
    }
    fn QueryPinInfo(&self, out: *mut PIN_INFO) -> Result<()> {
        if out.is_null() {
            return Err(E_POINTER.into());
        }
        let raw = *lock(&self.st.filter) as *mut core::ffi::c_void;
        let filter = unsafe { IBaseFilter::from_raw_borrowed(&raw) }.cloned();
        unsafe { out.write(PIN_INFO { pFilter: ManuallyDrop::new(filter), dir: PINDIR_OUTPUT, achName: wide_name(NAME) }) };
        Ok(())
    }
    fn QueryDirection(&self) -> Result<PIN_DIRECTION> {
        Ok(PINDIR_OUTPUT)
    }
    fn QueryId(&self) -> Result<PWSTR> {
        com_string(NAME)
    }
    fn QueryAccept(&self, mt: *const AM_MEDIA_TYPE) -> HRESULT {
        if !mt.is_null() && FORMATS.into_iter().any(|f| unsafe { matching(mt, f) }) {
            S_OK
        } else {
            S_FALSE
        }
    }
    fn EnumMediaTypes(&self) -> Result<IEnumMediaTypes> {
        Ok(Types { at: Mutex::new(0), first: *lock(&self.st.chosen) }.into())
    }
    fn QueryInternalConnections(&self, _pins: *mut Option<IPin>, _n: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EndOfStream(&self) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn BeginFlush(&self) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn EndFlush(&self) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn NewSegment(&self, _a: i64, _b: i64, _r: f64) -> Result<()> {
        Ok(())
    }
}

impl IAMStreamConfig_Impl for Output_Impl {
    fn SetFormat(&self, mt: *const AM_MEDIA_TYPE) -> Result<()> {
        if mt.is_null() {
            *lock(&self.st.chosen) = Format::Nv12;
            return Ok(());
        }
        let f = FORMATS.into_iter().find(|f| unsafe { matching(mt, *f) }).ok_or(VFW_E_INVALIDMEDIATYPE)?;
        if let Some(l) = lock(&self.st.link).as_ref() {
            // Ya conectada: solo se acepta el formato que está usando.
            return if l.format == f { Ok(()) } else { Err(VFW_E_ALREADY_CONNECTED.into()) };
        }
        *lock(&self.st.chosen) = f;
        Ok(())
    }
    fn GetFormat(&self) -> Result<*mut AM_MEDIA_TYPE> {
        let f = lock(&self.st.link).as_ref().map(|l| l.format).unwrap_or(*lock(&self.st.chosen));
        unsafe { new_type(f) }
    }
    fn GetNumberOfCapabilities(&self, n: *mut i32, size: *mut i32) -> Result<()> {
        if n.is_null() || size.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *n = FORMATS.len() as i32;
            *size = std::mem::size_of::<VIDEO_STREAM_CONFIG_CAPS>() as i32;
        }
        Ok(())
    }
    fn GetStreamCaps(&self, i: i32, mt: *mut *mut AM_MEDIA_TYPE, caps: *mut u8) -> Result<()> {
        if mt.is_null() || caps.is_null() {
            return Err(E_POINTER.into());
        }
        let f = *FORMATS.get(usize::try_from(i).unwrap_or(usize::MAX)).ok_or(E_INVALIDARG)?;
        let s = SIZE { cx: W as i32, cy: H as i32 };
        let rate = (f.size() * 8) as i32 * FPS as i32;
        unsafe {
            *mt = new_type(f)?;
            (caps as *mut VIDEO_STREAM_CONFIG_CAPS).write_unaligned(VIDEO_STREAM_CONFIG_CAPS {
                guid: FORMAT_VideoInfo,
                InputSize: s,
                MinCroppingSize: s,
                MaxCroppingSize: s,
                MinOutputSize: s,
                MaxOutputSize: s,
                MinFrameInterval: FRAME_TIME,
                MaxFrameInterval: FRAME_TIME,
                MinBitsPerSecond: rate,
                MaxBitsPerSecond: rate,
                ..Default::default()
            });
        }
        Ok(())
    }
}

/// Así los programas saben que es una cámara y no otra cosa.
impl IKsPropertySet_Impl for Output_Impl {
    fn Set(&self, _g: *const GUID, _id: u32, _a: *const core::ffi::c_void, _b: u32, _c: *const core::ffi::c_void, _d: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Get(&self, set: *const GUID, id: u32, _i: *const core::ffi::c_void, _n: u32, data: *mut core::ffi::c_void, size: u32, got: *mut u32) -> Result<()> {
        let n = std::mem::size_of::<GUID>() as u32;
        unsafe {
            if set.is_null() || *set != AMPROPSETID_Pin || id != 0 {
                return Err(HRESULT(0x8007_0490u32 as i32).into());
            }
            if !got.is_null() {
                *got = n;
            }
            if !data.is_null() {
                if size < n {
                    return Err(E_UNEXPECTED.into());
                }
                (data as *mut GUID).write_unaligned(PIN_CATEGORY_CAPTURE);
            }
        }
        Ok(())
    }
    fn QuerySupported(&self, set: *const GUID, id: u32) -> Result<u32> {
        if set.is_null() || unsafe { *set } != AMPROPSETID_Pin || id != 0 {
            return Err(HRESULT(0x8007_0490u32 as i32).into());
        }
        Ok(1)
    }
}

// ---------- Listas ----------

#[implement(IEnumPins)]
struct Pins {
    pin: IPin,
    at: Mutex<u32>,
}

impl IEnumPins_Impl for Pins_Impl {
    fn Next(&self, n: u32, out: *mut Option<IPin>, got: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mut at = lock(&self.at);
        let give = (n > 0 && *at == 0) as u32;
        unsafe {
            if give == 1 {
                out.write(Some(self.pin.clone()));
                *at = 1;
            }
            if !got.is_null() {
                *got = give;
            }
        }
        if give == n { S_OK } else { S_FALSE }
    }
    fn Skip(&self, n: u32) -> Result<()> {
        let mut at = lock(&self.at);
        *at = at.saturating_add(n);
        if *at > 1 { Err(S_FALSE.into()) } else { Ok(()) }
    }
    fn Reset(&self) -> Result<()> {
        *lock(&self.at) = 0;
        Ok(())
    }
    fn Clone(&self) -> Result<IEnumPins> {
        Ok(Pins { pin: self.pin.clone(), at: Mutex::new(*lock(&self.at)) }.into())
    }
}

#[implement(IEnumMediaTypes)]
struct Types {
    at: Mutex<usize>,
    first: Format,
}

impl IEnumMediaTypes_Impl for Types_Impl {
    fn Next(&self, n: u32, out: *mut *mut AM_MEDIA_TYPE, got: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mut at = lock(&self.at);
        let mut k = 0;
        while k < n && *at < FORMATS.len() {
            let f = if *at == 0 { self.first } else { FORMATS.into_iter().find(|f| *f != self.first).unwrap_or(self.first) };
            match unsafe { new_type(f) } {
                Ok(p) => unsafe { out.add(k as usize).write(p) },
                Err(e) => return e.code(),
            }
            *at += 1;
            k += 1;
        }
        if !got.is_null() {
            unsafe { *got = k };
        }
        if k == n { S_OK } else { S_FALSE }
    }
    fn Skip(&self, n: u32) -> Result<()> {
        let mut at = lock(&self.at);
        *at = at.saturating_add(n as usize);
        if *at > FORMATS.len() { Err(S_FALSE.into()) } else { Ok(()) }
    }
    fn Reset(&self) -> Result<()> {
        *lock(&self.at) = 0;
        Ok(())
    }
    fn Clone(&self) -> Result<IEnumMediaTypes> {
        Ok(Types { at: Mutex::new(*lock(&self.at)), first: self.first }.into())
    }
}

// ---------- Entrada de la DLL ----------

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Option<&IUnknown>, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        unsafe { new_camera().query(iid, out).ok() }
    }
    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// # Safety
/// La llama COM con punteros válidos.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const GUID, iid: *const GUID, out: *mut *mut core::ffi::c_void) -> HRESULT {
    if clsid.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = std::ptr::null_mut();
    if *clsid != CLSID_CAMERA {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f: IClassFactory = Factory.into();
    f.query(iid, out)
}

/// Se queda cargada hasta que el programa se cierre: descargarla con el hilo andando lo haría caer.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
