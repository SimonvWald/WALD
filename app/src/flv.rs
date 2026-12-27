//! Cuerpos de tags FLV (H.264 + AAC), AMF0 y escritura de archivos .flv.

use std::fs::File;
use std::io::{self, BufWriter, Write};

pub const TAG_AUDIO: u8 = 8;
pub const TAG_VIDEO: u8 = 9;
pub const TAG_SCRIPT: u8 = 18;

/// Separa un flujo H.264 Annex B (start codes 00 00 01 / 00 00 00 01) en NAL units.
pub fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let n = data.len();
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i + 3 <= n {
        let sc = if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                3
            } else if i + 4 <= n && data[i + 2] == 0 && data[i + 3] == 1 {
                4
            } else {
                0
            }
        } else {
            0
        };
        if sc > 0 {
            if let Some(s) = start {
                push_trimmed(&mut nals, &data[s..i]);
            }
            i += sc;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    match start {
        Some(s) => push_trimmed(&mut nals, &data[s..]),
        // Sin start codes: puede venir en formato AVCC (longitudes de 4 bytes).
        None => return split_avcc(data),
    }
    nals
}

fn push_trimmed<'a>(nals: &mut Vec<&'a [u8]>, nal: &'a [u8]) {
    let mut end = nal.len();
    while end > 0 && nal[end - 1] == 0 {
        end -= 1;
    }
    if end > 0 {
        nals.push(&nal[..end]);
    }
}

fn split_avcc(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let mut i = 0;
    while i + 4 <= data.len() {
        let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        i += 4;
        if len == 0 || i + len > data.len() {
            break;
        }
        nals.push(&data[i..i + len]);
        i += len;
    }
    nals
}

pub fn nal_type(nal: &[u8]) -> u8 {
    nal[0] & 0x1f
}

/// AVCDecoderConfigurationRecord dentro de un tag de video (secuencia).
pub fn avc_seq_header(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut v = vec![0x17, 0x00, 0, 0, 0, 0x01, sps[1], sps[2], sps[3], 0xFF, 0xE1];
    v.extend((sps.len() as u16).to_be_bytes());
    v.extend(sps);
    v.push(1);
    v.extend((pps.len() as u16).to_be_bytes());
    v.extend(pps);
    v
}

/// Un frame H.264 como tag FLV (NAL units con prefijo de longitud, sin SPS/PPS/AUD).
pub fn avc_frame(nals: &[&[u8]], key: bool) -> Vec<u8> {
    let size: usize = nals.iter().map(|n| n.len() + 4).sum();
    let mut v = Vec::with_capacity(5 + size);
    v.extend([if key { 0x17 } else { 0x27 }, 0x01, 0, 0, 0]);
    for nal in nals {
        if matches!(nal_type(nal), 7 | 8 | 9) {
            continue;
        }
        v.extend((nal.len() as u32).to_be_bytes());
        v.extend(*nal);
    }
    v
}

/// AudioSpecificConfig de AAC-LC, 48 kHz, estéreo.
pub const AAC_LC_48K_STEREO: [u8; 2] = [0x11, 0x90];

pub fn aac_seq_header(asc: &[u8]) -> Vec<u8> {
    let mut v = vec![0xAF, 0x00];
    v.extend(asc);
    v
}

pub fn aac_frame(raw: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(raw.len() + 2);
    v.extend([0xAF, 0x01]);
    v.extend(raw);
    v
}

// ---------- AMF0 ----------

#[derive(Default)]
pub struct Amf(pub Vec<u8>);

