//! Encoder H.264 por hardware (AMD AMF / NVIDIA NVENC / Intel QSV) vía Media Foundation.
//! Recibe texturas NV12 de la GPU directamente: no hay copias a memoria del sistema.
//!
//! Si la placa no tiene encoder (o ninguno arranca), se comprime con el procesador usando el
//! encoder H.264 que trae Windows. Gasta más, pero así WALD anda igual.

use crate::capture::{Frame, Gpu};
use crate::flv;
use crate::gfx;
use crate::output::{Hub, Kind, Packet};
use anyhow::{bail, Context, Result};
use crossbeam_channel::Receiver;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::core::VARIANT;

pub static FRAMES_ENCODED: AtomicU64 = AtomicU64::new(0);
pub static VIDEO_BYTES: AtomicU64 = AtomicU64::new(0);

/// Nombre del encoder cuando comprime el procesador.
pub const SOFT_NAME: &str = "Procesador";

/// Lo que hace falta para comprimir con el procesador: traer cada cuadro de la placa a la memoria.
struct Soft {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Copias en camino: la placa tarda en entregar cada una, así que se piden varias a la vez.
    slots: Vec<ID3D11Texture2D>,
    width: u32,
    height: u32,
}

/// Con 60 fps y 90 ms de demora hacen falta 6.
const SOFT_SLOTS: usize = 8;

/// Cómo se le pasan los cuadros: con eventos (la placa) o de a uno (el procesador).
enum Mode {
    Hard { events: IMFMediaEventGenerator, _manager: IMFDXGIDeviceManager },
    Soft(Soft),
}

pub struct VideoEncoder {
    mft: IMFTransform,
    mode: Mode,
    provides_samples: bool,
    out_size: u32,
    interval: i64,
    pub name: String,
    /// Solo el encoder principal (horizontal) cuenta para las estadísticas.
    pub primary: bool,
}

unsafe impl Send for VideoEncoder {}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

/// Pasa a un `Vec` la lista que devuelve Media Foundation y libera la memoria que reservó.
unsafe fn take_list(list: *mut Option<IMFActivate>, count: u32) -> Vec<IMFActivate> {
    if list.is_null() {
        return Vec::new();
    }
    let out = std::slice::from_raw_parts_mut(list, count as usize).iter_mut().filter_map(|i| i.take()).collect();
    CoTaskMemFree(Some(list as *const _));
    out
}

/// Encoders H.264 por hardware, en el orden en que conviene probarlos: primero los de la placa
/// que captura la pantalla y después el resto. En las PC con dos placas (o con restos de una
/// anterior) la lista general mezcla los de todas, y el primero puede no servir.
unsafe fn hardware_encoders(luid: i64) -> Result<Vec<(IMFActivate, String, bool)>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    let mut found = Vec::new();

    let own = (|| -> Result<Vec<IMFActivate>> {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.context("sin atributos")?;
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid.to_le_bytes())?;
        let (mut list, mut count) = (std::ptr::null_mut(), 0u32);
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &attrs, &mut list, &mut count)?;
        Ok(take_list(list, count))
    })();
    match own {
        Ok(l) => found.extend(l.into_iter().map(|a| (friendly_name(&a), a)).map(|(n, a)| (a, n, true))),
        Err(e) => log::warn!("no se pudo buscar el encoder de la placa: {e:#}"),
    }

    let (mut list, mut count) = (std::ptr::null_mut(), 0u32);
    let all = MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut count);
    match all {
        Ok(()) => found.extend(take_list(list, count).into_iter().map(|a| (friendly_name(&a), a)).map(|(n, a)| (a, n, false))),
        Err(e) if found.is_empty() => return Err(e).context("Windows no pudo listar los encoders de video"),
        Err(e) => log::warn!("lista general de encoders: {e}"),
    }
    if found.is_empty() {
        bail!("no se encontró un encoder H.264 por hardware (¿drivers de la GPU actualizados?)");
    }
    Ok(found)
}

unsafe fn friendly_name(a: &IMFActivate) -> String {
    let mut s = PWSTR::null();
    let mut len = 0u32;
    if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len).is_ok() && !s.is_null() {
        let name = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0 as *const _));
        name
    } else {
        "encoder H.264".into()
    }
}

