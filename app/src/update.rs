//! Versión nueva: pregunta en GitHub cuál es la última publicada y, si la persona toca «Actualizar»,
//! baja el instalador, comprueba que sea el original (huella SHA-256) y lo aplica.
//! Nunca baja nada sin ese toque y no manda ningún dato de la persona.
use anyhow::{bail, ensure, Context, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const PAGE: &str = "https://simonvwald.github.io/WALD/#descargar";
/// Cada cuánto se vuelve a preguntar si WALD queda abierto.
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// Lo único que se acepta bajar: el instalador de una versión publicada de WALD.
const FROM: &str = "https://github.com/SimonvWald/WALD/releases/download/";
const FILE: &str = "WALD-Instalar.msi";
const MAX_SIZE: usize = 80 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// Dirección, tamaño y huella del instalador. Si falta algo, solo se ofrece la página.
    file: Option<(String, usize, String)>,
}

/// En qué anda la actualización que pidió la persona.
#[derive(Default)]
pub enum Stage {
    #[default]
    Idle,
    Downloading { got: Arc<AtomicUsize>, total: usize, job: Option<JoinHandle<Result<PathBuf>>> },
    Ready(PathBuf),
}

#[derive(Default)]
pub struct Updates {
    job: Option<JoinHandle<Option<Release>>>,
    asked: Option<Instant>,
    /// Versión más nueva que esta, si hay.
    pub found: Option<Release>,
    /// «Ahora no»: no se vuelve a mostrar hasta abrir WALD de nuevo.
    pub later: bool,
    pub stage: Stage,
    /// Se salió en vivo o se grabó mientras bajaba: no se cierra solo, hay que tocar otro botón.
    pub ask_again: bool,
}

impl Updates {
    /// Se llama en cada dibujo; solo trabaja cuando toca preguntar o llegó la respuesta.
    pub fn tick(&mut self) {
        if crate::tienda::is_store() {
            return; // la actualiza la Store
        }
        if self.job.as_ref().is_some_and(|j| j.is_finished()) {
            if let Some(r) = self.job.take().and_then(|j| j.join().ok()).flatten() {
                if newer(&r.version, &current()) {
                    log::info!("hay una versión nueva de WALD: {}", r.version);
                    self.found = Some(r);
                }
            }
        }
        if self.job.is_none() && self.found.is_none() && self.asked.is_none_or(|t| t.elapsed() > EVERY) {
            self.asked = Some(Instant::now());
            self.job = std::thread::Builder::new().name("version".into()).spawn(latest).ok();
        }
    }

    /// Empieza a bajar el instalador. `false` si no se puede y hay que usar la página.
    pub fn start(&mut self) -> bool {
        let Some((url, size, sha)) = self.found.as_ref().and_then(|r| r.file.clone()) else { return false };
        let got = Arc::new(AtomicUsize::new(0));
        let g = got.clone();
        let job = std::thread::Builder::new().name("actualizar".into()).spawn(move || fetch(&url, size, &sha, &g)).ok();
        self.ask_again = false;
        let ok = job.is_some();
        self.stage = if ok { Stage::Downloading { got, total: size, job } } else { Stage::Idle };
        ok
    }

    /// Si terminó la descarga, pasa a «lista» o devuelve el error.
    pub fn poll(&mut self) -> Result<()> {
        if let Stage::Downloading { job, .. } = &mut self.stage {
            if job.as_ref().is_some_and(|j| j.is_finished()) {
                let r = job.take().unwrap().join().unwrap_or_else(|_| Err(anyhow::anyhow!("se cortó la descarga")));
                self.stage = Stage::Idle;
                self.stage = Stage::Ready(r?);
            }
        }
        Ok(())
    }
}

/// La versión de este programa (WALD_VERSION_PRUEBA la cambia para probar el aviso).
fn current() -> String {
    std::env::var("WALD_VERSION_PRUEBA").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into())
}

