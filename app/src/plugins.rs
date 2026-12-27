//! Plugins de la comunidad: scripts chiquitos en Rhai (un lenguaje parecido a JavaScript).
//!
//! Cada plugin es una carpeta dentro de «plugins», al lado de WALD, con un `plugin.rhai` y,
//! si quiere, un `plugin.json` (nombre, autor, versión, descripción) y sus sonidos.
//!
//! Los plugins están encerrados: no pueden abrir archivos, usar internet, leer tus claves ni
//! tocar la configuración. Solo ven lo que WALD les pasa (alertas, chat, escenas) y solo pueden
//! hacer lo que está en la lista de abajo (avisos, sonidos de su carpeta, cambiar de escena,
//! mostrar u ocultar fuentes, guardar clips y poner botones). Cada llamada tiene un tope de
//! trabajo: un plugin trabado no puede colgar WALD.
use anyhow::Result;
use rhai::{Array, CallFnOptions, Dynamic, Engine, Scope, AST};
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Funciones que WALD llama, si el plugin las tiene.
pub const HOOKS: [(&str, &str); 8] = [
    ("al_iniciar", "al prender el plugin"),
    ("al_alerta", "seguidor, sub, regalo, host, kicks o recompensa"),
    ("al_chat", "cada mensaje del chat de Kick"),
    ("al_en_vivo", "cuando salís en vivo"),
    ("al_terminar", "cuando terminás el vivo"),
    ("al_escena", "cuando cambiás de escena"),
    ("cada_segundo", "una vez por segundo"),
    ("al_boton", "cuando tocás uno de sus botones"),
];

/// Lo que un plugin le pide a WALD (se hace después de que el plugin termina).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Toast(String),
    Sound(Option<PathBuf>),
    Scene(String),
    Show(String, bool),
    Clip,
}

/// Lo que el plugin puede leer de WALD.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub scene: String,
    pub scenes: Vec<String>,
    pub live: bool,
    pub live_secs: u64,
    pub channel: String,
}

#[derive(Default)]
struct Ctx {
    actions: Vec<Action>,
    view: View,
    store: BTreeMap<String, serde_json::Value>,
    store_dirty: bool,
    buttons: Vec<(String, String)>,
    labels: Vec<(String, String)>,
    log: VecDeque<String>,
}

impl Ctx {
    fn log(&mut self, s: String) {
        if self.log.len() >= 40 {
            self.log.pop_front();
        }
        self.log.push_back(s);
    }
}

#[derive(Default, Deserialize)]
struct Meta {
    #[serde(default, rename = "nombre")]
    name: String,
    #[serde(default, rename = "autor")]
    author: String,
    #[serde(default)]
    version: String,
    #[serde(default, rename = "descripcion")]
    description: String,
}

pub struct Plugin {
    /// Nombre de la carpeta (lo que se guarda en la configuración).
    pub id: String,
    pub dir: PathBuf,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    /// Funciones de HOOKS que tiene.
    pub hooks: Vec<&'static str>,
    pub errors: u32,
    pub disabled_by_errors: bool,
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
    ctx: Rc<RefCell<Ctx>>,
}

/// Errores seguidos que apagan un plugin (para que uno roto no llene todo de avisos).
const MAX_ERRORS: u32 = 10;
const STORE_KEYS: usize = 200;
const SCRIPT_MAX: u64 = 512 << 10;

pub fn dir() -> PathBuf {
    crate::config::app_dir().join("plugins")
}

/// Los plugins que hay en la carpeta (sin cargar).
pub fn list() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("plugin.rhai").is_file())
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

