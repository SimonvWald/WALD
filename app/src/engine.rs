//! Motor: la captura y el audio corren siempre (vista previa y medidores);
//! al salir en vivo se crean el encoder y los destinos, y se cortan al terminar.

use crate::i18n::tr;
use crate::audio;
use crate::capture::{self, Gpu, VideoSink};
use crate::config::{self, Settings};
use crate::scene::Collection;
use crate::encoder;
use crate::flv;
use crate::mp4;
use crate::output::{self, DestStats, Hub, Kind, Packet};
use crate::rtmp;
use anyhow::{bail, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

/// Encoder y reparto de un lienzo: existe mientras algo lo usa.
struct Pipeline {
    hub: Arc<Hub>,
    enc_thread: JoinHandle<Result<()>>,
    encoder: String,
    width: u32,
    height: u32,
}

struct StreamOut {
    stop: Arc<AtomicBool>,
    /// (estadísticas, hilo, es vertical)
    dests: Vec<(Arc<DestStats>, JoinHandle<()>, bool)>,
    started: Instant,
}

struct RecordOut {
    stats: Arc<DestStats>,
    handle: JoinHandle<()>,
    path: String,
    started: Instant,
}

#[derive(Clone)]
pub struct DestStatus {
    pub name: String,
    pub state: u8,
    pub problem: u8,
    pub kbps: f64,
    pub dropped: u64,
    pub reconnects: u64,
}

#[derive(Default)]
pub struct Stats {
    pub live: bool,
    pub elapsed: Duration,
    pub recording: bool,
    pub replay: bool,
    pub rec_elapsed: Duration,
    pub rec_path: String,
    /// Cuadros por segundo de la composición (vista previa).
    pub canvas_fps: f64,
    pub fps: f64,
    pub video_kbps: f64,
    pub cpu: f64,
    pub ram_mb: f64,
    pub working_set_mb: f64,
    pub skipped: u64,
    pub encoder: String,
    pub dests: Vec<DestStatus>,
}

struct Sample {
    at: Instant,
    cpu: i64,
    frames: u64,
    canvas: u64,
    bytes: u64,
    dest_bytes: Vec<u64>,
}

pub struct Engine {
    pub gpu: Arc<Gpu>,
    pub video: Arc<capture::Shared>,
    pub audio: Arc<audio::Shared>,
    cap_thread: Option<JoinHandle<Result<()>>>,
    audio_thread: Option<JoinHandle<Result<()>>>,
    main: Option<Pipeline>,
    vert: Option<Pipeline>,
    /// Encoder chico del clip vertical (el medio de la pantalla), solo con la repetición prendida.
    clip: Option<Pipeline>,
    stream: Option<StreamOut>,
    record: Option<RecordOut>,
    replay: Option<output::Replay>,
    replay_v: Option<output::Replay>,
    last: Option<Sample>,
}

fn filetime(f: FILETIME) -> i64 {
    ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64
}

fn cpu_time_hns() -> i64 {
    let (mut a, mut b, mut k, mut u) = Default::default();
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
    }
    filetime(k) + filetime(u)
}

pub fn memory_mb() -> (f64, f64) {
    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, size);
    }
    let mb = 1024.0 * 1024.0;
    (c.PrivateUsage as f64 / mb, c.WorkingSetSize as f64 / mb)
}

/// Los hilos que arman y codifican cada cuadro van por encima de lo normal: así no se
/// atrasan cuando un juego usa toda la CPU (trabajan poco, no le sacan rendimiento).
fn raise_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Prioridad alta para todo WALD mientras transmite o graba.
///
/// Hay juegos que corren con prioridad alta (el TFT): cuando cargan algo usan todos los núcleos y
/// WALD, con prioridad normal, se queda sin turno unos 300 ms, que se ven como un tirón. No alcanza
/// con subir los hilos del cuadro (ni con MMCSS): también esperan a los del driver de video, que
/// están en este mismo proceso.
fn set_high(on: bool) {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS};
    if let Err(e) = unsafe { SetPriorityClass(GetCurrentProcess(), if on { HIGH_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS }) } {
        log::info!("prioridad del proceso: sin cambios ({e})");
    }
}