fn latest() -> Option<Release> {
    match crate::kick_api::https("GET", "api.github.com", "/repos/SimonvWald/WALD/releases/latest", &[], &[]) {
        Ok((200, body)) => release(&body),
        Ok((code, _)) => {
            log::info!("no se pudo mirar si hay una versión nueva (código {code})");
            None
        }
        Err(e) => {
            log::info!("no se pudo mirar si hay una versión nueva: {e}");
            None
        }
    }
}

/// Lee la respuesta. Solo se acepta algo con forma de versión (se muestra en pantalla) y un
/// instalador que esté en la página de versiones de WALD y traiga su huella.
fn release(body: &[u8]) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let version = v.get("tag_name")?.as_str()?.trim_start_matches('v').to_string();
    parts(&version)?;
    let file = v.get("assets").and_then(|a| a.as_array()).and_then(|a| {
        let f = a.iter().find(|f| f["name"] == FILE)?;
        let url = f["browser_download_url"].as_str().filter(|u| u.starts_with(FROM))?;
        let size = f["size"].as_u64().filter(|s| (1..=MAX_SIZE as u64).contains(s))?;
        let sha = f["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        (sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then(|| (url.to_string(), size as usize, sha))
    });
    Some(Release { version, file })
}

fn parts(v: &str) -> Option<[u32; 3]> {
    let mut out = [0; 3];
    for (i, p) in v.split('.').enumerate() {
        *out.get_mut(i)? = p.parse().ok()?;
    }
    Some(out)
}

fn newer(a: &str, b: &str) -> bool {
    matches!((parts(a), parts(b)), (Some(a), Some(b)) if a > b)
}

// ----- Bajar y comprobar -----

/// Carpeta temporal de la actualización.
fn temp() -> PathBuf {
    std::env::temp_dir().join("WALD-actualizar")
}

/// Baja el instalador, comprueba tamaño y huella, y lo deja en la carpeta temporal.
fn fetch(url: &str, size: usize, sha: &str, got: &AtomicUsize) -> Result<PathBuf> {
    let data = download(url, size, got)?;
    check(&data, size, sha)?;
    let _ = std::fs::remove_dir_all(temp());
    std::fs::create_dir_all(temp()).context("no se pudo crear la carpeta temporal")?;
    let path = temp().join(FILE);
    std::fs::write(&path, data).context("no se pudo guardar el instalador")?;
    log::info!("instalador bajado y comprobado");
    Ok(path)
}

fn check(data: &[u8], size: usize, sha: &str) -> Result<()> {
    ensure!(data.len() == size, "la descarga quedó incompleta");
    let h: String = crate::kick_api::sha256(data).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(h == sha, "el archivo bajado no es el original");
    Ok(())
}

/// Servidor y ruta de una dirección, solo si es https y de GitHub.
fn github(url: &str) -> Result<(&str, &str)> {
    let rest = url.strip_prefix("https://").context("dirección sin cifrar")?;
    let (host, _) = rest.split_once('/').context("dirección incompleta")?;
    ensure!(host == "github.com" || host.ends_with(".githubusercontent.com"), "la descarga apunta a otro sitio");
    Ok((host, &rest[host.len()..]))
}