impl Amf {
    pub fn num(&mut self, v: f64) -> &mut Self {
        self.0.push(0);
        self.0.extend(v.to_be_bytes());
        self
    }
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.0.extend([1, v as u8]);
        self
    }
    pub fn str(&mut self, s: &str) -> &mut Self {
        self.0.push(2);
        self.key(s)
    }
    pub fn null(&mut self) -> &mut Self {
        self.0.push(5);
        self
    }
    pub fn obj(&mut self) -> &mut Self {
        self.0.push(3);
        self
    }
    pub fn ecma(&mut self, count: u32) -> &mut Self {
        self.0.push(8);
        self.0.extend(count.to_be_bytes());
        self
    }
    /// Nombre de propiedad dentro de un objeto (sin marcador de tipo).
    pub fn key(&mut self, s: &str) -> &mut Self {
        self.0.extend((s.len() as u16).to_be_bytes());
        self.0.extend(s.as_bytes());
        self
    }
    pub fn end(&mut self) -> &mut Self {
        self.0.extend([0, 0, 9]);
        self
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Num(f64),
    Bool(#[allow(dead_code)] bool),
    Str(String),
    Obj(Vec<(String, Value)>),
    Null,
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(props) => props.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// Decodifica una secuencia de valores AMF0 (lo suficiente para respuestas RTMP).
pub fn amf_decode(mut b: &[u8]) -> Vec<Value> {
    let mut out = Vec::new();
    while !b.is_empty() {
        match decode_value(&mut b) {
            Some(v) => out.push(v),
            None => break,
        }
    }
    out
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (h, t) = b.split_at(n);
    *b = t;
    Some(h)
}

fn read_key(b: &mut &[u8]) -> Option<String> {
    let len = u16::from_be_bytes(take(b, 2)?.try_into().ok()?) as usize;
    Some(String::from_utf8_lossy(take(b, len)?).into_owned())
}

fn read_props(b: &mut &[u8]) -> Option<Vec<(String, Value)>> {
    let mut props = Vec::new();
    loop {
        let key = read_key(b)?;
        if key.is_empty() && b.first() == Some(&9) {
            *b = &b[1..];
            return Some(props);
        }
        let v = decode_value(b)?;
        props.push((key, v));
    }
}

fn decode_value(b: &mut &[u8]) -> Option<Value> {
    let marker = take(b, 1)?[0];
    Some(match marker {
        0 => Value::Num(f64::from_be_bytes(take(b, 8)?.try_into().ok()?)),
        1 => Value::Bool(take(b, 1)?[0] != 0),
        2 => Value::Str(read_key(b)?),
        3 => Value::Obj(read_props(b)?),
        5 | 6 => Value::Null,
        8 => {
            take(b, 4)?;
            Value::Obj(read_props(b)?)
        }
        _ => return None,
    })
}

/// Cuerpo del mensaje `@setDataFrame onMetaData`.
pub fn metadata(width: u32, height: u32, fps: u32, video_kbps: u32, audio: bool) -> Vec<u8> {
    let mut a = Amf::default();
    a.str("@setDataFrame").str("onMetaData");
    a.ecma(if audio { 10 } else { 6 });
    a.key("width").num(width as f64);
    a.key("height").num(height as f64);
    a.key("framerate").num(fps as f64);
    a.key("videocodecid").num(7.0);
    a.key("videodatarate").num(video_kbps as f64);
    a.key("encoder").str("WALD");
    if audio {
        a.key("audiocodecid").num(10.0);
        a.key("audiodatarate").num(160.0);
        a.key("audiosamplerate").num(48000.0);
        a.key("stereo").bool(true);
    }
    a.end();
    a.0
}

// ---------- Archivo .flv ----------

pub struct FlvFile {
    w: BufWriter<File>,
}

impl FlvFile {
    pub fn create(path: &str, audio: bool) -> io::Result<Self> {
        let mut w = BufWriter::with_capacity(1 << 20, File::create(path)?);
        let flags = if audio { 0x05 } else { 0x01 };
        w.write_all(&[b'F', b'L', b'V', 1, flags, 0, 0, 0, 9, 0, 0, 0, 0])?;
        Ok(Self { w })
    }

    pub fn tag(&mut self, tag_type: u8, ts_ms: u32, body: &[u8]) -> io::Result<()> {
        // El script data se escribe sin "@setDataFrame" (eso es solo para RTMP).
        let body = if tag_type == TAG_SCRIPT { strip_set_data_frame(body) } else { body };
        let len = body.len() as u32;
        let mut h = [0u8; 11];
        h[0] = tag_type;
        h[1..4].copy_from_slice(&len.to_be_bytes()[1..]);
        h[4..7].copy_from_slice(&ts_ms.to_be_bytes()[1..]);
        h[7] = (ts_ms >> 24) as u8;
        self.w.write_all(&h)?;
        self.w.write_all(body)?;
        self.w.write_all(&(len + 11).to_be_bytes())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

fn strip_set_data_frame(body: &[u8]) -> &[u8] {
    const PREFIX: &[u8] = b"\x02\x00\x0d@setDataFrame";
    body.strip_prefix(PREFIX).unwrap_or(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annexb_with_both_start_codes() {
        let data = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9];
        let nals = split_annexb(&data);
        assert_eq!(nals, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9, 9][..]]);
    }

    #[test]
    fn frame_drops_parameter_sets() {
        let nals: Vec<&[u8]> = vec![&[0x67, 1], &[0x68, 2], &[0x65, 7, 7]];
        let body = avc_frame(&nals, true);
        assert_eq!(body, vec![0x17, 1, 0, 0, 0, 0, 0, 0, 3, 0x65, 7, 7]);
    }

    #[test]
    fn amf_roundtrip() {
        let mut a = Amf::default();
        a.str("_result").num(1.0).null().obj().key("code").str("ok").end();
        let v = amf_decode(&a.0);
        assert_eq!(v[0].as_str(), Some("_result"));
        assert_eq!(v[3].get("code").and_then(Value::as_str), Some("ok"));
    }
}
