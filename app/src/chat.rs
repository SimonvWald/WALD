//! Chat de Kick en tiempo real (solo lectura): el mismo canal público que usa la página.
//! Se busca el número de sala del canal y se escucha por WebSocket (servicio Pusher).

use anyhow::{bail, Context, Result};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const PUSHER_HOST: &str = "ws-us2.pusher.com";
const PUSHER_KEY: &str = "34bf7a0ff419a2a775b9";
const MAX_MESSAGES: usize = 300;

#[derive(Clone)]
pub struct Message {
    pub user: String,
    pub color: [u8; 3],
    pub text: String,
    pub at: Instant,
}

#[derive(Default)]
pub struct Shared {
    pub messages: Mutex<VecDeque<Message>>,
    pub status: Mutex<String>,
    pub connected: AtomicBool,
    stop: AtomicBool,
    /// Se suma cada mensaje nuevo (para redibujar la interfaz solo cuando hace falta).
    pub count: std::sync::atomic::AtomicU64,
}

pub struct Chat {
    pub channel: String,
    pub shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Chat {
    /// Empieza a escuchar el chat de un canal de Kick (por ejemplo «midudev»).
    pub fn kick(channel: &str) -> Self {
        let channel = channel.trim().trim_start_matches("https://").trim_start_matches("kick.com/").trim_matches('/').to_lowercase();
        let shared = Arc::new(Shared::default());
        *shared.status.lock().unwrap() = "Conectando…".into();
        let (sh, ch) = (shared.clone(), channel.clone());
        let thread = std::thread::Builder::new()
            .name("chat-kick".into())
            .spawn(move || {
                let mut wait = 2;
                while !sh.stop.load(Ordering::Relaxed) {
                    if let Err(e) = listen(&ch, &sh) {
                        log::warn!("chat de Kick: {e:#}");
                        *sh.status.lock().unwrap() = crate::tf!("Sin conexión: {}. Reintentando…", e);
                    }
                    sh.connected.store(false, Ordering::Relaxed);
                    for _ in 0..wait * 10 {
                        if sh.stop.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    wait = (wait * 2).min(30);
                }
            })
            .ok();
        Self { channel, shared, thread }
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // El hilo revisa la señal cada segundo como mucho; no se espera para no trabar la interfaz.
        drop(self.thread.take());
    }
}

fn tls(host: &str) -> Result<native_tls::TlsStream<TcpStream>> {
    let tcp = TcpStream::connect((host, 443)).with_context(|| crate::tf!("no se pudo conectar a {}", host))?;
    tcp.set_read_timeout(Some(Duration::from_secs(1)))?;
    tcp.set_nodelay(true)?;
    let conn = native_tls::TlsConnector::new()?;
    Ok(conn.connect(host, tcp)?)
}

/// Lee la respuesta HTTP hasta el final del encabezado; devuelve (encabezado, resto ya leído).
fn read_head(s: &mut impl Read, deadline: Instant) -> Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..p]).into_owned();
            return Ok((head, buf[p + 4..].to_vec()));
        }
        if Instant::now() > deadline {
            bail!("{}", crate::i18n::tr("el servidor no respondió"));
        }
        match s.read(&mut tmp) {
            Ok(0) => bail!("{}", crate::i18n::tr("se cortó la conexión")),
            Ok(n) => buf.extend(&tmp[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Número de sala de chat y número de canal.
fn chatroom_id(channel: &str) -> Result<(u64, u64)> {
    let v = channel_json(channel)?;
    let room = v["chatroom"]["id"].as_u64().context(crate::i18n::tr("el canal no tiene chat"))?;
    Ok((room, v["id"].as_u64().unwrap_or(0)))
}

/// Espectadores de un canal de Kick ahora (None si no está en vivo). Usa la página pública
/// del canal, así funciona aunque no hayas conectado tu app de Kick.
pub fn kick_viewers(channel: &str) -> Result<Option<u64>> {
    let v = channel_json(channel)?;
    let ls = &v["livestream"];
    if ls.is_null() || ls["is_live"].as_bool() == Some(false) {
        return Ok(None);
    }
    Ok(ls["viewer_count"].as_u64().or(ls["viewers"].as_u64()))
}

/// Datos públicos de un canal de Kick (kick.com/api/v2/channels/…).
fn channel_json(channel: &str) -> Result<serde_json::Value> {
    if channel.is_empty() || !channel.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        bail!("{}", crate::i18n::tr("nombre de canal inválido"));
    }
    let mut s = tls("kick.com")?;
    let req = format!(
        "GET /api/v2/channels/{channel} HTTP/1.1\r\nHost: kick.com\r\nUser-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64)\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes())?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let (head, mut body) = read_head(&mut s, deadline)?;
    let mut tmp = [0u8; 8192];
    loop {
        match s.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => body.extend(&tmp[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if Instant::now() > deadline {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let code = head.split_whitespace().nth(1).unwrap_or("");
    if code == "404" {
        bail!("{}", crate::tf!("el canal «{}» no existe en Kick", channel));
    }
    if code != "200" {
        bail!("Kick respondió {code}");
    }
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body = dechunk(&body);
    }
    serde_json::from_slice(&body).context("respuesta de Kick ilegible")
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let Some(end) = b[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let line = String::from_utf8_lossy(&b[i..i + end]);
        let Ok(n) = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16) else { break };
        i += end + 2;
        if n == 0 || i + n > b.len() {
            break;
        }
        out.extend(&b[i..i + n]);
        i += n + 2;
    }
    out
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                s.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn send_frame(s: &mut impl Write, opcode: u8, payload: &[u8]) -> Result<()> {
    let mut f = vec![0x80 | opcode];
    let n = payload.len();
    if n < 126 {
        f.push(0x80 | n as u8);
    } else if n < 65536 {
        f.push(0x80 | 126);
        f.extend((n as u16).to_be_bytes());
    } else {
        f.push(0x80 | 127);
        f.extend((n as u64).to_be_bytes());
    }
    let mask = (crate::clock::now_hns() as u32 ^ 0x5a17_c3e9).to_be_bytes();
    f.extend(mask);
    f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    s.write_all(&f)?;
    Ok(())
}

/// Saca de `buf` un cuadro completo de WebSocket: (opcode, contenido).
fn take_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let mut len = (buf[1] & 0x7f) as usize;
    let mut i = 2;
    if len == 126 {
        if buf.len() < 4 {
            return None;
        }
        len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        i = 4;
    } else if len == 127 {
        if buf.len() < 10 {
            return None;
        }
        len = u64::from_be_bytes(buf[2..10].try_into().ok()?) as usize;
        i = 10;
    }
    let mask = if masked {
        if buf.len() < i + 4 {
            return None;
        }
        let m = [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]];
        i += 4;
        Some(m)
    } else {
        None
    };
    if buf.len() < i + len {
        return None;
    }
    let mut payload = buf[i..i + len].to_vec();
    if let Some(m) = mask {
        for (k, b) in payload.iter_mut().enumerate() {
            *b ^= m[k % 4];
        }
    }
    buf.drain(..i + len);
    Some((opcode, payload))
}

/// Los emotes llegan como «[emote:123:nombre]»: se muestran como «nombre».
fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(p) = rest.find("[emote:") {
        out += &rest[..p];
        let after = &rest[p + 7..];
        match after.find(']') {
            Some(e) => {
                let inner = &after[..e];
                out += inner.split(':').nth(1).unwrap_or("");
                rest = &after[e + 1..];
            }
            None => {
                out += &rest[p..];
                rest = "";
            }
        }
    }
    out + rest
}

fn hex_color(s: &str) -> [u8; 3] {
    let h = s.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("cc"), 16).unwrap_or(0xcc);
    if h.len() >= 6 {
        [p(0), p(2), p(4)]
    } else {
        [200, 200, 210]
    }
}

fn listen(channel: &str, sh: &Shared) -> Result<()> {
    *sh.status.lock().unwrap() = crate::tf!("Buscando el canal {}…", channel);
    let (room, chan) = chatroom_id(channel)?;
    let mut s = tls(PUSHER_HOST)?;
    let key: [u8; 16] = std::array::from_fn(|i| (crate::clock::now_hns() >> (i % 8 * 8)) as u8 ^ (i as u8).wrapping_mul(37));
    let req = format!(
        "GET /app/{PUSHER_KEY}?protocol=7&client=js&version=8.4.0&flash=false HTTP/1.1\r\nHost: {PUSHER_HOST}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nOrigin: https://kick.com\r\n\r\n",
        base64(&key)
    );
    s.write_all(req.as_bytes())?;
    let (head, mut buf) = read_head(&mut s, Instant::now() + Duration::from_secs(15))?;
    if !head.starts_with("HTTP/1.1 101") {
        bail!("el chat no aceptó la conexión ({})", head.lines().next().unwrap_or(""));
    }
    // El chat va por la sala; seguidores, subs y regalos llegan por los canales del canal.
    let mut subs = vec![format!("chatrooms.{room}.v2"), format!("chatroom_{room}")];
    if chan != 0 {
        subs.push(format!("channel.{chan}"));
        subs.push(format!("channel_{chan}"));
    }
    for c in &subs {
        let sub = format!(r#"{{"event":"pusher:subscribe","data":{{"auth":"","channel":"{c}"}}}}"#);
        send_frame(&mut s, 1, sub.as_bytes())?;
    }
    *sh.status.lock().unwrap() = crate::tf!("Conectado al chat de {}", channel);
    sh.connected.store(true, Ordering::Relaxed);
    let mut last_rx = Instant::now();
    let mut tmp = [0u8; 16384];
    while !sh.stop.load(Ordering::Relaxed) {
        match s.read(&mut tmp) {
            Ok(0) => bail!("{}", crate::i18n::tr("el chat cerró la conexión")),
            Ok(n) => {
                buf.extend(&tmp[..n]);
                last_rx = Instant::now();
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
        while let Some((op, payload)) = take_frame(&mut buf) {
            match op {
                1 => handle(&payload, sh, &mut s)?,
                8 => bail!("{}", crate::i18n::tr("el chat cerró la conexión")),
                9 => send_frame(&mut s, 10, &payload)?,
                _ => {}
            }
        }
        // Pusher pide un ping si no hay actividad en dos minutos.
        if last_rx.elapsed() > Duration::from_secs(100) {
            send_frame(&mut s, 1, br#"{"event":"pusher:ping","data":{}}"#)?;
            last_rx = Instant::now();
        }
    }
    let _ = send_frame(&mut s, 8, &[]);
    Ok(())
}

fn handle(payload: &[u8], sh: &Shared, s: &mut impl Write) -> Result<()> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) else { return Ok(()) };
    let event = v["event"].as_str().unwrap_or("");
    if std::env::var_os("VIVO_KICK_RAW").is_some() && !event.ends_with("ChatMessageEvent") {
        let d = v["data"].to_string();
        eprintln!("EVENTO {} [{}] {}", event, v["channel"].as_str().unwrap_or(""), &d[..d.len().min(600)]);
    }
    match event {
        "pusher:ping" => send_frame(s, 1, br#"{"event":"pusher:pong","data":{}}"#)?,
        "pusher:error" => log::warn!("chat de Kick: {}", v["data"]),
        e if !e.starts_with("pusher") && !e.ends_with("ChatMessageEvent") => {
            let data: serde_json::Value = match &v["data"] {
                serde_json::Value::String(t) => serde_json::from_str(t).unwrap_or_default(),
                d => d.clone(),
            };
            if let Some(a) = crate::alerts::from_kick(e, &data) {
                // También queda en el chat, resaltada.
                let mut m = sh.messages.lock().unwrap();
                let [r, g, b] = a.kind.color();
                m.push_back(Message { user: format!("🔔 {}", a.user), color: [r, g, b], text: a.detail.clone(), at: Instant::now() });
                while m.len() > MAX_MESSAGES {
                    m.pop_front();
                }
                sh.count.fetch_add(1, Ordering::Relaxed);
                drop(m);
                crate::alerts::push(a);
            }
        }
        e if e.ends_with("ChatMessageEvent") => {
            // El contenido viene como texto JSON dentro del campo «data».
            let data: serde_json::Value = match &v["data"] {
                serde_json::Value::String(t) => serde_json::from_str(t).unwrap_or_default(),
                d => d.clone(),
            };
            let user = data["sender"]["username"].as_str().unwrap_or("?").to_string();
            let color = hex_color(data["sender"]["identity"]["color"].as_str().unwrap_or(""));
            let text = clean(data["content"].as_str().unwrap_or(""));
            let mut m = sh.messages.lock().unwrap();
            m.push_back(Message { user, color, text, at: Instant::now() });
            while m.len() > MAX_MESSAGES {
                m.pop_front();
            }
            sh.count.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_y_emotes() {
        assert_eq!(base64(b"hola"), "aG9sYQ==");
        assert_eq!(clean("jaja [emote:37226:KEKW] buenísimo"), "jaja KEKW buenísimo");
        assert_eq!(hex_color("#FF0080"), [255, 0, 128]);
        let mut b = vec![0x81, 3, b'a', b'b', b'c', 0x89];
        assert_eq!(take_frame(&mut b), Some((1, b"abc".to_vec())));
        assert_eq!(b, vec![0x89]);
    }
}