fn download(url: &str, size: usize, got: &AtomicUsize) -> Result<Vec<u8>> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let (host, path) = github(&url)?;
        let tcp = std::net::TcpStream::connect((host, 443)).with_context(|| format!("no se pudo conectar a {host}"))?;
        tcp.set_read_timeout(Some(Duration::from_secs(20)))?;
        let mut s = native_tls::TlsConnector::new()?.connect(host, tcp)?;
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: WALD\r\nAccept: application/octet-stream\r\nConnection: close\r\n\r\n").as_bytes())?;
        let (mut raw, mut buf, mut body) = (Vec::new(), vec![0u8; 64 << 10], None);
        loop {
            // Al cerrar, algunos servidores cortan sin despedirse: el tamaño y la huella dicen si llegó todo.
            let n = match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) if body.is_some_and(|b| raw.len() >= b + size) => break,
                Err(e) => return Err(e).context("se cortó la descarga"),
            };
            raw.extend_from_slice(&buf[..n]);
            if body.is_none() {
                body = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
            }
            if let Some(b) = body {
                got.store((raw.len() - b).min(size), Ordering::Relaxed);
            }
            ensure!(raw.len() < size + (1 << 20), "el archivo es más grande de lo esperado");
        }
        let b = body.context("respuesta incompleta")?;
        let head = String::from_utf8_lossy(&raw[..b]).to_string();
        let code: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        match code {
            200 => return Ok(raw.split_off(b)),
            301 | 302 | 303 | 307 | 308 => {
                url = head.lines().filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case("location")).map(|(_, v)| v.trim().to_string()).context("respuesta incompleta")?
            }
            _ => bail!("GitHub respondió con el código {code}"),
        }
    }
    bail!("demasiadas vueltas para bajar el archivo")
}

// ----- Aplicar -----

/// Lo que hay que abrir cuando este WALD termine de cerrarse.
enum After {
    Install(PathBuf),
    Open(PathBuf),
}

static AFTER: Mutex<Option<After>> = Mutex::new(None);

/// Deja lista la actualización; se completa en `finish`, con WALD ya cerrado y todo guardado.
/// Si WALD se puso con el instalador, lo actualiza el instalador. Si es una carpeta suelta,
/// se cambia el programa ahí mismo y los ajustes ni se tocan.
pub fn apply(msi: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("no se encontró WALD")?;
    let next = if installed_in(exe.parent().context("no se encontró la carpeta de WALD")?) {
        After::Install(msi.to_path_buf())
    } else {
        swap(&exe, msi)?;
        After::Open(exe)
    };
    *AFTER.lock().unwrap() = Some(next);
    Ok(())
}

/// Último paso del programa: abre el instalador o el WALD nuevo.
pub fn finish() {
    let r = match AFTER.lock().unwrap().take() {
        None => return,
        // «/passive» muestra solo la barra de avance; al terminar, el instalador abre WALD.
        Some(After::Install(msi)) => std::process::Command::new(system32("msiexec.exe")).arg("/i").arg(msi).arg("/passive").spawn(),
        Some(After::Open(exe)) => std::process::Command::new(exe).spawn(),
    };
    match r {
        Ok(_) => log::info!("actualización en marcha"),
        Err(e) => log::error!("no se pudo abrir la versión nueva: {e}"),
    }
}

/// Al abrir: borra lo que quedó de una actualización anterior.
pub fn clean() {
    let _ = std::fs::remove_dir_all(temp());
}

fn system32(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join(name)
}

/// ¿Esta carpeta es la que anotó el instalador?
fn installed_in(dir: &Path) -> bool {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    let Some(p) = crate::optim::reg_get_str(HKEY_CURRENT_USER, "Software\\WALD", "Carpeta") else { return false };
    matches!((std::fs::canonicalize(p), std::fs::canonicalize(dir)), (Ok(a), Ok(b)) if a == b)
}

/// Cambia el programa por el que trae el instalador. El anterior queda al lado como
/// «WALD-anterior.exe», por si hay que volver.
fn swap(exe: &Path, msi: &Path) -> Result<()> {
    let dir = exe.parent().context("no se encontró la carpeta de WALD")?;
    let (new, old) = (dir.join("WALD-nuevo.exe"), dir.join("WALD-anterior.exe"));
    ensure!(exe != old && exe != new, "abrí WALD.exe para actualizar");
    let _ = std::fs::remove_file(&new);
    extract(msi, &new)?;
    let ok = std::fs::File::open(&new).and_then(|mut f| {
        let mut b = [0u8; 2];
        f.read_exact(&mut b).map(|_| b == *b"MZ")
    });
    if !ok.unwrap_or(false) {
        let _ = std::fs::remove_file(&new);
        bail!("el instalador no trae el programa");
    }
    let _ = std::fs::remove_file(&old);
    // Windows deja cambiarle el nombre a un programa abierto, pero no pisarlo.
    std::fs::rename(exe, &old).context("no se pudo guardar el WALD actual")?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e).context("no se pudo poner el WALD nuevo");
    }
    Ok(())
}