/// Modo eficiencia de Windows (EcoQoS, la hojita del Administrador de tareas): con `on`, Windows
/// le da a WALD lo que sobra de CPU y lo corre en los núcleos más lentos, así el juego tiene el
/// procesador entero. Se usa solo sin transmitir ni grabar y con WALD en segundo plano.
pub fn set_eco(on: bool) {
    use windows::Win32::System::Threading::*;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

fn stamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

fn recording_path(dir: &std::path::Path, prefix: &str, ext: &str) -> Result<String> {
    std::fs::create_dir_all(dir).with_context(|| format!("no se pudo usar la carpeta {}", dir.display()))?;
    Ok(dir.join(format!("{prefix}-{}.{ext}", stamp())).to_string_lossy().into_owned())
}

/// Qué encoder alimenta cada salida.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lane {
    /// Lienzo horizontal: destinos horizontales, grabación y repetición.
    Main,
    /// Lienzo vertical (TikTok en vivo).
    Vert,
    /// Medio de la pantalla en 9:16, para el clip vertical.
    Clip,
}

/// Tamaño del clip vertical: el recorte del medio de 1080p mide 608x1080, así que 720x1280 conserva todo el detalle.
pub const CLIP_W: u32 = 720;
pub const CLIP_H: u32 = 1280;

pub fn clip_kbps(fps: u32) -> u32 {
    config::suggested_kbps(CLIP_W, CLIP_H, fps) * 5 / 4
}

/// Lo que hace falta para escribir un clip: copia de los paquetes y los encabezados del encoder.
struct ClipJob {
    w: u32,
    h: u32,
    video: Arc<Packet>,
    audio: Option<Arc<Packet>>,
    packets: Vec<Arc<Packet>>,
}

fn clip_job(p: &Pipeline, packets: Vec<Arc<Packet>>) -> Result<ClipJob> {
    let h = p.hub.headers();
    let video = h.video.context("todavía no hay video codificado")?;
    Ok(ClipJob { w: p.width, h: p.height, video, audio: h.audio, packets })
}

impl Engine {
    pub fn new(settings: &Settings, collection: &Collection) -> Result<Self> {
        let gpu = Arc::new(Gpu::new(settings.monitor)?);
        log::info!("GPU: {}", gpu.name);
        let video = Arc::new(capture::Shared::new(collection.scene().clone()));
        video.cursor.store(settings.cursor, Ordering::Relaxed);
        video.transition_ms.store(settings.transition_ms, Ordering::Relaxed);
        let audio = Arc::new(audio::Shared::new(collection.audio.clone()));

        let cap_thread = {
            let (gpu, video) = (gpu.clone(), video.clone());
            std::thread::Builder::new().name("compositor".into()).spawn(move || {
                raise_priority();
                let r = capture::run(&gpu, &video);
                if let Err(e) = &r {
                    log::error!("compositor: {e:#}");
                }
                r
            })?
        };
        let audio_thread = {
            let audio = audio.clone();
            std::thread::Builder::new().name("audio".into()).spawn(move || {
                let r = audio::run(audio);
                if let Err(e) = &r {
                    log::warn!("audio: {e:#}");
                }
                r
            })?
        };
        Ok(Self {
            gpu,
            video,
            audio,
            cap_thread: Some(cap_thread),
            audio_thread: Some(audio_thread),
            main: None,
            vert: None,
            stream: None,
            record: None,
            replay: None,
            replay_v: None,
            clip: None,
            last: None,
        })
    }

    pub fn is_live(&self) -> bool {
        self.stream.is_some()
    }

    /// La placa no tiene encoder y el video lo comprime el procesador.
    pub fn is_soft(&self) -> bool {
        [&self.main, &self.vert].into_iter().flatten().any(|p| p.encoder == encoder::SOFT_NAME)
    }

    /// Algún encoder se cortó solo mientras se usaba (la placa dejó de responder).
    pub fn encoder_failed(&self) -> bool {
        [&self.main, &self.vert].into_iter().flatten().any(|p| p.enc_thread.is_finished())
    }