/// Marca el video como BT.709 rango limitado (lo que produce el video processor),
/// así los reproductores muestran los colores correctos.
unsafe fn set_bt709(t: &IMFMediaType) -> Result<()> {
    t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
    t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
    t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
    t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    Ok(())
}

unsafe fn codec_set(codec: &ICodecAPI, api: &GUID, value: VARIANT) {
    if let Err(e) = codec.SetValue(api, &value) {
        log::debug!("el encoder no acepta la opción {api:?}: {e}");
    }
}

/// La mejor calidad con la que la placa va holgada, empezando por la elegida. `speed` prueba una y da sus fps.
fn pick_quality(wanted: u32, fps: u32, mut speed: impl FnMut(u32) -> Result<f32>) -> Result<u32> {
    let mut q = wanted;
    loop {
        if speed(q)? >= fps as f32 * ROOM || q == 0 {
            return Ok(q);
        }
        q = if q > 50 { 50 } else { 0 };
    }
}

impl VideoEncoder {
    /// `quality`: 0 = más rápido, 100 = mejor calidad (CODECAPI_AVEncCommonQualityVsSpeed).
    ///
    /// Prueba los encoders de a uno y se queda con el primero que arranca. Si ninguno puede,
    /// se comprime con el procesador (si `allow_soft`). Si tampoco, el error dice cuál falló y en qué paso.
    pub fn new(gpu: &Gpu, width: u32, height: u32, fps: u32, bitrate_kbps: u32, quality: u32, allow_soft: bool) -> Result<Self> {
        let mut first = None;
        // Para probar en una PC con encoder cómo anda en una que no tiene.
        let list = if std::env::var_os("WALD_SIN_ENCODER").is_some() {
            first = Some(anyhow::anyhow!("encoder de la placa apagado para probar"));
            Vec::new()
        } else {
            unsafe { hardware_encoders(gpu.luid) }.unwrap_or_else(|e| {
                first = Some(e);
                Vec::new()
            })
        };
        // La placa ocupada por otro programa abre bien y después no entrega nada: con otra entrada
        // de la misma lista pasa igual, así que no se vuelve a esperar.
        let mut stuck: Option<String> = None;
        for (activate, name, own) in list {
            if stuck.as_ref() == Some(&name) {
                continue;
            }
            match Self::open(gpu, &activate, &name, width, height, fps, bitrate_kbps, quality) {
                Ok(e) => return Ok(e),
                Err(e) => {
                    log::warn!("el encoder {name} (de la placa de la pantalla: {own}) no arrancó: {e:#}");
                    let _ = unsafe { activate.ShutdownObject() };
                    if e.is::<Stuck>() {
                        stuck = Some(name.clone());
                    }
                    first.get_or_insert(e.context(format!("{name} en {}", gpu.name)));
                }
            }
        }
        let first = first.context("no se encontró un encoder H.264 por hardware")?;
        if !allow_soft {
            return Err(first);
        }
        log::warn!("sin encoder de la placa ({first:#}): se comprime con el procesador");
        match Self::open_soft(gpu, width, height, fps, bitrate_kbps) {
            Ok(e) => Ok(e),
            Err(e) => {
                log::warn!("el procesador tampoco puede comprimir: {e:#}");
                Err(first)
            }
        }
    }

