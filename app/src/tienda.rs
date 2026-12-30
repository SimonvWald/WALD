//! WALD instalado desde la Microsoft Store: Windows guarda el programa en una carpeta donde no se
//! puede escribir, lo actualiza la Store y no lo deja anotar cosas para otros programas.

use std::path::PathBuf;
use std::sync::OnceLock;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentPackageFamilyName(len: *mut u32, name: *mut u16) -> i32;
}

/// El nombre que le da Windows al paquete; `None` si WALD se instaló de otra forma.
fn package() -> Option<String> {
    let mut name = [0u16; 256];
    let mut len = name.len() as u32;
    let r = unsafe { GetCurrentPackageFamilyName(&mut len, name.as_mut_ptr()) };
    (r == 0 && len > 1).then(|| String::from_utf16_lossy(&name[..len as usize - 1]))
}

/// Dónde guardar ajustes y escenas (WALD_TIENDA_PRUEBA la cambia para probar sin instalar).
fn folder() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WALD_TIENDA_PRUEBA").filter(|p| !p.is_empty()) {
        return Some(p.into());
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(local.join("Packages").join(package()?).join("LocalState"))
}

/// La carpeta de datos, si es la versión de la Store.
pub fn data_dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = folder()?;
        let _ = std::fs::create_dir_all(&d);
        Some(d)
    })
    .as_ref()
}

pub fn is_store() -> bool {
    data_dir().is_some()
}

/// Las grabaciones van a Videos: la carpeta de datos se borra al desinstalar.
pub fn videos_dir() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let d = data_dir()?;
    if std::env::var_os("WALD_TIENDA_PRUEBA").is_some() {
        return Some(d.join("Videos").join("WALD"));
    }
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        Some(PathBuf::from(s?).join("WALD"))
    }
}

/// La primera vez, trae las escenas y los ajustes del WALD instalado desde la página, si hay uno.
/// No pisa nada y deja los originales donde están.
pub fn bring_settings() {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    let Some(to) = data_dir() else { return };
    let Some(from) = crate::optim::reg_get_str(HKEY_CURRENT_USER, "Software\\WALD", "Carpeta") else { return };
    copy_settings(&PathBuf::from(from), to);
}

fn copy_settings(from: &std::path::Path, to: &std::path::Path) {
    const FILES: [&str; 2] = ["vivo.ini", "vivo-escenas.json"];
    if FILES.iter().any(|f| to.join(f).exists()) {
        return;
    }
    for f in FILES {
        if from.join(f).is_file() {
            let _ = std::fs::copy(from.join(f), to.join(f));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trae_los_ajustes_una_sola_vez() {
        let d = std::env::temp_dir().join(format!("wald-tienda-{}", std::process::id()));
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("vivo.ini"), "ancho=1280").unwrap();
        std::fs::write(a.join("vivo-escenas.json"), "{}").unwrap();
        copy_settings(&a, &b);
        assert_eq!(std::fs::read_to_string(b.join("vivo.ini")).unwrap(), "ancho=1280");
        std::fs::write(b.join("vivo.ini"), "ancho=1920").unwrap();
        copy_settings(&a, &b);
        assert_eq!(std::fs::read_to_string(b.join("vivo.ini")).unwrap(), "ancho=1920");
        assert!(a.join("vivo.ini").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sin_paquete_no_es_la_tienda() {
        assert_eq!(package(), None);
    }
}