    pub fn is_recording(&self) -> bool {
        self.record.is_some()
    }

    pub fn is_replay_on(&self) -> bool {
        self.replay.is_some()
    }

    pub fn capture_failed(&self) -> bool {
        self.cap_thread.as_ref().is_some_and(|t| t.is_finished())
    }

    fn lane(&self, lane: Lane) -> &Option<Pipeline> {
        match lane {
            Lane::Main => &self.main,
            Lane::Vert => &self.vert,
            Lane::Clip => &self.clip,
        }
    }

    /// Crea un encoder y su reparto (horizontal, vertical o clip vertical) si todavía no existe.
    fn ensure(&mut self, s: &Settings, lane: Lane) -> Result<Arc<Hub>> {
        if let Some(p) = self.lane(lane) {
            return Ok(p.hub.clone());
        }
        let vertical = lane != Lane::Main;
        let (w, h, kbps) = match lane {
            Lane::Main => (s.width, s.height, s.kbps),
            Lane::Vert => (s.vwidth, s.vheight, s.vkbps),
            Lane::Clip => (CLIP_W, CLIP_H, clip_kbps(s.fps)),
        };
        let hub = Arc::new(Hub::new());
        hub.publish(Packet { kind: Kind::Meta, ts_ms: 0, body: flv::metadata(w, h, s.fps, kbps, true) });
        let (frame_tx, frame_rx) = crossbeam_channel::bounded(4);
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let enc_thread = {
            let (gpu, hub) = (self.gpu.clone(), hub.clone());
            // El clip vertical es de regalo: no le saca lugar en la placa al video principal.
            let (fps, q) = (s.fps, if lane == Lane::Clip { s.quality.min(50) } else { s.quality });
            let name = match lane {
                Lane::Main => "encoder",
                Lane::Vert => "encoder-vertical",
                Lane::Clip => "encoder-clip",
            };
            std::thread::Builder::new().name(name.into()).spawn(move || -> Result<()> {
                raise_priority();
                unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
                match encoder::VideoEncoder::new(&gpu, w, h, fps, kbps, q, lane != Lane::Clip) {
                    Ok(mut enc) => {
                        enc.primary = !vertical;
                        let _ = ready_tx.send(Ok(enc.name.clone()));
                        let r = enc.run(frame_rx, hub);
                        if let Err(e) = &r {
                            log::error!("encoder: {e:#}");
                        }
                        r
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        Ok(())
                    }
                }
            })?
        };
        let encoder = ready_rx.recv().context("el encoder no arrancó")??;
        log::info!("encoder {lane:?}: {encoder} — H.264 {w}x{h} {} fps {kbps} kbps CBR", s.fps);
        let sink = VideoSink { tx: frame_tx, width: w, height: h, fps: s.fps };
        *match lane {
            Lane::Main => &self.video.sink,
            Lane::Vert => &self.video.vsink,
            Lane::Clip => &self.video.csink,
        }
        .lock()
        .unwrap() = Some(sink);
        self.audio.hubs.lock().unwrap().push(hub.clone());
        self.last = None;
        let p = Pipeline { hub: hub.clone(), enc_thread, encoder, width: w, height: h };
        match lane {
            Lane::Main => self.main = Some(p),
            Lane::Vert => self.vert = Some(p),
            Lane::Clip => self.clip = Some(p),
        }
        self.update_priority();
        Ok(hub)
    }

    /// Alta solo mientras hay algo saliendo y comprime la placa. Si comprime el procesador queda
    /// normal: ese trabajo es mucho y le sacaría rendimiento al juego.
    fn update_priority(&self) {
        let mut lanes = [&self.main, &self.vert, &self.clip].into_iter().flatten().peekable();
        let active = lanes.peek().is_some();
        set_high(active && lanes.all(|p| p.encoder != encoder::SOFT_NAME));
    }

