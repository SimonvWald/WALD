//! Audio: micrófono, sonido del escritorio y el sonido de aplicaciones sueltas (WASAPI),
//! cada uno con su volumen, mezclados y codificados a AAC.

use crate::clock;
use crate::flv;
use crate::output::{Hub, Kind, Packet};
use crate::scene::{AudioKind, AudioSource};
use crate::sources::exe_of_pid;
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, VecDeque};
use std::mem::ManuallyDrop;
use std::io::{Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, HRESULT, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

const RATE: i64 = 48_000;
const CH: usize = 2;
const AAC_FRAME: usize = 1024;

fn wave_format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: 1, // PCM
        nChannels: CH as u16,
        nSamplesPerSec: RATE as u32,
        nAvgBytesPerSec: RATE as u32 * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

// ---------- Sonido de una aplicación (process loopback, Windows 10 2004 o más nuevo) ----------

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Activated(crossbeam_channel::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _op: Option<&IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

impl IAgileObject_Impl for Activated_Impl {}

/// PROPVARIANT de tipo VT_BLOB armado a mano (no se libera: apunta a memoria nuestra).
#[repr(C)]
struct BlobVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    size: u32,
    data: *const u8,
}

unsafe fn app_client(pid: u32) -> Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let pv = BlobVariant {
        vt: 65, // VT_BLOB
        r1: 0,
        r2: 0,
        r3: 0,
        size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        data: &params as *const _ as *const u8,
    };
    let (tx, rx) = crossbeam_channel::bounded(1);
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
    let op = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &IAudioClient::IID,
        Some(&pv as *const BlobVariant as *const PROPVARIANT),
        &handler,
    )?;
    rx.recv_timeout(Duration::from_secs(5)).context("Windows no respondió al pedir el audio de la aplicación")?;
    let mut hr = HRESULT(0);
    let mut unk = None;
    op.GetActivateResult(&mut hr, &mut unk)?;
    hr.ok().context("Windows no permitió capturar el audio de la aplicación")?;
    Ok(unk.context("sin cliente de audio")?.cast()?)
}

/// Procesos con ese ejecutable. Primero el "padre" (el que no fue lanzado por otro igual),
/// así se captura todo el árbol: Chrome, Discord y otros reproducen desde un proceso hijo.
fn pids_of(exe: &str) -> Vec<u32> {
    let mut all = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                all.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    let mine: Vec<_> = all.iter().filter(|p| p.2.eq_ignore_ascii_case(exe)).collect();
    let mut roots: Vec<u32> = mine.iter().filter(|p| !mine.iter().any(|q| q.0 == p.1)).map(|p| p.0).collect();
    let rest: Vec<u32> = mine.iter().map(|p| p.0).filter(|pid| !roots.contains(pid)).collect();
    roots.extend(rest);
    roots
}

fn alive(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(h);
        ok
    }
}

/// Aplicaciones que están usando el audio ahora (para ofrecerlas en la lista).
pub fn apps_with_audio() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, eConsole) else { return out };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return out };
        let Ok(list) = mgr.GetSessionEnumerator() else { return out };
        let n = list.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(c) = list.GetSession(i) else { continue };
            let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
            let Ok(pid) = c2.GetProcessId() else { continue };
            if pid == 0 {
                continue;
            }
            if let Some(exe) = exe_of_pid(pid) {
                if !out.iter().any(|e| e.eq_ignore_ascii_case(&exe)) {
                    out.push(exe);
                }
            }
        }
    }
    out
}

/// Un micrófono conectado: id de Windows y nombre para mostrar.
#[derive(Clone, Debug, PartialEq)]
pub struct MicDevice {
    pub id: String,
    pub name: String,
}

/// Si el nombre de una entrada de audio es de una capturadora (consola, cámara, otra PC) y no de un
/// micrófono. Windows las lista juntas y no dice cuál es cuál.
pub fn is_capture_card(name: &str) -> bool {
    let n = name.to_lowercase();
    // «USB3. 0 capture» y parecidos: así se llaman las genéricas.
    ["capture", "captura", "capturadora", "hdmi", "cam link", "digital audio interface", "interfaz de audio digital", "usb digital audio", "live gamer", "game link", "hd60", "4k60", "easycap", "decklink", "magewell"]
        .iter()
        .any(|k| n.contains(k))
}

/// Micrófonos (y entradas de audio) conectados ahora. El primero es el predeterminado.
pub fn microphones() -> Vec<MicDevice> {
    let mut out = Vec::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let default_id = en.GetDefaultAudioEndpoint(eCapture, eConsole).ok().and_then(|d| device_id(&d));
        let Ok(list) = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else { return out };
        let n = list.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(dev) = list.Item(i) else { continue };
            let Some(id) = device_id(&dev) else { continue };
            let name = dev
                .OpenPropertyStore(STGM_READ)
                .and_then(|p| p.GetValue(&windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_default();
            let name = if name.trim().is_empty() { format!("Micrófono {}", i + 1) } else { name };
            out.push(MicDevice { id, name });
        }
        if let Some(d) = default_id {
            if let Some(pos) = out.iter().position(|m| m.id == d) {
                let m = out.remove(pos);
                out.insert(0, m);
            }
        }
    }
    out
}

