//! Reparte cada paquete codificado (una sola vez) a todos los destinos.
//! Cada destino tiene su propio hilo y cola: si uno se traba, no frena a los demás.

use crate::flv::{FlvFile, TAG_AUDIO, TAG_SCRIPT, TAG_VIDEO};
use crate::rtmp;
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender, TrySendError};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Meta,
    VideoSeq,
    AudioSeq,
    Video { key: bool },
    Audio,
}

pub struct Packet {
    pub kind: Kind,
    pub ts_ms: u32,
    pub body: Vec<u8>,
}

impl Packet {
    fn tag_type(&self) -> u8 {
        match self.kind {
            Kind::Meta => TAG_SCRIPT,
            Kind::VideoSeq | Kind::Video { .. } => TAG_VIDEO,
            Kind::AudioSeq | Kind::Audio => TAG_AUDIO,
        }
    }
}

pub const STATE_CONNECTING: u8 = 0;
pub const STATE_LIVE: u8 = 1;
pub const STATE_RETRYING: u8 = 2;
pub const STATE_DONE: u8 = 3;

/// Por qué no se pudo pasar la última grabación al formato elegido, para avisarlo en la ventana.
pub static CONVERT_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// Terminó una grabación a la que no le llegó ningún cuadro: el archivo se borró.
pub static EMPTY_RECORDING: AtomicBool = AtomicBool::new(false);

/// Por qué no se puede transmitir a un destino (0: no hay problema).
pub const PROBLEM_CONNECT: u8 = 1;
/// El servidor atendió, pero rechazó o cortó enseguida: casi siempre es la clave.
pub const PROBLEM_KEY: u8 = 2;

pub struct DestStats {
    pub name: String,
    pub state: AtomicU8,
    pub problem: AtomicU8,
    pub bytes: AtomicU64,
    pub dropped: AtomicU64,
    pub reconnects: AtomicU64,
}

struct Dest {
    tx: Sender<Arc<Packet>>,
    overflow: Arc<AtomicBool>,
    stats: Arc<DestStats>,
}

#[derive(Default, Clone)]
pub struct Headers {
    pub meta: Option<Arc<Packet>>,
    pub video: Option<Arc<Packet>>,
    pub audio: Option<Arc<Packet>>,
}

pub struct Hub {
    dests: Mutex<Vec<Dest>>,
    headers: Mutex<Headers>,
    /// Timestamp del paquete más nuevo publicado (para medir cuánto se atrasa cada destino).
    latest_ms: AtomicU32,
    /// Audio que espera al próximo cuadro de video para salir junto: cada destino se despierta y
    /// manda una vez por cuadro, en lugar de una por cada pedacito de audio.
    held: Mutex<Vec<Arc<Packet>>>,
}

/// Audio que se junta como mucho antes de mandarlo igual (3 bloques, 64 ms), por si no llega video.
const HOLD: usize = 3;

/// Atraso máximo de una transmisión: si un destino va más atrás, salta al próximo keyframe.
/// Así el retraso no crece con los cortes de red (la grabación nunca descarta).
/// Margen antes de descartar video atrasado. Con 1 s cualquier tirón de la conexión cortaba la
/// imagen hasta el próximo cuadro clave; 3 s lo absorbe y sigue siendo menos que el retraso de Kick.
pub const MAX_LAG_MS: u32 = 3000;

/// Tope de datos por envío (un cuadro clave grande va solo).
const MAX_BATCH: usize = 256 * 1024;

/// Unos ~10 s de paquetes a 30 fps con audio.
const QUEUE: usize = 768;

impl Hub {
    pub fn new() -> Self {
        Self { dests: Mutex::new(Vec::new()), headers: Mutex::new(Headers::default()), latest_ms: AtomicU32::new(0), held: Mutex::new(Vec::new()) }
    }

    pub fn publish(&self, p: Packet) {
        let p = Arc::new(p);
        if matches!(p.kind, Kind::Video { .. } | Kind::Audio) {
            self.latest_ms.fetch_max(p.ts_ms, Ordering::Relaxed);
        } else {
            let mut h = self.headers.lock().unwrap();
            match p.kind {
                Kind::Meta => h.meta = Some(p.clone()),
                Kind::VideoSeq => h.video = Some(p.clone()),
                Kind::AudioSeq => h.audio = Some(p.clone()),
                _ => {}
            }
        }
        // El candado queda tomado hasta terminar: así el orden es el mismo para todos los destinos.
        let mut held = self.held.lock().unwrap();
        let audio = matches!(p.kind, Kind::Audio);
        held.push(p);
        if audio && held.len() < HOLD {
            return;
        }
        for d in self.dests.lock().unwrap().iter() {
            d.push(&held);
        }
        held.clear();
    }

