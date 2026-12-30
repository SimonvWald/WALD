//! Temas: los colores de WALD en un archivo JSON chiquito que cualquiera puede hacer y
//! compartir, y la importación de temas de OBS (los nuevos .obt/.ovt y los viejos .qss).
//! Los temas se guardan en la carpeta «temas», al lado de WALD.
use crate::i18n::tr;
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct ThemeFile {
    #[serde(rename = "nombre")]
    pub name: String,
    #[serde(default, rename = "autor")]
    pub author: String,
    /// Fondo translúcido de Windows 11 (se ve borroso lo que hay detrás de la ventana).
    #[serde(default = "yes", rename = "vidrio")]
    pub glass: bool,
    /// Con vidrio: cuánto tapa el fondo (0 = nada, 1 = opaco).
    #[serde(default = "opacity", rename = "opacidad")]
    pub opacity: f32,
    #[serde(rename = "colores")]
    pub colors: Colors,
    /// Letra propia: un .ttf u .otf que está en la carpeta «temas» (o al lado del .json).
    #[serde(default, rename = "letra", skip_serializing_if = "String::is_empty")]
    pub font: String,
    /// Tamaño de la letra (1 = normal).
    #[serde(default = "one", rename = "tamano_letra")]
    pub font_scale: f32,
    /// Esquinas: 1 = redondeadas como siempre, 0 = cuadradas.
    #[serde(default = "one", rename = "esquinas")]
    pub corners: f32,
}

fn one() -> f32 {
    1.0
}

/// Las letras más grandes que se aceptan (una letra normal pesa menos de 1 MB).
const FONT_MAX: u64 = 20 << 20;

/// Colores en «#rrggbb» o «#rrggbbaa» (aa = transparencia: ff opaco, 00 invisible).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Colors {
    #[serde(rename = "fondo")]
    pub bg: String,
    pub panel: String,
    #[serde(rename = "control")]
    pub widget: String,
    pub hover: String,
    #[serde(rename = "acento")]
    pub accent: String,
    #[serde(rename = "texto")]
    pub text: String,
    #[serde(rename = "suave")]
    pub weak: String,
    #[serde(rename = "en_vivo")]
    pub live: String,
}

fn yes() -> bool {
    true
}
fn opacity() -> f32 {
    0.32
}

/// Lo que se elige en Ajustes → Apariencia.
#[derive(Default)]
pub(super) struct State {
    /// Tema activo (None = el de WALD de siempre).
    pub active: Option<ThemeFile>,
    pub dirty: bool,
    /// Copia que se está editando en «Crear tu tema».
    pub edit: Option<ThemeFile>,
    pub loaded: bool,
    /// Letra cargada ahora («archivo@tamaño»), para no rehacerla si no cambió.
    pub font_key: String,
}

pub(super) fn dir() -> PathBuf {
    config::app_dir().join("temas")
}

fn tf(name: &str, author: &str, glass: bool, opacity: f32, c: [&str; 8]) -> ThemeFile {
    ThemeFile {
        name: name.into(),
        author: author.into(),
        glass,
        opacity,
        font: String::new(),
        font_scale: 1.0,
        corners: 1.0,
        colors: Colors {
            bg: c[0].into(),
            panel: c[1].into(),
            widget: c[2].into(),
            hover: c[3].into(),
            accent: c[4].into(),
            text: c[5].into(),
            weak: c[6].into(),
            live: c[7].into(),
        },
    }
}

/// Los que vienen con WALD (el primero es el de siempre).
pub(super) fn builtin() -> Vec<ThemeFile> {
    vec![
        from_theme("WALD Vidrio", "WALD", &glass::VIDRIO, true, 0.32),
        tf("Kick Neón", "WALD", true, 0.38, ["#0a120b46", "#0d1710a0", "#1e3324b4", "#2b4a33c8", "#53fc18", "#effff0", "#9fbfa6", "#ff4d6a"]),
        tf("Grafito", "WALD", false, 1.0, ["#0c0d10", "#15171c", "#21242c", "#2d313c", "#8a96ff", "#e4e6ec", "#8a909e", "#e84852"]),
        tf("Atardecer", "WALD", true, 0.36, ["#1a0d1446", "#22111aa0", "#3d2030b4", "#55304ac8", "#ffb35c", "#fff3ea", "#c9a9b6", "#ff4f6d"]),
        tf("Hielo", "WALD", true, 0.30, ["#0b141c46", "#0f1c27a0", "#22374ab4", "#305068c8", "#7fd8ff", "#eef8ff", "#9fb8c9", "#ff5d73"]),
    ]
}

/// Los temas que hay en la carpeta «temas».
pub(super) fn installed() -> Vec<(PathBuf, ThemeFile)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")) {
                if let Some(t) = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str::<ThemeFile>(&s).ok()) {
                    out.push((p, t));
                }
            }
        }
    }
    out.sort_by(|a, b| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()));
    out
}

/// Busca un tema por nombre (los de WALD y los instalados).
pub(super) fn find(name: &str) -> Option<ThemeFile> {
    if name.is_empty() {
        return None;
    }
    builtin().into_iter().chain(installed().into_iter().map(|x| x.1)).find(|t| t.name == name)
}