fn device_id(dev: &IMMDevice) -> Option<String> {
    unsafe {
        let p = dev.GetId().ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

// ---------- Fuentes ----------

enum Input {
    /// Un dispositivo o una aplicación. El cliente se guarda para que siga abierto.
    Wasapi(IAudioCaptureClient, #[allow(dead_code)] IAudioClient),
    /// El sonido de un video de la escena.
    Video(crate::media::VideoSound),
}

/// Los parlantes de quien usa WALD, para que oiga los videos de la escena.
struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
}

/// Muestras que se juntan antes de empezar a sonar: el hilo del audio las trae cada 20 ms.
const CUSHION: u32 = 48_000 * 6 / 100;

impl Speaker {
    fn open() -> Result<Self> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).context("no hay parlantes")?;
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 5_000_000, 0, &wave_format(), None)?;
            let render: IAudioRenderClient = client.GetService()?;
            let size = client.GetBufferSize()?;
            client.Start()?;
            Ok(Self { client, render, size })
        }
    }

    fn play(&self, pcm: &[i16], gain: f32) -> Result<()> {
        unsafe {
            let queued = self.client.GetCurrentPadding()?;
            let silence = if queued == 0 { CUSHION } else { 0 };
            let frames = ((pcm.len() / CH) as u32).min((self.size - queued).saturating_sub(silence));
            if frames == 0 {
                return Ok(());
            }
            let p = self.render.GetBuffer(silence + frames)? as *mut i16;
            let out = std::slice::from_raw_parts_mut(p, (silence + frames) as usize * CH);
            let (quiet, sound) = out.split_at_mut(silence as usize * CH);
            quiet.fill(0);
            for (o, s) in sound.iter_mut().zip(pcm) {
                *o = (*s as f32 * gain).clamp(-32768.0, 32767.0) as i16;
            }
            self.render.ReleaseBuffer(silence + frames, 0)?;
        }
        Ok(())
    }
}

struct Source {
    id: u64,
    kind: AudioKind,
    input: Input,
    pid: u32,
    /// Usar los tiempos QPC de WASAPI (no en el audio de aplicaciones, que no los da bien).
    qpc: bool,
    buf: VecDeque<i16>,
    /// Frames (muestras por canal) escritos desde el inicio.
    written: i64,
    last_packet: i64,
    peak: i16,
    fx: crate::fx::Fx,
    fx_out: Vec<i16>,
    /// Volumen con el que suena en los parlantes (solo los videos); None: no suena.
    listen: Option<f32>,
    speaker: Option<Speaker>,
    speaker_retry: i64,
    /// Se está ajustando este micrófono: mide lo que llega.
    probe: Option<crate::mic::Probe>,
}

