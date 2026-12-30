//! Escritor MP4 mínimo (H.264 + AAC) para los clips de la repetición instantánea y las grabaciones.
//! Los clips se arman en memoria y se escriben con el índice al principio, así se puede subir a
//! cualquier red social o abrir en el celular sin convertir.

use crate::output::{Kind, Packet};
use anyhow::{bail, Context, Result};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

/// Arma una caja MP4: tamaño + tipo + contenido.
fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 8);
    v.extend(((body.len() + 8) as u32).to_be_bytes());
    v.extend(kind);
    v.extend(body);
    v
}

/// Caja "completa" (con versión y flags).
fn fbx(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(body.len() + 4);
    b.push(version);
    b.extend(&flags.to_be_bytes()[1..]);
    b.extend(body);
    bx(kind, &b)
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

fn matrix() -> Vec<u8> {
    MATRIX.iter().flat_map(|m| m.to_be_bytes()).collect()
}

struct Track {
    video: bool,
    timescale: u32,
    /// (tamaño, duración, es keyframe, posición en el mdat)
    samples: Vec<(u32, u32, bool, u64)>,
    duration: u64,
    config: Vec<u8>,
    /// Más de 4 GB: las posiciones van en 64 bits.
    big: bool,
}

fn stts(t: &Track) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in &t.samples {
        match runs.last_mut() {
            Some((n, d)) if *d == s.1 => *n += 1,
            _ => runs.push((1, s.1)),
        }
    }
    let mut b = (runs.len() as u32).to_be_bytes().to_vec();
    for (n, d) in runs {
        b.extend(n.to_be_bytes());
        b.extend(d.to_be_bytes());
    }
    fbx(b"stts", 0, 0, &b)
}

fn stbl(t: &Track, width: u32, height: u32, mdat_start: u64) -> Vec<u8> {
    let entry = if t.video {
        let mut e = vec![0u8; 6];
        e.extend(1u16.to_be_bytes());
        e.extend([0u8; 16]);
        e.extend((width as u16).to_be_bytes());
        e.extend((height as u16).to_be_bytes());
        e.extend(0x0048_0000u32.to_be_bytes());
        e.extend(0x0048_0000u32.to_be_bytes());
        e.extend([0u8; 4]);
        e.extend(1u16.to_be_bytes());
        e.extend([0u8; 32]);
        e.extend(0x0018u16.to_be_bytes());
        e.extend((-1i16).to_be_bytes());
        e.extend(bx(b"avcC", &t.config));
        bx(b"avc1", &e)
    } else {
        let asc = &t.config;
        let dsi = cat(&[&[0x05, asc.len() as u8], asc]);
        let mut dcd = vec![0x40, 0x15, 0, 0, 0];
        dcd.extend(160_000u32.to_be_bytes());
        dcd.extend(160_000u32.to_be_bytes());
        dcd.extend(&dsi);
        let dcd = cat(&[&[0x04, dcd.len() as u8], &dcd]);
        let mut es = vec![0, 0, 0];
        es.extend(&dcd);
        es.extend([0x06, 0x01, 0x02]);
        let es = cat(&[&[0x03, es.len() as u8], &es]);
        let esds = fbx(b"esds", 0, 0, &es);
        let mut e = vec![0u8; 6];
        e.extend(1u16.to_be_bytes());
        e.extend([0u8; 8]);
        e.extend(2u16.to_be_bytes());
        e.extend(16u16.to_be_bytes());
        e.extend([0u8; 4]);
        e.extend((48_000u32 << 16).to_be_bytes());
        e.extend(esds);
        bx(b"mp4a", &e)
    };
    let stsd = fbx(b"stsd", 0, 0, &cat(&[&1u32.to_be_bytes(), &entry]));
    let n = t.samples.len() as u32;
    let mut stss = Vec::new();
    if t.video {
        let keys: Vec<u32> = t.samples.iter().enumerate().filter(|(_, s)| s.2).map(|(i, _)| i as u32 + 1).collect();
        let mut b = (keys.len() as u32).to_be_bytes().to_vec();
        for k in keys {
            b.extend(k.to_be_bytes());
        }
        stss = fbx(b"stss", 0, 0, &b);
    }
    let stsc = fbx(b"stsc", 0, 0, &cat(&[&1u32.to_be_bytes(), &1u32.to_be_bytes(), &1u32.to_be_bytes(), &1u32.to_be_bytes()]));
    let mut sz = 0u32.to_be_bytes().to_vec();
    sz.extend(n.to_be_bytes());
    for s in &t.samples {
        sz.extend(s.0.to_be_bytes());
    }
    let stsz = fbx(b"stsz", 0, 0, &sz);
    let mut co = n.to_be_bytes().to_vec();
    for s in &t.samples {
        if t.big {
            co.extend((mdat_start + s.3).to_be_bytes());
        } else {
            co.extend(((mdat_start + s.3) as u32).to_be_bytes());
        }
    }
    let stco = fbx(if t.big { b"co64" } else { b"stco" }, 0, 0, &co);
    bx(b"stbl", &cat(&[&stsd, &stts(t), &stss, &stsc, &stsz, &stco]))
}