    pub fn headers(&self) -> Headers {
        self.headers.lock().unwrap().clone()
    }

    fn add(&self, name: String) -> (Receiver<Arc<Packet>>, Arc<AtomicBool>, Arc<DestStats>) {
        let (tx, rx) = bounded(QUEUE);
        let overflow = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(DestStats {
            name,
            state: AtomicU8::new(STATE_CONNECTING),
            problem: AtomicU8::new(0),
            bytes: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            reconnects: AtomicU64::new(0),
        });
        self.dests.lock().unwrap().push(Dest { tx, overflow: overflow.clone(), stats: stats.clone() });
        (rx, overflow, stats)
    }

    /// Saca un destino: su cola se cierra y su hilo termina.
    pub fn remove(&self, stats: &Arc<DestStats>) {
        self.dests.lock().unwrap().retain(|d| !Arc::ptr_eq(&d.stats, stats));
    }

    /// Cierra las colas: los hilos de destino terminan de enviar lo pendiente y salen.
    pub fn close(&self) {
        let mut held = self.held.lock().unwrap();
        for d in self.dests.lock().unwrap().drain(..) {
            d.push(&held);
        }
        held.clear();
    }
}

impl Dest {
    fn push(&self, packets: &[Arc<Packet>]) {
        for p in packets {
            match self.tx.try_send(p.clone()) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    // El destino va atrasado: descarta hasta el próximo keyframe.
                    self.overflow.store(true, Ordering::SeqCst);
                    self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => {}
            }
        }
    }
}

/// Envía paquetes a un "sink" respetando keyframes y timestamps relativos.
struct Feeder {
    need_key: bool,
    offset: Option<u32>,
}

impl Feeder {
    fn new() -> Self {
        Self { need_key: true, offset: None }
    }

    /// Devuelve el timestamp a usar, o None si el paquete se descarta.
    fn admit(&mut self, p: &Packet, overflow: &AtomicBool) -> Option<u32> {
        if overflow.swap(false, Ordering::SeqCst) {
            self.need_key = true;
        }
        match p.kind {
            Kind::Video { key } => {
                if self.need_key && !key {
                    return None;
                }
                self.need_key = false;
            }
            Kind::Audio if self.need_key => return None,
            _ => {}
        }
        let offset = *self.offset.get_or_insert(p.ts_ms);
        Some(p.ts_ms.saturating_sub(offset))
    }
}

/// Si el servidor corta antes de esto, no llegó a aceptar la transmisión.
const QUICK_CUT: Duration = Duration::from_secs(8);