impl Source {
    fn open(id: u64, kind: &AudioKind) -> Result<Self> {
        if let Some(path) = kind.video() {
            return Ok(Self::with(id, kind, Input::Video(crate::media::VideoSound::open(path)?), 0, true));
        }
        unsafe {
            let fmt = wave_format();
            let (client, pid, qpc) = match kind {
                AudioKind::Mic { .. } | AudioKind::Desktop => {
                    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                    let (flow, extra) = if matches!(kind, AudioKind::Mic { .. }) { (eCapture, 0) } else { (eRender, AUDCLNT_STREAMFLAGS_LOOPBACK) };
                    let dev = match kind {
                        AudioKind::Mic { device } if !device.is_empty() => {
                            let w: Vec<u16> = device.encode_utf16().chain(Some(0)).collect();
                            let dev = en.GetDevice(windows::core::PCWSTR(w.as_ptr())).context(crate::i18n::tr("ese micrófono no está conectado"))?;
                            // Desconectado o desactivado: se reintenta solo cada unos segundos.
                            if dev.GetState().unwrap_or(DEVICE_STATE_UNPLUGGED) != DEVICE_STATE_ACTIVE {
                                bail!("{}", crate::i18n::tr("ese micrófono no está conectado"));
                            }
                            dev
                        }
                        _ => en.GetDefaultAudioEndpoint(flow, eConsole).context(crate::i18n::tr("no hay dispositivo de audio"))?,
                    };
                    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                    client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        extra | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                        2_000_000,
                        0,
                        &fmt,
                        None,
                    )?;
                    (client, 0, true)
                }
                AudioKind::App { exe } => {
                    let pids = pids_of(exe);
                    let pid = *pids.first().with_context(|| crate::tf!("{} no está abierto", exe))?;
                    let client = app_client(pid)?;
                    client
                        .Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 2_000_000, 0, &fmt, None)
                        .or_else(|_| client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, &fmt, None))?;
                    (client, pid, false)
                }
            };
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            Ok(Self::with(id, kind, Input::Wasapi(capture, client), pid, qpc))
        }
    }

    fn with(id: u64, kind: &AudioKind, input: Input, pid: u32, qpc: bool) -> Self {
        let now = clock::now_hns();
        // Arranca alineada al reloj común, para no desfasarse de las demás.
        let written = now * RATE / 10_000_000 - RATE / 10;
        Self { id, kind: kind.clone(), input, pid, qpc, buf: VecDeque::new(), written, last_packet: now, peak: 0, fx: crate::fx::Fx::new(), fx_out: Vec::new(), listen: None, speaker: None, speaker_retry: 0, probe: None }
    }

    /// Acomoda un pedazo de sonido que va en la posición `pos`: rellena el hueco anterior con
    /// silencio y devuelve cuántas muestras del principio hay que saltear porque ya se rellenaron.
    fn place(&mut self, pos: i64, frames: i64) -> usize {
        let drift = pos - self.written - self.fx.pending_frames() as i64;
        // Hueco (fuente que estaba en silencio o se trabó): se rellena con silencio.
        if drift > RATE / 100 {
            self.pad(drift);
        }
        // Llegaron muestras que ya rellenamos: se descarta el solapamiento.
        if drift < -RATE / 50 { (-drift).min(frames) as usize } else { 0 }
    }

    /// Hace sonar un pedazo de un video en los parlantes. Se abren recién cuando hay algo que oír.
    fn hear(&mut self, pcm: &[i16], now: i64) {
        let Some(gain) = self.listen else {
            self.speaker = None;
            return;
        };
        if self.speaker.is_none() && now >= self.speaker_retry {
            self.speaker_retry = now + 30_000_000;
            match Speaker::open() {
                Ok(s) => self.speaker = Some(s),
                Err(e) => log::warn!("no se puede oír el video en los parlantes: {e:#}"),
            }
        }
        // Si cambiaron los parlantes o se desenchufaron, se vuelven a abrir.
        if self.speaker.as_ref().is_some_and(|s| s.play(pcm, gain).is_err()) {
            self.speaker = None;
        }
    }

    /// Llegaron muestras de la fuente.
    fn push(&mut self, samples: &[i16]) {
        if let Some(p) = &mut self.probe {
            p.feed(samples);
        }
        self.apply(samples);
    }

    /// Agrega muestras al búfer pasando por los efectos (si hay).
    fn apply(&mut self, samples: &[i16]) {
        if self.fx.active() {
            let mut out = std::mem::take(&mut self.fx_out);
            out.clear();
            self.fx.process(samples, &mut out);
            for &s in &out {
                self.peak = self.peak.max(s.saturating_abs());
            }
            self.buf.extend(&out);
            self.written += (out.len() / CH) as i64;
            self.fx_out = out;
        } else {
            for &s in samples {
                self.peak = self.peak.max(s.saturating_abs());
            }
            self.buf.extend(samples);
            self.written += (samples.len() / CH) as i64;
        }
    }

    fn pad(&mut self, frames: i64) {
        if frames > 0 && self.fx.active() {
            let zeros = vec![0i16; frames as usize * CH];
            self.apply(&zeros);
            return;
        }
        if frames > 0 {
            self.buf.extend(std::iter::repeat(0i16).take(frames as usize * CH));
            self.written += frames;
        }
    }

    fn poll(&mut self, now: i64) -> Result<()> {
        if let Input::Video(v) = &self.input {
            let mut parts = Vec::new();
            while let Some(p) = v.next(now * RATE / 10_000_000) {
                parts.push(p);
            }
            for (pos, pcm) in parts {
                let skip = self.place(pos, (pcm.len() / CH) as i64);
                self.push(&pcm[skip * CH..]);
                self.last_packet = now;
                self.hear(&pcm[skip * CH..], now);
            }
        }
        let wasapi = if let Input::Wasapi(c, _) = &self.input { Some(c.clone()) } else { None };
        if let Some(capture) = wasapi { unsafe {
            while capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                let mut qpc = 0u64;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let pos = if self.qpc && qpc != 0 { clock::rel_from_qpc_hns(qpc) * RATE / 10_000_000 } else { self.written };
                let skip = self.place(pos, frames as i64);
                let n = frames as usize;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    self.pad((n - skip) as i64);
                } else {
                    let samples = std::slice::from_raw_parts(data as *const i16, n * CH);
                    let fresh = &samples[skip * CH..];
                    self.push(fresh);
                }
                capture.ReleaseBuffer(frames)?;
                self.last_packet = now;
            }
        } }
        // Las capturas de salida no entregan nada cuando no suena nada: se avanza con silencio.
        let target = now * RATE / 10_000_000 - RATE / 10;
        if now - self.last_packet > 1_000_000 && self.written < target {
            self.pad(target - self.written);
        }
        // El audio de una aplicación no trae la hora: si WALD se congeló (PC sin memoria) y Windows
        // descartó sonido, esas muestras no vuelven. Sin reponerlas, esta fuente quedaría atrasada
        // para siempre y frenaría la mezcla entera, porque se mezcla al ritmo de la más lenta.
        if !self.qpc {
            self.pad(lost_frames(self.written + self.fx.pending_frames() as i64, now));
        }
        // Una fuente que se adelantó mucho (reloj distinto) se recorta para no acumular retraso.
        // Se mide contra el reloj y no por lo que hay guardado: después de un congelamiento hay mucho
        // guardado y es correcto; recortarlo dejaría la mezcla atrasada para siempre.
        let ahead = self.written - now * RATE / 10_000_000;
        if !self.qpc && ahead > RATE / 5 {
            let n = ahead.min((self.buf.len() / CH) as i64);
            self.buf.drain(..n as usize * CH);
            self.written -= n;
        }
        Ok(())
    }
}

