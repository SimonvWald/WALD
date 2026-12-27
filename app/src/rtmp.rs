//! Cliente RTMP/RTMPS mínimo para publicar (handshake simple, AMF0, chunking).
//! RTMPS usa el TLS de Windows (SChannel): no suma librerías criptográficas propias.

use crate::flv::{amf_decode, Amf, Value};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const OUT_CHUNK: usize = 4096;
const CS_CONTROL: u8 = 2;
const CS_COMMAND: u8 = 3;
const CS_AUDIO: u8 = 4;
const CS_VIDEO: u8 = 6;

pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub app: String,
    pub key: String,
    pub tc_url: String,
}

pub fn parse_url(url: &str) -> Result<Url> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("rtmp://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("rtmps://") {
        (true, r)
    } else {
        bail!("la URL tiene que empezar con rtmp:// o rtmps://");
    };
    let (authority, path) = rest.split_once('/').context("falta /app/clave en la URL")?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().context("puerto inválido")?),
        None => (authority.to_string(), if tls { 443 } else { 1935 }),
    };
    let (app, key) = path.split_once('/').context("falta la clave de stream en la URL")?;
    if host.is_empty() || app.is_empty() || key.is_empty() {
        bail!("la URL tiene que ser rtmp(s)://servidor/app/clave");
    }
    let scheme = if tls { "rtmps" } else { "rtmp" };
    Ok(Url {
        tc_url: format!("{scheme}://{authority}/{app}"),
        tls,
        host,
        port,
        app: app.to_string(),
        key: key.to_string(),
    })
}

/// Oculta la clave de stream para mostrarla en pantalla.
pub fn redact(url: &str) -> String {
    match parse_url(url) {
        Ok(u) => {
            let scheme = if u.tls { "rtmps" } else { "rtmp" };
            let tail: String = u.key.chars().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect();
            format!("{scheme}://{}/{}/••••{tail}", u.host, u.app)
        }
        // Sin partirla no se sabe dónde está la clave: no se muestra nada.
        Err(_) => "••••".into(),
    }
}

// ---------- Transporte (TCP o TLS) ----------

enum Transport {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Transport {
    fn tcp(&self) -> &TcpStream {
        match self {
            Transport::Plain(s) => s,
            Transport::Tls(t) => t.get_ref(),
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.read(buf),
            Transport::Tls(t) => t.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.write(buf),
            Transport::Tls(t) => t.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.flush(),
            Transport::Tls(t) => t.flush(),
        }
    }
}

/// Lee con buffer encima del transporte (las lecturas de a pocos bytes son caras con TLS).
struct Buffered<'a> {
    io: &'a mut Transport,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for Buffered<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.buf.len() {
            self.buf.resize(16 * 1024, 0);
            let n = self.io.read(&mut self.buf)?;
            self.buf.truncate(n);
            self.pos = 0;
            if n == 0 {
                return Ok(0);
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ---------- Chunks ----------

fn encode_msg(out: &mut Vec<u8>, csid: u8, msg_type: u8, stream_id: u32, ts: u32, payload: &[u8]) {
    let ext = ts >= 0xFF_FFFF;
    out.push(csid & 0x3f);
    let t = if ext { 0xFF_FFFF } else { ts };
    out.extend(&t.to_be_bytes()[1..]);
    out.extend(&(payload.len() as u32).to_be_bytes()[1..]);
    out.push(msg_type);
    out.extend(stream_id.to_le_bytes());
    if ext {
        out.extend(ts.to_be_bytes());
    }
    for (i, chunk) in payload.chunks(OUT_CHUNK).enumerate() {
        if i > 0 {
            out.push(0xC0 | (csid & 0x3f));
            if ext {
                out.extend(ts.to_be_bytes());
            }
        }
        out.extend(chunk);
    }
}

#[derive(Default, Clone)]
struct CsState {
    len: usize,
    typ: u8,
    sid: u32,
    ext: bool,
    buf: Vec<u8>,
}

#[derive(Clone)]
struct ChunkReader {
    chunk_size: usize,
    states: HashMap<u32, CsState>,
}

impl ChunkReader {
    fn new() -> Self {
        Self { chunk_size: 128, states: HashMap::new() }
    }

    fn read_msg(&mut self, r: &mut impl Read) -> io::Result<(u8, u32, Vec<u8>)> {
        loop {
            let b0 = read_u8(r)?;
            let fmt = b0 >> 6;
            let csid = match b0 & 0x3f {
                0 => 64 + read_u8(r)? as u32,
                1 => 64 + read_u8(r)? as u32 + read_u8(r)? as u32 * 256,
                n => n as u32,
            };
            let st = self.states.entry(csid).or_default();
            if fmt <= 2 {
                let ts = read_u24(r)?;
                if fmt <= 1 {
                    st.len = read_u24(r)? as usize;
                    st.typ = read_u8(r)?;
                }
                if fmt == 0 {
                    let mut sid = [0u8; 4];
                    r.read_exact(&mut sid)?;
                    st.sid = u32::from_le_bytes(sid);
                }
                st.ext = ts == 0xFF_FFFF;
            }
            if st.ext {
                let mut e = [0u8; 4];
                r.read_exact(&mut e)?;
            }
            let n = (st.len - st.buf.len()).min(self.chunk_size);
            let start = st.buf.len();
            st.buf.resize(start + n, 0);
            r.read_exact(&mut st.buf[start..])?;
            if st.buf.len() == st.len {
                let payload = std::mem::take(&mut st.buf);
                let (typ, sid) = (st.typ, st.sid);
                if typ == 1 && payload.len() >= 4 {
                    self.chunk_size =
                        (u32::from_be_bytes(payload[..4].try_into().unwrap()) & 0x7fff_ffff).max(1) as usize;
                }
                return Ok((typ, sid, payload));
            }
        }
    }
}

fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_u24(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 3];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes([0, b[0], b[1], b[2]]))
}