/// Guarda un tema en la carpeta «temas» y devuelve la ruta.
pub(super) fn save(t: &ThemeFile) -> Result<PathBuf> {
    std::fs::create_dir_all(dir())?;
    let p = dir().join(format!("{}.json", file_name(&t.name)));
    std::fs::write(&p, serde_json::to_string_pretty(t)?)?;
    Ok(p)
}

pub(super) fn file_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "tema".into()
    } else {
        s
    }
}

// ----- Colores -----

pub(super) fn parse_color(s: &str) -> Option<Color32> {
    let s = s.trim().trim_end_matches(';').trim();
    if let Some(h) = s.strip_prefix('#') {
        let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
        return match h.len() {
            3 => Some(Color32::from_rgb(v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17)),
            6 => Some(Color32::from_rgb(v(0, 2)?, v(2, 2)?, v(4, 2)?)),
            8 => Some(Color32::from_rgba_unmultiplied(v(0, 2)?, v(2, 2)?, v(4, 2)?, v(6, 2)?)),
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    let inner = lower.strip_prefix("rgba(").or_else(|| lower.strip_prefix("rgb("))?.strip_suffix(')')?;
    let parts: Vec<f32> = inner.split(',').map(|x| x.trim().trim_end_matches('%').parse::<f32>()).collect::<std::result::Result<_, _>>().ok()?;
    let c = |x: f32| x.round().clamp(0.0, 255.0) as u8;
    match parts.as_slice() {
        [r, g, b] => Some(Color32::from_rgb(c(*r), c(*g), c(*b))),
        // En CSS el alfa va de 0 a 1; en Qt, a veces de 0 a 255.
        [r, g, b, a] => Some(Color32::from_rgba_unmultiplied(c(*r), c(*g), c(*b), if *a <= 1.0 { c(a * 255.0) } else { c(*a) })),
        _ => None,
    }
}

pub(super) fn hex(c: Color32) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

pub(super) fn from_theme(name: &str, author: &str, t: &Theme, glass: bool, opacity: f32) -> ThemeFile {
    ThemeFile {
        name: name.into(),
        author: author.into(),
        glass,
        opacity,
        font: String::new(),
        font_scale: 1.0,
        corners: 1.0,
        colors: Colors {
            bg: hex(t.bg),
            panel: hex(t.panel),
            widget: hex(t.widget),
            hover: hex(t.hover),
            accent: hex(t.accent),
            text: hex(t.text),
            weak: hex(t.weak),
            live: hex(t.live),
        },
    }
}

/// Dónde está la letra de un tema: en la carpeta «temas», o una ruta completa.
pub(super) fn font_path(name: &str) -> Option<PathBuf> {
    if name.trim().is_empty() {
        return None;
    }
    let p = Path::new(name);
    let p = if p.is_absolute() { p.to_path_buf() } else { dir().join(p.file_name()?) };
    p.is_file().then_some(p)
}

/// Una letra dañada cierra el programa si llega a egui.
pub(super) fn font_ok(bytes: &[u8]) -> bool {
    use ab_glyph::Font;
    ab_glyph::FontRef::try_from_slice(bytes).is_ok_and(|f| f.units_per_em().is_some_and(|u| (16.0..=16384.0).contains(&u)))
}

/// Copia una letra (y su licencia, si está al lado) a la carpeta «temas». Devuelve el nombre del archivo.
fn adopt_font(src: &Path) -> Result<String> {
    anyhow::ensure!(std::fs::metadata(src)?.len() <= FONT_MAX, "la letra pesa demasiado");
    let ext = src.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    anyhow::ensure!(ext == "ttf" || ext == "otf", "la letra tiene que ser .ttf u .otf");
    anyhow::ensure!(font_ok(&std::fs::read(src)?), "{}", tr("esa letra está dañada"));
    std::fs::create_dir_all(dir())?;
    let name = src.file_name().ok_or_else(|| anyhow::anyhow!("archivo sin nombre"))?.to_string_lossy().into_owned();
    let dst = dir().join(&name);
    if std::fs::canonicalize(src).ok() != std::fs::canonicalize(&dst).ok() {
        std::fs::copy(src, &dst)?;
        copy_license(src, &dir());
    }
    Ok(name)
}

/// Las letras libres piden viajar con su licencia: se copia «<letra>-LICENCIA.txt» (u OFL.txt, LICENSE…) si está.
fn copy_license(font: &Path, to: &Path) {
    let (Some(from), Some(stem)) = (font.parent(), font.file_stem().map(|s| s.to_string_lossy().into_owned())) else { return };
    for cand in [format!("{stem}-LICENCIA.txt"), format!("{stem}-LICENSE.txt"), "OFL.txt".into(), "LICENSE.txt".into()] {
        let p = from.join(&cand);
        if p.is_file() {
            let name = if cand.starts_with(&stem) { cand } else { format!("{stem}-LICENCIA.txt") };
            let _ = std::fs::copy(&p, to.join(name));
            return;
        }
    }
}

impl ThemeFile {
    /// Los bytes de la letra del tema, si tiene y se puede leer.
    pub(super) fn font_bytes(&self) -> Option<Vec<u8>> {
        let p = font_path(&self.font)?;
        if std::fs::metadata(&p).ok()?.len() > FONT_MAX {
            return None;
        }
        let b = std::fs::read(&p).ok()?;
        // Que sea una letra de verdad (TrueType u OpenType).
        matches!(b.get(..4)?, [0, 1, 0, 0] | [b'O', b'T', b'T', b'O'] | [b't', b'r', b'u', b'e']).then_some(b)
    }

    /// Los colores ya listos para la interfaz. Si alguno está mal escrito, usa el de WALD.
    pub(super) fn to_theme(&self) -> Theme {
        let d = glass::VIDRIO;
        let c = &self.colors;
        let p = |s: &str, def: Color32| parse_color(s).unwrap_or(def);
        let mut t = Theme {
            bg: p(&c.bg, d.bg),
            panel: p(&c.panel, d.panel),
            widget: p(&c.widget, d.widget),
            hover: p(&c.hover, d.hover),
            accent: p(&c.accent, d.accent),
            text: p(&c.text, d.text),
            weak: p(&c.weak, d.weak),
            live: p(&c.live, d.live),
        };
        // El texto y el acento no pueden ser transparentes.
        for x in [&mut t.text, &mut t.weak, &mut t.accent, &mut t.live] {
            let [r, g, b, _] = x.to_srgba_unmultiplied();
            *x = Color32::from_rgb(r, g, b);
        }
        // Sin vidrio, el fondo es opaco.
        if !self.glass {
            let [r, g, b, _] = t.bg.to_srgba_unmultiplied();
            t.bg = Color32::from_rgb(r, g, b);
        }
        t
    }

    /// Color con el que se limpia la ventana (con vidrio, semitransparente).
    pub(super) fn clear(&self) -> [f32; 4] {
        let [r, g, b, _] = parse_color(&self.colors.bg).unwrap_or(Color32::from_rgb(22, 25, 40)).to_srgba_unmultiplied();
        let a = if self.glass { self.opacity.clamp(0.0, 1.0) } else { 1.0 };
        // Premultiplicado, como lo pide la composición de Windows.
        [r as f32 / 255.0 * a, g as f32 / 255.0 * a, b as f32 / 255.0 * a, a]
    }
}

// ----- Importar -----

/// Lee un tema de WALD (.json) o de OBS (.ovt, .obt, .qss).
pub(super) fn import(path: &Path) -> Result<ThemeFile> {
    let meta = std::fs::metadata(path)?;
    anyhow::ensure!(meta.len() < 4 << 20, "el archivo es demasiado grande para ser un tema");
    let text = std::fs::read_to_string(path).map_err(|_| anyhow::anyhow!("no se pudo leer el archivo como texto"))?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| tr("Tema").into());
    let ext = path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext == "json" {
        let mut t: ThemeFile = serde_json::from_str(&text).map_err(|e| {
            log::warn!("tema: {e}");
            anyhow::anyhow!("{}", tr("ese archivo no es un tema de WALD"))
        })?;
        anyhow::ensure!(!t.name.trim().is_empty(), "el tema no tiene nombre");
        // La letra viaja al lado del .json: se copia a la carpeta «temas».
        if !t.font.is_empty() {
            let file = Path::new(&t.font).file_name().map(|f| f.to_owned());
            let src = file.and_then(|f| path.parent().map(|d| d.join(f)));
            match src.filter(|p| p.is_file()) {
                Some(p) => t.font = adopt_font(&p)?,
                None if font_path(&t.font).is_some() => {}
                None => anyhow::bail!("el tema usa la letra «{}», que no está al lado del archivo", t.font),
            }
        }
        return Ok(t);
    }
    if text.contains("@OBSThemeVars") || text.contains("@OBSThemeMeta") {
        return import_obs_new(&text, &stem);
    }
    if text.contains("OBSTheme") || ext == "qss" {
        return import_obs_qss(&text, &stem);
    }
    anyhow::bail!("no reconozco ese archivo: tiene que ser un tema de WALD (.json) o de OBS (.ovt, .obt o .qss)")
}

/// Valores de un bloque `@Nombre { clave: valor; ... }`.
fn block(text: &str, name: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // Sin comentarios: suelen nombrar los bloques («…via the OBSTheme object…»).
    let clean = strip_comments(text);
    let mut rest = clean.as_str();
    while let Some(i) = rest.find(name) {
        let after = &rest[i + name.len()..];
        let Some(open) = after.find('{') else { break };
        // Solo si entre el nombre y la llave no hay nada (así «OBSThemeMeta» u «OBSTheme::disabled»
        // no cuentan como «OBSTheme»). Se sigue buscando justo después del nombre.
        if !after[..open].trim().is_empty() {
            rest = after;
            continue;
        }
        let Some(close) = after[open..].find('}') else { break };
        let body = &after[open + 1..open + close];
        for decl in body.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                let (k, v) = (k.trim(), v.trim());
                if !k.is_empty() && !v.is_empty() {
                    out.push((k.to_string(), v.trim_matches(|c| c == '\'' || c == '"').to_string()));
                }
            }
        }
        rest = &after[open + close..];
    }
    out
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i..].find("*/") {
            Some(j) => rest = &rest[i + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Variables de Yami (la base de los temas de OBS 30+), para los temas que solo cambian algunas.
const YAMI: &str = "--blue1: #718CDC; --blue2: #476BD7; --blue3: #284CB8; --red1: #E85E75; --red2: #E33B57; --red3: #C01C37;
--grey1: #5B6273; --grey2: #4E5566; --grey3: #464B59; --grey4: #3C404D; --grey5: #323540; --grey6: #272A33; --grey7: #1D1F26; --grey8: #13141A;
--white1: #FFFFFF; --white5: #969696; --bg_window: var(--grey7); --bg_base: var(--grey6); --primary: var(--blue3); --primary_light: var(--blue2);
--text: var(--white1); --text_muted: var(--white5); --input_bg: var(--grey4); --button_bg: var(--input_bg); --button_bg_hover: var(--grey3); --button_bg_red: var(--red3);";

fn import_obs_new(text: &str, stem: &str) -> Result<ThemeFile> {
    let meta: HashMap<String, String> = block(text, "@OBSThemeMeta").into_iter().collect();
    let mut vars: HashMap<String, String> = HashMap::new();
    // Si extiende a otro tema (casi siempre Yami), se parte de Yami.
    let own = block(text, "@OBSThemeVars");
    let defines_base = own.iter().any(|(k, _)| k == "--bg_window") && own.iter().any(|(k, _)| k == "--text");
    if !defines_base || meta.contains_key("extends") {
        for decl in YAMI.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                vars.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    for (k, v) in own {
        vars.insert(k, v);
    }
    let get = |names: &[&str]| names.iter().find_map(|n| resolve(&vars, n, 0));
    let bg = get(&["--bg_window", "--bg_base"]).ok_or_else(|| anyhow::anyhow!("el tema de OBS no tiene colores de fondo"))?;
    let panel = get(&["--bg_base", "--bg_window"]).unwrap_or(bg);
    let widget = get(&["--button_bg", "--input_bg"]).unwrap_or(panel);
    let hover = get(&["--button_bg_hover", "--input_bg_hover"]).unwrap_or(widget);
    let text_c = get(&["--text", "--text_light"]).unwrap_or(Color32::WHITE);
    let weak = get(&["--text_muted", "--text_disabled"]).unwrap_or_else(|| mix(text_c, bg, 0.45));
    let accent = readable(get(&["--primary_light", "--primary"]).or(get(&["--primary"])).unwrap_or(glass::VIDRIO.accent), get(&["--primary"]), bg);
    let live = readable(get(&["--red2", "--red1", "--button_bg_red"]).unwrap_or(glass::VIDRIO.live), None, bg);
    let name = meta.get("name").cloned().filter(|n| !n.is_empty()).unwrap_or_else(|| stem.to_string());
    Ok(obs_theme(&name, meta.get("author").cloned().unwrap_or_default(), [bg, panel, widget, hover, accent, text_c, weak, live]))
}

fn import_obs_qss(text: &str, stem: &str) -> Result<ThemeFile> {
    let vals: HashMap<String, String> = block(text, "OBSTheme").into_iter().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect();
    let get = |names: &[&str]| names.iter().find_map(|n| vals.get(*n).and_then(|v| parse_color(v)));
    let bg = match get(&["window", "base"]) {
        Some(c) => c,
        None => {
            // Temas muy viejos sin bloque OBSTheme: el fondo de QWidget.
            let q: HashMap<String, String> = block(text, "QWidget").into_iter().collect();
            q.get("background-color").and_then(|v| parse_color(v)).ok_or_else(|| anyhow::anyhow!("no encontré los colores en ese tema de OBS"))?
        }
    };
    let panel = get(&["base", "window"]).unwrap_or(bg);
    let widget = get(&["button"]).unwrap_or(panel);
    let hover = get(&["light", "primarylight"]).map(|c| mix(c, widget, 0.5)).unwrap_or_else(|| mix(widget, Color32::WHITE, 0.12));
    let text_c = get(&["windowtext", "text", "buttontext"]).unwrap_or(Color32::WHITE);
    let weak = mix(text_c, bg, 0.45);
    let accent = readable(get(&["highlight", "primarylight", "primary"]).unwrap_or(glass::VIDRIO.accent), None, bg);
    let author = text.lines().find_map(|l| l.split_once("Author:").or_else(|| l.split_once("author:")).map(|(_, a)| a.trim().trim_end_matches("*/").trim().to_string())).unwrap_or_default();
    Ok(obs_theme(stem, author, [bg, panel, widget, hover, accent, text_c, weak, glass::VIDRIO.live]))
}

fn obs_theme(name: &str, author: String, mut c: [Color32; 8]) -> ThemeFile {
    // Botones con el texto encima: si son tan claros como el texto, se oscurecen hacia el fondo.
    for i in [2, 3] {
        let mut n = 0;
        while (luminance(c[i]) - luminance(c[5])).abs() < 0.55 && n < 10 {
            c[i] = mix(c[i], c[0], 0.25);
            n += 1;
        }
    }
    // Los temas de OBS son opacos: así se ven igual que en OBS (el vidrio se puede prender después).
    ThemeFile {
        name: format!("{name} (OBS)"),
        author,
        glass: false,
        opacity: 0.85,
        font: String::new(),
        font_scale: 1.0,
        corners: 1.0,
        colors: Colors {
            bg: hex(c[0]),
            panel: hex(c[1]),
            widget: hex(c[2]),
            hover: hex(c[3]),
            accent: hex(c[4]),
            text: hex(c[5]),
            weak: hex(c[6]),
            live: hex(c[7]),
        },
    }
}

/// Valor de una variable de OBS, siguiendo los `var(--x)`.
fn resolve(vars: &HashMap<String, String>, name: &str, depth: u8) -> Option<Color32> {
    if depth > 12 {
        return None;
    }
    let v = vars.get(name)?.trim();
    if let Some(inner) = v.strip_prefix("var(").and_then(|x| x.strip_suffix(')')) {
        return resolve(vars, inner.trim(), depth + 1);
    }
    parse_color(v)
}

fn mix(a: Color32, b: Color32, k: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 * (1.0 - k) + y as f32 * k).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn luminance(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

/// Algunos temas de OBS usan un «primario» muy oscuro (es fondo de selección). Como en WALD el
/// acento también es texto y botón, se aclara hasta que se lea bien sobre el fondo.
fn readable(c: Color32, alt: Option<Color32>, bg: Color32) -> Color32 {
    let mut c = if luminance(c) < 0.25 { alt.filter(|a| luminance(*a) > luminance(c)).unwrap_or(c) } else { c };
    let mut n = 0;
    while (luminance(c) - luminance(bg)).abs() < 0.3 && n < 10 {
        c = mix(c, Color32::WHITE, 0.2);
        n += 1;
    }
    c
}

// ----- Ajustes → Apariencia -----

impl Vivo {
    /// Carga el tema guardado (una vez, al abrir).
    pub(super) fn load_theme(&mut self) {
        if self.themes.loaded {
            return;
        }
        self.themes.loaded = true;
        self.themes.active = find(&self.settings.theme);
        self.themes.dirty = true;
    }

    pub(super) fn set_theme(&mut self, t: Option<ThemeFile>) {
        self.settings.theme = t.as_ref().map(|t| t.name.clone()).unwrap_or_default();
        let _ = self.settings.save();
        self.themes.active = t;
        self.themes.dirty = true;
    }

    /// Cambia el idioma al toque (y la letra, si hace falta) y lo guarda.
    pub(super) fn set_lang(&mut self, l: crate::i18n::Lang) {
        crate::i18n::set(l);
        self.settings.lang = l.code().to_string();
        if let Some((s, _, _)) = &mut self.settings_win {
            s.lang = self.settings.lang.clone();
        }
        let _ = self.settings.save();
        self.themes.dirty = true;
    }

    pub(super) fn appearance_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        // Idioma: el rótulo va en dos idiomas para que cualquiera lo encuentre.
        ui.horizontal(|ui| {
            ui.label(RichText::new("🌐  Idioma · Language").strong());
            let cur = crate::i18n::lang();
            // La letra china se carga solo con ese idioma: antes, «中文» saldría con cuadraditos.
            let name = |l: crate::i18n::Lang| if l == crate::i18n::Lang::Zh && cur != l { "Chinese" } else { l.native() };
            egui::ComboBox::from_id_salt("idioma").selected_text(name(cur)).show_ui(ui, |ui| {
                for l in crate::i18n::Lang::ALL {
                    if ui.selectable_label(l == cur, name(l)).clicked() && l != cur {
                        self.set_lang(l);
                    }
                }
            });
        });
        ui.add_space(8.0);
        ui.label(RichText::new(tr("Elegí un tema, importá uno de OBS o de la comunidad, o hacé el tuyo y compartilo.")).size(12.5).color(t.weak));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("📥  Importar tema…")).on_hover_text(tr("Temas de WALD (.json) o de OBS (.ovt, .obt, .qss)")).clicked() {
                if let Some(p) = host::pick_file(self.hwnd, tr("Temas de WALD u OBS"), "*.json;*.ovt;*.obt;*.qss") {
                    match import(Path::new(&p)).and_then(|tf| save(&tf).map(|_| tf)) {
                        Ok(tf) => {
                            self.info(tf!("Tema «{}» importado", tf.name));
                            self.set_theme(Some(tf));
                        }
                        Err(e) => self.fail(tf!("No se pudo importar el tema: {}", format!("{:#}", e))),
                    }
                }
            }
            if ui.button(tr("📤  Exportar el tema actual…")).on_hover_text(tr("Guarda el tema en un archivo .json para compartirlo")).clicked() {
                let tf = self.themes.active.clone().unwrap_or_else(|| builtin().remove(0));
                if let Some(p) = host::pick_save(self.hwnd, tr("Tema de WALD"), "*.json", &format!("{}.json", file_name(&tf.name))) {
                    let p = if p.to_ascii_lowercase().ends_with(".json") { p } else { format!("{p}.json") };
                    let res = serde_json::to_string_pretty(&tf).map_err(anyhow::Error::from).and_then(|s| Ok(std::fs::write(&p, s)?)).and_then(|_| {
                        // La letra (y su licencia) van al lado del .json, para compartir las dos cosas juntas.
                        if let (Some(f), Some(to)) = (font_path(&tf.font), Path::new(&p).parent()) {
                            let dst = to.join(f.file_name().unwrap_or_default());
                            if std::fs::canonicalize(&f).ok() != std::fs::canonicalize(&dst).ok() {
                                std::fs::copy(&f, &dst)?;
                                copy_license(&f, to);
                            }
                        }
                        Ok(())
                    });
                    match res {
                        Ok(()) if !tf.font.is_empty() => self.info(tf!("Tema exportado con su letra ({}): compartí los dos archivos", tf.font)),
                        Ok(()) => self.info(tr("Tema exportado: ya lo podés compartir")),
                        Err(e) => self.fail(tf!("No se pudo guardar el tema: {}", format!("{:#}", e))),
                    }
                }
            }
            if ui.button(tr("📂  Carpeta de temas")).on_hover_text(tr("Los temas que pongas acá aparecen en la lista")).clicked() {
                let _ = std::fs::create_dir_all(dir());
                // Un ejemplo para copiar, si la carpeta está vacía.
                if installed().is_empty() {
                    let mut ej = builtin().remove(1);
                    ej.name = tr("Ejemplo (copiame)").into();
                    let _ = save(&ej);
                }
                let _ = std::process::Command::new("explorer").arg(dir()).spawn();
            }
        });
        ui.add_space(8.0);
        let active = self.themes.active.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| builtin()[0].name.clone());
        let mut pick: Option<Option<ThemeFile>> = None;
        let mut remove: Option<PathBuf> = None;
        let mut edit: Option<ThemeFile> = None;
        let list: Vec<(Option<PathBuf>, ThemeFile)> = builtin().into_iter().map(|t| (None, t)).chain(installed().into_iter().map(|(p, t)| (Some(p), t))).collect();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
            for (i, (path, tf)) in list.iter().enumerate() {
                let on = tf.name == active;
                let r = theme_card(ui, tf, on, &t);
                if r.clicked() {
                    pick = Some(if i == 0 { None } else { Some(tf.clone()) });
                }
                r.context_menu(|ui| {
                    if ui.button(tr("🎨  Editar una copia")).clicked() {
                        edit = Some(tf.clone());
                        ui.close_menu();
                    }
                    if let Some(p) = path {
                        if ui.button(tr("🗑  Sacar de la lista")).on_hover_text(tr("Borra la copia que está en la carpeta «temas»")).clicked() {
                            remove = Some(p.clone());
                            ui.close_menu();
                        }
                    }
                });
            }
        });
        if let Some(p) = pick {
            self.set_theme(p);
        }
        if let Some(p) = remove {
            let _ = std::fs::remove_file(p);
        }
        if let Some(e) = edit {
            let mut e = e;
            e.name = tf!("{} (mío)", e.name.trim_end_matches(" (mío)"));
            self.themes.edit = Some(e);
        }
        ui.add_space(10.0);
        ui.separator();
        ui.label(RichText::new(tr("Crear tu tema")).size(15.0).strong());
        let Some(mut e) = self.themes.edit.clone() else {
            if ui.button(tr("🎨  Empezar desde el tema actual")).clicked() {
                let mut e = self.themes.active.clone().unwrap_or_else(|| builtin().remove(0));
                e.name = tf!("{} (mío)", e.name.trim_end_matches(" (mío)"));
                e.author.clear();
                self.themes.edit = Some(e);
            }
            return;
        };
        let before = e.clone();
        let hwnd = self.hwnd;
        let mut font_err: Option<String> = None;
        egui::Grid::new("tema-editor").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(tr("Nombre"));
            ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(170.0).char_limit(40));
            ui.label(tr("Autor"));
            ui.add(egui::TextEdit::singleline(&mut e.author).desired_width(140.0).char_limit(40).hint_text(tr("tu nombre")));
            ui.end_row();
            let c = &mut e.colors;
            let fields: [(&str, &mut String, &str); 8] = [
                (tr("Fondo"), &mut c.bg, tr("Detrás de todo")),
                (tr("Paneles"), &mut c.panel, tr("Escenas, fuentes, audio…")),
                (tr("Botones"), &mut c.widget, tr("Botones y casillas")),
                (tr("Botón (mouse encima)"), &mut c.hover, tr("Cuando pasás el mouse")),
                (tr("Acento"), &mut c.accent, tr("Lo destacado y lo elegido")),
                (tr("Texto"), &mut c.text, tr("Letras")),
                (tr("Texto suave"), &mut c.weak, tr("Títulos chicos y ayudas")),
                (tr("En vivo"), &mut c.live, tr("Botón Terminar y avisos")),
            ];
            for (i, (label, val, tip)) in fields.into_iter().enumerate() {
                ui.label(label).on_hover_text(tip);
                let mut col = parse_color(val).unwrap_or(Color32::GRAY);
                if ui.color_edit_button_srgba(&mut col).changed() {
                    *val = hex(col);
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
            ui.label("Vidrio");
            ui.checkbox(&mut e.glass, tr("Fondo translúcido"));
            if e.glass {
                ui.label(tr("Opacidad"));
                ui.add(egui::Slider::new(&mut e.opacity, 0.0..=1.0).fixed_decimals(2));
            }
            ui.end_row();
            ui.label(tr("Letra"));
            ui.horizontal(|ui| {
                let label = if e.font.is_empty() { tr("Segoe UI (la de siempre)").to_string() } else { short(&e.font, 22) };
                if ui.button(tf!("Aa  {}", label)).on_hover_text(tr("Elegí una letra .ttf u .otf: se copia a la carpeta «temas»")).clicked() {
                    if let Some(p) = host::pick_file(hwnd, tr("Letras"), "*.ttf;*.otf") {
                        match adopt_font(Path::new(&p)) {
                            Ok(name) => e.font = name,
                            Err(err) => font_err = Some(tf!("No se pudo usar esa letra: {}", format!("{:#}", err))),
                        }
                    }
                }
                if !e.font.is_empty() && ui.small_button("✖").on_hover_text(tr("Volver a la letra de siempre")).clicked() {
                    e.font.clear();
                }
            });
            ui.label(tr("Tamaño"));
            ui.add(egui::Slider::new(&mut e.font_scale, 0.7..=1.3).fixed_decimals(2));
            ui.end_row();
            ui.label(tr("Esquinas"));
            ui.add(egui::Slider::new(&mut e.corners, 0.0..=1.5).fixed_decimals(1).custom_formatter(|v, _| if v < 0.05 { "cuadradas".into() } else { format!("{v:.1}") }));
            ui.end_row();
        });
        if let Some(m) = font_err {
            self.fail(m);
        }
        // Se ve en vivo mientras se edita.
        if e != before {
            self.themes.active = Some(e.clone());
            self.themes.dirty = true;
        }
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new(tr("💾  Guardar tema")).strong().color(Color32::from_rgb(14, 16, 30))).fill(t.accent)).clicked() {
                if e.name.trim().is_empty() {
                    e.name = tr("Mi tema").into();
                }
                match save(&e) {
                    Ok(_) => {
                        self.info(tf!("Tema «{}» guardado en la carpeta «temas»", e.name));
                        self.set_theme(Some(e.clone()));
                        self.themes.edit = None;
                        return;
                    }
                    Err(err) => self.fail(tf!("No se pudo guardar el tema: {}", format!("{:#}", err))),
                }
            }
            if ui.button(tr("Cancelar")).clicked() {
                self.themes.edit = None;
                self.themes.active = find(&self.settings.theme);
                self.themes.dirty = true;
            }
        });
        if self.themes.edit.is_some() {
            self.themes.edit = Some(e);
        }
    }
}