pub fn spawn_rtmp(hub: &Arc<Hub>, url: String, name: String, stop: Arc<AtomicBool>) -> anyhow::Result<(Arc<DestStats>, JoinHandle<()>)> {
    let parsed = rtmp::parse_url(&url)?;
    let name = if name.is_empty() { rtmp::redact(&url) } else { name };
    let (rx, overflow, stats) = hub.add(name);
    let hub = hub.clone();
    let st = stats.clone();
    let handle = std::thread::Builder::new().name("destino".into()).spawn(move || {
        let mut backoff = 1u64;
        // Ya transmitió bien un rato: si después corta, es la conexión y no la clave.
        let mut was_live = false;
        // Espera antes de volver a probar. `false`: se terminó la transmisión.
        let wait = |secs: u64| -> bool {
            st.state.store(STATE_RETRYING, Ordering::Relaxed);
            for _ in 0..secs * 10 {
                if stop.load(Ordering::SeqCst) {
                    return false;
                }
                // Vacía la cola mientras espera para no mandar video viejo.
                while rx.try_recv().is_ok() {}
                std::thread::sleep(Duration::from_millis(100));
            }
            true
        };
        'conectar: while !stop.load(Ordering::SeqCst) {
            st.state.store(STATE_CONNECTING, Ordering::Relaxed);
            let mut conn = match rtmp::Connection::connect(&parsed) {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("{}: {e:#}. Reintento en {backoff} s", st.name);
                    let key = !was_live && format!("{e:#}").contains("clave de stream");
                    st.problem.store(if key { PROBLEM_KEY } else { PROBLEM_CONNECT }, Ordering::Relaxed);
                    if !wait(backoff) {
                        break 'conectar;
                    }
                    backoff = (backoff * 2).min(if was_live { 8 } else { 30 });
                    continue;
                }
            };
            log::info!("{}: en vivo", st.name);
            st.state.store(STATE_LIVE, Ordering::Relaxed);
            if st.problem.load(Ordering::Relaxed) == PROBLEM_CONNECT {
                st.problem.store(0, Ordering::Relaxed);
            }
            let live_at = Instant::now();
            while rx.try_recv().is_ok() {}

            let h = hub.headers();
            for p in [h.meta, h.video, h.audio].into_iter().flatten() {
                if conn.send(p.tag_type(), 0, &p.body).is_err() {
                    st.problem.store(if was_live { PROBLEM_CONNECT } else { PROBLEM_KEY }, Ordering::Relaxed);
                    if !wait(backoff) {
                        break 'conectar;
                    }
                    backoff = (backoff * 2).min(if was_live { 8 } else { 30 });
                    continue 'conectar;
                }
            }
            let mut audio_warned: Option<Instant> = None;
            let mut feeder = Feeder::new();
            loop {
                let p = match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(p) => p,
                    Err(RecvTimeoutError::Timeout) => {
                        if conn.is_dead() {
                            break;
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break 'conectar,
                };
                // Baja latencia: lo que quedó más de 1 s atrás ya no sirve en vivo.
                if matches!(p.kind, Kind::Video { .. } | Kind::Audio)
                    && hub.latest_ms.load(Ordering::Relaxed).saturating_sub(p.ts_ms) > MAX_LAG_MS
                {
                    // Solo el video atrasado obliga a esperar un cuadro clave. El audio atrasado se
                    // descarta solo: si arrastrara al video, la imagen quedaría congelada.
                    let audio = matches!(p.kind, Kind::Audio);
                    let warn = if audio {
                        let w = audio_warned.is_none_or(|t: Instant| t.elapsed() > Duration::from_secs(10));
                        if w {
                            audio_warned = Some(Instant::now());
                        }
                        w
                    } else {
                        !overflow.swap(true, Ordering::SeqCst)
                    };
                    if warn {
                        let kind = if audio { "audio" } else { "video" };
                        let lag = hub.latest_ms.load(Ordering::Relaxed).saturating_sub(p.ts_ms);
                        log::warn!("{}: la red va atrasada ({kind} {lag} ms atrás, cola {}), salto al cuadro más reciente", st.name, rx.len());
                    }
                    st.dropped.fetch_add(1, Ordering::Relaxed);
                    if conn.flush().is_err() {
                        break;
                    }
                    continue;
                }
                if st.problem.load(Ordering::Relaxed) != 0 && live_at.elapsed() > QUICK_CUT {
                    st.problem.store(0, Ordering::Relaxed);
                }
                if let Some(ts) = feeder.admit(&p, &overflow) {
                    conn.queue(p.tag_type(), ts, &p.body);
                    st.bytes.fetch_add(p.body.len() as u64, Ordering::Relaxed);
                }
                // Lo que ya está en la cola sale en el mismo envío (audio y video juntos).
                if !rx.is_empty() && conn.queued() < MAX_BATCH {
                    continue;
                }
                if let Err(e) = conn.flush() {
                    log::warn!("{}: se cortó ({e}). Reconectando…", st.name);
                    break;
                }
            }
            st.reconnects.fetch_add(1, Ordering::Relaxed);
            st.state.store(STATE_RETRYING, Ordering::Relaxed);
            if live_at.elapsed() < QUICK_CUT {
                // Cortó apenas empezó: se avisa y se espera, para no insistirle sin parar.
                log::warn!("{}: cortó apenas empezó{}. Reintento en {backoff} s", st.name, if was_live { "" } else { " (¿clave de stream incorrecta?)" });
                st.problem.store(if was_live { PROBLEM_CONNECT } else { PROBLEM_KEY }, Ordering::Relaxed);
                if !wait(backoff) {
                    break 'conectar;
                }
                backoff = (backoff * 2).min(if was_live { 8 } else { 30 });
            } else {
                was_live = true;
                backoff = 1;
            }
        }
        st.state.store(STATE_DONE, Ordering::Relaxed);
    })?;
    Ok((stats, handle))
}