/// Saca WALD.exe del instalador a `out`.
fn extract(msi: &Path, out: &Path) -> Result<()> {
    use windows::core::{w, HSTRING, PCWSTR, PSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows::Win32::System::ApplicationInstallationAndServicing::*;
    struct Handle(MSIHANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { MsiCloseHandle(self.0) };
        }
    }
    let ok = |r: u32| if r == 0 { Ok(()) } else { Err(anyhow::anyhow!("no se pudo leer el instalador (error {r})")) };
    let mut cab = Vec::new();
    unsafe {
        let (mut db, mut view, mut rec) = (MSIHANDLE(0), MSIHANDLE(0), MSIHANDLE(0));
        ok(MsiOpenDatabaseW(&HSTRING::from(msi), PCWSTR::null(), &mut db))?;
        let db = Handle(db);
        ok(MsiDatabaseOpenViewW(db.0, w!("SELECT `Data` FROM `_Streams` WHERE `Name`='wald.cab'"), &mut view))?;
        let view = Handle(view);
        ok(MsiViewExecute(view.0, MSIHANDLE(0)))?;
        ok(MsiViewFetch(view.0, &mut rec))?;
        let rec = Handle(rec);
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = buf.len() as u32;
            ok(MsiRecordReadStream(rec.0, 1, PSTR(buf.as_mut_ptr()), &mut n))?;
            if n == 0 {
                break;
            }
            cab.extend_from_slice(&buf[..n as usize]);
        }
    }
    let file = msi.with_extension("cab");
    std::fs::write(&file, cab).context("no se pudo preparar el programa")?;

    unsafe extern "system" fn each(ctx: *const core::ffi::c_void, what: u32, p1: usize, _: usize) -> u32 {
        if what != SPFILENOTIFY_FILEINCABINET {
            return 0;
        }
        let (target, info) = (&*(ctx as *const Vec<u16>), &mut *(p1 as *mut FILE_IN_CABINET_INFO_W));
        if !info.NameInCabinet.to_string().is_ok_and(|n| n.eq_ignore_ascii_case("WALD.exe")) {
            return FILEOP_SKIP;
        }
        info.FullTargetName[..target.len()].copy_from_slice(target);
        FILEOP_DOIT
    }
    let target: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(out.as_os_str()).chain(Some(0)).collect();
    ensure!(target.len() <= 260, "la carpeta de WALD tiene un nombre demasiado largo");
    let r = unsafe { SetupIterateCabinetW(&HSTRING::from(file.as_path()), 0, Some(each), &target as *const Vec<u16> as *const _) };
    let _ = std::fs::remove_file(&file);
    r.context("no se pudo sacar el programa del instalador")?;
    ensure!(out.exists(), "el instalador no trae el programa");
    Ok(())
}