/// Muestras que faltan para volver a alinear una fuente con el reloj (0 si el atraso es normal).
fn lost_frames(position: i64, now: i64) -> i64 {
    let behind = now * RATE / 10_000_000 - position;
    if behind > RATE * 3 / 10 { behind - RATE / 10 } else { 0 }
}

/// Hace que lo guardado de una fuente (que termina en `written`) empiece justo en `at`: rellena con
/// silencio si empieza después y descarta si empieza antes. Diferencias de hasta 20 ms se dejan.
fn align(buf: &mut VecDeque<i16>, written: i64, at: i64) {
    let have = (buf.len() / CH) as i64;
    let gap = written - have - at;
    if gap > RATE / 50 {
        let n = buf.len();
        buf.extend(std::iter::repeat_n(0i16, gap as usize * CH));
        buf.rotate_left(n);
        buf.make_contiguous();
    } else if gap < -RATE / 50 {
        buf.drain(..(-gap).min(have) as usize * CH);
    }
}

struct Aac {
    mft: IMFTransform,
    /// Muestra de salida que se reutiliza en cada bloque (antes se creaba una por llamada).
    out: IMFSample,
    out_buf: IMFMediaBuffer,
}

impl Aac {
    fn new() -> Result<Self> {
        unsafe {
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: MFAudioFormat_PCM };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Audio, guidSubtype: MFAudioFormat_AAC };
            let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_AUDIO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                Some(&output),
                &mut list,
                &mut count,
            )?;
            if count == 0 || list.is_null() {
                bail!("Windows no tiene encoder AAC");
            }
            let items = std::slice::from_raw_parts_mut(list, count as usize);
            let activate = items[0].clone().context("encoder AAC inválido")?;
            for item in items.iter_mut() {
                item.take();
            }
            CoTaskMemFree(Some(list as *const _));
            let mft: IMFTransform = activate.ActivateObject()?;

            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE as u32)?;
            t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CH as u32)?;
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE as u32 * 4)?;
            mft.SetInputType(0, &t, 0)?;

            let o = MFCreateMediaType()?;
            o.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            o.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            o.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            o.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE as u32)?;
            o.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CH as u32)?;
            o.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 20_000)?; // 160 kbps
            o.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            mft.SetOutputType(0, &o, 0)?;

            let info = mft.GetOutputStreamInfo(0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let out_buf = MFCreateMemoryBuffer(info.cbSize.max(4096))?;
            let out = MFCreateSample()?;
            out.AddBuffer(&out_buf)?;
            Ok(Self { mft, out, out_buf })
        }
    }

    fn encode(&self, pcm: &[i16], ts: i64, out: &mut Vec<(i64, Vec<u8>)>) -> Result<()> {
        unsafe {
            let bytes = pcm.len() * 2;
            let buffer = MFCreateMemoryBuffer(bytes as u32)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, ptr, bytes);
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(ts)?;
            sample.SetSampleDuration((pcm.len() / CH) as i64 * 10_000_000 / RATE)?;
            self.mft.ProcessInput(0, &sample, 0)?;

            loop {
                self.out_buf.SetCurrentLength(0)?;
                let mut buf = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(Some(self.out.clone())),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let r = self.mft.ProcessOutput(0, &mut buf, &mut status);
                let s = ManuallyDrop::take(&mut buf[0].pSample);
                drop(ManuallyDrop::take(&mut buf[0].pEvents));
                match r {
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) => return Err(e.into()),
                    Ok(()) => {}
                }
                let s = s.context("sin salida AAC")?;
                let b = &self.out_buf;
                let mut p = std::ptr::null_mut();
                let mut len = 0u32;
                b.Lock(&mut p, None, Some(&mut len))?;
                let data = std::slice::from_raw_parts(p, len as usize).to_vec();
                b.Unlock()?;
                if !data.is_empty() {
                    out.push((s.GetSampleTime()?, data));
                }
            }
        }
        Ok(())
    }
}

// ---------- Pistas separadas: cada fuente, a su propio WAV mientras se graba ----------

/// Lo que pide el motor al grabar con pistas separadas.
pub struct Tracks {
    /// Ruta de la grabación sin la extensión: los WAV se llaman «<base> - <fuente>.wav».
    pub base: String,
    /// Momento (ms, el reloj de los paquetes) en que arranca el video grabado; u64::MAX hasta saberlo.
    pub start_ms: Arc<AtomicU64>,
}