    /// Transmite a los destinos prendidos: los verticales reciben el lienzo 9:16.
    pub fn start_stream(&mut self, s: &Settings) -> Result<()> {
        if self.is_live() {
            return Ok(());
        }
        let dests: Vec<&config::Destination> = s.dests.iter().filter(|d| d.enabled).collect();
        if dests.is_empty() {
            bail!("{}", crate::i18n::tr("prendé al menos un destino (los botones de arriba) o agregá uno en Ajustes → Destinos"));
        }
        for d in &dests {
            rtmp::parse_url(&d.url).with_context(|| format!("destino inválido: {}", rtmp::redact(&d.url)))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut out = Vec::new();
        for d in dests {
            let hub = self.ensure(s, if d.vertical { Lane::Vert } else { Lane::Main })?;
            let (st, h) = output::spawn_rtmp(&hub, d.url.clone(), d.name.clone(), stop.clone())?;
            out.push((st, h, d.vertical));
        }
        self.stream = Some(StreamOut { stop, dests: out, started: Instant::now() });
        self.last = None;
        Ok(())
    }

    pub fn start_record(&mut self, s: &Settings, path: Option<String>) -> Result<String> {
        if let Some(r) = &self.record {
            return Ok(r.path.clone());
        }
        let path = match path {
            Some(p) => p,
            None => recording_path(&s.recs_folder(), "vivo", &s.rec_format)?,
        };
        let hub = self.ensure(s, Lane::Main)?;
        let size = self.main.as_ref().map_or((s.width, s.height), |p| (p.width, p.height));
        // Pistas separadas: un WAV por cada audio, alineado con el video.
        let start = if s.split_tracks {
            let base = path.rsplit_once('.').map_or(path.as_str(), |(b, _)| b).to_string();
            let t = Arc::new(audio::Tracks::new(base));
            let start = t.start_ms.clone();
            *self.audio.tracks.lock().unwrap() = Some(t);
            Some(start)
        } else {
            None
        };
        let (stats, handle) = output::spawn_recorder(&hub, path.clone(), size, true, start)?;
        log::info!("grabando en {path}");
        self.record = Some(RecordOut { stats, handle, path: path.clone(), started: Instant::now() });
        self.last = None;
        Ok(path)
    }

    /// Prende la repetición instantánea: guarda en memoria los últimos segundos.
    pub fn start_replay(&mut self, s: &Settings) -> Result<()> {
        if self.replay.is_some() {
            return Ok(());
        }
        let secs = s.replay_secs.clamp(5, config::MAX_REPLAY);
        let hub = self.ensure(s, Lane::Main)?;
        self.replay = Some(output::spawn_replay(&hub, secs)?);
        // El clip vertical es opcional: si la placa no da para otro encoder, sigue solo el horizontal.
        // Con el procesador tampoco: otro video más lo dejaría sin aire (y esperar de nuevo a la placa
        // ocupada congela la ventana unos segundos).
        let soft = self.main.as_ref().is_some_and(|p| p.encoder == encoder::SOFT_NAME);
        if s.clip_vertical && soft {
            log::warn!("clip vertical: apagado porque comprime el procesador");
        } else if s.clip_vertical {
            match self.ensure(s, Lane::Clip).and_then(|hub| output::spawn_replay(&hub, secs)) {
                Ok(r) => self.replay_v = Some(r),
                Err(e) => log::warn!("clip vertical: {e:#}"),
            }
        }
        log::info!("repetición instantánea prendida ({secs} s{})", if self.replay_v.is_some() { ", también vertical" } else { "" });
        Ok(())
    }

    /// Cambia la duración de los clips. Lo que ya está en memoria no se pierde.
    pub fn set_replay_secs(&self, secs: u32) {
        for r in [&self.replay, &self.replay_v].into_iter().flatten() {
            r.seconds.store(secs.clamp(5, config::MAX_REPLAY), Ordering::Relaxed);
        }
    }

    /// Guarda los últimos segundos en MP4 dentro de `dir`: el horizontal y, si está prendido, el vertical.
    /// Devuelve las rutas y el hilo que los escribe.
    pub fn save_replay(&self, dir: &std::path::Path) -> Result<(Vec<String>, JoinHandle<Result<()>>)> {
        let r = self.replay.as_ref().context("la repetición instantánea está apagada")?;
        let main = clip_job(self.main.as_ref().context("no hay video")?, r.snapshot())?;
        let first = main.packets.iter().find(|p| matches!(p.kind, Kind::Video { .. })).map(|p| p.ts_ms);
        let mut jobs = vec![main];
        if let (Some(p), Some(rv), Some(first)) = (&self.clip, &self.replay_v, first) {
            match clip_job(p, rv.snapshot_near(first)) {
                Ok(j) => jobs.push(j),
                Err(e) => log::warn!("clip vertical: {e:#}"),
            }
        }
        std::fs::create_dir_all(dir).with_context(|| format!("no se pudo crear la carpeta {}", dir.display()))?;
        let stamp = stamp();
        let paths: Vec<String> = (0..jobs.len())
            .map(|i| dir.join(format!("clip-{stamp}{}.mp4", if i == 0 { "" } else { "-vertical" })).to_string_lossy().into_owned())
            .collect();
        let p2 = paths.clone();
        let t = std::thread::Builder::new().name("guardar-clip".into()).spawn(move || {
            for (job, path) in jobs.into_iter().zip(&p2) {
                mp4::write(path, job.w, job.h, &job.video, job.audio.as_deref(), &job.packets)?;
                log::info!("clip guardado: {path}");
            }
            Ok(())
        })?;
        Ok((paths, t))
    }

    /// Para lo que ya no tiene salidas. Devuelve un hilo que termina cuando se cerró.
    fn finish(&mut self, mut waits: Vec<JoinHandle<()>>) -> Option<JoinHandle<()>> {
        let mut closing_early = Vec::new();
        let main_used = self.record.is_some() || self.replay.is_some() || self.stream.as_ref().is_some_and(|s| s.dests.iter().any(|d| !d.2));
        if self.replay_v.is_none() {
            if let Some(p) = self.clip.take() {
                *self.video.csink.lock().unwrap() = None;
                closing_early.push(p);
            }
        }
        let vert_used = self.stream.as_ref().is_some_and(|s| s.dests.iter().any(|d| d.2));
        let mut closing = closing_early;
        if !main_used {
            if let Some(p) = self.main.take() {
                *self.video.sink.lock().unwrap() = None;
                closing.push(p);
            }
        }
        if !vert_used {
            if let Some(p) = self.vert.take() {
                *self.video.vsink.lock().unwrap() = None;
                closing.push(p);
            }
        }
        {
            let mut hubs = self.audio.hubs.lock().unwrap();
            hubs.retain(|h| !closing.iter().any(|p| Arc::ptr_eq(&p.hub, h)));
        }
        self.update_priority();
        self.last = None;
        std::thread::Builder::new()
            .name("cierre".into())
            .spawn(move || {
                for p in closing {
                    let _ = p.enc_thread.join();
                    p.hub.close();
                }
                for h in waits.drain(..) {
                    let _ = h.join();
                }
            })
            .ok()
    }

    pub fn stop_stream(&mut self) -> Option<JoinHandle<()>> {
        let out = self.stream.take()?;
        out.stop.store(true, Ordering::SeqCst);
        let mut waits = Vec::new();
        for (st, h, vertical) in out.dests {
            let hub = if vertical { &self.vert } else { &self.main };
            if let Some(p) = hub {
                p.hub.remove(&st);
            }
            waits.push(h);
        }
        log::info!("transmisión terminada");
        self.finish(waits)
    }

    pub fn stop_record(&mut self) -> Option<JoinHandle<()>> {
        let rec = self.record.take()?;
        if let Some(p) = &self.main {
            p.hub.remove(&rec.stats);
        }
        *self.audio.tracks.lock().unwrap() = None;
        log::info!("grabación terminada: {}", rec.path);
        self.finish(vec![rec.handle])
    }

    pub fn stop_replay(&mut self) -> Option<JoinHandle<()>> {
        let r = self.replay.take()?;
        if let Some(p) = &self.main {
            p.hub.remove(&r.stats);
        }
        let mut waits = vec![r.handle];
        if let Some(rv) = self.replay_v.take() {
            if let Some(p) = &self.clip {
                p.hub.remove(&rv.stats);
            }
            waits.push(rv.handle);
        }
        log::info!("repetición instantánea apagada");
        self.finish(waits)
    }

    /// Para todo: transmisión, grabación y repetición.
    pub fn stop_live(&mut self) -> Option<JoinHandle<()>> {
        let hs = [self.stop_stream(), self.stop_record(), self.stop_replay()];
        std::thread::Builder::new()
            .name("cierre".into())
            .spawn(move || {
                for h in hs.into_iter().flatten() {
                    let _ = h.join();
                }
            })
            .ok()
    }

    /// Para la línea de comandos: transmite (si hay destinos) y graba (si hay archivo).
    pub fn start_live_with_recording(&mut self, s: &Settings, record: Option<String>) -> Result<()> {
        if s.dests.is_empty() && record.is_none() {
            bail!("agregá al menos un destino o activá la grabación");
        }
        if !s.dests.is_empty() {
            self.start_stream(s)?;
        }
        if let Some(p) = record {
            self.start_record(s, Some(p))?;
        }
        Ok(())
    }

    pub fn stats(&mut self) -> Stats {
        let now = Instant::now();
        let cpu = cpu_time_hns();
        let frames = encoder::FRAMES_ENCODED.load(Ordering::Relaxed);
        let bytes = encoder::VIDEO_BYTES.load(Ordering::Relaxed);
        let canvas = self.video.frames.load(Ordering::Relaxed);
        let dest_bytes: Vec<u64> = self.stream.iter().flat_map(|s| s.dests.iter().map(|d| d.0.bytes.load(Ordering::Relaxed))).collect();
        let (ram, ws) = memory_mb();
        let mut st = Stats { live: self.stream.is_some(), ram_mb: ram, working_set_mb: ws, ..Default::default() };
        let dt = self.last.as_ref().map(|l| now.duration_since(l.at).as_secs_f64().max(1e-3));
        if let (Some(last), Some(dt)) = (&self.last, dt) {
            st.cpu = (cpu - last.cpu) as f64 / 1e7 / dt * 100.0;
            st.fps = (frames - last.frames) as f64 / dt;
            st.canvas_fps = (canvas - last.canvas) as f64 / dt;
            st.video_kbps = (bytes - last.bytes) as f64 * 8.0 / 1000.0 / dt;
        }
        if let Some(s) = &self.stream {
            st.elapsed = s.started.elapsed();
            for (i, (d, _, _)) in s.dests.iter().enumerate() {
                let kbps = match (&self.last, dt) {
                    (Some(l), Some(dt)) => dest_bytes[i].saturating_sub(l.dest_bytes.get(i).copied().unwrap_or(dest_bytes[i])) as f64 * 8.0 / 1000.0 / dt,
                    _ => 0.0,
                };
                st.dests.push(DestStatus { name: d.name.clone(), state: d.state.load(Ordering::Relaxed), problem: d.problem.load(Ordering::Relaxed), kbps, dropped: d.dropped.load(Ordering::Relaxed), reconnects: d.reconnects.load(Ordering::Relaxed) });
            }
        }
        if let Some(p) = &self.main {
            st.encoder = p.encoder.clone();
        }
        if let Some(r) = &self.record {
            st.recording = true;
            st.rec_elapsed = r.started.elapsed();
            st.rec_path = r.path.clone();
        }
        st.replay = self.replay.is_some();
        st.skipped = capture::FRAMES_SKIPPED.load(Ordering::Relaxed);
        self.last = Some(Sample { at: now, cpu, frames, canvas, bytes, dest_bytes });
        st
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(h) = self.stop_live() {
            let _ = h.join();
        }
        self.video.stop.store(true, Ordering::SeqCst);
        self.audio.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.cap_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.audio_thread.take() {
            let _ = t.join();
        }
    }
}

pub fn state_label(state: u8) -> &'static str {
    match state {
        output::STATE_LIVE => tr("EN VIVO"),
        output::STATE_CONNECTING => tr("Conectando…"),
        output::STATE_RETRYING => tr("Reintentando…"),
        _ => "Terminado",
    }
}
