//! Cámara virtual: la escena de WALD como si fuera una cámara, para Discord, Zoom y otros programas.
//! La imagen la leen ellos con `WALD-camara.dll` (el código está en `camara/`). Acá se deja esa DLL al
//! lado de WALD y se anota en Windows, solo para este usuario y recién cuando se prende la cámara.

#[path = "../camara/src/comun.rs"]
mod comun;
pub use comun::{Shared, FPS, H, W};
#[cfg(test)]
use comun::FRAME;

use anyhow::{Context, Result};
use std::path::Path;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Registry::*;

const DLL: &[u8] = include_bytes!("../assets/WALD-camara.dll");
const FILE: &str = "WALD-camara.dll";
/// El mismo número que `CLSID_CAMERA` en `camara/src/lib.rs`. No cambiarlo: los programas recuerdan
/// por él qué cámara eligió cada uno. También está en `scripts/msi.py`, que lo borra al desinstalar.
const CLSID: &str = "{7B1C5A52-3F0E-4D7A-9B64-57414C440001}";
/// La lista de cámaras de Windows.
const CAMERAS: &str = "{860BB310-5D01-11D0-BD3B-00A0C911CE86}";
/// Descripción para esa lista: una salida de video NV12, que Windows no elige nunca por su cuenta.
#[rustfmt::skip]
const FILTER_DATA: [u8; 88] = [
    2, 0, 0, 0, 0, 0, 0x20, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    b'0', b'p', b'i', b'3', 8, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    b'0', b't', b'y', b'3', 0, 0, 0, 0, 0x38, 0, 0, 0, 0x48, 0, 0, 0,
    b'v', b'i', b'd', b's', 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
    b'N', b'V', b'1', b'2', 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
];

/// Deja la cámara lista para que la encuentren los demás programas.
pub fn install() -> Result<()> {
    let dll = crate::config::app_dir().join(FILE);
    put(&dll, DLL).context("no se pudo guardar la cámara al lado de WALD")?;
    let class = format!("Software\\Classes\\CLSID\\{CLSID}");
    set(&class, None, REG_SZ, &text("WALD"))?;
    set(&format!("{class}\\InprocServer32"), None, REG_SZ, &text(&dll.to_string_lossy()))?;
    set(&format!("{class}\\InprocServer32"), Some("ThreadingModel"), REG_SZ, &text("Both"))?;
    let entry = format!("Software\\Classes\\CLSID\\{CAMERAS}\\Instance\\{CLSID}");
    set(&entry, Some("CLSID"), REG_SZ, &text(CLSID))?;
    set(&entry, Some("FilterData"), REG_BINARY, &FILTER_DATA)?;
    // El nombre va último: con él la cámara ya aparece completa.
    set(&entry, Some("FriendlyName"), REG_SZ, &text("WALD"))
}

/// Pone el archivo si falta o si es de otra versión. Si un programa lo está usando, Windows no deja
/// pisarlo, pero sí cambiarle el nombre: ese programa sigue con el anterior hasta que se cierre.
fn put(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let old = path.with_extension("anterior");
    let _ = std::fs::remove_file(&old);
    if std::fs::read(path).is_ok_and(|b| b == data) {
        return Ok(());
    }
    if path.exists() && std::fs::remove_file(path).is_err() {
        std::fs::rename(path, &old)?;
    }
    std::fs::write(path, data)
}

fn text(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect()
}

fn set(key: &str, name: Option<&str>, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
    unsafe {
        let mut k = HKEY::default();
        RegCreateKeyW(HKEY_CURRENT_USER, &HSTRING::from(key), &mut k).ok().context("Windows no dejó anotar la cámara")?;
        let name = name.map(HSTRING::from);
        let r = RegSetValueExW(k, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), 0, kind, Some(data)).ok();
        let _ = RegCloseKey(k);
        r.context("Windows no dejó anotar la cámara")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_dll_se_cambia_aunque_este_en_uso() {
        let dir = std::env::temp_dir().join(format!("wald-camara-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE);
        put(&p, b"uno").unwrap();
        put(&p, b"uno").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"uno");
        // Abierta como la abre Windows al cargarla: se puede renombrar, no borrar ni pisar.
        use std::os::windows::fs::OpenOptionsExt;
        let open = std::fs::OpenOptions::new().read(true).share_mode(1 | 4).open(&p).unwrap();
        put(&p, b"dos").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"dos");
        drop(open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn la_imagen_llega_al_otro_lado() {
        // Con otro nombre, para no cruzarse con un WALD abierto.
        let (a, b) = (Shared::named("Local\\WALD-camara-prueba").unwrap(), Shared::named("Local\\WALD-camara-prueba").unwrap());
        let mut out = vec![0u8; FRAME];
        assert!(!a.watched());
        assert!(!b.read(&mut out), "todavía no hay imagen");
        assert!(a.watched(), "WALD se entera de que la están mirando");
        for v in 1..=5u8 {
            a.write(|d| d.fill(v));
            assert!(b.read(&mut out) && out[0] == v && out[FRAME - 1] == v);
        }
        a.off();
        assert!(!b.read(&mut out), "apagada vuelve el cartel");
    }
}