fn trak(t: &Track, id: u32, width: u32, height: u32, mdat_start: u64) -> Vec<u8> {
    let movie_dur = (t.duration * 1000 / t.timescale as u64) as u32;
    let mut tk = vec![0u8; 8];
    tk.extend(id.to_be_bytes());
    tk.extend([0u8; 4]);
    tk.extend(movie_dur.to_be_bytes());
    tk.extend([0u8; 8]);
    tk.extend([0u8; 4]);
    tk.extend(if t.video { 0u16 } else { 0x0100u16 }.to_be_bytes());
    tk.extend([0u8; 2]);
    tk.extend(matrix());
    let (w, h) = if t.video { (width, height) } else { (0, 0) };
    tk.extend((w << 16).to_be_bytes());
    tk.extend((h << 16).to_be_bytes());
    let tkhd = fbx(b"tkhd", 0, 3, &tk);

    // Más de 24 h de audio no entran en 32 bits.
    let long = t.duration > u32::MAX as u64;
    let mut md = vec![0u8; if long { 16 } else { 8 }];
    md.extend(t.timescale.to_be_bytes());
    if long {
        md.extend(t.duration.to_be_bytes());
    } else {
        md.extend((t.duration as u32).to_be_bytes());
    }
    md.extend(0x55c4u16.to_be_bytes());
    md.extend([0u8; 2]);
    let mdhd = fbx(b"mdhd", long as u8, 0, &md);
    let (handler, name): (&[u8; 4], &[u8]) = if t.video { (b"vide", b"Video\0") } else { (b"soun", b"Audio\0") };
    let hdlr = fbx(b"hdlr", 0, 0, &cat(&[&[0u8; 4], handler, &[0u8; 12], name]));
    let xmhd = if t.video { fbx(b"vmhd", 0, 1, &[0u8; 8]) } else { fbx(b"smhd", 0, 0, &[0u8; 4]) };
    let dref = fbx(b"dref", 0, 0, &cat(&[&1u32.to_be_bytes(), &fbx(b"url ", 0, 1, &[])]));
    let dinf = bx(b"dinf", &dref);
    let minf = bx(b"minf", &cat(&[&xmhd, &dinf, &stbl(t, width, height, mdat_start)]));
    let mdia = bx(b"mdia", &cat(&[&mdhd, &hdlr, &minf]));
    bx(b"trak", &cat(&[&tkhd, &mdia]))
}

fn ftyp() -> Vec<u8> {
    bx(b"ftyp", &cat(&[b"isom", &512u32.to_be_bytes(), b"isom", b"iso2", b"avc1", b"mp41"]))
}

/// El índice del archivo. `mdat_start`: dónde empiezan los datos.
fn moov(video: &Track, audio: &Track, width: u32, height: u32, mdat_start: u64) -> Vec<u8> {
    let movie = video.duration.max(audio.duration * 1000 / 48_000) as u32;
    let mut mv = vec![0u8; 8];
    mv.extend(1000u32.to_be_bytes());
    mv.extend(movie.to_be_bytes());
    mv.extend(0x0001_0000u32.to_be_bytes());
    mv.extend(0x0100u16.to_be_bytes());
    mv.extend([0u8; 10]);
    mv.extend(matrix());
    mv.extend([0u8; 24]);
    mv.extend(3u32.to_be_bytes());
    let mut parts = vec![fbx(b"mvhd", 0, 0, &mv), trak(video, 1, width, height, mdat_start)];
    if !audio.samples.is_empty() {
        parts.push(trak(audio, 2, width, height, mdat_start));
    }
    bx(b"moov", &parts.concat())
}

