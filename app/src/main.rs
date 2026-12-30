//! Vivo: multistream nativo para Windows.
//! Escenas (pantalla, ventanas, cámara, imágenes) compuestas en la GPU → un solo encode H.264
//! por hardware → N destinos.
//!
//! Sin argumentos abre la interfaz. Con argumentos funciona por línea de comandos.

#![windows_subsystem = "windows"]

#[macro_use]
mod i18n;
mod alerts;
mod browser;
mod camara;
mod kick_api;
mod notify;
mod obs;
mod media;
mod mic;
mod audio;
mod capture;
mod clock;
mod config;
mod crash;
mod encoder;
mod engine;
mod chat;
mod flv;
mod fx;
mod optim;
mod mp4;
mod gfx;
mod host;
mod output;
mod plugins;
mod rtmp;
mod scene;
mod sources;
mod tienda;
mod ui;
mod update;

use anyhow::{bail, Context, Result};
use config::{Destination, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::Console::{AttachConsole, SetConsoleCtrlHandler, SetConsoleOutputCP, ATTACH_PARENT_PROCESS};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

const HELP: &str = "\
WALD — transmití a varias plataformas a la vez con un solo encode por hardware.

Sin argumentos abre la interfaz gráfica.

LÍNEA DE COMANDOS:
  vivo --dest URL [--dest URL ...] [opciones]

  --dest URL          Destino rtmp:// o rtmps:// (se puede repetir)
  --destinos ARCHIVO  Archivo con una URL por línea
  --grabar ARCHIVO    Además graba en un archivo .mp4, .mkv, .mov o .flv
  --monitor N         Monitor a capturar (por defecto 0)
  --res 1920x1080     Resolución de salida
  --fps 30            Cuadros por segundo
  --kbps 6000         Bitrate de video
  --calidad Q         rapida, equilibrada o alta (por defecto alta)
  --audio LISTA       mic, escritorio, mic+escritorio o ninguno
  --sin-cursor        No dibuja el cursor del mouse
  --duracion SEG      Corta solo después de SEG segundos
  --escenas           Usa las escenas y el audio guardados desde la interfaz
  --actualizar        Baja e instala la última versión publicada, y la abre
  --listar            Muestra pantallas, ventanas, cámaras y aplicaciones con audio

INTERFAZ:
  --en-vivo           Abre la interfaz y empieza a transmitir con la configuración guardada

Ctrl+C para terminar en la línea de comandos.";

static STOP: OnceLock<AtomicBool> = OnceLock::new();

unsafe extern "system" fn on_ctrl_c(_: u32) -> BOOL {
    STOP.get_or_init(|| AtomicBool::new(false)).store(true, Ordering::SeqCst);
    true.into()
}

struct Cli {
    scenes: bool,
    monitor_set: bool,
    settings: Settings,
    record: Option<String>,
    duration: Option<u64>,
}

fn parse_cli(args: &[String]) -> Result<Cli> {
    let mut s = Settings { record: false, ..Settings::default() };
    let mut record = None;
    let mut duration = None;
    let mut scenes = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().with_context(|| format!("falta el valor de {a}"));
        match a.as_str() {
            "--dest" => s.dests.push(Destination::new("", &val()?)),
            "--dest-vertical" => {
                let mut d = Destination::new("", &val()?);
                d.vertical = true;
                s.dests.push(d);
            }
            "--destinos" => {
                let file = val()?;
                let text = std::fs::read_to_string(&file).with_context(|| format!("no se pudo leer {file}"))?;
                for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                    s.dests.push(Destination::new("", l));
                }
            }
            "--grabar" => record = Some(val()?),
            "--monitor" => s.monitor = val()?.parse()?,
            "--fps" => s.fps = val()?.parse()?,
            "--kbps" => s.kbps = val()?.parse()?,
            "--duracion" => duration = Some(val()?.parse()?),
            "--sin-cursor" => s.cursor = false,
            "--escenas" => scenes = true,
            "--alerta-prueba" | "--aviso-prueba" => {}
            "--res" => {
                let v = val()?;
                let (w, h) = v.split_once('x').context("--res tiene que ser ANCHOxALTO")?;
                s.width = w.parse::<u32>()? & !1;
                s.height = h.parse::<u32>()? & !1;
            }
            "--calidad" => {
                s.quality = match val()?.as_str() {
                    "rapida" | "rápida" => 0,
                    "equilibrada" => 50,
                    "alta" => 100,
                    other => bail!("--calidad no reconoce '{other}'"),
                }
            }
            "--audio" => {
                (s.mic, s.desktop) = match val()?.as_str() {
                    "ninguno" | "none" => (false, false),
                    "mic" => (true, false),
                    "escritorio" | "desktop" => (false, true),
                    "mic+escritorio" | "ambos" => (true, true),
                    other => bail!("--audio no reconoce '{other}'"),
                }
            }
            other => bail!("opción desconocida: {other} (usá --ayuda)"),
        }
    }
    if s.dests.is_empty() && record.is_none() {
        bail!("no hay destinos: usá --dest URL o --grabar archivo.mp4 (más info con --ayuda)");
    }
    if !(1..=120).contains(&s.fps) {
        bail!("--fps tiene que estar entre 1 y 120");
    }
    let monitor_set = args.iter().any(|a| a == "--monitor");
    Ok(Cli { scenes, monitor_set, settings: s, record, duration })
}