impl Tracks {
    pub fn new(base: String) -> Self {
        Self { base, start_ms: Arc::new(AtomicU64::new(u64::MAX)) }
    }
}

/// Un WAV de 16 bits, 48 kHz, estéreo. El encabezado se corrige cada tanto (y al cerrar),
/// así un corte de luz deja un archivo que se puede abrir igual.
struct Wav {
    file: std::io::BufWriter<std::fs::File>,
    data: u64,
    fixed: Instant,
}

impl Wav {
    fn create(path: &str) -> std::io::Result<Self> {
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut h = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&36u32.to_le_bytes());
        h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&(CH as u16).to_le_bytes());
        h.extend_from_slice(&(RATE as u32).to_le_bytes());
        h.extend_from_slice(&(RATE as u32 * 4).to_le_bytes());
        h.extend_from_slice(&4u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&0u32.to_le_bytes());
        file.write_all(&h)?;
        Ok(Self { file, data: 0, fixed: Instant::now() })
    }

    fn write(&mut self, pcm: &[i16]) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(pcm.len() * 2);
        for v in pcm {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.file.write_all(&bytes)?;
        self.data += bytes.len() as u64;
        if self.fixed.elapsed() > Duration::from_secs(20) {
            self.fix()?;
        }
        Ok(())
    }

    fn silence(&mut self, frames: i64) -> std::io::Result<()> {
        let zeros = vec![0i16; AAC_FRAME * CH];
        let mut left = frames.max(0) as usize * CH;
        while left > 0 {
            let n = left.min(zeros.len());
            self.write(&zeros[..n])?;
            left -= n;
        }
        Ok(())
    }

    fn fix(&mut self) -> std::io::Result<()> {
        self.fixed = Instant::now();
        self.file.flush()?;
        let f = self.file.get_mut();
        let data = self.data.min(u32::MAX as u64 - 36) as u32;
        f.seek(SeekFrom::Start(4))?;
        f.write_all(&(36 + data).to_le_bytes())?;
        f.seek(SeekFrom::Start(40))?;
        f.write_all(&data.to_le_bytes())?;
        f.seek(SeekFrom::End(0))?;
        Ok(())
    }
}

impl Drop for Wav {
    fn drop(&mut self) {
        let _ = self.fix();
    }
}

/// Nombre de archivo sin caracteres que Windows no acepta.
fn file_safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c }).collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() { "Audio".into() } else { s }
}

struct TrackWriter {
    tracks: Arc<Tracks>,
    writers: HashMap<u64, Wav>,
    used: Vec<String>,
    /// Bloques que llegaron antes de saber cuándo arranca el video.
    pending: VecDeque<(i64, Vec<(u64, Vec<i16>)>)>,
    failed: bool,
}

impl TrackWriter {
    fn new(tracks: Arc<Tracks>) -> Self {
        Self { tracks, writers: HashMap::new(), used: Vec::new(), pending: VecDeque::new(), failed: false }
    }

    /// `e`: número de la primera muestra del bloque (el mismo reloj que los paquetes de audio).
    fn push(&mut self, e: i64, blocks: Vec<(u64, Vec<i16>)>, config: &[AudioSource]) {
        self.pending.push_back((e, blocks));
        let start = self.tracks.start_ms.load(Ordering::Relaxed);
        if start == u64::MAX {
            // Unos 10 segundos como mucho, hasta que aparezca el primer cuadro del video.
            while self.pending.len() > 480 {
                self.pending.pop_front();
            }
            return;
        }
        let s0 = start as i64 * RATE / 1000;
        while let Some((e, blocks)) = self.pending.pop_front() {
            if self.failed || e + AAC_FRAME as i64 <= s0 {
                continue;
            }
            let skip = (s0 - e).max(0) as usize;
            for (id, pcm) in blocks {
                if !self.writers.contains_key(&id) {
                    let name = config.iter().find(|c| c.id == id).map(|c| file_safe(&c.name)).unwrap_or_else(|| "Audio".into());
                    let mut path = format!("{} - {}.wav", self.tracks.base, name);
                    let mut n = 2;
                    while self.used.contains(&path) {
                        path = format!("{} - {} {}.wav", self.tracks.base, name, n);
                        n += 1;
                    }
                    // Una fuente que se suma a mitad de la grabación arranca con silencio, para quedar alineada.
                    match Wav::create(&path).and_then(|mut w| w.silence(e + skip as i64 - s0).map(|_| w)) {
                        Ok(w) => {
                            log::info!("pista separada: {path}");
                            self.used.push(path);
                            self.writers.insert(id, w);
                        }
                        Err(err) => {
                            log::warn!("no se pudo crear la pista {path}: {err}");
                            self.failed = true;
                            return;
                        }
                    }
                }
                if let Some(w) = self.writers.get_mut(&id) {
                    if let Err(err) = w.write(&pcm[(skip * CH).min(pcm.len())..]) {
                        log::warn!("no se pudo escribir una pista separada: {err}");
                        self.failed = true;
                    }
                }
            }
        }
    }
}