/// Si `path` no termina en .flv, se graba en un .flv (que se puede abrir aunque se corte la luz) y al
/// terminar se pasa al formato elegido sin perder calidad. `size`: tamaño de la imagen.
///
/// `start`: si se pasa, ahí se anota el momento del primer cuadro grabado (para alinear las pistas separadas).
pub fn spawn_recorder(hub: &Arc<Hub>, path: String, size: (u32, u32), audio: bool, start: Option<Arc<AtomicU64>>) -> anyhow::Result<(Arc<DestStats>, JoinHandle<()>)> {
    let convert = [".mp4", ".mkv", ".mov"].iter().find_map(|e| path.strip_suffix(e)).map(|b| {
        // Un nombre libre: si ya hay un .flv que se llama igual, no es nuestro.
        let free = (1..).map(|n| if n == 1 { format!("{b}.flv") } else { format!("{b}-{n}.flv") }).find(|f| !std::path::Path::new(f).exists());
        (free.unwrap(), path.clone())
    });
    let written = convert.as_ref().map_or(&path, |(flv, _)| flv).clone();
    let mut file = FlvFile::create(&written, audio)?;
    let (rx, overflow, stats) = hub.add(format!("grabación {path}"));
    let st = stats.clone();
    let hub2 = hub.clone();
    let handle = std::thread::Builder::new().name("grabacion".into()).spawn(move || {
        st.state.store(STATE_LIVE, Ordering::Relaxed);
        let mut feeder = Feeder::new();
        let mut wrote_headers = (false, false, false);
        let mut video = false;
        // Si la grabación empieza con la transmisión ya en marcha, los headers ya pasaron.
        let h = hub2.headers();
        let late: Vec<Arc<Packet>> = [h.meta, h.video, h.audio].into_iter().flatten().collect();
        for p in late.into_iter().chain(rx.iter()) {
            // Los headers se escriben una vez, en cuanto llegan.
            let first = match p.kind {
                Kind::Meta => !std::mem::replace(&mut wrote_headers.0, true),
                Kind::VideoSeq => !std::mem::replace(&mut wrote_headers.1, true),
                Kind::AudioSeq => !std::mem::replace(&mut wrote_headers.2, true),
                _ => true,
            };
            if !first {
                continue;
            }
            // Audio de antes del primer cuadro: si entrara, todo el sonido del archivo quedaría corrido.
            if matches!(p.kind, Kind::Audio) && feeder.offset.is_some_and(|o| p.ts_ms < o) {
                continue;
            }
            let ts = match p.kind {
                Kind::Meta | Kind::VideoSeq | Kind::AudioSeq => 0,
                _ => match feeder.admit(&p, &overflow) {
                    Some(ts) => {
                        if let (Some(s), Some(o)) = (&start, feeder.offset) {
                            if s.load(Ordering::Relaxed) == u64::MAX {
                                s.store(o as u64, Ordering::Relaxed);
                            }
                        }
                        ts
                    }
                    None => continue,
                },
            };
            if let Err(e) = file.tag(p.tag_type(), ts, &p.body) {
                log::error!("no se pudo escribir la grabación: {e}");
                break;
            }
            st.bytes.fetch_add(p.body.len() as u64, Ordering::Relaxed);
            video |= matches!(p.kind, Kind::Video { .. });
        }
        let _ = file.flush();
        drop(file);
        if !video {
            log::warn!("a la grabación no le llegó ningún cuadro: se borra {written}");
            let _ = std::fs::remove_file(&written);
            EMPTY_RECORDING.store(true, Ordering::SeqCst);
            st.state.store(STATE_DONE, Ordering::Relaxed);
            return;
        }
        if let Some((flv, out)) = convert {
            match crate::mp4::from_flv(&flv, &out, size.0, size.1) {
                Ok(()) => {
                    log::info!("grabación lista: {out}");
                    let _ = std::fs::remove_file(&flv);
                }
                Err(e) => {
                    log::error!("no se pudo pasar la grabación al formato elegido (queda en {flv}): {e:#}");
                    *CONVERT_ERROR.lock().unwrap() = Some(format!("{e:#}"));
                }
            }
        }
        st.state.store(STATE_DONE, Ordering::Relaxed);
    })?;
    Ok((stats, handle))
}