/// Duración de cada cuadro: hasta el siguiente (el último, igual al anterior).
fn video_durations(video: &mut Track, vts: &[u32]) {
    for i in 0..video.samples.len() {
        let d = if i + 1 < vts.len() { vts[i + 1].saturating_sub(vts[i]) } else if i > 0 { vts[i].saturating_sub(vts[i - 1]) } else { 33 };
        video.samples[i].1 = d.max(1);
    }
    video.duration = video.samples.iter().map(|s| s.1 as u64).sum();
}

/// Bytes libres en el disco donde está `path`.
fn free_space(path: &str) -> Option<u64> {
    let dir = std::path::absolute(path).ok()?.parent()?.to_path_buf();
    let mut free = 0u64;
    unsafe { windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(&windows::core::HSTRING::from(dir.as_os_str()), Some(&mut free), None, None).ok()? };
    Some(free)
}

/// Borra lo que quedó a medio pasar si WALD se cerró de golpe (la grabación sigue en el .flv).
pub fn clean_parts(dir: &std::path::Path) {
    use std::os::windows::fs::OpenOptionsExt;
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if !name.starts_with("vivo-") || !name.ends_with(".parte") {
            continue;
        }
        // Si otro WALD lo está escribiendo, no se puede abrir solo para nosotros y se deja.
        let ours = std::fs::OpenOptions::new().write(true).share_mode(0).open(f.path()).is_ok();
        if ours && std::fs::remove_file(f.path()).is_ok() {
            log::info!("se borró una conversión que había quedado a medias: {name}");
        }
    }
}

/// Un cuadro o un pedazo de audio de la grabación: dónde está en el .flv y cuándo va.
struct Part {
    pos: u64,
    len: u32,
    video: bool,
    key: bool,
    ts: u32,
}

