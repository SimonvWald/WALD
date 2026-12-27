//! Instalador de WALD. Un solo archivo: lleva WALD.exe adentro.
//! - Instala en %LOCALAPPDATA%\Programs\WALD (no pide administrador).
//! - Crea el acceso directo en el escritorio y en el menú Inicio.
//! - Aparece en «Agregar o quitar programas» para desinstalar.
//! - Al desinstalar nunca borra las grabaciones ni los clips.
//!
//! Para probarlo sin tocar la PC: WALD_INSTALAR_PRUEBA=<carpeta> instala todo ahí adentro
//! (también los accesos directos) y usa otra clave del registro. `/si` contesta que sí a todo.
#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DESINSTALADOR: &str = "Desinstalar WALD.exe";
/// Lo que WALD guarda al lado del ejecutable y se puede borrar si la persona quiere.
const AJUSTES: &[&str] = &["vivo.ini", "vivo-escenas.json", "vivo-escenas-anterior.json", "vivo-paneles.json", "vivo-resumenes.txt", "vivo.log", "destinos.txt"];
const CARPETAS_AJUSTES: &[&str] = &["temas", "plugins"];

struct Lugar {
    dir: PathBuf,
    escritorio: PathBuf,
    inicio: PathBuf,
    clave: &'static str,
}

fn carpeta_conocida(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn lugar() -> Lugar {
    if let Ok(base) = std::env::var("WALD_INSTALAR_PRUEBA") {
        let base = PathBuf::from(base);
        return Lugar { dir: base.join("WALD"), escritorio: base.join("escritorio"), inicio: base.join("inicio"), clave: "WALD-prueba" };
    }
    let local = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    Lugar {
        dir: local.join("Programs").join("WALD"),
        escritorio: carpeta_conocida(&FOLDERID_Desktop).unwrap_or_default(),
        inicio: carpeta_conocida(&FOLDERID_Programs).unwrap_or_default(),
        clave: "WALD",
    }
}

/// WALD.exe va como un recurso común de Windows, a la vista (lo pone scripts/recursos.py).
fn wald() -> Option<&'static [u8]> {
    unsafe {
        let r = FindResourceW(None, PCWSTR(101 as *const u16), PCWSTR(10 as *const u16));
        if r.is_invalid() {
            return None;
        }
        let n = SizeofResource(None, r) as usize;
        let p = LockResource(LoadResource(None, r).ok()?) as *const u8;
        (!p.is_null() && n > 0).then(|| std::slice::from_raw_parts(p, n))
    }
}

fn si_a_todo() -> bool {
    std::env::args().any(|a| a.eq_ignore_ascii_case("/si"))
}

fn preguntar(texto: &str, estilo: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    if si_a_todo() {
        return if estilo.0 & MB_RETRYCANCEL.0 == MB_RETRYCANCEL.0 { IDCANCEL } else if estilo.0 & MB_YESNO.0 != 0 { IDYES } else { IDOK };
    }
    unsafe { MessageBoxW(None, &HSTRING::from(texto), w!("WALD"), estilo | MB_SETFOREGROUND) }
}

fn avisar(texto: &str, error: bool) {
    preguntar(texto, if error { MB_OK | MB_ICONERROR } else { MB_OK | MB_ICONINFORMATION });
}

/// WALD está abierto si su .exe no se puede abrir para escribir.
fn wald_abierto(exe: &Path) -> bool {
    exe.exists() && std::fs::OpenOptions::new().write(true).open(exe).is_err()
}

/// Espera a que la persona cierre WALD. Nunca lo cierra el instalador (podría estar en vivo).
fn esperar_que_cierre(exe: &Path, que: &str) -> bool {
    while wald_abierto(exe) {
        let r = preguntar(&format!("WALD está abierto.\n\nCerralo (si estás en vivo, terminá el stream primero) y tocá «Reintentar» para {que}."), MB_RETRYCANCEL | MB_ICONWARNING);
        if r != IDRETRY {
            return false;
        }
    }
    true
}

fn acceso_directo(lnk: &Path, destino: &Path, carpeta: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(destino.as_os_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(carpeta.as_os_str()))?;
        link.SetDescription(w!("WALD: transmití a varias plataformas a la vez"))?;
        link.SetIconLocation(&HSTRING::from(destino.as_os_str()), 0)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true)
    }
}