/// Estado compartido con el motor y la interfaz.
pub struct Shared {
    pub stop: AtomicBool,
    /// Mientras hay una salida, el audio mezclado se codifica una vez y se publica en cada
    /// reparto (horizontal y vertical).
    pub hubs: Mutex<Vec<Arc<Hub>>>,
    /// Fuentes que hay que mezclar, con su volumen (la interfaz las reemplaza cuando cambian).
    /// Va en un Arc: el hilo de audio la lee 50 veces por segundo sin copiar la lista.
    pub sources: Mutex<Arc<Vec<AudioSource>>>,
    /// Pico reciente de cada fuente en dB, después del volumen.
    pub levels: Mutex<HashMap<u64, f32>>,
    /// Por qué no se pudo abrir una fuente.
    pub errors: Mutex<HashMap<u64, String>>,
    /// Pistas separadas de la grabación (solo si se pidieron).
    pub tracks: Mutex<Option<Arc<Tracks>>>,
    /// Micrófono que se está ajustando y lo que se le midió hasta ahora.
    pub probe: Mutex<Option<(u64, Vec<crate::mic::Level>)>>,
    /// La ventana de WALD está al frente (la persona puede estar probando el micrófono).
    pub listening: AtomicBool,
}

impl Shared {
    pub fn new(sources: Vec<AudioSource>) -> Self {
        Self {
            stop: AtomicBool::new(false),
            hubs: Mutex::new(Vec::new()),
            sources: Mutex::new(Arc::new(sources)),
            levels: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            tracks: Mutex::new(None),
            probe: Mutex::new(None),
            listening: AtomicBool::new(true),
        }
    }

    pub fn level(&self, id: u64) -> f32 {
        self.levels.lock().unwrap().get(&id).copied().unwrap_or(-100.0)
    }
}