/// Pasa una grabación .flv a .mp4, .mov o .mkv (según cómo termine `out`; `out` + ".parte" mientras se
/// escribe) sin volver a comprimir: la calidad es la misma. Lee de a partes, así una grabación de horas
/// no ocupa memoria. Si el .flv quedó cortado, usa lo que hay.
pub fn from_flv(flv: &str, out: &str, width: u32, height: u32) -> Result<()> {
    let part = format!("{out}.parte");
    // Hace falta lugar para otra copia. Si no alcanza, queda el .flv y no se llena el disco.
    let need = std::fs::metadata(flv)?.len() + (1 << 30);
    if free_space(out).is_some_and(|f| f < need) {
        bail!("{}", crate::tf!("falta espacio en el disco: hacen falta {} GB libres", format!("{:.1}", need as f64 / (1u64 << 30) as f64)));
    }
    let r = convert(flv, &part, out.ends_with(".mkv"), width, height).and_then(|_| Ok(std::fs::rename(&part, out)?));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

fn convert(flv: &str, out: &str, mkv: bool, width: u32, height: u32) -> Result<()> {
    let mut r = BufReader::with_capacity(1 << 20, std::fs::File::open(flv)?);
    let size = r.get_ref().metadata()?.len();
    r.seek(SeekFrom::Start(13))?;
    let mut pos = 13u64;
    let mut video = Track { video: true, timescale: 1000, samples: Vec::new(), duration: 0, config: Vec::new(), big: false };
    let mut audio = Track { video: false, timescale: 48_000, samples: Vec::new(), duration: 0, config: Vec::new(), big: false };
    let mut parts: Vec<Part> = Vec::new();
    let (mut vts, mut written) = (Vec::new(), 0u64);
    while pos + 15 <= size {
        let mut h = [0u8; 11];
        r.read_exact(&mut h)?;
        let len = u32::from_be_bytes([0, h[1], h[2], h[3]]);
        let ts = u32::from_be_bytes([h[7], h[4], h[5], h[6]]);
        let next = pos + 11 + len as u64 + 4;
        if next > size {
            break;
        }
        // Lo que va antes de los datos: 5 bytes en el video y 2 en el audio.
        let skip = match h[0] {
            9 => 5,
            8 => 2,
            _ => 0,
        };
        let mut used = 0u32;
        if skip > 0 && len > skip {
            let mut head = [0u8; 5];
            r.read_exact(&mut head[..skip as usize])?;
            used = skip;
            let n = len - skip;
            let track = if h[0] == 9 { &mut video } else { &mut audio };
            if head[1] == 0 {
                let mut c = vec![0u8; n as usize];
                r.read_exact(&mut c)?;
                used = len;
                if track.config.is_empty() {
                    track.config = c;
                }
            } else if head[1] == 1 {
                if h[0] == 9 {
                    vts.push(ts);
                    track.samples.push((n, 0, head[0] >> 4 == 1, written));
                } else {
                    // Si faltó audio (por ejemplo, la PC se trabó), el hueco queda en silencio y no se corre.
                    let due = ts as u64 * 48;
                    let mut len = 1024;
                    if let Some(last) = track.samples.last_mut() {
                        if due > track.duration + 48 * 80 {
                            last.1 += (due - track.duration) as u32;
                            track.duration = due;
                        }
                    } else {
                        len += due as u32; // el sonido empezó después que la imagen
                    }
                    track.samples.push((n, len, false, written));
                    track.duration += len as u64;
                }
                parts.push(Part { pos: pos + 11 + skip as u64, len: n, video: h[0] == 9, key: h[0] != 9 || head[0] >> 4 == 1, ts });
                written += n as u64;
            }
        }
        r.seek_relative((next - pos - 11) as i64 - used as i64)?;
        pos = next;
    }
    if video.config.len() < 7 || video.samples.is_empty() {
        bail!("la grabación no tiene video");
    }
    if audio.config.is_empty() {
        audio.samples.clear();
        if parts.iter().any(|p| !p.video) {
            bail!("falta la configuración del audio");
        }
    }
    video_durations(&mut video, &vts);
    let mut w = BufWriter::with_capacity(1 << 20, std::fs::File::create(out).with_context(|| format!("no se pudo crear {out}"))?);
    if mkv {
        write_mkv(&mut r, &mut w, &video, &audio, &parts, width, height)?;
        w.flush()?;
        w.get_ref().sync_all()?;
        return Ok(());
    }

    let big = written + (64 << 20) > u32::MAX as u64;
    (video.big, audio.big) = (big, big);
    let ftyp = ftyp();
    let head = if big { 16 } else { 8 };
    let mdat_start = ftyp.len() as u64 + moov(&video, &audio, width, height, 0).len() as u64 + head;
    w.write_all(&ftyp)?;
    w.write_all(&moov(&video, &audio, width, height, mdat_start))?;
    if big {
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&(written + 16).to_be_bytes())?;
    } else {
        w.write_all(&((written + 8) as u32).to_be_bytes())?;
        w.write_all(b"mdat")?;
    }
    r.seek(SeekFrom::Start(0))?;
    let (mut at, mut buf) = (0u64, Vec::new());
    for p in &parts {
        take(&mut r, &mut at, p, &mut buf)?;
        w.write_all(&buf)?;
    }
    w.flush()?;
    w.get_ref().sync_all()?;
    Ok(())
}

type Flv = BufReader<std::fs::File>;

/// Lee una parte del .flv. `at`: por dónde va la lectura.
fn take(r: &mut Flv, at: &mut u64, p: &Part, buf: &mut Vec<u8>) -> Result<()> {
    r.seek_relative((p.pos - *at) as i64)?;
    buf.resize(p.len as usize, 0);
    r.read_exact(buf)?;
    *at = p.pos + p.len as u64;
    Ok(())
}

// ---------- Matroska (.mkv) ----------

/// Elemento EBML: identificador, tamaño (siempre en 8 bytes) y contenido.
fn el(id: u32, body: &[u8]) -> Vec<u8> {
    let mut v = el_head(id, body.len() as u64);
    v.extend(body);
    v
}