fn run_cli(cli: Cli) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        SetConsoleCtrlHandler(Some(on_ctrl_c), true)?;
    }
    let stop = STOP.get_or_init(|| AtomicBool::new(false));
    // La línea de comandos transmite el monitor elegido con el audio pedido.
    let col = if cli.scenes {
        scene::Collection::load()
    } else {
        let mut col = scene::Collection::default();
        if cli.monitor_set {
            if let scene::Source::Monitor { index } = &mut col.scenes[0].items[0].source {
                *index = cli.settings.monitor;
            }
        }
        col.audio.retain(|a| match a.kind {
            scene::AudioKind::Mic { .. } => cli.settings.mic,
            scene::AudioKind::Desktop => cli.settings.desktop,
            _ => false,
        });
        col
    };
    let mut engine = engine::Engine::new(&cli.settings, &col)?;
    // Espera a que el audio abra sus dispositivos antes de salir en vivo.
    std::thread::sleep(Duration::from_millis(300));
    engine.start_live_with_recording(&cli.settings, cli.record.clone())?;
    let started = Instant::now();
    let mut last_print = Instant::now();
    engine.stats();
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(200));
        if cli.duration.is_some_and(|d| started.elapsed() >= Duration::from_secs(d)) || engine.capture_failed() || engine.encoder_failed() {
            break;
        }
        if last_print.elapsed() < Duration::from_secs(2) {
            continue;
        }
        last_print = Instant::now();
        let st = engine.stats();
        let mut line = format!(
            "{:>5.1} fps | video {:>5.0} kbps | CPU {:>4.1} % | RAM {:>5.1} MB (privada {:.1} MB)",
            st.fps, st.video_kbps, st.cpu, st.working_set_mb, st.ram_mb
        );
        for a in &col.audio {
            line += &format!(" | {} {:>4.0} dB", a.name, engine.audio.level(a.id).max(-99.0));
        }
        for d in &st.dests {
            line += &format!("\n    {} — {} {:.0} kbps", d.name, engine::state_label(d.state), d.kbps);
            if d.dropped > 0 {
                line += &format!(" (descartados {})", d.dropped);
            }
        }
        if st.skipped > 0 {
            line += &format!("\n    frames salteados por encoder lento: {}", st.skipped);
        }
        println!("{line}");
    }
    log::info!("terminando…");
    if let Some(h) = engine.stop_live() {
        let _ = h.join();
    }
    drop(engine);
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let gui_mode = args.is_empty() || args.iter().all(|a| a == "--en-vivo");
    unsafe {
        // Con argumentos se usa la consola desde la que se lanzó.
        if !gui_mode {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            let _ = SetConsoleOutputCP(65001);
        }
        // La captura moderna del escritorio exige que el proceso maneje DPI por monitor.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    if gui_mode {
        tienda::bring_settings();
    }
    let mut logger = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    logger.format_target(false).format_timestamp(None);
    if gui_mode {
        // El registro de la vez anterior queda como vivo-anterior.log (sirve para saber si WALD
        // estaba abierto cuando pasó algo, por ejemplo si un juego se cerró).
        let log_path = config::app_dir().join("vivo.log");
        let _ = std::fs::rename(&log_path, config::app_dir().join("vivo-anterior.log"));
        if let Ok(f) = std::fs::File::create(&log_path) {
            logger.format_timestamp_secs().target(env_logger::Target::Pipe(Box::new(f)));
        }
    }
    logger.init();
    if gui_mode {
        log::info!("WALD abierto ({})", chrono_local());
        crash::watch();
    }

    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help" | "--ayuda")) {
        println!("{HELP}");
        return;
    }
    clock::init();
    // Prueba de la repetición instantánea: graba en memoria y guarda un clip MP4.
    if args.iter().any(|a| a == "--prueba-repeticion") {
        let r = (|| -> Result<String> {
            let secs = args.iter().skip_while(|a| *a != "--prueba-repeticion").nth(1).and_then(|v| v.parse().ok()).unwrap_or(5);
            let settings = Settings { replay_secs: secs, ..Settings::load() };
            let col = scene::Collection::load();
            let mut engine = engine::Engine::new(&settings, &col)?;
            engine.start_replay(&settings)?;
            std::thread::sleep(Duration::from_secs(secs as u64 + 4));
            let (paths, h) = engine.save_replay(&settings.clips_folder())?;
            h.join().map_err(|_| anyhow::anyhow!("el hilo del clip falló"))??;
            Ok(paths.join(" | "))
        })();
        match r {
            Ok(p) => println!("clip: {p}"),
            Err(e) => println!("error: {e:#}"),
        }
        return;
    }
    // Muestra el aviso de «Clip guardado» (con sonido) y sale.
    if args.iter().any(|a| a == "--aviso-prueba") {
        notify::clip_saved("Clip guardado", "Horizontal y vertical · carpeta «grabaciones»", true);
        std::thread::sleep(std::time::Duration::from_millis(3200));
        return;
    }
    // Dispara una alerta de prueba (sirve con --grabar para ver la tarjeta en el video).
    if args.iter().any(|a| a == "--alerta-prueba") {
        alerts::test();
    }
    // Modo optimización desde la línea de comandos: solo muestra el análisis, no cambia nada.
    if args.iter().any(|a| a == "--analizar-pc") {
        let r = optim::analyze();
        for c in &r.checks {
            println!("[{:?}] {}: {}", c.state, c.title, c.detail);
        }
        println!("Programas que más consumen:");
        for h in &r.heavy {
            println!("  {} — {:.1} % CPU, {:.0} MB{}", h.name, h.cpu, h.ram_mb, if h.has_window { "" } else { " (segundo plano)" });
        }
        return;
    }
    // Prueba del chat de Kick: imprime los mensajes de un canal durante unos segundos.
    if let Some(i) = args.iter().position(|a| a == "--chat-kick") {
        let canal = args.get(i + 1).map(String::as_str).unwrap_or("");
        let c = chat::Chat::kick(canal);
        let mut shown = 0;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let m = c.shared.messages.lock().unwrap();
            for msg in m.iter().skip(shown) {
                println!("{}: {}", msg.user, msg.text);
            }
            shown = m.len();
        }
        println!("[{}] {} mensajes", c.shared.status.lock().unwrap(), shown);
        return;
    }
    if args.iter().any(|a| a == "--actualizar") {
        match update::from_console() {
            Ok(m) => println!("{m}"),
            Err(e) => {
                eprintln!("error: no se pudo actualizar: {e:#}");
                std::process::exit(1);
            }
        }
        update::finish();
        return;
    }
    if args.iter().any(|a| a == "--listar") {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        }
        println!("Pantallas:");
        for (i, m) in capture::list_monitors().iter().enumerate() {
            println!("  {i}: {} {}x{}{}", m.name, m.width, m.height, if m.primary { " (principal)" } else { "" });
        }
        println!("Ventanas:");
        for w in sources::list_windows() {
            println!("  [{}] {}", w.exe, w.title);
        }
        println!("Cámaras:");
        for c in sources::list_cameras() {
            println!("  {}", c.name);
        }
        println!("Aplicaciones con audio:");
        for a in audio::apps_with_audio() {
            println!("  {a}");
        }
        return;
    }
    let result = (|| -> Result<()> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).context("Media Foundation no está disponible")? };
        if gui_mode {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
            update::clean();
            ui::run(args.iter().any(|a| a == "--en-vivo"))
        } else {
            run_cli(parse_cli(&args)?)
        }
    })();
    if gui_mode {
        log::info!("WALD cerrado ({})", chrono_local());
        update::finish();
    }
    if let Err(e) = result {
        log::error!("{e:#}");
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

/// Fecha y hora de la PC (el registro usa la hora universal; esto es para leerlo fácil).
fn chrono_local() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}/{:02} {:02}:{:02}:{:02} hora de la PC", t.wDay, t.wMonth, t.wHour, t.wMinute, t.wSecond)
}
