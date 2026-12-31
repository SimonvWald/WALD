//! Traer escenas de OBS Studio o Streamlabs Desktop a WALD, y llevar las de WALD a OBS.
//!
//! OBS guarda cada «colección de escenas» como un JSON en %APPDATA%\obs-studio\basic\scenes.
//! Las posiciones se guardan como punto + escala sobre el tamaño real de la fuente, así que acá
//! se rearman los rectángulos (WALD guarda x, y, ancho y alto en el lienzo de 1920x1080).
use crate::config::{self, Destination};
use crate::i18n::tr;
use crate::scene::{new_id, AudioFx, AudioKind, AudioSource, Folder, Item, Scene, Source, TextStyle, BASE_H, BASE_W};
use crate::sources::CameraInfo;
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Una colección encontrada en la PC.
#[derive(Clone, Debug)]
pub struct Found {
    pub app: &'static str,
    pub name: String,
    pub path: PathBuf,
    pub scenes: usize,
}

/// Lo que hay en la PC y hace falta para traducir (se pasa aparte para poder probarlo).
pub struct Env {
    /// Ancho, alto y si es la principal.
    pub monitors: Vec<(u32, u32, bool)>,
    pub cameras: Vec<CameraInfo>,
}

impl Env {
    pub fn current() -> Self {
        Self {
            monitors: crate::capture::list_monitors().iter().map(|m| (m.width.max(1) as u32, m.height.max(1) as u32, m.primary)).collect(),
            cameras: crate::sources::list_cameras(),
        }
    }

    fn primary(&self) -> u32 {
        self.monitors.iter().position(|m| m.2).unwrap_or(0) as u32
    }
}

#[derive(Default, Debug)]
pub struct Imported {
    pub scenes: Vec<Scene>,
    pub audio: Vec<AudioSource>,
    /// Lo que WALD no tiene, con cuántas veces apareció.
    pub skipped: BTreeMap<String, usize>,
    pub items: usize,
}

fn appdata() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

pub fn obs_dir() -> Option<PathBuf> {
    appdata().map(|a| a.join("obs-studio")).filter(|p| p.is_dir())
}

pub fn obs_scenes_dir() -> Option<PathBuf> {
    obs_dir().map(|d| d.join("basic").join("scenes")).filter(|p| p.is_dir())
}

/// Las colecciones de OBS y Streamlabs que hay en esta PC.
pub fn find_collections() -> Vec<Found> {
    let mut out = Vec::new();
    let mut scan = |app: &'static str, dir: Option<PathBuf>| {
        let Some(dir) = dir else { return };
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            if !name.to_lowercase().ends_with(".json") || name.eq_ignore_ascii_case("manifest.json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { continue };
            let scenes = if is_streamlabs(&v) { slobs_items(&v, "scenes").len() } else { v["scene_order"].as_array().map_or(0, |a| a.len()) };
            if scenes == 0 {
                continue;
            }
            let shown = v["name"].as_str().map(str::to_string).unwrap_or_else(|| name[..name.len() - 5].replace('_', " "));
            out.push(Found { app, name: shown, path: p, scenes });
        }
    };
    scan("OBS", obs_scenes_dir());
    scan("Streamlabs", appdata().map(|a| a.join("slobs-client").join("SceneCollections")));
    out
}

/// Lee un .ini simple: sección → clave → valor.
fn read_ini(path: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else { return out };
    let mut section = String::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let l = line.trim();
        if l.starts_with('[') && l.ends_with(']') {
            section = l[1..l.len() - 1].to_string();
        } else if let Some((k, v)) = l.split_once('=') {
            out.entry(section.clone()).or_default().insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

/// La carpeta del perfil de OBS que está usando (ahí están el lienzo y el servidor).
fn obs_profile() -> Option<PathBuf> {
    let dir = obs_dir()?;
    let profiles = dir.join("basic").join("profiles");
    for ini in ["user.ini", "global.ini"] {
        let i = read_ini(&dir.join(ini));
        if let Some(p) = i.get("Basic").and_then(|b| b.get("ProfileDir")) {
            let p = profiles.join(p);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    std::fs::read_dir(&profiles).ok()?.flatten().map(|e| e.path()).find(|p| p.is_dir())
}

/// Tamaño del lienzo de OBS (las posiciones de las escenas están en ese tamaño).
pub fn obs_canvas() -> (f32, f32) {
    let ini = obs_profile().map(|p| read_ini(&p.join("basic.ini"))).unwrap_or_default();
    let get = |k: &str| ini.get("Video").and_then(|v| v.get(k)).and_then(|v| v.parse::<f32>().ok()).filter(|v| *v >= 16.0);
    (get("BaseCX").unwrap_or(BASE_W as f32), get("BaseCY").unwrap_or(BASE_H as f32))
}

/// El servidor y la clave con los que transmite OBS. No se muestra la clave en ningún lado.
pub fn obs_destination() -> Option<Destination> {
    let text = std::fs::read_to_string(obs_profile()?.join("service.json")).ok()?;
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let s = &v["settings"];
    let key = s["key"].as_str().unwrap_or("").trim();
    if key.is_empty() {
        return None;
    }
    let service = s["service"].as_str().unwrap_or("");
    let known = config::PLATFORMS.iter().find(|(n, _)| !service.is_empty() && service.to_lowercase().starts_with(&n.to_lowercase()));
    let server = s["server"].as_str().unwrap_or("").trim();
    let server = if server.is_empty() || server == "auto" || !server.contains("://") {
        match known {
            Some((_, url)) if url.len() > 8 => url.to_string(),
            _ => return None,
        }
    } else {
        server.to_string()
    };
    let name = known.map(|k| k.0).unwrap_or("OBS");
    let mut d = Destination::new(name, &config::join_url(&server, key));
    d.platform = name.to_string();
    d.vertical = config::is_vertical_platform(name);
    Some(d)
}

/// OBS guarda «título:clase:programa.exe» cambiando ':' por "#3A" y '#' por "#22".
fn obs_decode(s: &str) -> String {
    s.replace("#3A", ":").replace("#22", "#")
}

fn obs_encode(s: &str) -> String {
    s.replace('#', "#22").replace(':', "#3A")
}

fn split_window(s: &str) -> (String, String) {
    let mut parts = s.splitn(3, ':');
    let title = obs_decode(parts.next().unwrap_or(""));
    let _class = parts.next();
    let exe = obs_decode(parts.next().unwrap_or(""));
    (title, exe)
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or(0.0) as f32
}

/// Tamaño de una imagen leyendo solo el encabezado (PNG, JPG, GIF, BMP).
fn image_size(path: &str) -> Option<(f32, f32)> {
    let b = std::fs::read(path).ok()?;
    let be16 = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]) as f32;
    if b.len() > 24 && b.starts_with(b"\x89PNG") {
        let be32 = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as f32;
        return Some((be32(16), be32(20)));
    }
    if b.len() > 10 && b.starts_with(b"GIF") {
        return Some((u16::from_le_bytes([b[6], b[7]]) as f32, u16::from_le_bytes([b[8], b[9]]) as f32));
    }
    if b.len() > 26 && b.starts_with(b"BM") {
        let le32 = |i: usize| i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]).unsigned_abs() as f32;
        return Some((le32(18), le32(22)));
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                i += 1;
                continue;
            }
            let m = b[i + 1];
            if (0xC0..=0xCF).contains(&m) && m != 0xC4 && m != 0xC8 && m != 0xCC {
                return Some((be16(i + 7), be16(i + 5)));
            }
            i += 2 + be16(i + 2) as usize;
        }
    }
    None
}