fn engine(ctx: &Rc<RefCell<Ctx>>, plugin_dir: &Path, name: &str) -> Engine {
    let mut e = Engine::new();
    // Topes: un plugin no puede trabar WALD ni comerse la memoria.
    e.set_max_operations(200_000);
    e.set_max_call_levels(32);
    e.set_max_expr_depths(64, 32);
    e.set_max_string_size(4_000);
    e.set_max_array_size(1_000);
    e.set_max_map_size(500);
    e.set_max_functions(200);
    e.set_max_variables(500);
    e.disable_symbol("eval");

    let c = ctx.clone();
    let who = name.to_string();
    e.on_print(move |s| {
        log::info!("plugin {who}: {s}");
        c.borrow_mut().log(s.to_string());
    });
    let c = ctx.clone();
    e.on_debug(move |s, _, _| c.borrow_mut().log(s.to_string()));

    // ----- Hacer cosas -----
    let c = ctx.clone();
    e.register_fn("aviso", move |s: &str| c.borrow_mut().actions.push(Action::Toast(clip(s, 200))));
    let c = ctx.clone();
    let pd = plugin_dir.to_path_buf();
    e.register_fn("sonido", move |file: &str| -> Result<(), Box<rhai::EvalAltResult>> {
        let p = sound_path(&pd, file).map_err(|m| -> Box<rhai::EvalAltResult> { m.into() })?;
        c.borrow_mut().actions.push(Action::Sound(p));
        Ok(())
    });
    let c = ctx.clone();
    e.register_fn("escena", move |s: &str| c.borrow_mut().actions.push(Action::Scene(clip(s, 100))));
    let c = ctx.clone();
    e.register_fn("mostrar", move |s: &str, on: bool| c.borrow_mut().actions.push(Action::Show(clip(s, 100), on)));
    let c = ctx.clone();
    e.register_fn("guardar_clip", move || c.borrow_mut().actions.push(Action::Clip));
    let c = ctx.clone();
    e.register_fn("boton", move |id: &str, text: &str| {
        let mut c = c.borrow_mut();
        let (id, text) = (clip(id, 40), clip(text, 40));
        let list = &mut c.buttons;
        if let Some(b) = list.iter_mut().find(|b| b.0 == id) {
            b.1 = text;
        } else if list.len() < 12 {
            list.push((id, text));
        }
    });
    let c = ctx.clone();
    e.register_fn("etiqueta", move |id: &str, text: &str| {
        let mut c = c.borrow_mut();
        let (id, text) = (clip(id, 40), clip(text, 120));
        let list = &mut c.labels;
        if let Some(b) = list.iter_mut().find(|b| b.0 == id) {
            b.1 = text;
        } else if list.len() < 12 {
            list.push((id, text));
        }
    });

    // ----- Leer cómo está WALD -----
    let c = ctx.clone();
    e.register_fn("escena_actual", move || c.borrow().view.scene.clone());
    let c = ctx.clone();
    e.register_fn("escenas", move || c.borrow().view.scenes.iter().map(|s| Dynamic::from(s.clone())).collect::<Array>());
    let c = ctx.clone();
    e.register_fn("en_vivo", move || c.borrow().view.live);
    let c = ctx.clone();
    e.register_fn("minutos_en_vivo", move || (c.borrow().view.live_secs / 60) as i64);
    let c = ctx.clone();
    e.register_fn("segundos_en_vivo", move || c.borrow().view.live_secs as i64);
    let c = ctx.clone();
    e.register_fn("canal", move || c.borrow().view.channel.clone());

    // ----- Memoria del plugin (queda guardada aunque cierres WALD) -----
    let c = ctx.clone();
    e.register_fn("guardar", move |k: &str, v: Dynamic| -> Result<(), Box<rhai::EvalAltResult>> {
        let v = to_json(&v).ok_or_else(|| -> Box<rhai::EvalAltResult> { "guardar: solo números, texto o sí/no".into() })?;
        let mut c = c.borrow_mut();
        if c.store.len() >= STORE_KEYS && !c.store.contains_key(k) {
            return Err("guardar: demasiadas cosas guardadas".into());
        }
        c.store.insert(clip(k, 60), v);
        c.store_dirty = true;
        Ok(())
    });
    let c = ctx.clone();
    e.register_fn("leer", move |k: &str, default: Dynamic| c.borrow().store.get(k).map(from_json).unwrap_or(default));
    let c = ctx.clone();
    e.register_fn("leer", move |k: &str| c.borrow().store.get(k).map(from_json).unwrap_or(Dynamic::UNIT));
    e
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Un sonido de la carpeta del plugin (nunca de afuera). Vacío = el «tic-tic» de WALD.
fn sound_path(dir: &Path, file: &str) -> std::result::Result<Option<PathBuf>, String> {
    let file = file.trim();
    if file.is_empty() {
        return Ok(None);
    }
    let p = Path::new(file);
    let ok_name = p.components().count() == 1 && matches!(p.components().next(), Some(std::path::Component::Normal(_)));
    let ext = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if !ok_name || !["mp3", "wav", "wma"].contains(&ext.as_str()) {
        return Err(format!("sonido: «{file}» tiene que ser un .mp3, .wav o .wma de la carpeta del plugin"));
    }
    let full = dir.join(p);
    if !full.is_file() {
        return Err(format!("sonido: no está «{file}» en la carpeta del plugin"));
    }
    Ok(Some(full))
}

fn to_json(v: &Dynamic) -> Option<serde_json::Value> {
    if let Ok(b) = v.as_bool() {
        return Some(b.into());
    }
    if let Ok(i) = v.as_int() {
        return Some(i.into());
    }
    if let Ok(f) = v.as_float() {
        return serde_json::Number::from_f64(f).map(Into::into);
    }
    if v.is_string() {
        return Some(clip(&v.clone().into_string().ok()?, 1_000).into());
    }
    None
}

fn from_json(v: &serde_json::Value) -> Dynamic {
    match v {
        serde_json::Value::Bool(b) => (*b).into(),
        serde_json::Value::Number(n) => n.as_i64().map(Dynamic::from).or_else(|| n.as_f64().map(Dynamic::from)).unwrap_or(Dynamic::UNIT),
        serde_json::Value::String(s) => s.clone().into(),
        _ => Dynamic::UNIT,
    }
}

impl Plugin {
    /// Carga (compila) un plugin de su carpeta. No corre nada todavía.
    pub fn load(id: &str) -> Result<Plugin> {
        Self::load_from(dir().join(id), id)
    }

    fn load_from(pdir: PathBuf, id: &str) -> Result<Plugin> {
        let script = pdir.join("plugin.rhai");
        anyhow::ensure!(std::fs::metadata(&script)?.len() <= SCRIPT_MAX, "plugin.rhai es demasiado grande");
        let src = std::fs::read_to_string(&script)?;
        let meta: Meta = std::fs::read_to_string(pdir.join("plugin.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let name = if meta.name.trim().is_empty() { id.to_string() } else { clip(meta.name.trim(), 40) };
        let ctx = Rc::new(RefCell::new(Ctx::default()));
        if let Ok(s) = std::fs::read_to_string(pdir.join("datos.json")) {
            if let Ok(m) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&s) {
                ctx.borrow_mut().store = m.into_iter().take(STORE_KEYS).collect();
            }
        }
        let engine = engine(&ctx, &pdir, &name);
        let ast = engine.compile(&src).map_err(|e| anyhow::anyhow!("{e}"))?;
        let hooks = HOOKS.iter().map(|h| h.0).filter(|h| ast.iter_functions().any(|f| f.name == *h)).collect();
        Ok(Plugin {
            id: id.to_string(),
            dir: pdir,
            name,
            author: clip(&meta.author, 40),
            version: clip(&meta.version, 20),
            description: clip(&meta.description, 300),
            hooks,
            errors: 0,
            disabled_by_errors: false,
            engine,
            ast,
            scope: Scope::new(),
            ctx,
        })
    }

    /// Corre lo de arriba del script (variables, etc.) y llama a `al_iniciar`.
    pub fn start(&mut self, view: &View) {
        self.ctx.borrow_mut().view = view.clone();
        if let Err(e) = self.engine.run_ast_with_scope(&mut self.scope, &self.ast) {
            self.fail(format!("al cargar: {e}"));
            return;
        }
        self.call("al_iniciar", ());
    }

    pub fn has(&self, hook: &str) -> bool {
        self.hooks.contains(&hook)
    }

    /// Llama a una función del plugin, si la tiene.
    pub fn call(&mut self, hook: &str, args: impl rhai::FuncArgs) {
        if self.disabled_by_errors || !self.has(hook) {
            return;
        }
        let opts = CallFnOptions::new().eval_ast(false).rewind_scope(true);
        match self.engine.call_fn_with_options::<Dynamic>(opts, &mut self.scope, &self.ast, hook, args) {
            Ok(_) => self.errors = 0,
            Err(e) => self.fail(format!("{hook}: {e}")),
        }
    }

    fn fail(&mut self, msg: String) {
        log::warn!("plugin {}: {msg}", self.name);
        self.ctx.borrow_mut().log(format!("⚠ {msg}"));
        self.errors += 1;
        if self.errors >= MAX_ERRORS {
            self.disabled_by_errors = true;
            self.ctx.borrow_mut().log("Se pausó por tener muchos errores seguidos.".into());
        }
    }

    pub fn set_view(&self, v: &View) {
        self.ctx.borrow_mut().view = v.clone();
    }

    pub fn take_actions(&self) -> Vec<Action> {
        std::mem::take(&mut self.ctx.borrow_mut().actions)
    }

    pub fn buttons(&self) -> Vec<(String, String)> {
        self.ctx.borrow().buttons.clone()
    }

    pub fn labels(&self) -> Vec<(String, String)> {
        self.ctx.borrow().labels.clone()
    }

    pub fn log(&self) -> Vec<String> {
        self.ctx.borrow().log.iter().cloned().collect()
    }

    /// Guarda la memoria del plugin si cambió.
    pub fn flush(&self) {
        let mut c = self.ctx.borrow_mut();
        if c.store_dirty {
            c.store_dirty = false;
            if let Ok(s) = serde_json::to_string_pretty(&c.store) {
                let _ = std::fs::write(self.dir.join("datos.json"), s);
            }
        }
    }
}

/// Nombre en castellano del tipo de alerta, como lo recibe `al_alerta`.
pub fn alert_kind(k: crate::alerts::Kind) -> &'static str {
    use crate::alerts::Kind;
    match k {
        Kind::Follow => "seguidor",
        Kind::Sub => "sub",
        Kind::Gift => "regalo",
        Kind::Host => "host",
        Kind::Kicks => "kicks",
        Kind::Reward => "recompensa",
    }
}

/// Instala un plugin elegido por el usuario. Si es `plugin.rhai` o `plugin.json` de una carpeta,
/// copia esa carpeta (solo archivos de plugin, con tope); si es otro `.rhai`, lo copia solo.
pub fn install(picked: &Path) -> Result<String> {
    const OK: [&str; 9] = ["rhai", "json", "txt", "md", "mp3", "wav", "wma", "png", "gif"];
    const MAX_FILES: usize = 40;
    const MAX_BYTES: u64 = 30 << 20;
    let name = picked.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let parent = picked.parent().ok_or_else(|| anyhow::anyhow!("archivo sin carpeta"))?;
    let whole = name == "plugin.rhai" || name == "plugin.json";
    let id: String = if whole { parent.file_name().map(|n| n.to_string_lossy().into_owned()) } else { picked.file_stem().map(|n| n.to_string_lossy().into_owned()) }
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' })
        .collect::<String>()
        .trim()
        .to_string();
    anyhow::ensure!(!id.is_empty(), "no se pudo sacar un nombre para el plugin");
    let dst = dir().join(&id);
    if whole {
        anyhow::ensure!(parent.join("plugin.rhai").is_file(), "en esa carpeta no hay un plugin.rhai");
        let files: Vec<PathBuf> = std::fs::read_dir(parent)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| OK.contains(&x.to_string_lossy().to_ascii_lowercase().as_str())))
            .collect();
        anyhow::ensure!(files.len() <= MAX_FILES, "la carpeta tiene demasiados archivos para ser un plugin");
        let total: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
        anyhow::ensure!(total <= MAX_BYTES, "la carpeta pesa demasiado para ser un plugin");
        if std::fs::canonicalize(parent).ok() != std::fs::canonicalize(&dst).ok() {
            std::fs::create_dir_all(&dst)?;
            for f in files {
                // La memoria guardada no se pisa al actualizar un plugin.
                if f.file_name().is_some_and(|n| n == "datos.json") && dst.join("datos.json").exists() {
                    continue;
                }
                std::fs::copy(&f, dst.join(f.file_name().unwrap()))?;
            }
        }
    } else {
        anyhow::ensure!(name.ends_with(".rhai"), "elegí un archivo .rhai (o el plugin.json de su carpeta)");
        anyhow::ensure!(std::fs::metadata(picked)?.len() <= SCRIPT_MAX, "el script es demasiado grande");
        std::fs::create_dir_all(&dst)?;
        std::fs::copy(picked, dst.join("plugin.rhai"))?;
    }
    // Que compile antes de decir que quedó instalado.
    Plugin::load(&id)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(src: &str) -> Plugin {
        let ctx = Rc::new(RefCell::new(Ctx::default()));
        let engine = engine(&ctx, Path::new("."), "prueba");
        let ast = engine.compile(src).unwrap();
        let hooks = HOOKS.iter().map(|h| h.0).filter(|h| ast.iter_functions().any(|f| f.name == *h)).collect();
        Plugin {
            id: "prueba".into(),
            dir: PathBuf::from("."),
            name: "prueba".into(),
            author: String::new(),
            version: String::new(),
            description: String::new(),
            hooks,
            errors: 0,
            disabled_by_errors: false,
            engine,
            ast,
            scope: Scope::new(),
            ctx,
        }
    }

    #[test]
    fn eventos_y_acciones() {
        let mut p = plugin(
            r#"
            fn al_iniciar() { boton("mas", "+1"); etiqueta("n", "Muertes: " + leer("n", 0)); }
            fn al_boton(id) { if id == "mas" { let n = leer("n", 0) + 1; guardar("n", n); etiqueta("n", "Muertes: " + n); } }
            fn al_alerta(tipo, usuario, detalle) { if tipo == "seguidor" { aviso("Gracias " + usuario); sonido(""); } }
            fn al_chat(usuario, mensaje) { if usuario == canal() && mensaje == "!clip" { guardar_clip(); } }
            "#,
        );
        p.start(&View { channel: "canal".into(), ..Default::default() });
        assert_eq!(p.buttons(), vec![("mas".to_string(), "+1".to_string())]);
        p.call("al_boton", ("mas".to_string(),));
        p.call("al_boton", ("mas".to_string(),));
        assert_eq!(p.labels()[0].1, "Muertes: 2");
        p.call("al_alerta", ("seguidor".to_string(), "ana".to_string(), String::new()));
        p.call("al_chat", ("pepe".to_string(), "!clip".to_string()));
        p.call("al_chat", ("canal".to_string(), "!clip".to_string()));
        assert_eq!(p.take_actions(), vec![Action::Toast("Gracias ana".into()), Action::Sound(None), Action::Clip]);
        assert!(!p.has("cada_segundo"));
        assert_eq!(p.errors, 0);
    }

    /// Los plugins de ejemplo que vienen con WALD cargan y hacen lo que dicen.
    #[test]
    fn ejemplos() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let load = |id: &str| {
            let mut p = Plugin::load_from(root.join(id), id).unwrap_or_else(|e| panic!("{id}: {e:#}"));
            p.ctx.borrow_mut().store.clear(); // sin lo guardado de otras pruebas
            p.start(&View { channel: "canal".into(), scenes: vec!["Juego".into(), "Charla".into()], scene: "Juego".into(), ..Default::default() });
            assert_eq!(p.errors, 0, "{id}: {:?}", p.log());
            p
        };
        let mut c = load("Contador de muertes");
        c.call("al_boton", ("mas".to_string(),));
        c.call("al_boton", ("mas".to_string(),));
        c.call("al_boton", ("menos".to_string(),));
        assert_eq!(c.labels()[0].1, "💀 Muertes: 1");
        assert_eq!(c.buttons().len(), 3);

        let mut g = load("Gracias por seguir");
        call3(&mut g, "al_alerta", "seguidor", "ana", "");
        call3(&mut g, "al_alerta", "sub", "beto", "3 meses suscripto");
        call3(&mut g, "al_alerta", "host", "carla", "");
        assert_eq!(g.labels()[0].1, "Hoy: 1 seguidores · 1 subs");
        assert_eq!(g.take_actions().len(), 4);

        let mut a = load("Toma agua");
        let mut v = View { live: true, live_secs: 30 * 60 + 5, ..Default::default() };
        a.set_view(&v);
        a.call("cada_segundo", ());
        a.call("cada_segundo", ());
        assert_eq!(a.take_actions().len(), 2, "un aviso y un sonido, una sola vez");
        v.live_secs = 31 * 60;
        a.set_view(&v);
        a.call("cada_segundo", ());
        assert!(a.take_actions().is_empty());

        let mut k = load("Comandos del chat");
        k.call("al_chat", ("intruso".to_string(), "!clip".to_string()));
        k.call("al_chat", ("Canal".to_string(), " !clip ".to_string()));
        k.call("al_chat", ("canal".to_string(), "!escena Charla".to_string()));
        assert_eq!(k.take_actions(), vec![Action::Clip, Action::Toast("Clip pedido desde el chat".into()), Action::Scene("Charla".into())]);
        assert_eq!(k.errors, 0, "{:?}", k.log());
    }

    fn call3(p: &mut Plugin, h: &str, a: &str, b: &str, c: &str) {
        p.call(h, (a.to_string(), b.to_string(), c.to_string()));
    }

    #[test]
    fn encerrado() {
        // Un bucle infinito corta por el tope de trabajo, y tantos errores pausan el plugin.
        let mut p = plugin("fn cada_segundo() { loop { } }");
        for _ in 0..MAX_ERRORS {
            p.call("cada_segundo", ());
        }
        assert!(p.disabled_by_errors);
        // No hay forma de leer archivos ni de usar eval.
        assert!(Engine::new().compile("import \"x\" as y;").is_err());
        let ctx = Rc::new(RefCell::new(Ctx::default()));
        assert!(engine(&ctx, Path::new("."), "x").compile("eval(\"1\")").is_err());
        // Los sonidos solo pueden ser de la carpeta del plugin.
        assert!(sound_path(Path::new("."), "../../vivo.ini").is_err());
        assert!(sound_path(Path::new("."), "C:\\Windows\\x.wav").is_err());
        assert!(sound_path(Path::new("."), "nada.wav").is_err());
        assert_eq!(sound_path(Path::new("."), ""), Ok(None));
    }
}