fn clave_desinstalar(nombre: &str) -> HSTRING {
    HSTRING::from(format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{nombre}"))
}

fn registrar(l: &Lugar, exe: &Path, desinst: &Path, bytes_wald: usize) -> windows::core::Result<()> {
    unsafe {
        let mut k = HKEY::default();
        RegCreateKeyW(HKEY_CURRENT_USER, &clave_desinstalar(l.clave), &mut k).ok()?;
        let texto = |nombre: PCWSTR, valor: &str| {
            let v: Vec<u16> = valor.encode_utf16().chain(Some(0)).collect();
            let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
            let _ = RegSetValueExW(k, nombre, 0, REG_SZ, Some(bytes));
        };
        let numero = |nombre: PCWSTR, valor: u32| {
            let _ = RegSetValueExW(k, nombre, 0, REG_DWORD, Some(&valor.to_le_bytes()));
        };
        texto(w!("DisplayName"), "WALD");
        texto(w!("DisplayVersion"), VERSION);
        texto(w!("Publisher"), "WALD");
        texto(w!("DisplayIcon"), &exe.to_string_lossy());
        texto(w!("InstallLocation"), &l.dir.to_string_lossy());
        texto(w!("UninstallString"), &format!("\"{}\" /desinstalar", desinst.display()));
        numero(w!("NoModify"), 1);
        numero(w!("NoRepair"), 1);
        numero(w!("EstimatedSize"), (bytes_wald / 1024) as u32 + 2048);
        let _ = RegCloseKey(k);
    }
    Ok(())
}

fn instalar(l: &Lugar) -> Result<bool, String> {
    let wald = wald().ok_or("El instalador está incompleto. Bajalo de nuevo desde la página de WALD.")?;
    let exe = l.dir.join("WALD.exe");
    let actualizar = exe.exists();
    let pregunta = if actualizar {
        format!("Ya tenés WALD instalado. ¿Actualizarlo a la versión {VERSION}?\n\nTus escenas, ajustes y grabaciones quedan como están.")
    } else {
        format!("Se va a instalar WALD {VERSION} en tu PC.\n\nNo hace falta ser administrador. Se crea un acceso directo en el escritorio y en el menú Inicio.\n\n¿Instalar?")
    };
    if preguntar(&pregunta, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return Ok(false);
    }
    std::fs::create_dir_all(&l.dir).map_err(|e| format!("No se pudo crear la carpeta {}: {e}", l.dir.display()))?;
    if !esperar_que_cierre(&exe, "actualizarlo") {
        return Ok(false);
    }
    // Se escribe al lado y después se reemplaza: si algo falla, el WALD anterior queda entero.
    let nuevo = l.dir.join("WALD.exe.nuevo");
    std::fs::write(&nuevo, wald).map_err(|e| format!("No se pudo copiar WALD: {e}"))?;
    if actualizar {
        let _ = std::fs::copy(&exe, l.dir.join("WALD-anterior.exe"));
    }
    std::fs::rename(&nuevo, &exe).map_err(|e| format!("No se pudo reemplazar WALD.exe: {e}"))?;
    let desinst = l.dir.join(DESINSTALADOR);
    if let Ok(yo) = std::env::current_exe() {
        if yo != desinst {
            let _ = std::fs::copy(&yo, &desinst);
        }
    }
    for carpeta in [&l.escritorio, &l.inicio] {
        if carpeta.as_os_str().is_empty() {
            continue;
        }
        let _ = std::fs::create_dir_all(carpeta);
        if let Err(e) = acceso_directo(&carpeta.join("WALD.lnk"), &exe, &l.dir) {
            return Err(format!("No se pudo crear el acceso directo en {}: {e}", carpeta.display()));
        }
    }
    registrar(l, &exe, &desinst, wald.len()).map_err(|e| format!("No se pudo registrar WALD en Windows: {e}"))?;
    let listo = if actualizar { "Listo, WALD quedó actualizado." } else { "Listo, WALD quedó instalado." };
    if preguntar(&format!("{listo}\n\n¿Abrirlo ahora?"), MB_YESNO | MB_ICONINFORMATION) == IDYES && !si_a_todo() {
        let _ = std::process::Command::new(&exe).current_dir(&l.dir).spawn();
    }
    Ok(true)
}

fn desinstalar(l: &Lugar) -> Result<bool, String> {
    let exe = l.dir.join("WALD.exe");
    if preguntar("¿Desinstalar WALD de esta PC?\n\nTus grabaciones y clips no se borran.", MB_YESNO | MB_ICONQUESTION) != IDYES {
        return Ok(false);
    }
    if !esperar_que_cierre(&exe, "desinstalarlo") {
        return Ok(false);
    }
    let borrar_ajustes = preguntar("¿Borrar también tus escenas, ajustes, temas y plugins?\n\nSi pensás volver a instalar WALD, tocá «No» y quedan guardados.", MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES;
    for f in ["WALD.exe", "WALD-anterior.exe", "WebView2Loader.dll"] {
        let _ = std::fs::remove_file(l.dir.join(f));
    }
    if borrar_ajustes {
        for f in AJUSTES {
            let _ = std::fs::remove_file(l.dir.join(f));
        }
        for c in CARPETAS_AJUSTES {
            let _ = std::fs::remove_dir_all(l.dir.join(c));
        }
    }
    for carpeta in [&l.escritorio, &l.inicio] {
        if !carpeta.as_os_str().is_empty() {
            let _ = std::fs::remove_file(carpeta.join("WALD.lnk"));
        }
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &clave_desinstalar(l.clave));
    }
    // Un programa no se puede borrar mientras corre: el desinstalador pasa a la carpeta de temporales,
    // que Windows limpia, y la carpeta de WALD se borra solo si quedó vacía (las grabaciones nunca se tocan).
    let temp = std::env::temp_dir();
    let _ = std::env::set_current_dir(&temp);
    let _ = std::fs::rename(l.dir.join(DESINSTALADOR), temp.join(format!("WALD-desinstalado-{}.exe", std::process::id())));
    let _ = std::fs::remove_dir(&l.dir);
    let queda = if l.dir.join("grabaciones").exists() {
        format!("\n\nTus grabaciones siguen en:\n{}", l.dir.join("grabaciones").display())
    } else {
        String::new()
    };
    avisar(&format!("WALD se desinstaló.{queda}"), false);
    Ok(true)
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let l = lugar();
    let yo = std::env::current_exe().ok();
    let es_desinstalador = std::env::args().any(|a| a.eq_ignore_ascii_case("/desinstalar"))
        || yo.as_ref().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(DESINSTALADOR));
    let r = if es_desinstalador { desinstalar(&l) } else { instalar(&l) };
    match r {
        Err(e) => {
            avisar(&e, true);
            std::process::exit(1);
        }
        Ok(false) => std::process::exit(2),
        Ok(true) => {}
    }
}