/// Alineación de OBS: 1 izquierda, 2 derecha, 4 arriba, 8 abajo (sin nada = centro).
fn align_offset(align: u64, w: f32, h: f32) -> (f32, f32) {
    let x = if align & 2 != 0 { w } else if align & 1 != 0 { 0.0 } else { w / 2.0 };
    let y = if align & 8 != 0 { h } else if align & 4 != 0 { 0.0 } else { h / 2.0 };
    (x, y)
}

/// Lo que ocupa un elemento de OBS en su lienzo: x, y, ancho, alto.
/// `native` es el tamaño real de la fuente; el recorte se descuenta antes de escalar, como hace OBS.
pub fn obs_item_rect(it: &Value, native: (f32, f32), crop: [f32; 4]) -> [f32; 4] {
    let cx = (native.0 - crop[0] - crop[2]).max(1.0);
    let cy = (native.1 - crop[1] - crop[3]).max(1.0);
    let align = it["align"].as_u64().unwrap_or(5);
    let bounds_type = it["bounds_type"].as_u64().unwrap_or(0);
    let (bx, by) = (f(&it["bounds"]["x"]), f(&it["bounds"]["y"]));
    // Esquinas del contenido, antes de rotar y mover.
    let (x0, y0, x1, y1) = if bounds_type != 0 && bx.abs() > 0.5 && by.abs() > 0.5 {
        let s = match bounds_type {
            2 => (bx / cx).min(by / cy),
            4 => bx / cx,
            5 => by / cy,
            6 => (bx / cx).min(by / cy).min(1.0),
            // 1 estirar y 3 «cubrir»: WALD no recorta por caja, así que ocupa toda la caja.
            _ => 0.0,
        };
        let (w, h) = if s > 0.0 { (cx * s, cy * s) } else { (bx, by) };
        let ba = it["bounds_align"].as_u64().unwrap_or(0);
        let (ox, oy) = align_offset(ba, bx - w, by - h);
        let (ax, ay) = align_offset(align, bx, by);
        (ox - ax, oy - ay, ox - ax + w, oy - ay + h)
    } else {
        let w = cx * f(&it["scale"]["x"]);
        let h = cy * f(&it["scale"]["y"]);
        let (ax, ay) = align_offset(align, w, h);
        (-ax, -ay, w - ax, h - ay)
    };
    let rot = f(&it["rot"]).to_radians();
    let (sin, cos) = rot.sin_cos();
    let (px, py) = (f(&it["pos"]["x"]), f(&it["pos"]["y"]));
    let pts = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| (x * cos - y * sin + px, x * sin + y * cos + py));
    let minx = pts.iter().map(|p| p.0).fold(f32::MAX, f32::min);
    let maxx = pts.iter().map(|p| p.0).fold(f32::MIN, f32::max);
    let miny = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min);
    let maxy = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max);
    [minx, miny, maxx - minx, maxy - miny]
}

fn to_base(r: [f32; 4], canvas: (f32, f32)) -> [f32; 4] {
    let (sx, sy) = (BASE_W as f32 / canvas.0.max(1.0), BASE_H as f32 / canvas.1.max(1.0));
    [(r[0] * sx).round(), (r[1] * sy).round(), (r[2] * sx).round().max(2.0), (r[3] * sy).round().max(2.0)]
}

/// Ajusta un rectángulo al lienzo (para ventanas y juegos, cuyo tamaño real no se conoce).
fn clamp_to_canvas(r: [f32; 4], canvas: (f32, f32)) -> [f32; 4] {
    let x0 = r[0].max(0.0);
    let y0 = r[1].max(0.0);
    let x1 = (r[0] + r[2]).min(canvas.0);
    let y1 = (r[1] + r[3]).min(canvas.1);
    if x1 - x0 < 8.0 || y1 - y0 < 8.0 {
        return r;
    }
    [x0, y0, x1 - x0, y1 - y0]
}