fn is_ping(typ: u8, p: &[u8]) -> bool {
    typ == 4 && p.len() >= 6 && p[1] == 6
}

fn pong(p: &[u8]) -> Vec<u8> {
    let mut resp = vec![0, 7];
    resp.extend(&p[2..6]);
    resp
}

// ---------- Conexión ----------

pub struct Connection {
    io: Transport,
    out: Vec<u8>,
    cr: ChunkReader,
    inbox: Vec<u8>,
    stream_id: u32,
    dead: bool,
    last_poll: Instant,
}

impl Connection {
    pub fn connect(url: &Url) -> Result<Self> {
        let addr = (url.host.as_str(), url.port)
            .to_socket_addrs()
            .context("no se pudo resolver el servidor")?
            .next()
            .context("el servidor no tiene dirección")?;
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).context("no se pudo conectar")?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(10)))?;

        let io = if url.tls {
            // Solo para pruebas contra un servidor local con certificado propio.
            let insecure = std::env::var("VIVO_TLS_INSEGURO").is_ok_and(|v| v == "1");
            let connector = native_tls::TlsConnector::builder()
                .danger_accept_invalid_certs(insecure)
                .danger_accept_invalid_hostnames(insecure)
                .build()
                .context("no se pudo iniciar TLS")?;
            let tls = connector.connect(&url.host, tcp).map_err(|e| anyhow::anyhow!("falló TLS: {e}"))?;
            Transport::Tls(Box::new(tls))
        } else {
            Transport::Plain(tcp)
        };

        let mut c = Self {
            io,
            out: Vec::with_capacity(OUT_CHUNK * 2),
            cr: ChunkReader::new(),
            inbox: Vec::new(),
            stream_id: 0,
            dead: false,
            last_poll: Instant::now(),
        };
        c.handshake().context("falló el handshake RTMP")?;
        c.publish(url)?;
        c.io.tcp().set_read_timeout(None)?;
        Ok(c)
    }

    fn write_msg(&mut self, csid: u8, msg_type: u8, stream_id: u32, ts: u32, payload: &[u8]) -> io::Result<()> {
        encode_msg(&mut self.out, csid, msg_type, stream_id, ts, payload);
        self.write_out()
    }

    /// Manda todo lo que esté preparado, en un solo envío.
    fn write_out(&mut self) -> io::Result<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        let r = self.io.write_all(&self.out).and_then(|_| self.io.flush());
        self.out.clear();
        r
    }

    fn handshake(&mut self) -> io::Result<()> {
        let mut c0c1 = vec![0u8; 1537];
        c0c1[0] = 3;
        let mut seed =
            (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64) | 1;
        for b in &mut c0c1[9..] {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *b = seed as u8;
        }
        self.io.write_all(&c0c1)?;
        self.io.flush()?;
        let mut s0s1 = vec![0u8; 1537];
        self.io.read_exact(&mut s0s1)?;
        if s0s1[0] != 3 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "versión RTMP inesperada"));
        }
        self.io.write_all(&s0s1[1..])?; // C2 = eco de S1
        self.io.flush()?;
        let mut s2 = vec![0u8; 1536];
        self.io.read_exact(&mut s2)
    }

    fn publish(&mut self, url: &Url) -> Result<()> {
        self.write_msg(CS_CONTROL, 1, 0, 0, &(OUT_CHUNK as u32).to_be_bytes())?;

        let mut a = Amf::default();
        a.str("connect").num(1.0).obj();
        a.key("app").str(&url.app);
        a.key("type").str("nonprivate");
        a.key("flashVer").str("FMLE/3.0 (compatible; FMSc/1.0)");
        a.key("tcUrl").str(&url.tc_url);
        a.end();
        self.write_msg(CS_COMMAND, 20, 0, 0, &a.0)?;
        self.wait_command(|name, args| match name {
            "_result" if txn(args) == 1.0 => Some(Ok(())),
            "_error" => Some(Err(describe_error(args))),
            _ => None,
        })
        .context("el servidor rechazó la conexión")?;

        let mut a = Amf::default();
        a.str("releaseStream").num(2.0).null().str(&url.key);
        self.write_msg(CS_COMMAND, 20, 0, 0, &a.0)?;
        let mut a = Amf::default();
        a.str("FCPublish").num(3.0).null().str(&url.key);
        self.write_msg(CS_COMMAND, 20, 0, 0, &a.0)?;
        let mut a = Amf::default();
        a.str("createStream").num(4.0).null();
        self.write_msg(CS_COMMAND, 20, 0, 0, &a.0)?;
        self.stream_id = self
            .wait_command(|name, args| match name {
                "_result" if txn(args) == 4.0 => match args.get(3) {
                    Some(Value::Num(id)) => Some(Ok(*id as u32)),
                    _ => Some(Ok(1)),
                },
                "_error" if txn(args) == 4.0 => Some(Err(describe_error(args))),
                _ => None,
            })
            .context("createStream falló")?;

        let mut a = Amf::default();
        a.str("publish").num(5.0).null().str(&url.key).str("live");
        self.write_msg(CS_COMMAND, 20, self.stream_id, 0, &a.0)?;
        let publish = self.wait_command(|name, args| {
            if name != "onStatus" {
                return None;
            }
            let code = args.iter().find_map(|v| v.get("code")).and_then(Value::as_str).unwrap_or("");
            if code.contains("Publish.Start") {
                Some(Ok(()))
            } else if code.contains("Publish.") || code.contains("Error") || code.contains("Failed") {
                Some(Err(anyhow::anyhow!("{code}")))
            } else {
                None
            }
        });
        match publish {
            Ok(()) => Ok(()),
            // Algunos servidores no confirman el publish; si la conexión sigue viva, seguimos.
            Err(e) if is_timeout(&e) => {
                log::debug!("el servidor no confirmó el publish, se sigue igual");
                Ok(())
            }
            Err(e) => Err(e.context("el servidor rechazó el publish (¿clave de stream incorrecta?)")),
        }
    }

    fn wait_command<T>(&mut self, mut on: impl FnMut(&str, &[Value]) -> Option<Result<T>>) -> Result<T> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut pending: Vec<Vec<u8>> = Vec::new();
        let result = {
            let leftover = std::mem::take(&mut self.inbox);
            let mut r = Buffered { io: &mut self.io, buf: leftover, pos: 0 };
            loop {
                if Instant::now() > deadline {
                    break Err(io::Error::new(io::ErrorKind::TimedOut, "sin respuesta del servidor").into());
                }
                let (typ, _, payload) = match self.cr.read_msg(&mut r) {
                    Ok(m) => m,
                    Err(e) => break Err(e.into()),
                };
                if typ == 20 {
                    let args = amf_decode(&payload);
                    if let Some(name) = args.first().and_then(Value::as_str) {
                        if let Some(res) = on(name, &args) {
                            // Bytes leídos de más quedan para el próximo poll.
                            self.inbox.extend(&r.buf[r.pos..]);
                            break res;
                        }
                    }
                } else if is_ping(typ, &payload) {
                    pending.push(pong(&payload));
                }
            }
        };
        for p in pending {
            self.write_msg(CS_CONTROL, 4, 0, 0, &p)?;
        }
        result
    }

    /// Lee sin bloquear lo que mandó el servidor (pings, avisos) y detecta cierres.
    fn poll(&mut self) {
        self.last_poll = Instant::now();
        if self.io.tcp().set_nonblocking(true).is_err() {
            self.dead = true;
            return;
        }
        let mut tmp = [0u8; 4096];
        loop {
            match self.io.read(&mut tmp) {
                Ok(0) => {
                    self.dead = true;
                    break;
                }
                Ok(n) => self.inbox.extend(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.dead = true;
                    break;
                }
            }
        }
        if self.io.tcp().set_nonblocking(false).is_err() {
            self.dead = true;
        }
        loop {
            let mut cr = self.cr.clone();
            let mut cur: &[u8] = &self.inbox;
            let Ok((typ, _, payload)) = cr.read_msg(&mut cur) else { break };
            let used = self.inbox.len() - cur.len();
            self.cr = cr;
            self.inbox.drain(..used);
            if is_ping(typ, &payload) {
                let p = pong(&payload);
                if self.write_msg(CS_CONTROL, 4, 0, 0, &p).is_err() {
                    self.dead = true;
                }
            } else if typ == 20 {
                let args = amf_decode(&payload);
                if let Some(code) = args.iter().find_map(|v| v.get("code")).and_then(Value::as_str) {
                    log::debug!("servidor: {code}");
                }
            }
        }
    }

    pub fn is_dead(&mut self) -> bool {
        if !self.dead {
            self.poll();
        }
        self.dead
    }

    /// Manda un paquete ya.
    pub fn send(&mut self, tag_type: u8, ts_ms: u32, body: &[u8]) -> io::Result<()> {
        self.queue(tag_type, ts_ms, body);
        self.flush()
    }

    /// Prepara un paquete para mandarlo junto con otros en el próximo `flush`.
    pub fn queue(&mut self, tag_type: u8, ts_ms: u32, body: &[u8]) {
        let csid = if tag_type == crate::flv::TAG_VIDEO { CS_VIDEO } else { CS_AUDIO };
        encode_msg(&mut self.out, csid, tag_type, self.stream_id, ts_ms, body);
    }

    /// Bytes preparados que todavía no salieron.
    pub fn queued(&self) -> usize {
        self.out.len()
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if self.last_poll.elapsed() > Duration::from_millis(250) {
            self.poll();
        }
        if self.dead {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "el servidor cerró la conexión"));
        }
        self.write_out()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.io.tcp().shutdown(Shutdown::Both);
    }
}

