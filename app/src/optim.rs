//! Modo optimización: revisa la PC y propone cambios seguros para jugar y transmitir.
//! Nada se aplica solo: cada cambio lo confirma el usuario y se guarda cómo estaba para deshacerlo.
//! No toca nada de seguridad (antivirus, firewall, actualizaciones) ni archivos del sistema.

use crate::i18n::tr;
use crate::config;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;

const NO_WINDOW: u32 = 0x0800_0000;
/// Plan «Alto rendimiento» de Windows.
const HIGH_PERF: &str = "8c5e7fda-e8bf-4a96-9a85-cf0acc4097c0";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Good,
    Improve,
    Info,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub id: &'static str,
    pub title: String,
    pub detail: String,
    pub state: State,
    /// Texto del botón para aplicar la mejora (si se puede).
    pub action: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Heavy {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub ram_mb: f32,
    pub has_window: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub checks: Vec<Check>,
    pub heavy: Vec<Heavy>,
}

/// Cómo estaba todo antes de cambiarlo (para «Deshacer»).
#[derive(Default, Serialize, Deserialize)]
struct Undo {
    power_plan: Option<String>,
    game_mode: Option<Option<u32>>,
    game_dvr: Option<Option<u32>>,
    #[serde(default)]
    dx_global: Option<Option<String>>,
}

fn undo_path() -> std::path::PathBuf {
    config::app_dir().join("optimizacion-deshacer.json")
}

fn load_undo() -> Undo {
    std::fs::read_to_string(undo_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_undo(u: &Undo) {
    let _ = std::fs::write(undo_path(), serde_json::to_string_pretty(u).unwrap_or_default());
}

pub fn can_undo() -> bool {
    let u = load_undo();
    u.power_plan.is_some() || u.game_mode.is_some() || u.game_dvr.is_some() || u.dx_global.is_some()
}

fn reg_get(root: HKEY, path: &str, name: &str) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = unsafe { RegGetValueW(root, &HSTRING::from(path), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut size)) };
    r.is_ok().then_some(v)
}

fn reg_set(root: HKEY, path: &str, name: &str, value: Option<u32>) -> Result<()> {
    unsafe {
        let r = match value {
            Some(v) => RegSetKeyValueW(root, &HSTRING::from(path), &HSTRING::from(name), REG_DWORD.0, Some(&v as *const _ as *const _), 4),
            None => RegDeleteKeyValueW(root, &HSTRING::from(path), &HSTRING::from(name)),
        };
        if r.is_err() && !(value.is_none() && r == ERROR_FILE_NOT_FOUND) {
            bail!("no se pudo cambiar {name} ({r:?})");
        }
    }
    Ok(())
}

pub fn reg_get_str(root: HKEY, path: &str, name: &str) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(root, &HSTRING::from(path), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    r.is_ok().then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

fn reg_set_str(root: HKEY, path: &str, name: &str, value: Option<&str>) -> Result<()> {
    unsafe {
        let r = match value {
            Some(v) => {
                let w: Vec<u16> = v.encode_utf16().chain(Some(0)).collect();
                RegSetKeyValueW(root, &HSTRING::from(path), &HSTRING::from(name), REG_SZ.0, Some(w.as_ptr() as *const _), (w.len() * 2) as u32)
            }
            None => RegDeleteKeyValueW(root, &HSTRING::from(path), &HSTRING::from(name)),
        };
        if r.is_err() && !(value.is_none() && r == ERROR_FILE_NOT_FOUND) {
            bail!("no se pudo cambiar {name} ({r:?})");
        }
    }
    Ok(())
}

/// «Optimizaciones para juegos en ventana» de Windows 11 (Configuración → Pantalla → Gráficos).
const DXPREFS: &str = "Software\\Microsoft\\DirectX\\UserGpuPreferences";
const DXGLOBAL: &str = "DirectXUserGlobalSettings";

fn windowed_opt_on(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|s| s.split(';').any(|kv| kv.trim() == "SwapEffectUpgradeEnable=1"))
}