/// Una fuente de OBS/Streamlabs ya pasada a WALD.
enum Conv {
    /// Video, con el tamaño real (o None si no se puede saber y conviene ajustarla al lienzo).
    Video(Source, Option<(f32, f32)>),
    Audio(AudioKind),
    Group,
    Skip(&'static str),
}

fn convert(kind: &str, s: &Value, env: &Env, canvas: (f32, f32)) -> Conv {
    let str_of = |k: &str| s[k].as_str().unwrap_or("").to_string();
    match kind {
        "monitor_capture" => {
            let idx = s["monitor"].as_u64().map(|i| i as u32).filter(|i| (*i as usize) < env.monitors.len()).unwrap_or_else(|| env.primary());
            let size = env.monitors.get(idx as usize).map(|m| (m.0 as f32, m.1 as f32));
            Conv::Video(Source::Monitor { index: idx }, size.or(Some(canvas)))
        }
        "game_capture" if str_of("capture_mode") == "any_fullscreen" || str_of("window").is_empty() => {
            let idx = env.primary();
            Conv::Video(Source::Monitor { index: idx }, None)
        }
        "window_capture" | "game_capture" => {
            let (title, exe) = split_window(&str_of("window"));
            let cursor = s["cursor"].as_bool().or(s["capture_cursor"].as_bool()).unwrap_or(true);
            Conv::Video(Source::Window { exe, title, cursor }, None)
        }
        "dshow_input" | "av_capture_input" | "macos-avcapture" => {
            let id = obs_decode(&str_of("video_device_id"));
            let name = id.split(':').next().unwrap_or("").to_string();
            let cam = env.cameras.iter().find(|c| c.name == name).or_else(|| env.cameras.iter().find(|c| !name.is_empty() && (c.name.contains(&name) || name.contains(&c.name)))).or(env.cameras.first());
            let (name, link) = match cam {
                Some(c) => (c.name.clone(), c.link.clone()),
                None => (if name.is_empty() { tr("Cámara").to_string() } else { name }, String::new()),
            };
            // La resolución elegida en OBS, o la más común de las webcams.
            let res = str_of("resolution");
            let size = res.split_once('x').and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?))).unwrap_or((1280.0, 720.0));
            Conv::Video(Source::Camera { name, link, mode: Default::default() }, Some(size))
        }
        "image_source" => {
            let path = str_of("file");
            if path.is_empty() {
                return Conv::Skip("Imagen sin archivo");
            }
            let size = image_size(&path).unwrap_or(canvas);
            Conv::Video(Source::Image { path }, Some(size))
        }
        "color_source" | "color_source_v2" | "color_source_v3" => {
            // OBS guarda el color como 0xAABBGGRR.
            let c = s["color"].as_u64().unwrap_or(0xFFFF_FFFF) as u32;
            let rgba = [c as u8, (c >> 8) as u8, (c >> 16) as u8, (c >> 24) as u8];
            let w = s["width"].as_f64().map(|v| v as f32).unwrap_or(canvas.0);
            let h = s["height"].as_f64().map(|v| v as f32).unwrap_or(canvas.1);
            Conv::Video(Source::Color { rgba }, Some((w, h)))
        }
        "browser_source" => {
            let local = s["is_local_file"].as_bool().unwrap_or(false);
            let url = if local { format!("file:///{}", str_of("local_file").replace('\\', "/")) } else { str_of("url") };
            if url.trim().is_empty() || url == "file:///" {
                return Conv::Skip("Navegador sin link");
            }
            let w = s["width"].as_u64().unwrap_or(800) as u32;
            let h = s["height"].as_u64().unwrap_or(600) as u32;
            Conv::Video(Source::Browser { url, width: w, height: h }, Some((w as f32, h as f32)))
        }
        "wasapi_input_capture" | "coreaudio_input_capture" => {
            let dev = str_of("device_id");
            let device = if dev.is_empty() || dev == "default" { String::new() } else { dev };
            Conv::Audio(AudioKind::Mic { device })
        }
        "wasapi_output_capture" | "coreaudio_output_capture" => Conv::Audio(AudioKind::Desktop),
        "wasapi_process_output_capture" => {
            let (_, exe) = split_window(&str_of("window"));
            if exe.is_empty() {
                Conv::Skip("Audio de aplicación")
            } else {
                Conv::Audio(AudioKind::App { exe })
            }
        }
        "group" => Conv::Group,
        "scene" => Conv::Skip("Escena dentro de otra escena"),
        k if k.starts_with("text_") => {
            let font = &s["font"];
            let flags = font["flags"].as_u64().unwrap_or(0);
            // OBS guarda los colores como 0xAABBGGRR.
            let abgr = |v: &Value, def: u32| {
                let c = v.as_u64().map(|c| c as u32).unwrap_or(def);
                [c as u8, (c >> 8) as u8, (c >> 16) as u8, (c >> 24) as u8]
            };
            let mut color = abgr(&s["color"], 0xFFFF_FFFF);
            if let Some(o) = s["opacity"].as_u64() {
                color[3] = (o.min(100) * 255 / 100) as u8;
            }
            let mut bg = abgr(&s["bk_color"], 0);
            bg[3] = (s["bk_opacity"].as_u64().unwrap_or(0).min(100) * 255 / 100) as u8;
            let style = TextStyle {
                text: str_of("text"),
                size: font["size"].as_u64().unwrap_or(72).clamp(8, 400) as u32,
                color,
                bg,
                bold: flags & 1 != 0,
                italic: flags & 2 != 0,
                outline: s["outline"].as_bool().unwrap_or(false),
                font: font["face"].as_str().unwrap_or("").to_string(),
                ..Default::default()
            };
            let (_, w, h) = crate::media::render_text(&style, &style.text, "");
            Conv::Video(Source::Text { style }, Some((w as f32, h as f32)))
        }
        "ffmpeg_source" if s["is_local_file"].as_bool().unwrap_or(true) && !str_of("local_file").is_empty() => {
            let looped = s["looping"].as_bool().unwrap_or(false);
            Conv::Video(Source::Video { path: str_of("local_file"), looped }, Some(canvas))
        }
        "ffmpeg_source" | "vlc_source" => Conv::Skip("Video de internet o lista de videos"),
        "slideshow" | "slideshow_v2" => Conv::Skip("Presentación de imágenes"),
        _ => Conv::Skip("Otras fuentes"),
    }
}

