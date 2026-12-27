//! Idiomas: español (el original), inglés, ruso y chino.
//!
//! Cada texto se escribe en español en el código y se pasa por `tr()`; las traducciones están en
//! `i18n/*.json` (texto en español → traducción) y van adentro del ejecutable. Lo que no tenga
//! traducción sale en español, así nunca queda un hueco.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Es = 0,
    En = 1,
    Ru = 2,
    Zh = 3,
}

impl Lang {
    pub const ALL: [Lang; 4] = [Lang::Es, Lang::En, Lang::Ru, Lang::Zh];

    /// Código que se guarda en vivo.ini.
    pub fn code(self) -> &'static str {
        match self {
            Lang::Es => "es",
            Lang::En => "en",
            Lang::Ru => "ru",
            Lang::Zh => "zh",
        }
    }

    /// Nombre en su propio idioma (así lo reconoce quien lo habla).
    pub fn native(self) -> &'static str {
        match self {
            Lang::Es => "Español",
            Lang::En => "English",
            Lang::Ru => "Русский",
            Lang::Zh => "中文",
        }
    }

    pub fn from_code(c: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.code().eq_ignore_ascii_case(c.trim()))
    }

    /// El idioma de Windows, si es uno de los cuatro; si no, inglés.
    pub fn system() -> Lang {
        // LANGID: los 10 bits de abajo son el idioma principal.
        let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3ff;
        match id {
            0x0a => Lang::Es,
            0x19 => Lang::Ru,
            0x04 => Lang::Zh,
            _ => Lang::En,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set(l: Lang) {
    CURRENT.store(l as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::Ru,
        3 => Lang::Zh,
        _ => Lang::Es,
    }
}

const EN: &str = include_str!("../i18n/en.json");
const RU: &str = include_str!("../i18n/ru.json");
const ZH: &str = include_str!("../i18n/zh.json");

type Table = HashMap<String, &'static str>;

fn table(l: Lang) -> Option<&'static Table> {
    static T: [OnceLock<Table>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let (i, src) = match l {
        Lang::Es => return None,
        Lang::En => (0, EN),
        Lang::Ru => (1, RU),
        Lang::Zh => (2, ZH),
    };
    Some(T[i].get_or_init(|| parse(src)))
}

fn parse(src: &str) -> Table {
    let map: HashMap<String, String> = serde_json::from_str(src).unwrap_or_else(|e| {
        log::warn!("traducciones: {e}");
        HashMap::new()
    });
    // Las traducciones viven todo el programa: se «filtran» una sola vez por idioma.
    map.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k, &*Box::leak(v.into_boxed_str()))).collect()
}

/// Traduce un texto escrito en español. Si no hay traducción, devuelve el mismo texto.
pub fn tr<'a>(es: &'a str) -> &'a str {
    match table(lang()).and_then(|t| t.get(es)) {
        Some(v) => v,
        None => es,
    }
}

/// Arma un texto traducido con sus partes: `{}` va en orden y `{0}`, `{1}`… por número
/// (así cada idioma puede ordenar las partes como le quede natural).
pub fn fill(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + args.iter().map(|a| a.len()).sum::<usize>());
    let mut next = 0;
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let r = &rest[i..];
        if r.starts_with("{{") {
            out.push('{');
            rest = &r[2..];
        } else if r.starts_with("}}") {
            out.push('}');
            rest = &r[2..];
        } else if r.starts_with('{') {
            match r.find('}') {
                Some(end) => {
                    let inner = &r[1..end];
                    let idx = if inner.is_empty() {
                        next += 1;
                        next - 1
                    } else {
                        inner.parse().unwrap_or(usize::MAX)
                    };
                    match args.get(idx) {
                        Some(a) => out.push_str(a),
                        None => out.push_str(&r[..=end]),
                    }
                    rest = &r[end + 1..];
                }
                None => {
                    out.push_str(r);
                    rest = "";
                }
            }
        } else {
            out.push('}');
            rest = &r[1..];
        }
    }
    out.push_str(rest);
    out
}

/// `format!` traducido: `tf!("Saliendo en vivo en {} destino(s)", n)`.
/// Solo `{}` sin formato; si una parte necesita formato, se arma antes con `format!`.
#[macro_export]
macro_rules! tf {
    ($t:literal $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($t), &[])
    };
    ($t:literal, $($a:expr),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($t), &[$(($a).to_string()),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arma_textos() {
        assert_eq!(fill("Saliendo en vivo en {} destino(s)", &["3".into()]), "Saliendo en vivo en 3 destino(s)");
        assert_eq!(fill("{1} y {0}", &["a".into(), "b".into()]), "b y a");
        assert_eq!(fill("{{literal}} {}", &["x".into()]), "{literal} x");
        assert_eq!(fill("falta {}", &[]), "falta {}");
    }

    /// Todas las tablas se leen bien y no cambian las partes `{}` de ningún texto.
    #[test]
    fn traducciones_completas() {
        let count = |s: &str| fill(s, &(0..9).map(|i| format!("\u{1}{i}\u{1}")).collect::<Vec<_>>()).matches('\u{1}').count();
        for (name, src) in [("en", EN), ("ru", RU), ("zh", ZH)] {
            let map: HashMap<String, String> = serde_json::from_str(src).unwrap_or_else(|e| panic!("{name}.json: {e}"));
            for (k, v) in &map {
                assert_eq!(count(k), count(v), "{name}: las partes {{}} no coinciden en «{k}» → «{v}»");
            }
        }
    }
}