fn txn(args: &[Value]) -> f64 {
    match args.get(1) {
        Some(Value::Num(n)) => *n,
        _ => -1.0,
    }
}

fn describe_error(args: &[Value]) -> anyhow::Error {
    let desc = args
        .iter()
        .find_map(|v| v.get("description").or_else(|| v.get("code")))
        .and_then(Value::as_str)
        .unwrap_or("error sin descripción");
    anyhow::anyhow!("{desc}")
}

fn is_timeout(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>()
        .map(|e| matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let u = parse_url("rtmp://live.twitch.tv/app/live_123_abc").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.app.as_str(), u.key.as_str()), ("live.twitch.tv", 1935, "app", "live_123_abc"));
        let u = parse_url("rtmp://127.0.0.1:1940/live/test").unwrap();
        assert_eq!((u.port, u.tc_url.as_str()), (1940, "rtmp://127.0.0.1:1940/live"));
        let u = parse_url("rtmps://a.rtmps.youtube.com/live2/abcd").unwrap();
        assert!(u.tls);
        assert_eq!((u.port, u.tc_url.as_str()), (443, "rtmps://a.rtmps.youtube.com/live2"));
        assert!(parse_url("rtmp://host/app").is_err());
        assert!(parse_url("http://host/app/key").is_err());
    }

    #[test]
    fn chunk_reader_resumes_after_partial_input() {
        let mut out = Vec::new();
        encode_msg(&mut out, 3, 20, 0, 0, &[7u8; 300]);
        let mut cr = ChunkReader::new();
        cr.chunk_size = 4096;
        let mut half: &[u8] = &out[..100];
        assert!(cr.clone().read_msg(&mut half).is_err());
        let mut full: &[u8] = &out;
        let (typ, _, p) = cr.read_msg(&mut full).unwrap();
        assert_eq!((typ, p.len()), (20, 300));
    }
}