fn add_audio(out: &mut Imported, name: &str, kind: AudioKind, volume: f32, muted: bool) {
    if out.audio.iter().any(|a| a.kind == kind) {
        return;
    }
    let fx = if matches!(kind, AudioKind::Mic { .. }) { AudioFx::voice() } else { AudioFx::default() };
    out.audio.push(AudioSource { id: new_id(), name: name.to_string(), kind, volume: volume.clamp(0.0, 4.0), muted, fx, capture_card: false, listen: true });
}

fn skip(out: &mut Imported, what: &str) {
    *out.skipped.entry(tr(what).to_string()).or_default() += 1;
}

fn is_streamlabs(v: &Value) -> bool {
    v.get("nodeType").is_some() || v["data"]["scenes"].is_object()
}

/// Los elementos de un nodo de Streamlabs: {"data": {"items": [...]}}.
fn slobs_items<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    for node in [&v["data"][key], &v[key]] {
        for list in [&node["data"]["items"], &node["items"]] {
            if let Some(a) = list.as_array() {
                return a.iter().collect();
            }
        }
    }
    Vec::new()
}

/// Un elemento de escena, en el formato de OBS, para la cuenta de posición.
struct RawItem<'a> {
    source: &'a str,
    name: String,
    visible: bool,
    locked: bool,
    crop: [f32; 4],
    transform: Value,
    folder: Option<u64>,
}

/// Arma una escena de WALD a partir de sus elementos (de abajo hacia arriba, como en OBS).
fn build_scene(name: &str, raw: Vec<RawItem>, folders: Vec<Folder>, sources: &BTreeMap<String, (String, Value)>, env: &Env, canvas: (f32, f32), out: &mut Imported) -> Scene {
    let mut scene = Scene::new(name);
    scene.folders = folders;
    for r in raw.into_iter().rev() {
        let Some((kind, settings)) = sources.get(r.source) else { continue };
        match convert(kind, settings, env, canvas) {
            Conv::Video(source, native) => {
                let rect = match native {
                    Some(n) => obs_item_rect(&r.transform, n, r.crop),
                    None => clamp_to_canvas(obs_item_rect(&r.transform, canvas, r.crop), canvas),
                };
                let item = Item { id: new_id(), name: r.name, source, visible: r.visible, locked: r.locked, folder: r.folder, rect: to_base(rect, canvas), crop: r.crop, vrect: None, look: Default::default() };
                scene.items.push(item);
                out.items += 1;
            }
            Conv::Audio(_) | Conv::Group => {}
            Conv::Skip(what) => skip(out, what),
        }
    }
    scene
}

fn crop_of(it: &Value) -> [f32; 4] {
    ["crop_left", "crop_top", "crop_right", "crop_bottom"].map(|k| it[k].as_f64().unwrap_or(0.0).max(0.0) as f32)
}

/// Traduce una colección de OBS o Streamlabs. `canvas` es el lienzo de OBS.
pub fn import(text: &str, canvas: (f32, f32), env: &Env) -> Result<Imported> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    let mut out = if is_streamlabs(&v) { import_slobs(&v, canvas, env) } else { import_obs(&v, canvas, env) };
    if out.scenes.is_empty() {
        bail!("{}", tr("No encontré escenas en ese archivo"));
    }
    // Si todo el audio vino de escenas que ya no existen, igual sirve; pero nunca duplicar.
    out.audio.dedup_by(|a, b| a.kind == b.kind);
    Ok(out)
}