    /// El encoder H.264 de Windows, que usa el procesador. Va en su modo más liviano.
    fn open_soft(gpu: &Gpu, width: u32, height: u32, fps: u32, bitrate_kbps: u32) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER).context("Windows no trae el encoder H.264")?;
            let codec = mft.cast::<ICodecAPI>().ok();
            let bitrate = bitrate_kbps * 1000;
            if let Some(codec) = &codec {
                codec_set(codec, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                codec_set(codec, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
                codec_set(codec, &CODECAPI_AVEncCommonBufferSize, VARIANT::from(bitrate));
                codec_set(codec, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 2));
                codec_set(codec, &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
                codec_set(codec, &CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(0u32));
                codec_set(codec, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            }
            let kind = |sub: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                set_bt709(&t)?;
                Ok(t)
            };
            let out = kind(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
            mft.SetOutputType(0, &out, 0).context("el encoder de Windows no acepta la configuración de salida")?;
            mft.SetInputType(0, &kind(&MFVideoFormat_NV12)?, 0).context("el encoder de Windows no acepta la configuración de entrada")?;
            let info = mft.GetOutputStreamInfo(0)?;
            for m in [MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM] {
                mft.ProcessMessage(m, 0).context("el encoder de Windows no pudo empezar")?;
            }

            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut slots = Vec::new();
            for _ in 0..SOFT_SLOTS {
                let mut tex = None;
                gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)).context("no hay memoria para leer la imagen de la placa")?;
                slots.extend(tex);
            }
            Ok(Self {
                mft,
                mode: Mode::Soft(Soft { device: gpu.device.clone(), context: gpu.context.clone(), slots, width, height }),
                provides_samples: info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0,
                out_size: info.cbSize.max(1 << 20),
                interval: 10_000_000 / fps as i64,
                name: SOFT_NAME.into(),
                primary: true,
            })
        }
    }

    /// Abre un encoder de la placa y comprueba que de verdad comprima. Lo que se usa después es uno
    /// recién abierto, sin rastros de la prueba.
    #[allow(clippy::too_many_arguments)]
    fn open(gpu: &Gpu, activate: &IMFActivate, name: &str, width: u32, height: u32, fps: u32, bitrate_kbps: u32, quality: u32) -> Result<Self> {
        let start = |q| Self::start(gpu, activate, name, width, height, fps, bitrate_kbps, q);
        // Para probar cómo responde WALD si la placa se frena en el medio.
        if std::env::var_os("WALD_SIN_COMPROBAR").is_some() {
            return start(quality);
        }
        let at = Instant::now();
        let best = pick_quality(quality, fps, |q| {
            let speed = start(q)?.probe(gpu, width, height)?;
            unsafe { activate.ShutdownObject().context("el encoder no se pudo cerrar después de la prueba")? };
            log::debug!("{name}: {speed:.0} fps con calidad {q}");
            Ok(speed)
        })?;
        if best != quality {
            log::info!("{name}: la placa no llega con calidad {quality} a {width}x{height} {fps} fps, se usa {best}");
        }
        let e = start(best)?;
        log::debug!("{name}: probado en {} ms", at.elapsed().as_millis());
        Ok(e)
    }

    /// Comprime unos cuadros negros y los tira. Devuelve cuántos por segundo puede la placa.
    fn probe(mut self, gpu: &Gpu, width: u32, height: u32) -> Result<f32> {
        self.primary = false;
        let Mode::Hard { events, .. } = &self.mode else { return Ok(f32::MAX) };
        let nv12 = windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
        let tex = gfx::texture(&gpu.device, width, height, nv12, D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER, None)
            .or_else(|_| gfx::texture(&gpu.device, width, height, nv12, D3D11_BIND_RENDER_TARGET, None))?;
        let (hub, mut params) = (Hub::new(), None);
        let (mut at, mut ts) = (Instant::now(), 0);
        // El primero tarda por el arranque: se mide desde que sale.
        let (mut first, mut outs) = (None::<Instant>, 0);
        loop {
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    let kind = unsafe { ev.GetType()? };
                    if kind == METransformNeedInput.0 as u32 {
                        self.input(&Frame { tex: tex.clone(), ts })?;
                        ts += self.interval;
                    } else if kind == METransformHaveOutput.0 as u32 {
                        self.output(&mut params, &hub)?;
                        at = Instant::now();
                        let Some(first) = first else {
                            first = params.is_some().then_some(at);
                            continue;
                        };
                        outs += 1;
                        let took = at.duration_since(first).as_secs_f32();
                        if outs >= 24 || (outs >= 6 && took > 0.3) {
                            return Ok(outs as f32 / took.max(0.001));
                        }
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if at.elapsed() > PROBE_WAIT {
                        return Err(Stuck.into());
                    }
                    std::thread::sleep(Duration::from_micros(300));
                }
                Err(e) => return Err(e).context("el encoder falló al probarlo"),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start(gpu: &Gpu, activate: &IMFActivate, name: &str, width: u32, height: u32, fps: u32, bitrate_kbps: u32, quality: u32) -> Result<Self> {
        #[cfg(test)]
        if tests::FAIL.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
            Err(windows::core::Error::from(windows::Win32::Foundation::E_UNEXPECTED)).context("el encoder no se pudo abrir")?;
        }
        unsafe {
            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager).context("no se pudo preparar la placa de video")?;
            let manager = manager.unwrap();
            manager.ResetDevice(&gpu.device, token).context("la placa de video no responde")?;

            let mft: IMFTransform = activate.ActivateObject().context("el encoder no se pudo abrir")?;
            let attrs = mft.GetAttributes().context("el encoder no da sus opciones")?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).context("el encoder no se pudo desbloquear")?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .context("el encoder no acepta texturas de la GPU")?;

            let bitrate = bitrate_kbps * 1000;
            if let Ok(codec) = mft.cast::<ICodecAPI>() {
                codec_set(&codec, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                codec_set(&codec, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
                codec_set(&codec, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 2));
                codec_set(&codec, &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
                codec_set(&codec, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
                codec_set(&codec, &CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(quality.min(100)));
                // Buffer de 1 s: el bitrate se mantiene parejo, como piden Twitch y YouTube.
                codec_set(&codec, &CODECAPI_AVEncCommonBufferSize, VARIANT::from(bitrate));
            }

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_bt709(&out)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            if mft.SetOutputType(0, &out, 0).is_err() {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                mft.SetOutputType(0, &out, 0).context("el encoder no acepta la configuración de salida")?;
            }

            let mut i = 0;
            let input = loop {
                let t = mft.GetInputAvailableType(0, i).context("el encoder no acepta NV12")?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    break t;
                }
                i += 1;
            };
            input.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
            let _ = set_bt709(&input);
            mft.SetInputType(0, &input, 0).context("el encoder no acepta la configuración de entrada")?;

            let info = mft.GetOutputStreamInfo(0).context("el encoder no informa su salida")?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;

            for m in [MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM] {
                mft.ProcessMessage(m, 0).context("el encoder no pudo empezar")?;
            }

            let events: IMFMediaEventGenerator = mft.cast().context("el encoder no es asíncrono")?;
            Ok(Self {
                mft,
                mode: Mode::Hard { events, _manager: manager },
                provides_samples,
                out_size: info.cbSize.max(1 << 20),
                interval: 10_000_000 / fps as i64,
                name: name.to_string(),
                primary: true,
            })
        }
    }

    /// Bucle del encoder: pide frames cuando el hardware los necesita y publica lo codificado.
    pub fn run(self, frames: Receiver<Frame>, hub: Arc<Hub>) -> Result<()> {
        let mut params: Option<(Vec<u8>, Vec<u8>)> = None;
        let events = match &self.mode {
            Mode::Hard { events, .. } => events,
            Mode::Soft(s) => {
                let (mut busy, mut free) = (std::collections::VecDeque::<(usize, i64)>::new(), (0..s.slots.len()).collect::<Vec<_>>());
                let mut open = true;
                while open || !busy.is_empty() {
                    let wait = std::time::Duration::from_millis(2);
                    let frame = if !open || free.is_empty() {
                        std::thread::sleep(wait);
                        None
                    } else if busy.is_empty() {
                        let f = frames.recv().ok();
                        open = f.is_some();
                        f
                    } else {
                        match frames.recv_timeout(wait) {
                            Ok(f) => Some(f),
                            Err(e) => {
                                open = e == crossbeam_channel::RecvTimeoutError::Timeout;
                                None
                            }
                        }
                    };
                    if let Some(f) = frame {
                        let i = free.pop().unwrap();
                        s.copy(i, &f.tex);
                        busy.push_back((i, f.ts));
                    }
                    while let Some(&(i, ts)) = busy.front() {
                        let Some(sample) = s.read(i, ts, self.interval)? else { break };
                        busy.pop_front();
                        free.push(i);
                        unsafe { self.mft.ProcessInput(0, &sample, 0)? };
                        while self.output(&mut params, &hub)? {}
                    }
                }
                return Ok(());
            }
        };
        let watch = Watch::new(&self.mft, frames.clone());
        loop {
            let event = unsafe { events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }.map_err(|e| if watch.fired() { Stuck.into() } else { anyhow::Error::from(e) })?;
            let kind = unsafe { event.GetType()? };
            if kind == METransformNeedInput.0 as u32 {
                let Ok(frame) = frames.recv() else { break };
                self.input(&frame)?;
            } else if kind == METransformHaveOutput.0 as u32 {
                self.output(&mut params, &hub)?;
                watch.alive();
            }
        }
        drop(watch);
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
        Ok(())
    }

    fn input(&self, frame: &Frame) -> Result<()> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &frame.tex, 0, false)?;
            if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
                buffer.SetCurrentLength(b2.GetContiguousLength()?)?;
            }
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(frame.ts)?;
            sample.SetSampleDuration(self.interval)?;
            self.mft.ProcessInput(0, &sample, 0)?;
        }
        Ok(())
    }

    /// Saca un cuadro comprimido y lo publica. `false`: todavía no hay ninguno.
    fn output(&self, params: &mut Option<(Vec<u8>, Vec<u8>)>, hub: &Hub) -> Result<bool> {
        let (data, ts, mut key) = unsafe {
            let own = if self.provides_samples {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                Some(s)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(own),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.mft.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            drop(ManuallyDrop::take(&mut out[0].pEvents));
            if let Err(e) = r {
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    return Ok(true);
                }
                if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                    return Ok(false);
                }
                return Err(e.into());
            }
            let sample = sample.context("el encoder no devolvió datos")?;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
            buffer.Unlock()?;
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            (data, sample.GetSampleTime()?, key)
        };

        let nals = flv::split_annexb(&data);
        let mut sps = None;
        let mut pps = None;
        for nal in &nals {
            match flv::nal_type(nal) {
                7 => sps = Some(nal.to_vec()),
                8 => pps = Some(nal.to_vec()),
                5 => key = true,
                _ => {}
            }
        }
        if let (Some(sps), Some(pps)) = (sps, pps) {
            if params.as_ref() != Some(&(sps.clone(), pps.clone())) && sps.len() >= 4 {
                hub.publish(Packet { kind: Kind::VideoSeq, ts_ms: (ts / 10_000) as u32, body: flv::avc_seq_header(&sps, &pps) });
                *params = Some((sps, pps));
            }
        }
        if params.is_none() {
            return Ok(true); // todavía no hay SPS/PPS: no se puede decodificar
        }
        if self.primary {
            FRAMES_ENCODED.fetch_add(1, Ordering::Relaxed);
            VIDEO_BYTES.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
        hub.publish(Packet { kind: Kind::Video { key }, ts_ms: (ts / 10_000) as u32, body: flv::avc_frame(&nals, key) });
        Ok(true)
    }
}