fn el_head(id: u32, len: u64) -> Vec<u8> {
    let b = id.to_be_bytes();
    let mut v = b[b.iter().position(|x| *x != 0).unwrap_or(3)..].to_vec();
    v.extend((len | 1 << 56).to_be_bytes());
    v
}

fn el_u(id: u32, n: u64) -> Vec<u8> {
    el(id, &n.to_be_bytes())
}

fn write_mkv(r: &mut Flv, w: &mut BufWriter<std::fs::File>, video: &Track, audio: &Track, parts: &[Part], width: u32, height: u32) -> Result<()> {
    let head = el(0x1A45_DFA3, &cat(&[&el_u(0x4286, 1), &el_u(0x42F7, 1), &el_u(0x42F2, 4), &el_u(0x42F3, 8), &el(0x4282, b"matroska"), &el_u(0x4287, 4), &el_u(0x4285, 2)]));
    let last = parts.iter().map(|p| p.ts).max().unwrap_or(0) as u64;
    let dur = last.max(video.duration) as f64;
    let info = el(0x1549_A966, &cat(&[&el_u(0x2A_D7B1, 1_000_000), &el(0x4489, &dur.to_be_bytes()), &el(0x4D80, b"WALD"), &el(0x5741, b"WALD")]));
    let vt = el(0xAE, &cat(&[&el_u(0xD7, 1), &el_u(0x73C5, 1), &el_u(0x83, 1), &el_u(0x9C, 0), &el(0x86, b"V_MPEG4/ISO/AVC"), &el(0x63A2, &video.config), &el(0xE0, &cat(&[&el_u(0xB0, width as u64), &el_u(0xBA, height as u64)]))]));
    let at_ = if audio.samples.is_empty() {
        Vec::new()
    } else {
        el(0xAE, &cat(&[&el_u(0xD7, 2), &el_u(0x73C5, 2), &el_u(0x83, 2), &el_u(0x9C, 0), &el(0x86, b"A_AAC"), &el(0x63A2, &audio.config), &el(0xE1, &cat(&[&el(0xB5, &48_000f64.to_be_bytes()), &el_u(0x9F, 2)]))]))
    };
    let tracks = el(0x1654_AE6B, &cat(&[&vt, &at_]));

    // Un grupo por cada cuadro clave (o cada 20 s): ahí se puede saltar.
    let mut starts = vec![0usize];
    for (i, p) in parts.iter().enumerate().skip(1) {
        if (p.video && p.key) || p.ts.saturating_sub(parts[*starts.last().unwrap()].ts) > 20_000 {
            starts.push(i);
        }
    }
    let group = |n: usize| &parts[starts[n]..starts.get(n + 1).copied().unwrap_or(parts.len())];
    // Los audios vecinos pueden venir unos milisegundos antes que el video: la base es el menor.
    let base = |n: usize| group(n).iter().map(|p| p.ts).min().unwrap_or(0);
    let clen = |n: usize| -> u64 { el_u(0xE7, 0).len() as u64 + group(n).iter().map(|p| 1 + 8 + 4 + p.len as u64).sum::<u64>() };
    // El índice va antes de los datos, así se puede adelantar sin leer todo el archivo.
    let cues = |first: u64| -> Vec<u8> {
        let (mut at, mut b) = (first, Vec::new());
        for n in 0..starts.len() {
            let p = &group(n)[0];
            if p.video && p.key {
                b.extend(el(0xBB, &cat(&[&el_u(0xB3, p.ts as u64), &el(0xB7, &cat(&[&el_u(0xF7, 1), &el_u(0xF1, at)]))])));
            }
            at += 12 + clen(n);
        }
        el(0x1C53_BB6B, &b)
    };
    let first = (info.len() + tracks.len() + cues(0).len()) as u64;
    let total = first + (0..starts.len()).map(|n| 12 + clen(n)).sum::<u64>();
    for b in [head, el_head(0x1853_8067, total), info, tracks, cues(first)] {
        w.write_all(&b)?;
    }
    r.seek(SeekFrom::Start(0))?;
    let (mut at, mut buf) = (0u64, Vec::new());
    for n in 0..starts.len() {
        w.write_all(&el_head(0x1F43_B675, clen(n)))?;
        let t0 = base(n);
        w.write_all(&el_u(0xE7, t0 as u64))?;
        for p in group(n) {
            take(r, &mut at, p, &mut buf)?;
            w.write_all(&el_head(0xA3, 4 + p.len as u64))?;
            let rel = ((p.ts - t0) as i16).to_be_bytes();
            w.write_all(&[if p.video { 0x81 } else { 0x82 }, rel[0], rel[1], if p.key { 0x80 } else { 0 }])?;
            w.write_all(&buf)?;
        }
    }
    Ok(())
}