fn import_obs(v: &Value, canvas: (f32, f32), env: &Env) -> Imported {
    let mut out = Imported::default();
    let mut sources: BTreeMap<String, (String, Value)> = BTreeMap::new();
    let all: Vec<&Value> = v["sources"].as_array().into_iter().flatten().chain(v["groups"].as_array().into_iter().flatten()).collect();
    for s in &all {
        let name = s["name"].as_str().unwrap_or("").to_string();
        sources.insert(name, (s["id"].as_str().unwrap_or("").to_string(), s["settings"].clone()));
    }
    // Audio global (Configuración → Audio en OBS) y el que está en las escenas.
    for key in ["DesktopAudioDevice1", "DesktopAudioDevice2", "AuxAudioDevice1", "AuxAudioDevice2", "AuxAudioDevice3", "AuxAudioDevice4"] {
        let s = &v[key];
        if let Some(kind) = s["id"].as_str() {
            if let Conv::Audio(k) = convert(kind, &s["settings"], env, canvas) {
                add_audio(&mut out, s["name"].as_str().unwrap_or(key), k, f(&s["volume"]).max(0.0), s["muted"].as_bool().unwrap_or(false));
            }
        }
    }
    for s in &all {
        if let Conv::Audio(k) = convert(s["id"].as_str().unwrap_or(""), &s["settings"], env, canvas) {
            add_audio(&mut out, s["name"].as_str().unwrap_or(""), k, s["volume"].as_f64().unwrap_or(1.0) as f32, s["muted"].as_bool().unwrap_or(false));
        }
    }
    let order: Vec<String> = match v["scene_order"].as_array() {
        Some(a) => a.iter().filter_map(|s| s["name"].as_str().map(str::to_string)).collect(),
        None => all.iter().filter(|s| s["id"] == "scene").filter_map(|s| s["name"].as_str().map(str::to_string)).collect(),
    };
    for name in order {
        let Some(src) = all.iter().find(|s| s["id"] == "scene" && s["name"] == name.as_str()) else { continue };
        let mut raw = Vec::new();
        let mut folders = Vec::new();
        for it in src["settings"]["items"].as_array().into_iter().flatten() {
            let sname = it["name"].as_str().unwrap_or("");
            let base = RawItem { source: sname, name: sname.to_string(), visible: it["visible"].as_bool().unwrap_or(true), locked: it["locked"].as_bool().unwrap_or(false), crop: crop_of(it), transform: it.clone(), folder: None };
            let group = all.iter().find(|s| s["id"] == "group" && s["name"] == sname);
            match group {
                // Un grupo de OBS pasa a ser una carpeta; sus elementos quedan en el lugar del grupo.
                Some(g) => {
                    let fid = new_id();
                    folders.push(Folder { id: fid, name: sname.to_string(), visible: base.visible, open: true });
                    let (gx, gy) = (f(&it["pos"]["x"]), f(&it["pos"]["y"]));
                    let (gsx, gsy) = (f(&it["scale"]["x"]), f(&it["scale"]["y"]));
                    for gi in g["settings"]["items"].as_array().into_iter().flatten() {
                        let mut t = gi.clone();
                        t["pos"]["x"] = json!(gx + f(&gi["pos"]["x"]) * gsx);
                        t["pos"]["y"] = json!(gy + f(&gi["pos"]["y"]) * gsy);
                        t["scale"]["x"] = json!(f(&gi["scale"]["x"]) * gsx);
                        t["scale"]["y"] = json!(f(&gi["scale"]["y"]) * gsy);
                        let n = gi["name"].as_str().unwrap_or("");
                        raw.push(RawItem { source: n, name: n.to_string(), visible: gi["visible"].as_bool().unwrap_or(true), locked: gi["locked"].as_bool().unwrap_or(false), crop: crop_of(gi), transform: t, folder: Some(fid) });
                    }
                }
                None => raw.push(base),
            }
        }
        let scene = build_scene(&name, raw, folders, &sources, env, canvas, &mut out);
        out.scenes.push(scene);
    }
    out
}

fn import_slobs(v: &Value, canvas: (f32, f32), env: &Env) -> Imported {
    let mut out = Imported::default();
    let mut sources: BTreeMap<String, (String, Value)> = BTreeMap::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for s in slobs_items(v, "sources") {
        let id = s["id"].as_str().or(s["sourceId"].as_str()).unwrap_or("").to_string();
        let kind = s["type"].as_str().unwrap_or("").to_string();
        let name = s["name"].as_str().unwrap_or("").to_string();
        if let Conv::Audio(k) = convert(&kind, &s["settings"], env, canvas) {
            add_audio(&mut out, &name, k, s["volume"].as_f64().unwrap_or(1.0) as f32, s["muted"].as_bool().unwrap_or(false));
        }
        names.insert(id.clone(), name);
        sources.insert(id, (kind, s["settings"].clone()));
    }
    for sc in slobs_items(v, "scenes") {
        let name = sc["name"].as_str().unwrap_or("Escena");
        let mut raw = Vec::new();
        let mut folders = Vec::new();
        let mut folder_ids: BTreeMap<String, u64> = BTreeMap::new();
        let nodes = slobs_items(sc, "sceneItems");
        for it in &nodes {
            if it["sceneNodeType"] == "folder" {
                let fid = new_id();
                folder_ids.insert(it["id"].as_str().unwrap_or("").to_string(), fid);
                folders.push(Folder { id: fid, name: it["name"].as_str().unwrap_or("Carpeta").to_string(), visible: true, open: true });
            }
        }
        for it in nodes {
            if it["sceneNodeType"] == "folder" {
                continue;
            }
            let sid = it["sourceId"].as_str().unwrap_or("");
            // Streamlabs siempre ancla arriba a la izquierda y guarda x, y y la escala.
            let t = json!({
                "pos": {"x": f(&it["x"]), "y": f(&it["y"])},
                "scale": {"x": it["scaleX"].as_f64().unwrap_or(1.0), "y": it["scaleY"].as_f64().unwrap_or(1.0)},
                "rot": f(&it["rotation"]),
                "align": 5,
            });
            let c = &it["crop"];
            let crop = ["left", "top", "right", "bottom"].map(|k| c[k].as_f64().unwrap_or(0.0).max(0.0) as f32);
            let folder = it["parentId"].as_str().and_then(|p| folder_ids.get(p).copied());
            let shown = names.get(sid).cloned().unwrap_or_else(|| sid.to_string());
            raw.push(RawItem { source: sid, name: shown, visible: it["visible"].as_bool().unwrap_or(true), locked: it["locked"].as_bool().unwrap_or(false), crop, transform: t, folder });
        }
        let scene = build_scene(name, raw, folders, &sources, env, canvas, &mut out);
        out.scenes.push(scene);
    }
    out
}

// ---------------------------------------------------------------- Exportar