/// La placa abrió el encoder pero no entrega video.
#[derive(Debug)]
struct Stuck;

impl std::fmt::Display for Stuck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("la placa no entrega video (puede que otro programa la esté usando para grabar o transmitir)")
    }
}
impl std::error::Error for Stuck {}

/// Cuánto se espera el primer cuadro al abrir. Con la placa libre sale en menos de una décima.
const PROBE_WAIT: Duration = Duration::from_secs(3);
/// Segundos seguidos sin que salga nada, habiendo cuadros para comprimir.
const STALL_SECS: u32 = 6;
/// La placa tiene que poder con algo más de lo que se le pide. Una RX 580 en calidad alta da unos 45 fps
/// a 1080p: grababa a 38 en vez de 60. En la equilibrada da unos 72 y alcanza también para el clip vertical.
const ROOM: f32 = 1.15;

/// Cierra el encoder si deja de entregar video. Sin esto, el hilo que lo atiende quedaría
/// esperando para siempre, y WALD no se podría cerrar.
struct Watch {
    outputs: Arc<AtomicU64>,
    fired: Arc<AtomicBool>,
    _done: crossbeam_channel::Sender<()>,
}

impl Watch {
    fn new(mft: &IMFTransform, frames: Receiver<Frame>) -> Self {
        struct Handle(Option<IMFShutdown>);
        unsafe impl Send for Handle {}
        let handle = Handle(mft.cast().ok());
        let (outputs, fired) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let (done, wait) = crossbeam_channel::bounded(1);
        let (o, f) = (outputs.clone(), fired.clone());
        let _ = std::thread::Builder::new().name("vigia-encoder".into()).spawn(move || {
            let handle = handle;
            let (mut seen, mut still) = (0, 0);
            // Cuenta segundos de a uno, y no la hora: si la PC se suspende, ese rato no cuenta.
            while wait.recv_timeout(Duration::from_secs(1)) == Err(crossbeam_channel::RecvTimeoutError::Timeout) {
                let n = o.load(Ordering::Relaxed);
                // Sin cuadros esperando no es culpa de la placa, salvo que ya no vayan a llegar más.
                let waiting = !frames.is_empty() || matches!(frames.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected));
                still = if n == seen && waiting { still + 1 } else { 0 };
                seen = n;
                if still >= STALL_SECS {
                    f.store(true, Ordering::SeqCst);
                    if let Some(s) = &handle.0 {
                        let _ = unsafe { s.Shutdown() };
                    }
                    return;
                }
            }
        });
        Self { outputs, fired, _done: done }
    }

    fn alive(&self) {
        self.outputs.fetch_add(1, Ordering::Relaxed);
    }

    fn fired(&self) -> bool {
        self.fired.load(Ordering::SeqCst)
    }
}