/// Búfer de la repetición instantánea: guarda en memoria los últimos segundos ya codificados.
pub struct Replay {
    pub stats: Arc<DestStats>,
    pub handle: JoinHandle<()>,
    pub buffer: Arc<Mutex<std::collections::VecDeque<Arc<Packet>>>>,
    /// Cuánto se guarda. Se puede cambiar con la repetición prendida, sin perder lo que ya juntó.
    pub seconds: Arc<AtomicU32>,
}

pub fn spawn_replay(hub: &Arc<Hub>, seconds: u32) -> anyhow::Result<Replay> {
    let (rx, _overflow, stats) = hub.add("repetición".into());
    let buffer: Arc<Mutex<std::collections::VecDeque<Arc<Packet>>>> = Arc::default();
    let buf = buffer.clone();
    let st = stats.clone();
    let seconds = Arc::new(AtomicU32::new(seconds));
    let secs = seconds.clone();
    let handle = std::thread::Builder::new().name("repeticion".into()).spawn(move || {
        st.state.store(STATE_LIVE, Ordering::Relaxed);
        for p in rx.iter() {
            if !matches!(p.kind, Kind::Video { .. } | Kind::Audio) {
                continue;
            }
            // Se guarda un GOP (2 s) de más para que siempre haya un keyframe al principio del clip.
            let keep_ms = secs.load(Ordering::Relaxed) * 1000 + 2500;
            let newest = p.ts_ms;
            let mut b = buf.lock().unwrap();
            b.push_back(p);
            while b.front().is_some_and(|f| newest.saturating_sub(f.ts_ms) > keep_ms) {
                b.pop_front();
            }
        }
        st.state.store(STATE_DONE, Ordering::Relaxed);
    })?;
    Ok(Replay { stats, handle, buffer, seconds })
}

impl Replay {
    /// Copia lo que hay que guardar: desde el último keyframe anterior al inicio de la ventana.
    pub fn snapshot(&self) -> Vec<Arc<Packet>> {
        let b = self.buffer.lock().unwrap();
        let Some(newest) = b.back().map(|p| p.ts_ms) else { return Vec::new() };
        let from = newest.saturating_sub(self.seconds.load(Ordering::Relaxed) * 1000);
        let start = b
            .iter()
            .enumerate()
            .filter(|(_, p)| matches!(p.kind, Kind::Video { key: true }) && p.ts_ms <= from)
            .map(|(i, _)| i)
            .last()
            .or_else(|| b.iter().position(|p| matches!(p.kind, Kind::Video { key: true })))
            .unwrap_or(0);
        b.iter().skip(start).cloned().collect()
    }

    /// Como `snapshot`, pero empezando en el keyframe más cercano a `ts_ms` (para que dos clips
    /// de encoders distintos arranquen en el mismo momento).
    pub fn snapshot_near(&self, ts_ms: u32) -> Vec<Arc<Packet>> {
        let b = self.buffer.lock().unwrap();
        let start = b
            .iter()
            .enumerate()
            .filter(|(_, p)| matches!(p.kind, Kind::Video { key: true }))
            .min_by_key(|(_, p)| p.ts_ms.abs_diff(ts_ms))
            .map(|(i, _)| i)
            .unwrap_or(0);
        b.iter().skip(start).cloned().collect()
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    /// Alargar la duración con la repetición prendida no borra lo que ya estaba guardado, y achicarla recorta el clip.
    #[test]
    fn cambia_la_duracion_sin_perder() {
        let p = |ts: u32| Arc::new(Packet { kind: Kind::Video { key: ts % 2000 == 0 }, ts_ms: ts, body: Vec::new() });
        let hub = Arc::new(Hub::new());
        let r = spawn_replay(&hub, 30).unwrap();
        r.buffer.lock().unwrap().extend((0..=60).map(|s| p(s * 1000)));
        let len = |r: &Replay| r.snapshot().last().unwrap().ts_ms - r.snapshot()[0].ts_ms;
        assert_eq!(len(&r), 30_000);
        r.seconds.store(60, Ordering::Relaxed);
        assert_eq!(len(&r), 60_000);
        r.seconds.store(10, Ordering::Relaxed);
        assert_eq!(len(&r), 10_000);
    }
}