fn obs_source(name: &str, id: &str, settings: Value, audio: bool) -> Map<String, Value> {
    let v = json!({
        "name": name,
        "id": id,
        "versioned_id": id,
        "settings": settings,
        "mixers": if audio { 255 } else { 0 },
        "sync": 0,
        "flags": 0,
        "volume": 1.0,
        "balance": 0.5,
        "enabled": true,
        "muted": false,
        "push-to-mute": false,
        "push-to-mute-delay": 0,
        "push-to-talk": false,
        "push-to-talk-delay": 0,
        "hotkeys": {},
        "deinterlace_mode": 0,
        "deinterlace_field_order": 0,
        "monitoring_type": 0,
        "private_settings": {},
        "filters": []
    });
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

pub struct Exported {
    pub json: String,
    pub scenes: usize,
    pub skipped: BTreeMap<String, usize>,
}

/// Arma una colección de escenas de OBS con las escenas y el audio de WALD.
pub fn export(col: &crate::scene::Collection, name: &str, canvas: (f32, f32)) -> Exported {
    let (kx, ky) = (canvas.0 / BASE_W as f32, canvas.1 / BASE_H as f32);
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let mut sources: Vec<Value> = Vec::new();
    // Misma captura en varias escenas = una sola fuente de OBS (como en WALD).
    let mut by_key: BTreeMap<String, String> = BTreeMap::new();
    let mut taken: Vec<String> = col.scenes.iter().map(|s| s.name.clone()).collect();
    let unique = |want: &str, taken: &mut Vec<String>| {
        let mut n = if want.trim().is_empty() { "Fuente".to_string() } else { want.to_string() };
        let mut i = 2;
        while taken.contains(&n) {
            n = format!("{want} {i}");
            i += 1;
        }
        taken.push(n.clone());
        n
    };
    // Audio de aplicaciones: en OBS tiene que estar en una escena para sonar.
    let mut app_audio: Vec<String> = Vec::new();
    let mut root = Map::new();
    let (mut desk, mut aux) = (0, 0);
    for a in &col.audio {
        let (slot, id, settings) = match &a.kind {
            AudioKind::Desktop if desk < 2 => {
                desk += 1;
                (Some(format!("DesktopAudioDevice{desk}")), "wasapi_output_capture", json!({"device_id": "default"}))
            }
            AudioKind::Mic { device } if aux < 4 => {
                aux += 1;
                let d = if device.is_empty() { "default" } else { device.as_str() };
                (Some(format!("AuxAudioDevice{aux}")), "wasapi_input_capture", json!({"device_id": d}))
            }
            // OBS ya reproduce el sonido de sus videos.
            k if k.video().is_some() => continue,
            AudioKind::App { exe } => (None, "wasapi_process_output_capture", json!({"window": format!("::{}", obs_encode(exe)), "priority": 2})),
            _ => continue,
        };
        let name = unique(&a.name, &mut taken);
        let mut m = obs_source(&name, id, settings, true);
        m.insert("volume".into(), json!(a.volume));
        m.insert("muted".into(), json!(a.muted));
        match slot {
            Some(slot) => {
                root.insert(slot, Value::Object(m));
            }
            None => {
                app_audio.push(name);
                sources.push(Value::Object(m));
            }
        }
    }
    let mut scene_sources = Vec::new();
    for scene in &col.scenes {
        let mut items = Vec::new();
        let mut next = 1;
        for name in &app_audio {
            items.push(json!({"name": name, "visible": true, "locked": false, "rot": 0.0, "pos": {"x": 0.0, "y": 0.0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5, "bounds_type": 0, "bounds_align": 0, "bounds": {"x": 0.0, "y": 0.0}, "crop_left": 0, "crop_top": 0, "crop_right": 0, "crop_bottom": 0, "id": next, "group_item_backup": false, "private_settings": {}}));
            next += 1;
        }
        // WALD guarda arriba primero; OBS, abajo primero.
        for it in scene.items.iter().rev() {
            let (id, settings) = match &it.source {
                Source::Monitor { index } => ("monitor_capture", json!({"monitor": index, "capture_cursor": true})),
                Source::Window { exe, title, cursor } => ("window_capture", json!({"window": format!("{}::{}", obs_encode(title), obs_encode(exe)), "priority": 2, "cursor": cursor})),
                Source::Camera { name, .. } => ("dshow_input", json!({"video_device_id": format!("{}:", obs_encode(name))})),
                Source::Image { path } => ("image_source", json!({"file": path})),
                Source::Color { rgba } => {
                    let c = u32::from_le_bytes(*rgba);
                    ("color_source_v3", json!({"color": c, "width": it.rect[2].abs().round() as u32, "height": it.rect[3].abs().round() as u32}))
                }
                Source::Browser { url, width, height } => ("browser_source", json!({"url": url, "width": width, "height": height})),
                Source::Text { style } => {
                    let abgr = |c: [u8; 4]| u32::from_le_bytes([c[0], c[1], c[2], 255]);
                    let flags = style.bold as u32 | (style.italic as u32) << 1;
                    let face = if style.font.trim().is_empty() { "Segoe UI" } else { style.font.trim() };
                    let text = crate::media::text_now(style, std::time::Duration::ZERO);
                    (
                        "text_gdiplus_v2",
                        json!({
                            "text": text,
                            "font": {"face": face, "size": style.size, "flags": flags, "style": if style.bold { "Bold" } else { "Regular" }},
                            "color": abgr(style.color),
                            "opacity": style.color[3] as u32 * 100 / 255,
                            "outline": style.outline,
                            "outline_color": 0xFF00_0000u32,
                            "outline_size": (style.size / 14).max(2),
                            "bk_color": abgr(style.bg),
                            "bk_opacity": style.bg[3] as u32 * 100 / 255,
                            "align": "center",
                        }),
                    )
                }
                Source::Video { path, looped } => ("ffmpeg_source", json!({"local_file": path, "is_local_file": true, "looping": looped, "restart_on_activate": true})),
                Source::Alerts { .. } => {
                    *skipped.entry(tr("Alertas de Kick (son de WALD)").to_string()).or_default() += 1;
                    continue;
                }
            };
            let key = it.source.key();
            let src_name = match by_key.get(&key) {
                Some(n) => n.clone(),
                None => {
                    let n = unique(&it.name, &mut taken);
                    sources.push(Value::Object(obs_source(&n, id, settings, false)));
                    by_key.insert(key, n.clone());
                    n
                }
            };
            let [x, y, w, h] = it.rect;
            items.push(json!({
                "name": src_name,
                "visible": scene.shown(it),
                "locked": it.locked,
                "rot": 0.0,
                "pos": {"x": x * kx, "y": y * ky},
                "scale": {"x": 1.0, "y": 1.0},
                "align": 5,
                "bounds_type": 1,
                "bounds_align": 0,
                "bounds": {"x": w.abs() * kx, "y": h.abs() * ky},
                "crop_left": it.crop[0].round() as i64,
                "crop_top": it.crop[1].round() as i64,
                "crop_right": it.crop[2].round() as i64,
                "crop_bottom": it.crop[3].round() as i64,
                "id": next,
                "group_item_backup": false,
                "private_settings": {}
            }));
            next += 1;
        }
        let mut m = obs_source(&scene.name, "scene", json!({"id_counter": next, "custom_size": false, "items": items}), false);
        m.insert("mixers".into(), json!(0));
        scene_sources.push(Value::Object(m));
    }
    sources.extend(scene_sources);
    let current = col.scene().name.clone();
    root.insert("name".into(), json!(name));
    root.insert("current_scene".into(), json!(current));
    root.insert("current_program_scene".into(), json!(current));
    root.insert("scene_order".into(), json!(col.scenes.iter().map(|s| json!({"name": s.name})).collect::<Vec<_>>()));
    root.insert("sources".into(), json!(sources));
    root.insert("groups".into(), json!([]));
    root.insert("transitions".into(), json!([]));
    root.insert("current_transition".into(), json!("Fade"));
    root.insert("transition_duration".into(), json!(300));
    root.insert("quick_transitions".into(), json!([]));
    root.insert("saved_projectors".into(), json!([]));
    root.insert("preview_locked".into(), json!(false));
    root.insert("modules".into(), json!({}));
    Exported { json: serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default(), scenes: col.scenes.len(), skipped }
}

/// Un nombre de archivo libre en la carpeta de escenas de OBS: «WALD.json», «WALD 2.json»…
pub fn free_obs_name(dir: &Path) -> (String, PathBuf) {
    let mut n = 1;
    loop {
        let name = if n == 1 { "WALD".to_string() } else { format!("WALD {n}") };
        let p = dir.join(format!("{name}.json"));
        if !p.exists() {
            return (name, p);
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env { monitors: vec![(1920, 1080, true)], cameras: vec![CameraInfo { name: "Logi C270".into(), link: "\\\\?\\usb#cam".into() }] }
    }

    #[test]
    fn posiciones_de_obs() {
        // Arriba a la izquierda, escala 1: ocupa lo mismo que la fuente.
        let it = json!({"pos": {"x": 0, "y": 0}, "scale": {"x": 1, "y": 1}, "align": 5, "rot": 0});
        assert_eq!(obs_item_rect(&it, (1920.0, 1080.0), [0.0; 4]), [0.0, 0.0, 1920.0, 1080.0]);
        // Cámara espejada: escala negativa en x, anclada en (300, 319).
        let it = json!({"pos": {"x": 300, "y": 319}, "scale": {"x": -0.234375, "y": 0.234375}, "align": 5, "rot": 0});
        let r = obs_item_rect(&it, (1280.0, 720.0), [0.0; 4]);
        assert_eq!(r.map(|v| v.round()), [0.0, 319.0, 300.0, 169.0]);
        // Centrada con caja (bounds) que mantiene la proporción.
        let it = json!({"pos": {"x": 960, "y": 540}, "scale": {"x": 1, "y": 1}, "align": 0, "bounds_type": 2, "bounds": {"x": 1920, "y": 1080}, "bounds_align": 0});
        assert_eq!(obs_item_rect(&it, (640.0, 480.0), [0.0; 4]).map(|v| v.round()), [240.0, 0.0, 1440.0, 1080.0]);
        // Rotada 180°: el ancla de arriba a la izquierda queda abajo a la derecha.
        let it = json!({"pos": {"x": 1920, "y": 1080}, "scale": {"x": 0.5, "y": 0.5}, "align": 5, "rot": 180});
        assert_eq!(obs_item_rect(&it, (1920.0, 1080.0), [0.0; 4]).map(|v| v.round()), [960.0, 540.0, 960.0, 540.0]);
    }

    #[test]
    fn importa_una_coleccion_de_obs() {
        let text = json!({
            "name": "Prueba",
            "scene_order": [{"name": "Juegos"}],
            "DesktopAudioDevice1": {"name": "Audio del escritorio", "id": "wasapi_output_capture", "settings": {"device_id": "default"}, "volume": 0.5, "muted": false},
            "AuxAudioDevice1": {"name": "Mic/Aux", "id": "wasapi_input_capture", "settings": {"device_id": "default"}, "volume": 1.0, "muted": true},
            "sources": [
                {"name": "Juego", "id": "game_capture", "settings": {"capture_mode": "window", "window": "VALORANT  #3A ok:UnrealWindow:VALORANT-Win64-Shipping.exe"}},
                {"name": "CAM", "id": "dshow_input", "settings": {"video_device_id": "Logi C270:\\\\?\\usb#vid"}},
                {"name": "Texto", "id": "text_gdiplus_v2", "settings": {"text": "hola"}},
                {"name": "Discord", "id": "wasapi_process_output_capture", "settings": {"window": "Discord:Chrome_WidgetWin_1:Discord.exe"}},
                {"name": "ALERTAS", "id": "browser_source", "settings": {"url": "https://streamlabs.com/alert-box/v3/x", "width": 1920, "height": 1080}},
                {"name": "Juegos", "id": "scene", "settings": {"items": [
                    {"name": "Juego", "pos": {"x": 0, "y": 0}, "scale": {"x": 1.5, "y": 1.5}, "align": 5, "visible": true},
                    {"name": "Discord", "pos": {"x": 0, "y": 0}, "scale": {"x": 1, "y": 1}, "align": 5},
                    {"name": "Texto", "pos": {"x": 0, "y": 0}, "scale": {"x": 1, "y": 1}, "align": 5},
                    {"name": "CAM", "pos": {"x": 1600, "y": 800}, "scale": {"x": 0.25, "y": 0.25}, "align": 5, "visible": false},
                    {"name": "ALERTAS", "pos": {"x": 729, "y": 0}, "scale": {"x": 0.58125, "y": 0.58125}, "align": 5}
                ]}}
            ]
        })
        .to_string();
        let out = import(&text, (1920.0, 1080.0), &env()).unwrap();
        assert_eq!(out.scenes.len(), 1);
        let s = &out.scenes[0];
        // Arriba de todo, las alertas; abajo de todo, el juego (al revés que en OBS).
        assert_eq!(s.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["ALERTAS", "CAM", "Texto", "Juego"]);
        assert_eq!(s.items[3].source, Source::Window { exe: "VALORANT-Win64-Shipping.exe".into(), title: "VALORANT  : ok".into(), cursor: true });
        // El juego estaba agrandado 1,5 veces: queda ajustado a la pantalla.
        assert_eq!(s.items[3].rect, [0.0, 0.0, 1920.0, 1080.0]);
        // El texto de OBS se trae como texto de WALD.
        assert!(matches!(&s.items[2].source, Source::Text { style } if style.text == "hola"));
        assert!(matches!(&s.items[1].source, Source::Camera { name, .. } if name == "Logi C270"));
        assert!(!s.items[1].visible);
        assert_eq!(s.items[1].rect, [1600.0, 800.0, 320.0, 180.0]);
        assert_eq!(s.items[0].rect.map(|v| v.round()), [729.0, 0.0, 1116.0, 628.0]);
        assert_eq!(out.skipped.get(tr("Texto")), None);
        let kinds: Vec<_> = out.audio.iter().map(|a| a.kind.clone()).collect();
        assert!(kinds.contains(&AudioKind::Desktop));
        assert!(kinds.contains(&AudioKind::Mic { device: String::new() }));
        assert!(kinds.contains(&AudioKind::App { exe: "Discord.exe".into() }));
        assert!(out.audio.iter().any(|a| a.muted && matches!(a.kind, AudioKind::Mic { .. })));
    }

    #[test]
    fn ida_y_vuelta_con_obs() {
        let mut col = crate::scene::Collection { scenes: vec![Scene::new("Juego"), Scene::new("Charla")], current: 0, audio: Vec::new() };
        col.audio.push(AudioSource { id: 1, name: "Escritorio".into(), kind: AudioKind::Desktop, volume: 0.8, muted: false, fx: AudioFx::default(), capture_card: false, listen: true });
        col.audio.push(AudioSource { id: 2, name: "Discord".into(), kind: AudioKind::App { exe: "Discord.exe".into() }, volume: 1.0, muted: false, fx: AudioFx::default(), capture_card: false, listen: true });
        let screen = Item { id: 3, name: "Pantalla".into(), source: Source::Monitor { index: 0 }, visible: true, locked: false, folder: None, rect: [0.0, 0.0, 1920.0, 1080.0], crop: [0.0; 4], vrect: None, look: Default::default() };
        let cam = Item { id: 4, name: "Cámara".into(), source: Source::Camera { name: "Logi C270".into(), link: "x".into(), mode: Default::default() }, visible: true, locked: false, folder: None, rect: [1440.0, 760.0, 480.0, 270.0], crop: [0.0; 4], vrect: None, look: Default::default() };
        col.scenes[0].items = vec![cam.clone(), screen.clone()];
        col.scenes[1].items = vec![screen];
        let e = export(&col, "WALD", (1920.0, 1080.0));
        let v: Value = serde_json::from_str(&e.json).unwrap();
        // La pantalla se usa en dos escenas pero es una sola fuente.
        assert_eq!(v["sources"].as_array().unwrap().iter().filter(|s| s["id"] == "monitor_capture").count(), 1);
        assert_eq!(v["DesktopAudioDevice1"]["id"], "wasapi_output_capture");
        let back = import(&e.json, (1920.0, 1080.0), &env()).unwrap();
        assert_eq!(back.scenes.len(), 2);
        let s = &back.scenes[0];
        assert_eq!(s.items.len(), 2);
        assert_eq!(s.items[0].name, "Cámara");
        assert_eq!(s.items[0].rect, [1440.0, 760.0, 480.0, 270.0]);
        assert_eq!(s.items[1].rect, [0.0, 0.0, 1920.0, 1080.0]);
        assert!(back.audio.iter().any(|a| a.kind == AudioKind::App { exe: "Discord.exe".into() }));
    }

    #[test]
    fn importa_streamlabs() {
        let text = json!({
            "nodeType": "RootNode",
            "data": {
                "sources": {"nodeType": "SourcesNode", "data": {"items": [
                    {"id": "monitor_1", "name": "Pantalla", "type": "monitor_capture", "settings": {"monitor": 0}},
                    {"id": "mic_1", "name": "Mic", "type": "wasapi_input_capture", "settings": {"device_id": "default"}, "volume": 1, "muted": false}
                ]}},
                "scenes": {"nodeType": "ScenesNode", "data": {"items": [
                    {"id": "scene_1", "name": "Principal", "sceneItems": {"nodeType": "SceneItemsNode", "data": {"items": [
                        {"id": "a", "sourceId": "monitor_1", "x": 0, "y": 0, "scaleX": 1, "scaleY": 1, "visible": true, "crop": {"top": 0, "bottom": 0, "left": 0, "right": 0}, "rotation": 0}
                    ]}}}
                ]}}
            }
        })
        .to_string();
        let out = import(&text, (1920.0, 1080.0), &env()).unwrap();
        assert_eq!(out.scenes[0].name, "Principal");
        assert_eq!(out.scenes[0].items[0].rect, [0.0, 0.0, 1920.0, 1080.0]);
        assert_eq!(out.audio.len(), 1);
    }
}