/// `--actualizar`: lo mismo que el botón, sin abrir la ventana.
pub fn from_console() -> Result<String> {
    if crate::tienda::is_store() {
        bail!("esta versión la actualiza la Microsoft Store");
    }
    let r = latest().context("no se pudo mirar si hay una versión nueva")?;
    if !newer(&r.version, &current()) {
        return Ok(format!("Ya tenés la última versión ({}).", current()));
    }
    let (url, size, sha) = r.file.context("esta versión se baja desde la página")?;
    apply(&fetch(&url, size, &sha, &AtomicUsize::new(0))?)?;
    Ok(format!("WALD {} listo: se abre ahora.", r.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compara_versiones() {
        assert!(newer("1.0.3", "1.0.2") && newer("1.0.10", "1.0.9") && newer("1.1", "1.0.9") && newer("2.0", "1.9.9"));
        assert!(!newer("1.0.2", "1.0.2") && !newer("1.0", "1.0.0") && !newer("1.0.1", "1.0.2") && !newer("cualquiera", "1.0"));
    }

    #[test]
    fn lee_la_respuesta() {
        let sha = "27b6d3d3c6cd22b7d874be6cd7ef2df8c3669374d45634c5b4969471b7ed5213";
        let json = |url: &str, digest: &str| format!(r#"{{"tag_name":"v1.0.5","assets":[{{"name":"otro.exe"}},{{"name":"WALD-Instalar.msi","size":7,"digest":"{digest}","browser_download_url":"{url}"}}]}}"#);
        let good = format!("{FROM}v1.0.5/WALD-Instalar.msi");
        let r = release(json(&good, &format!("sha256:{sha}")).as_bytes()).unwrap();
        assert_eq!(r, Release { version: "1.0.5".into(), file: Some((good.clone(), 7, sha.into())) });
        // Sin huella, o desde otro sitio: avisa, pero no ofrece bajarlo.
        for (u, d) in [(good.as_str(), "null"), (good.as_str(), "sha256:123"), ("https://github.com/otro/WALD/releases/download/v1/WALD-Instalar.msi", &format!("sha256:{sha}"))] {
            assert_eq!(release(json(u, d).as_bytes()).unwrap().file, None);
        }
        assert_eq!(release(br#"{"tag_name":"v1.0.3","body":"x"}"#).unwrap(), Release { version: "1.0.3".into(), file: None });
        assert_eq!(release(br#"{"tag_name":"beta <b>"}"#), None);
        assert_eq!(release(br#"{"message":"API rate limit exceeded"}"#), None);
        assert_eq!(release(b"<html>"), None);
    }

    #[test]
    fn solo_acepta_el_archivo_original() {
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(check(b"abc", 3, sha).is_ok());
        assert!(check(b"abd", 3, sha).is_err() && check(b"ab", 3, sha).is_err());
        assert!(github("https://github.com/a/b").is_ok() && github("https://release-assets.githubusercontent.com/x?y=1").is_ok());
        for u in ["http://github.com/a", "https://github.com.malo.com/a", "https://malogithubusercontent.com/a", "https://malo.com/github.com/a"] {
            assert!(github(u).is_err(), "{u}");
        }
    }

    /// Baja la versión publicada y la pone en una carpeta suelta. Usa internet:
    /// `cargo test --release cambia_el_programa -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn cambia_el_programa_en_su_carpeta() {
        let (url, size, sha) = latest().unwrap().file.expect("con instalador y huella");
        let got = AtomicUsize::new(0);
        assert!(fetch(&url, size, &"0".repeat(64), &got).is_err(), "con otra huella no sirve");
        let msi = fetch(&url, size, &sha, &got).unwrap();
        assert_eq!(got.load(Ordering::Relaxed), size);
        let dir = std::env::temp_dir().join("WALD prueba ñ");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("WALD.exe");
        std::fs::write(&exe, b"viejo").unwrap();
        std::fs::write(dir.join("vivo.ini"), b"ajustes").unwrap();
        // Un instalador roto deja todo como estaba.
        let bad = dir.join("roto.msi");
        std::fs::write(&bad, b"nada").unwrap();
        assert!(swap(&exe, &bad).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"viejo");
        swap(&exe, &msi).unwrap();
        assert!(std::fs::read(&exe).unwrap().starts_with(b"MZ"));
        assert_eq!(std::fs::read(dir.join("WALD-anterior.exe")).unwrap(), b"viejo");
        assert_eq!(std::fs::read(dir.join("vivo.ini")).unwrap(), b"ajustes");
        assert!(!dir.join("WALD-nuevo.exe").exists() && !installed_in(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        clean();
    }
}