/// Pone SwapEffectUpgradeEnable=1 respetando lo demás que ya tenga el valor.
fn with_windowed_opt(v: &Option<String>) -> String {
    let mut parts: Vec<String> = v.as_deref().unwrap_or("").split(';').map(str::trim).filter(|kv| !kv.is_empty() && !kv.starts_with("SwapEffectUpgradeEnable=")).map(String::from).collect();
    parts.push("SwapEffectUpgradeEnable=1".into());
    parts.join(";") + ";"
}

/// Hz del monitor principal.
pub fn refresh_hz() -> Option<u32> {
    use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool().then_some(dm.dmDisplayFrequency).filter(|h| *h > 1) }
}

fn powercfg(args: &[&str]) -> Result<String> {
    let out = Command::new("powercfg").args(args).creation_flags(NO_WINDOW).output().context("no se pudo ejecutar powercfg")?;
    if !out.status.success() {
        bail!("powercfg falló");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// GUID y nombre del plan de energía activo.
fn active_plan() -> Option<(String, String)> {
    let t = powercfg(&["/getactivescheme"]).ok()?;
    let guid = t.split_whitespace().find(|w| w.len() == 36 && w.matches('-').count() == 4)?.to_string();
    let name = t.split('(').nth(1).and_then(|s| s.split(')').next()).unwrap_or("").to_string();
    Some((guid, name))
}

const GAMEBAR: &str = "Software\\Microsoft\\GameBar";
const GAMEDVR: &str = "System\\GameConfigStore";

/// Revisa la PC. Tarda alrededor de un segundo (mide la CPU de cada programa).
pub fn analyze() -> Report {
    let mut checks = Vec::new();

    match active_plan() {
        Some((guid, name)) if guid.eq_ignore_ascii_case(HIGH_PERF) || ["rendimiento", "performance", tr("máximo"), "ultimate"].iter().any(|k| name.to_lowercase().contains(k)) => checks.push(Check {
            id: "energia",
            title: tr("Plan de energía").into(),
            detail: tf!("«{}»: el procesador no baja la velocidad mientras jugás.", name),
            state: State::Good,
            action: None,
        }),
        Some((_, name)) => checks.push(Check {
            id: "energia",
            title: tr("Plan de energía").into(),
            detail: tf!("Ahora: «{}». «Alto rendimiento» evita que el procesador baje la velocidad en medio de la partida (la notebook gasta más batería).", name),
            state: State::Improve,
            action: Some(tr("Usar Alto rendimiento").into()),
        }),
        None => {}
    }

    let gm = reg_get(HKEY_CURRENT_USER, GAMEBAR, "AutoGameModeEnabled");
    checks.push(if gm != Some(0) {
        Check { id: "modo_juego", title: tr("Modo Juego de Windows").into(), detail: tr("Activado: Windows le da prioridad al juego y no instala actualizaciones en medio de la partida.").into(), state: State::Good, action: None }
    } else {
        Check { id: "modo_juego", title: tr("Modo Juego de Windows").into(), detail: tr("Desactivado. Activarlo le da prioridad al juego que tenés abierto.").into(), state: State::Improve, action: Some(tr("Activar Modo Juego").into()) }
    });

    let dvr = reg_get(HKEY_CURRENT_USER, GAMEDVR, "GameDVR_Enabled");
    checks.push(if dvr == Some(0) {
        Check { id: "grabacion_fondo", title: tr("Grabación en segundo plano de Xbox").into(), detail: tr("Apagada: no graba en paralelo mientras jugás (WALD ya tiene su propia repetición).").into(), state: State::Good, action: None }
    } else {
        Check {
            id: "grabacion_fondo",
            title: tr("Grabación en segundo plano de Xbox").into(),
            detail: tr("La Xbox Game Bar puede estar grabando todo el tiempo y eso resta FPS. Con la repetición de WALD no hace falta.").into(),
            state: State::Improve,
            action: Some(tr("Apagar grabación de Xbox").into()),
        }
    });

    let dx = reg_get_str(HKEY_CURRENT_USER, DXPREFS, DXGLOBAL);
    checks.push(if windowed_opt_on(&dx) {
        Check { id: "juegos_ventana", title: tr("Optimizaciones para juegos en ventana").into(), detail: tr("Activadas: los juegos en ventana o sin bordes tienen menos retraso.").into(), state: State::Good, action: None }
    } else {
        Check {
            id: "juegos_ventana",
            title: tr("Optimizaciones para juegos en ventana").into(),
            detail: tr("Desactivadas. Con esto Windows trata los juegos en ventana o «pantalla completa sin bordes» casi como pantalla completa: menos retraso y algo más de FPS. Se nota al abrir el juego de nuevo.").into(),
            state: State::Improve,
            action: Some("Activar".into()),
        }
    });

    if let Some(hz) = refresh_hz() {
        checks.push(Check {
            id: "fps",
            title: tf!("Tu monitor va a {} Hz", hz),
            detail: tf!("Limitá los FPS del juego a {} (en Valorant: Video → General → «Limitar FPS siempre»). Sin límite la placa trabaja de más y el stream se puede trabar; arriba de {} igual no se ve en tu monitor.", hz, hz),
            state: State::Info,
            action: None,
        });
    }

    let hags = reg_get(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "HwSchMode");
    checks.push(Check {
        id: "hags",
        title: tr("Programación de GPU acelerada por hardware").into(),
        detail: if hags == Some(2) {
            "Activada.".into()
        } else {
            tr("Desactivada. Se activa en Configuración → Sistema → Pantalla → Gráficos (pide reiniciar). Conviene probar: en algunas placas mejora y en otras no.").into()
        },
        state: if hags == Some(2) { State::Good } else { State::Info },
        action: if hags == Some(2) { None } else { Some(tr("Abrir configuración de gráficos").into()) },
    });

    let (free_mb, total_mb) = memory();
    if total_mb > 0.0 {
        let used = 100.0 - free_mb / total_mb * 100.0;
        checks.push(Check {
            id: "memoria",
            title: tr("Memoria RAM").into(),
            detail: tf!("En uso {} % ({} GB libres de {} GB).{}", format!("{:.0}", used), format!("{:.1}", free_mb / 1024.0), format!("{:.1}", total_mb / 1024.0), if used > 80.0 { tr(" Cerrá programas que no uses (abajo están los que más consumen).") } else { "" }),
            state: if used > 80.0 { State::Improve } else { State::Good },
            action: None,
        });
    }

    if crate::tienda::is_store() {
        // La Store no deja cambiar estos ajustes de Windows: se abre su pantalla para hacerlo a mano.
        for c in checks.iter_mut().filter(|c| c.action.is_some() && settings_page(c.id).is_some()) {
            c.action = Some(tr("Abrir en Configuración").into());
        }
    }

    Report { checks, heavy: heavy_processes() }
}

/// La pantalla de Configuración de Windows donde está cada ajuste que vive en el registro.
fn settings_page(id: &str) -> Option<&'static str> {
    match id {
        "modo_juego" => Some("ms-settings:gaming-gamemode"),
        "grabacion_fondo" => Some("ms-settings:gaming-gamedvr"),
        "juegos_ventana" => Some("ms-settings:display-advancedgraphics"),
        _ => None,
    }
}

pub fn apply(id: &str) -> Result<String> {
    if let Some(page) = settings_page(id).filter(|_| crate::tienda::is_store()) {
        let _ = Command::new("cmd").args(["/c", "start", page]).creation_flags(NO_WINDOW).spawn();
        return Ok(tr("Se abrió Configuración de Windows: cambialo ahí").into());
    }
    let mut undo = load_undo();
    let msg = match id {
        "energia" => {
            if undo.power_plan.is_none() {
                undo.power_plan = active_plan().map(|p| p.0);
            }
            powercfg(&["/setactive", HIGH_PERF]).context("este equipo no tiene el plan Alto rendimiento")?;
            tr("Plan de energía: Alto rendimiento")
        }
        "modo_juego" => {
            if undo.game_mode.is_none() {
                undo.game_mode = Some(reg_get(HKEY_CURRENT_USER, GAMEBAR, "AutoGameModeEnabled"));
            }
            reg_set(HKEY_CURRENT_USER, GAMEBAR, "AutoGameModeEnabled", Some(1))?;
            tr("Modo Juego activado")
        }
        "grabacion_fondo" => {
            if undo.game_dvr.is_none() {
                undo.game_dvr = Some(reg_get(HKEY_CURRENT_USER, GAMEDVR, "GameDVR_Enabled"));
            }
            reg_set(HKEY_CURRENT_USER, GAMEDVR, "GameDVR_Enabled", Some(0))?;
            tr("Grabación en segundo plano de Xbox apagada")
        }
        "juegos_ventana" => {
            let old = reg_get_str(HKEY_CURRENT_USER, DXPREFS, DXGLOBAL);
            if undo.dx_global.is_none() {
                undo.dx_global = Some(old.clone());
            }
            reg_set_str(HKEY_CURRENT_USER, DXPREFS, DXGLOBAL, Some(&with_windowed_opt(&old)))?;
            tr("Optimizaciones para juegos en ventana activadas")
        }
        "hags" => {
            let _ = Command::new("cmd").args(["/c", "start", "ms-settings:display-advancedgraphics"]).creation_flags(NO_WINDOW).spawn();
            return Ok(tr("Se abrió la configuración de gráficos").into());
        }
        _ => bail!("acción desconocida"),
    };
    save_undo(&undo);
    log::info!("optimización: {msg}");
    Ok(msg.into())
}

/// Cambios que el botón «Optimizar PC» aplica de una: son los seguros y reversibles.
/// La programación de GPU (pide reiniciar) y cerrar programas quedan a elección en la pestaña.
const AUTO: &[&str] = &["energia", "modo_juego", "grabacion_fondo", "juegos_ventana"];

/// Un clic: revisa la PC, aplica todo lo seguro que falte y vuelve a revisar.
/// Devuelve lo que cambió, lo que falló y el estado nuevo.
pub fn optimize_all() -> (Vec<String>, Vec<String>, Report) {
    let before = analyze();
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for c in before.checks.iter().filter(|c| c.state == State::Improve && AUTO.contains(&c.id) && !(crate::tienda::is_store() && settings_page(c.id).is_some())) {
        match apply(c.id) {
            Ok(m) => done.push(m),
            Err(e) => failed.push(format!("{}: {e:#}", c.title)),
        }
    }
    let after = if done.is_empty() { before } else { analyze() };
    (done, failed, after)
}

/// Vuelve todo a como estaba antes de optimizar.
pub fn undo_all() -> Result<String> {
    let u = load_undo();
    let mut done = Vec::new();
    if let Some(p) = &u.power_plan {
        powercfg(&["/setactive", p])?;
        done.push(tr("plan de energía"));
    }
    if let Some(v) = u.game_mode {
        reg_set(HKEY_CURRENT_USER, GAMEBAR, "AutoGameModeEnabled", v)?;
        done.push(tr("Modo Juego"));
    }
    if let Some(v) = u.game_dvr {
        reg_set(HKEY_CURRENT_USER, GAMEDVR, "GameDVR_Enabled", v)?;
        done.push(tr("grabación de Xbox"));
    }
    if let Some(v) = &u.dx_global {
        reg_set_str(HKEY_CURRENT_USER, DXPREFS, DXGLOBAL, v.as_deref())?;
        done.push(tr("juegos en ventana"));
    }
    let _ = std::fs::remove_file(undo_path());
    Ok(if done.is_empty() { tr("No había nada para deshacer").into() } else { format!("Restaurado: {}", done.join(", ")) })
}

fn memory() -> (f64, f64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe {
        if GlobalMemoryStatusEx(&mut m).is_err() {
            return (0.0, 0.0);
        }
    }
    (m.ullAvailPhys as f64 / 1048576.0, m.ullTotalPhys as f64 / 1048576.0)
}

/// Programas que no deberían cerrarse nunca desde acá.
const PROTECTED: &[&str] = &[
    "system", "registry", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "svchost.exe", "dwm.exe", "explorer.exe",
    "fontdrvhost.exe", "memcompression", "audiodg.exe", "msmpeng.exe", "securityhealthservice.exe", "nissrv.exe", "vgc.exe", "vgtray.exe", "vivo.exe",
    "ctfmon.exe", "sihost.exe", "taskhostw.exe", "runtimebroker.exe", "searchhost.exe", "startmenuexperiencehost.exe", "textinputhost.exe", "conhost.exe",
    "valorant-win64-shipping.exe", "riotclientservices.exe",
];

pub fn is_protected(name: &str) -> bool {
    PROTECTED.contains(&name.to_lowercase().as_str())
}

/// Los programas que más CPU y RAM usan (medidos durante un segundo).
fn heavy_processes() -> Vec<Heavy> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::*;
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    let sample = || -> Vec<(u32, String, u64, f32)> {
        let mut v = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return v };
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                let name = String::from_utf16_lossy(&e.szExeFile[..e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)]);
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID) {
                    let (mut a, mut b, mut k, mut u) = Default::default();
                    let cpu = if GetProcessTimes(h, &mut a, &mut b, &mut k, &mut u).is_ok() { ft(k) + ft(u) } else { 0 };
                    let mut mc = PROCESS_MEMORY_COUNTERS::default();
                    let ram = if GetProcessMemoryInfo(h, &mut mc, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32).is_ok() { mc.WorkingSetSize as f32 / 1048576.0 } else { 0.0 };
                    let _ = CloseHandle(h);
                    v.push((e.th32ProcessID, name, cpu, ram));
                }
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        v
    };
    let a = sample();
    let t0 = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let b = sample();
    let dt = t0.elapsed().as_secs_f32() * 1e7;
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32;
    let windows = windowed_pids();
    // Se agrupan por nombre (Chrome, Discord y otros abren muchos procesos).
    let mut by_name: std::collections::BTreeMap<String, Heavy> = std::collections::BTreeMap::new();
    for (pid, name, cpu, ram) in b {
        if pid == 0 || is_protected(&name) {
            continue;
        }
        let before = a.iter().find(|x| x.0 == pid).map(|x| x.2).unwrap_or(cpu);
        let pct = cpu.saturating_sub(before) as f32 / dt / cores * 100.0;
        let h = by_name.entry(name.to_lowercase()).or_insert(Heavy { pid, name: name.clone(), cpu: 0.0, ram_mb: 0.0, has_window: false });
        h.cpu += pct;
        h.ram_mb += ram;
        if windows.contains(&pid) {
            h.has_window = true;
            h.pid = pid;
        }
    }
    let mut v: Vec<Heavy> = by_name.into_values().filter(|h| h.cpu >= 1.0 || h.ram_mb >= 300.0).collect();
    v.sort_by(|x, y| (y.cpu * 20.0 + y.ram_mb).total_cmp(&(x.cpu * 20.0 + x.ram_mb)));
    v.truncate(8);
    v
}

fn windowed_pids() -> Vec<u32> {
    crate::sources::list_windows().into_iter().map(|w| w.pid).collect()
}

/// Cierra un programa pidiéndole que se cierre (como apretar la X): guarda su trabajo si quiere.
pub fn close_program(name: &str) -> Result<usize> {
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    if is_protected(name) {
        bail!("{name} no se puede cerrar desde acá");
    }
    let mut n = 0;
    for w in crate::sources::list_windows() {
        if w.exe.eq_ignore_ascii_case(name) {
            unsafe {
                let _ = PostMessageW(HWND(w.hwnd as _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            n += 1;
        }
    }
    if n == 0 {
        bail!("{name} no tiene ventanas abiertas (cerralo desde la bandeja del sistema)");
    }
    Ok(n)
}