/// Escribe un MP4 con los paquetes dados (ya en orden). `headers` son los de secuencia.
pub fn write(path: &str, width: u32, height: u32, video_seq: &Packet, audio_seq: Option<&Packet>, packets: &[Arc<Packet>]) -> Result<()> {
    // El primer paquete de video tiene que ser un keyframe.
    let start = packets.iter().position(|p| matches!(p.kind, Kind::Video { key: true })).context("no hay ningún keyframe en el búfer")?;
    let packets = &packets[start..];
    let t0 = packets[0].ts_ms;
    let mut video = Track { video: true, timescale: 1000, samples: Vec::new(), duration: 0, config: video_seq.body.get(5..).unwrap_or(&[]).to_vec(), big: false };
    let mut audio = Track { video: false, timescale: 48_000, samples: Vec::new(), duration: 0, config: audio_seq.map(|a| a.body.get(2..).unwrap_or(&[]).to_vec()).unwrap_or_default(), big: false };
    if video.config.len() < 7 {
        bail!("falta la configuración del video");
    }
    // Solo se anotan los pedazos: con clips de 3 minutos, juntarlos en memoria ocuparía el doble.
    let mut parts: Vec<&[u8]> = Vec::new();
    let mut size = 0u64;
    let mut add = |data| {
        let at = size;
        parts.push(data);
        size += <[u8]>::len(data) as u64;
        at
    };
    let mut vts: Vec<u32> = Vec::new();
    for p in packets {
        match p.kind {
            Kind::Video { key } if p.ts_ms >= t0 => {
                let data = p.body.get(5..).unwrap_or(&[]);
                video.samples.push((data.len() as u32, 0, key, add(data)));
                vts.push(p.ts_ms - t0);
            }
            Kind::Audio if p.ts_ms >= t0 && audio_seq.is_some() => {
                let data = p.body.get(2..).unwrap_or(&[]);
                audio.samples.push((data.len() as u32, 1024, false, add(data)));
            }
            _ => {}
        }
    }
    if video.samples.is_empty() {
        bail!("el clip quedó vacío");
    }
    video_durations(&mut video, &vts);
    audio.duration = audio.samples.len() as u64 * 1024;

    let ftyp = ftyp();
    // El tamaño del índice no depende de las posiciones: se arma una vez para medirlo.
    let mdat_start = ftyp.len() as u64 + moov(&video, &audio, width, height, 0).len() as u64 + 8;
    let moov = moov(&video, &audio, width, height, mdat_start);
    let save = || -> std::io::Result<()> {
        use std::io::Write;
        let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?);
        out.write_all(&ftyp)?;
        out.write_all(&moov)?;
        out.write_all(&(size as u32 + 8).to_be_bytes())?;
        out.write_all(b"mdat")?;
        for p in &parts {
            out.write_all(p)?;
        }
        out.flush()
    };
    if let Err(e) = save() {
        let _ = std::fs::remove_file(path); // no dejar un clip a medias
        return Err(e).with_context(|| format!("no se pudo escribir {path}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Pasa los .flv de la carpeta `WALD_FLV` a los tres formatos, para mirarlos con ffprobe:
    /// `WALD_FLV=carpeta cargo test --release pasa_flv -- --ignored`
    #[test]
    #[ignore]
    fn pasa_flv() {
        let dir = std::env::var("WALD_FLV").unwrap();
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = f.path().to_string_lossy().into_owned();
            let Some(b) = p.strip_suffix(".flv") else { continue };
            for e in ["mp4", "mkv", "mov"] {
                let r = super::from_flv(&p, &format!("{b}.{e}"), 1280, 720);
                println!("{b}.{e}: {r:?}");
            }
        }
    }
}