/// Tarjeta de un tema: sus colores, nombre y autor.
fn theme_card(ui: &mut Ui, tf: &ThemeFile, on: bool, t: &Theme) -> egui::Response {
    let th = tf.to_theme();
    let size = Vec2::new(168.0, 86.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let [br, bgc, bb, _] = th.bg.to_srgba_unmultiplied();
    p.rect_filled(rect, rr(10.0), Color32::from_rgb(br, bgc, bb));
    let inner = Rect::from_min_size(rect.min + Vec2::new(8.0, 8.0), Vec2::new(size.x - 16.0, 30.0));
    p.rect_filled(inner, rr(6.0), th.panel);
    for (i, c) in [th.widget, th.hover, th.accent, th.text, th.live].iter().enumerate() {
        p.circle_filled(Pos2::new(inner.left() + 14.0 + i as f32 * 22.0, inner.center().y), 7.0, *c);
    }
    p.text(Pos2::new(rect.left() + 10.0, rect.top() + 50.0), egui::Align2::LEFT_TOP, short(&tf.name, 22), FontId::proportional(13.0), th.text);
    let mut by = if tf.author.is_empty() { String::new() } else { format!("por {}", short(&tf.author, 18)) };
    if !tf.font.is_empty() {
        by += if by.is_empty() { tr("Aa letra propia") } else { tr("  ·  Aa") };
    }
    p.text(Pos2::new(rect.left() + 10.0, rect.top() + 67.0), egui::Align2::LEFT_TOP, by, FontId::proportional(11.0), th.weak);
    let stroke = if on { Stroke::new(2.0f32, t.accent) } else if r.hovered() { Stroke::new(1.0f32, t.weak) } else { Stroke::new(1.0f32, Color32::from_white_alpha(24)) };
    p.rect_stroke(rect, rr(10.0), stroke, egui::StrokeKind::Inside);
    if on {
        p.text(rect.right_top() + Vec2::new(-10.0, 8.0), egui::Align2::RIGHT_TOP, "✔", FontId::proportional(14.0), t.accent);
    }
    r.on_hover_text(if tf.glass { tr("Clic para usarlo · con vidrio\nClic derecho: editar una copia") } else { tr("Clic para usarlo\nClic derecho: editar una copia") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_letra_danada_no_llega_a_egui() {
        let good = std::fs::read("temas/Monocraft.ttf").or_else(|_| std::fs::read("C:/Windows/Fonts/arial.ttf")).unwrap();
        assert!(font_ok(&good));
        for bad in [&good[..100], &good[..0], b"no soy una letra"] {
            assert!(!font_ok(bad));
        }
    }

    #[test]
    fn colores() {
        assert_eq!(parse_color("#ff0000"), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(parse_color("#0f0"), Some(Color32::from_rgb(0, 255, 0)));
        assert_eq!(parse_color("rgb(1, 2, 3);"), Some(Color32::from_rgb(1, 2, 3)));
        assert_eq!(parse_color("rgba(10,20,30,0.5)").map(|c| c.to_srgba_unmultiplied()[3]), Some(128));
        assert_eq!(parse_color("nada"), None);
        let c = Color32::from_rgba_unmultiplied(10, 20, 30, 200);
        assert_eq!(parse_color(&hex(c)).map(|c| c.to_srgba_unmultiplied()), Some(c.to_srgba_unmultiplied()));
    }

    #[test]
    fn tema_obs_variante() {
        let ovt = "@OBSThemeMeta { name: 'Prueba'; id: 'x.y'; extends: 'com.obsproject.Yami'; author: 'Ana'; }\n\
                   @OBSThemeVars { --grey7: rgb(16,16,16); --primary: rgb(19,26,48); --primary_light: rgb(42,58,117); /* nota */ --button_bg: #162458; }";
        let t = import_obs_new(ovt, "archivo").unwrap();
        assert_eq!((t.name.as_str(), t.author.as_str()), ("Prueba (OBS)", "Ana"));
        assert_eq!(t.colors.bg, "#101010");
        assert_eq!(t.colors.widget, "#162458");
        // De Yami: el texto blanco.
        assert_eq!(t.colors.text, "#ffffff");
        // El acento oscuro se aclara para que se lea.
        assert!(luminance(parse_color(&t.colors.accent).unwrap()) > 0.3);
    }

    #[test]
    fn tema_obs_viejo() {
        let qss = "/* Author: Pepe */\nOBSTheme {\n window: rgb(16,16,16);\n windowText: rgb(255,254,255);\n base: rgb(24,24,25);\n button: rgb(22,36,88);\n highlight: rgb(42,130,218);\n}\nQWidget { color: red; }";
        let t = import_obs_qss(qss, "Acri").unwrap();
        assert_eq!((t.name.as_str(), t.author.as_str(), t.colors.bg.as_str(), t.colors.panel.as_str()), ("Acri (OBS)", "Pepe", "#101010", "#181819"));
    }

    /// Con WALD_OBS_TEMAS=<carpeta> importa los temas de OBS reales que haya ahí.
    #[test]
    fn temas_obs_reales() {
        let Ok(d) = std::env::var("WALD_OBS_TEMAS") else { return };
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let t = import(&e.path()).unwrap_or_else(|err| panic!("{:?}: {err:#}", e.path()));
            println!("{:?} -> {} | {:?}", e.file_name(), t.name, t.colors);
        }
    }

    #[test]
    fn tema_con_letra() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("temas");
        let t: ThemeFile = serde_json::from_str(&std::fs::read_to_string(root.join("Estilo Minecraft.json")).unwrap()).unwrap();
        assert_eq!((t.font.as_str(), t.corners), ("Monocraft.ttf", 0.0));
        assert!(t.font_scale > 0.5 && t.font_scale < 1.2);
        // Con la ruta completa se lee la letra y se reconoce como TrueType.
        let mut abs = t.clone();
        abs.font = root.join("Monocraft.ttf").to_string_lossy().into_owned();
        assert!(abs.font_bytes().is_some_and(|b| b.len() > 100_000));
        // Un tema viejo, sin letra, sigue cargando con los valores de siempre.
        let old: ThemeFile = serde_json::from_str(r##"{"nombre":"x","colores":{"fondo":"#000","panel":"#111","control":"#222","hover":"#333","acento":"#f00","texto":"#fff","suave":"#999","en_vivo":"#f00"}}"##).unwrap();
        assert_eq!((old.font.as_str(), old.font_scale, old.corners), ("", 1.0, 1.0));
    }

    #[test]
    fn tema_wald_ida_y_vuelta() {
        let t = builtin().remove(1);
        let s = serde_json::to_string(&t).unwrap();
        assert!(s.contains("\"acento\""));
        assert_eq!(serde_json::from_str::<ThemeFile>(&s).unwrap(), t);
    }
}