impl Soft {
    /// Le pide a la placa que copie el cuadro a una de las texturas que se pueden leer.
    fn copy(&self, slot: usize, tex: &ID3D11Texture2D) {
        let _lock = gfx::GpuLock::new(&self.device);
        unsafe {
            self.context.CopyResource(&self.slots[slot], tex);
            self.context.Flush();
        }
    }

    /// El cuadro copiado, listo para comprimir. `None`: la placa todavía no terminó.
    fn read(&self, slot: usize, ts: i64, interval: i64) -> Result<Option<IMFSample>> {
        unsafe {
            let staging = &self.slots[slot];
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            match self.context.Map(staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut map)) {
                Ok(()) => {}
                Err(e) if e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                Err(e) => return Err(e).context("no se pudo leer la imagen de la placa"),
            }
            let (w, h, pitch) = (self.width as usize, self.height as usize, map.RowPitch as usize);
            let len = w * h * 3 / 2;
            let sample = (|| -> Result<IMFSample> {
                let buffer = MFCreateMemoryBuffer(len as u32)?;
                let mut dst = std::ptr::null_mut();
                buffer.Lock(&mut dst, None, None)?;
                // NV12: h filas de brillo y, enseguida, h/2 de color.
                for y in 0..h * 3 / 2 {
                    std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * pitch), dst.add(y * w), w);
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(len as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(ts)?;
                sample.SetSampleDuration(interval)?;
                Ok(sample)
            })();
            self.context.Unmap(staging, 0);
            sample.map(Some)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    /// Cuántos encoders seguidos tienen que fallar al abrirse.
    pub static FAIL: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn baja_la_calidad_si_la_placa_no_llega() {
        // Cuadros por segundo que puede cada calidad en una placa vieja y en una nueva.
        let old = |q: u32| Ok(if q > 50 { 45.0 } else { 72.0 });
        assert_eq!(pick_quality(100, 60, old).unwrap(), 50);
        assert_eq!(pick_quality(100, 60, |_| Ok(48.0)).unwrap(), 0);
        assert_eq!(pick_quality(100, 30, old).unwrap(), 100);
        assert_eq!(pick_quality(100, 60, |_| Ok(400.0)).unwrap(), 100);
        assert_eq!(pick_quality(50, 60, old).unwrap(), 50);
        // La más rápida también se prueba, pero se usa igual.
        assert_eq!(pick_quality(0, 60, |_| Ok(10.0)).unwrap(), 0);
        assert!(pick_quality(0, 60, |_| Err(Stuck.into())).is_err());
    }

    /// Necesita una placa con encoder: `cargo test --release encoder_que_falla -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn encoder_que_falla_pasa_al_siguiente() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        }
        let gpu = Gpu::new(crate::capture::primary_monitor()).unwrap();
        let list = unsafe { hardware_encoders(gpu.luid).unwrap() };
        for (_, n, own) in &list {
            println!("{n}: de la placa de la pantalla = {own}");
        }
        assert!(list[0].2, "el primero tiene que ser de la placa de la pantalla");
        let open = || VideoEncoder::new(&gpu, 1280, 720, 30, 2500, 50, false);
        open().expect("sin fallas");
        FAIL.store(1, Ordering::SeqCst);
        open().expect("si el primero falla, tiene que servir el segundo");
        FAIL.store(usize::MAX, Ordering::SeqCst);
        let e = format!("{:#}", open().err().expect("si fallan todos, avisa"));
        FAIL.store(0, Ordering::SeqCst);
        println!("mensaje: {e}");
        assert!(e.contains("no se pudo abrir") && e.contains("0x8000FFFF"));
        // Y si se permite, sigue con el procesador.
        FAIL.store(usize::MAX, Ordering::SeqCst);
        let e = VideoEncoder::new(&gpu, 1280, 720, 30, 2500, 50, true).expect("tiene que seguir con el procesador");
        FAIL.store(0, Ordering::SeqCst);
        assert_eq!(e.name, SOFT_NAME);
    }
}