/// Captura siempre (para los medidores) y codifica solo mientras hay una salida.
pub fn run(shared: Arc<Shared>) -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    // Prioridad de audio profesional (MMCSS): sin cortes aunque la CPU esté al máximo.
    let mut task = 0u32;
    let _mmcss = unsafe { windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task) };
    let mut open: Vec<Source> = Vec::new();
    let mut retry: HashMap<u64, Instant> = HashMap::new();
    let mut aac: Option<Aac> = None;
    let mut announced: Vec<Arc<Hub>> = Vec::new();
    let mut emitted: Option<i64> = None;
    let mut mix = vec![0f32; AAC_FRAME * CH];
    let mut pcm = vec![0i16; AAC_FRAME * CH];
    let mut encoded = Vec::new();
    let mut last_meter = 0;
    let mut track_writer: Option<TrackWriter> = None;
    let mut needed = true;
    let mut last_alive = 0;
    while !shared.stop.load(Ordering::Relaxed) {
        // Cada 20 ms (un bloque AAC dura 21 ms). Si el audio no va a ningún lado y WALD no está al
        // frente, solo se mueven los medidores: alcanza con 60 ms (Windows guarda 200).
        std::thread::sleep(Duration::from_millis(if needed { 20 } else { 60 }));
        let now = clock::now_hns();
        let config = shared.sources.lock().unwrap().clone();

        // Cierra las fuentes quitadas, cambiadas o de aplicaciones que se cerraron (esto último se
        // mira dos veces por segundo: preguntarle a Windows en cada vuelta cuesta).
        let check = now - last_alive > 5_000_000;
        if check {
            last_alive = now;
        }
        open.retain(|s| {
            let keep = config.iter().any(|c| c.id == s.id && c.kind == s.kind) && (s.pid == 0 || s.pid != u32::MAX && (!check || alive(s.pid)));
            if !keep {
                log::info!("audio: se cerró {:?}", s.kind);
            }
            keep
        });
        for c in config.iter() {
            if open.iter().any(|s| s.id == c.id) || retry.get(&c.id).is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
                continue;
            }
            match Source::open(c.id, &c.kind) {
                Ok(s) => {
                    log::info!("audio: {} abierto", c.name);
                    shared.errors.lock().unwrap().remove(&c.id);
                    retry.remove(&c.id);
                    open.push(s);
                }
                Err(e) => {
                    shared.errors.lock().unwrap().insert(c.id, format!("{e:#}"));
                    retry.insert(c.id, Instant::now());
                }
            }
        }

        // El supresor de ruido es lo que más CPU usa del audio: corre solo si el audio va a algún
        // lado (vivo, grabación) o si WALD está al frente. Un micrófono silenciado no se procesa.
        // Si ya se captura todo lo que suena en la PC, el video entra por ahí: sumarlo otra vez se
        // oiría doble.
        let desktop = config.iter().any(|c| c.kind == AudioKind::Desktop && !c.muted && c.volume > 0.0 && open.iter().any(|s| s.id == c.id));
        needed = open.iter().any(|s| s.speaker.is_some()) || !shared.hubs.lock().unwrap().is_empty() || shared.tracks.lock().unwrap().is_some() || shared.listening.load(Ordering::Relaxed);
        for s in &mut open {
            if let Some(c) = config.iter().find(|c| c.id == s.id) {
                s.listen = (c.listen && !c.muted && c.kind.video().is_some()).then_some(c.volume);
                if s.speaker.is_some() && (s.listen.is_none() || now - s.last_packet > 20_000_000) {
                    s.speaker = None;
                }
                if c.muted {
                    s.fx.configure(&Default::default());
                } else if !needed && c.fx.denoise {
                    s.fx.configure(&crate::scene::AudioFx { denoise: false, ..c.fx.clone() });
                } else {
                    s.fx.configure(&c.fx);
                }
            }
            if let Err(e) = s.poll(now) {
                log::warn!("audio {:?}: {e}", s.kind);
                s.pid = u32::MAX; // se reabre en la próxima vuelta
            }
        }
        {
            let mut probe = shared.probe.lock().unwrap();
            for s in &mut open {
                match probe.as_mut().filter(|p| p.0 == s.id) {
                    None => s.probe = None,
                    Some(p) => p.1.append(&mut s.probe.get_or_insert_with(Default::default).levels),
                }
            }
        }
        if now - last_meter > 500_000 {
            let mut levels = shared.levels.lock().unwrap();
            levels.clear();
            for s in &mut open {
                let c = config.iter().find(|c| c.id == s.id);
                let gain = c.map_or(1.0, |c| if c.muted { 0.0 } else { c.volume });
                let peak = s.peak as f32 / 32768.0 * gain;
                levels.insert(s.id, if peak <= 0.0 { -100.0 } else { 20.0 * peak.log10() });
                s.peak = 0;
            }
            last_meter = now;
        }

        let hubs = shared.hubs.lock().unwrap().clone();
        if hubs.is_empty() {
            if aac.is_some() {
                aac = None;
                emitted = None;
            }
            announced.clear();
        } else {
            if aac.is_none() {
                aac = Some(Aac::new().context("no se pudo crear el encoder AAC")?);
            }
            // Cada reparto nuevo (por ejemplo el vertical que se suma) recibe la configuración del AAC.
            for h in &hubs {
                if !announced.iter().any(|a| Arc::ptr_eq(a, h)) {
                    h.publish(Packet { kind: Kind::AudioSeq, ts_ms: 0, body: flv::aac_seq_header(&flv::AAC_LC_48K_STEREO) });
                    announced.push(h.clone());
                }
            }
            announced.retain(|a| hubs.iter().any(|h| Arc::ptr_eq(a, h)));
        }

        // Pistas separadas: se abren y se cierran (al soltar los WAV) cuando el motor lo pide.
        let want = shared.tracks.lock().unwrap().clone();
        let same = match (&track_writer, &want) {
            (Some(w), Some(t)) => Arc::ptr_eq(&w.tracks, t),
            (None, None) => true,
            _ => false,
        };
        if !same {
            track_writer = want.map(TrackWriter::new);
        }

        // Se mezcla de a bloques de 1024 muestras; sin fuentes, avanza con silencio.
        let target = now * RATE / 10_000_000 - RATE / 5;
        // Todas las fuentes arrancan en el mismo instante, el del próximo bloque: una que se abrió
        // después o que perdió sonido no corre a las demás.
        let at = *emitted.get_or_insert(target);
        for s in &mut open {
            align(&mut s.buf, s.written, at);
        }
        let ready = if open.is_empty() {
            let e = *emitted.get_or_insert(target);
            ((target - e).max(0)) as usize
        } else {
            open.iter().map(|s| s.buf.len() / CH).min().unwrap_or(0)
        };
        for _ in 0..ready / AAC_FRAME {
            mix.fill(0.0);
            let keep = track_writer.is_some();
            let mut blocks = Vec::new();
            for s in &mut open {
                let c = config.iter().find(|c| c.id == s.id);
                let gain = c.map_or(1.0, |c| if c.muted { 0.0 } else { c.volume });
                let twice = desktop && s.speaker.is_some();
                let mut own = if keep { Vec::with_capacity(AAC_FRAME * CH) } else { Vec::new() };
                for (m, v) in mix.iter_mut().zip(s.buf.drain(..AAC_FRAME * CH)) {
                    let x = v as f32 * gain;
                    if !twice {
                        *m += x;
                    }
                    if keep {
                        own.push(x.clamp(-32768.0, 32767.0) as i16);
                    }
                }
                if keep {
                    blocks.push((s.id, own));
                }
            }
            for (p, m) in pcm.iter_mut().zip(&mix) {
                *p = m.clamp(-32768.0, 32767.0) as i16;
            }
            let e = emitted.get_or_insert(target);
            if let Some(w) = &mut track_writer {
                w.push(*e, blocks, &config);
            }
            if let Some(enc) = &aac {
                let ts = *e * 10_000_000 / RATE;
                encoded.clear();
                enc.encode(&pcm, ts, &mut encoded)?;
                for (t, data) in encoded.drain(..) {
                    let body = flv::aac_frame(&data);
                    for hub in &hubs {
                        hub.publish(Packet { kind: Kind::Audio, ts_ms: (t / 10_000) as u32, body: body.clone() });
                    }
                }
            }
            *e += AAC_FRAME as i64;
        }
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alinea_las_fuentes() {
        let sound = |n: i64| -> VecDeque<i16> { std::iter::repeat_n(7i16, n as usize * CH).collect() };
        // Empieza 1000 muestras después: silencio adelante, el sonido queda al final.
        let mut b = sound(500);
        align(&mut b, 10_500, 9_000);
        assert_eq!(b.len(), 1500 * CH);
        assert!(b.iter().take(1000 * CH).all(|&x| x == 0) && b.iter().skip(1000 * CH).all(|&x| x == 7));
        // Empieza antes: se descarta lo viejo.
        let mut b = sound(5000);
        align(&mut b, 10_000, 8_000);
        assert_eq!(b.len(), 2000 * CH);
        // Casi alineada: no se toca. Todo viejo: queda vacía.
        let mut b = sound(5000);
        align(&mut b, 10_000, 5_500);
        assert_eq!(b.len(), 5000 * CH);
        let mut b = sound(100);
        align(&mut b, 1_000, 9_000);
        assert!(b.is_empty());
    }

    #[test]
    fn repone_el_sonido_perdido() {
        let now = 60 * 10_000_000;
        assert_eq!(lost_frames(60 * RATE, now), 0);
        assert_eq!(lost_frames(60 * RATE - RATE / 5, now), 0);
        // Tres segundos congelada: queda a 100 ms del reloj, y la vuelta siguiente ya no repone nada.
        let pos = 57 * RATE;
        let add = lost_frames(pos, now);
        assert_eq!(pos + add, 60 * RATE - RATE / 10);
        assert_eq!(lost_frames(pos + add, now), 0);
    }

    fn src(id: u64, name: &str) -> AudioSource {
        AudioSource { id, name: name.into(), kind: AudioKind::Desktop, volume: 1.0, muted: false, fx: Default::default(), capture_card: false, listen: true }
    }

    #[test]
    fn pistas_separadas_alineadas() {
        let dir = std::env::temp_dir().join(format!("wald-pistas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("grabacion").to_string_lossy().into_owned();
        let tracks = Arc::new(Tracks::new(base.clone()));
        let config = vec![src(1, "Micrófono"), src(2, "Juego: GTA/V")];
        let mut w = TrackWriter::new(tracks.clone());
        let block = |v: i16| vec![v; AAC_FRAME * CH];
        // Antes de que aparezca el primer cuadro del video, el audio se guarda aparte.
        for i in 0..6 {
            w.push(i * AAC_FRAME as i64, vec![(1, block(i as i16))], &config);
        }
        // El video arranca a los 100 ms (muestra 4800).
        tracks.start_ms.store(100, Ordering::Relaxed);
        w.push(6 * AAC_FRAME as i64, vec![(1, block(6)), (2, block(9))], &config);
        drop(w);
        let mic = std::fs::read(format!("{base} - Micrófono.wav")).unwrap();
        let game = std::fs::read(format!("{base} - Juego_ GTA_V.wav")).unwrap();
        let frames = 6144 + 1024 - 4800;
        for f in [&mic, &game] {
            assert_eq!(&f[..4], b"RIFF");
            assert_eq!(u32::from_le_bytes(f[40..44].try_into().unwrap()) as usize, frames * 4);
            assert_eq!(f.len(), 44 + frames * 4);
        }
        // El micrófono empieza en la mitad del bloque 4; el juego, con silencio hasta que apareció.
        let sample = |f: &[u8], frame: usize| i16::from_le_bytes([f[44 + frame * 4], f[45 + frame * 4]]);
        assert_eq!(sample(&mic, 0), 4);
        assert_eq!(sample(&mic, 320), 5);
        assert_eq!(sample(&game, 1343), 0);
        assert_eq!(sample(&game, 1344), 9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconoce_capturadoras() {
        for n in [
            "Interfaz de audio digital (USB3.0 Capture)",
            "Micrófono (2- USB3. 0 capture)",
            "Digital Audio Interface (Cam Link 4K)",
            "HDMI (Live Gamer Portable 2 PLUS)",
            "Game Capture HD60 S Audio",
            "Micrófono (USB Digital Audio)",
        ] {
            assert!(is_capture_card(n), "{n}");
        }
        for n in ["Micrófono (4- Trust GXT 232 Microphone)", "Micrófono (G435 Wireless Gaming Headset)", "Microphone (Camo)", "Mic In (Elgato Wave:3)", "Micrófono (HyperX QuadCast)", "Línea de entrada (Realtek(R) Audio)", "Micrófono (USB PnP Audio Device)"] {
            assert!(!is_capture_card(n), "{n}");
        }
    }
}
