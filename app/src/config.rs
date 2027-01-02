//! Configuración guardada en `vivo.ini`, al lado del ejecutable.

use std::path::PathBuf;

/// Plataformas con su servidor por defecto (se puede editar en la interfaz).
/// Páginas para donar al proyecto: (nombre del botón, link). Vacío = Ajustes → Apoyar WALD dice «muy pronto».
/// Ejemplo: ("Cafecito", "https://cafecito.app/usuario"), ("Ko-fi", "https://ko-fi.com/usuario").
pub const DONAR: &[(&str, &str)] = &[
    ("Cafecito · ARS", "https://cafecito.app/waldstudio"),
    ("Patreon · US$", "https://www.patreon.com/cw/WALDstream"),
];

pub const PLATFORMS: &[(&str, &str)] = &[
    ("Twitch", "rtmps://live.twitch.tv:443/app"),
    ("YouTube", "rtmps://a.rtmps.youtube.com:443/live2"),
    ("Kick", "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app"),
    ("Facebook", "rtmps://live-api-s.facebook.com:443/rtmp"),
    // TikTok da el servidor junto con la clave en LIVE Studio / LIVE Producer: cambia en cada vivo.
    ("TikTok", "rtmp://"),
    ("Personalizado", "rtmp://"),
];

/// Plataformas que se transmiten en vertical (9:16) por defecto.
pub fn is_vertical_platform(name: &str) -> bool {
    matches!(name, "TikTok")
}

/// Color de cada plataforma para su botón en la barra de destinos.
pub fn platform_color(name: &str) -> [u8; 3] {
    match name {
        "Kick" => [83, 252, 24],
        "Twitch" => [145, 70, 255],
        "YouTube" => [255, 0, 0],
        "Facebook" => [24, 119, 242],
        "TikTok" => [254, 44, 85],
        _ => [120, 130, 150],
    }
}

pub const VRESOLUTIONS: &[(u32, u32)] = &[(1080, 1920), (720, 1280)];

/// Resoluciones 16:9 de salida (el lienzo es 1920x1080: más grande no suma calidad).
pub const RESOLUTIONS: &[(u32, u32, &str)] = &[
    (1920, 1080, "1080p"),
    (1600, 900, "900p"),
    (1366, 768, "768p"),
    (1280, 720, "720p"),
    (1024, 576, "576p"),
    (960, 540, "540p"),
    (854, 480, "480p"),
    (640, 360, "360p"),
];
/// Formatos para grabar. Todos llevan el mismo video y audio, sin volver a comprimir.
pub const REC_FORMATS: &[(&str, &str)] = &[
    ("mp4", "MP4 · sirve en el celular, las redes y los editores"),
    ("mkv", "MKV · para VLC y para guardar"),
    ("mov", "MOV · para Mac y Final Cut"),
    ("flv", "FLV · el original, sin pasar a otro formato"),
];

/// Límites de la salida horizontal. Ancho y alto pares (lo pide el encoder H.264).
pub const MIN_W: u32 = 320;
/// Duración máxima de un clip, en segundos.
pub const MAX_REPLAY: u32 = 180;
pub const MAX_W: u32 = 1920;
pub const MIN_H: u32 = 180;
pub const MAX_H: u32 = 1080;
pub const MIN_FPS: u32 = 10;
pub const MAX_FPS: u32 = 60;

/// Bitrate sugerido para una resolución y fps: 1080p30 ≈ 6000, 720p30 ≈ 3500, 1080p60 = 8000 (el tope de Kick).
pub fn suggested_kbps(w: u32, h: u32, fps: u32) -> u32 {
    let px = (w * h) as f64 / (1920.0 * 1080.0);
    let k = 6000.0 * px.powf(0.75) * (fps as f64 / 30.0).powf(0.6);
    ((k / 250.0).round() * 250.0).clamp(800.0, 8000.0) as u32
}
/// (nombre, valor de CODECAPI_AVEncCommonQualityVsSpeed)
pub const QUALITIES: &[(&str, u32)] = &[("Rápida", 0), ("Equilibrada", 50), ("Alta", 100)];

#[derive(Clone, Debug, PartialEq)]
pub struct Destination {
    pub name: String,
    pub url: String,
    /// Plataforma elegida (para el color y el ícono).
    pub platform: String,
    /// Recibe el lienzo vertical 9:16.
    pub vertical: bool,
    /// Prendido en la barra de destinos: solo los prendidos salen en vivo.
    pub enabled: bool,
}

impl Destination {
    pub fn new(name: &str, url: &str) -> Self {
        Self { name: name.into(), url: url.into(), platform: String::new(), vertical: false, enabled: true }
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub monitor: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub quality: u32,
    pub cursor: bool,
    pub mic: bool,
    pub desktop: bool,
    pub record: bool,
    /// Diseño de la interfaz: 0 = Clásico, 1 = Estudio, 2 = Vivo (vidrio), 3 = Dashboard.
    pub layout: u8,
    /// Ya se mostró el Dashboard una vez (la primera vez que se abre esta versión se cambia solo).
    pub panel_seen: bool,
    /// Tema de colores elegido (nombre; vacío = el de WALD).
    pub theme: String,
    /// Plugins prendidos (nombre de su carpeta en «plugins»).
    pub plugins: Vec<String>,
    /// Canal de Kick cuyo chat se muestra.
    pub kick_channel: String,
    /// App de Kick del usuario (kick.com → Configuración → Desarrollador) y permiso guardado.
    pub kick_app_id: String,
    pub kick_app_secret: String,
    pub kick_access: String,
    pub kick_refresh: String,
    pub kick_expires: u64,
    /// Salida vertical.
    /// Alto de la imagen que arma WALD antes de mandarla: 1080 o 720 (más liviano).
    pub canvas_h: u32,
    pub vwidth: u32,
    pub vheight: u32,
    pub vkbps: u32,
    /// Segundos que guarda la repetición instantánea.
    pub replay_secs: u32,
    /// Guardar cada clip también en vertical (el medio de la pantalla, 9:16).
    pub clip_vertical: bool,
    /// Carpeta de las grabaciones; vacía = «grabaciones» al lado de WALD.
    pub recs_dir: String,
    /// Carpeta de los clips; vacía = la misma de las grabaciones.
    pub clips_dir: String,
    /// Al grabar, guardar también cada audio por separado (un WAV por fuente).
    pub split_tracks: bool,
    /// Formato de las grabaciones: uno de `REC_FORMATS`.
    pub rec_format: String,
    /// Escena automática: (ejecutable, escena) y a qué escena volver al cerrar el juego.
    pub auto_scene: bool,
    pub auto_rules: Vec<(String, String)>,
    pub auto_front: bool,
    pub auto_back: String,
    /// Idioma de la interfaz (es, en, ru, zh); vacío = el de Windows.
    pub lang: String,
    /// Avisar cuando hay una versión nueva de WALD.
    pub update_notice: bool,
    /// Alguna vez se prendió la cámara virtual: al abrir se la deja anotada en Windows, porque una
    /// actualización la borra. Prenderla siempre es a mano.
    pub vcam_used: bool,
    /// Ya cambió de tamaño una fuente con el mouse: no hace falta mostrarle cómo.
    pub move_hint_seen: bool,
    /// Prender la repetición al abrir Vivo.
    pub replay_auto: bool,
    /// Fundido al cambiar de escena, en ms (0 = corte).
    pub transition_ms: u32,
    /// Modo estudio: se prepara una escena aparte de la que ve la gente.
    pub studio: bool,
    /// Atajos de teclado (por ejemplo "Alt+F10"); vacío = sin atajo.
    pub hotkeys: Vec<(String, String)>,
    pub dests: Vec<Destination>,
}

/// Acciones que se pueden asignar a una tecla.
pub const HOTKEY_ACTIONS: &[(&str, &str)] = &[
    ("guardar_repeticion", "Guardar repetición"),
    ("transmision", "Iniciar / detener transmisión"),
    ("grabacion", "Iniciar / detener grabación"),
    ("mic", "Silenciar / activar micrófono"),
    ("escena_siguiente", "Escena siguiente"),
    ("escena_anterior", "Escena anterior"),
    ("pasar_al_aire", "Pasar al aire (modo estudio)"),
];

pub fn default_hotkeys() -> Vec<(String, String)> {
    vec![
        ("guardar_repeticion".into(), "Alt+F10".into()),
        ("transmision".into(), String::new()),
        ("grabacion".into(), String::new()),
        ("mic".into(), "Ctrl+Alt+M".into()),
        ("escena_siguiente".into(), String::new()),
        ("escena_anterior".into(), String::new()),
        ("pasar_al_aire".into(), String::new()),
    ]
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            monitor: 0,
            width: 1920,
            height: 1080,
            fps: 30,
            kbps: 6000,
            quality: 50, // con 100, una placa de hace unos años no llega a 1080p a 60
            cursor: true,
            mic: true,
            desktop: true,
            record: false,
            layout: 3,
            panel_seen: true,
            theme: String::new(),
            plugins: Vec::new(),
            kick_channel: String::new(),
            kick_app_id: String::new(),
            kick_app_secret: String::new(),
            kick_access: String::new(),
            kick_refresh: String::new(),
            kick_expires: 0,
            canvas_h: 1080,
            vwidth: 1080,
            vheight: 1920,
            vkbps: 6000,
            replay_secs: 30,
            clip_vertical: true,
            split_tracks: false,
            rec_format: REC_FORMATS[0].0.into(),
            auto_scene: false,
            auto_rules: Vec::new(),
            auto_front: false,
            auto_back: String::new(),
            recs_dir: String::new(),
            clips_dir: String::new(),
            lang: String::new(),
            update_notice: true,
            vcam_used: false,
            move_hint_seen: false,
            replay_auto: false,
            transition_ms: 300,
            studio: false,
            hotkeys: default_hotkeys(),
            dests: Vec::new(),
        }
    }
}

/// Copia de un archivo de ajustes, hecha la última vez que se abrió bien.
pub fn backup_path(path: &std::path::Path) -> PathBuf {
    let mut n = path.as_os_str().to_owned();
    n.push(".respaldo");
    n.into()
}

/// Escribe aparte y recién después reemplaza: si se corta en el medio, queda el archivo anterior.
pub fn write_whole(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".nuevo");
    let tmp = PathBuf::from(tmp);
    if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).is_ok() {
        return Ok(());
    }
    // OneDrive o un antivirus pueden tener tomado el archivo un instante.
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, text)
}

/// Donde WALD guarda lo suyo: al lado del programa o, en la versión de la Store, en su carpeta de datos.
pub fn app_dir() -> PathBuf {
    if let Some(d) = crate::tienda::data_dir() {
        return d.clone();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Carpeta de las grabaciones si no se eligió otra.
pub fn rec_dir() -> PathBuf {
    crate::tienda::videos_dir().unwrap_or_else(|| app_dir().join("grabaciones"))
}

pub fn path() -> PathBuf {
    app_dir().join("vivo.ini")
}

impl Settings {
    /// Carpeta donde se guardan los clips.
    pub fn clips_folder(&self) -> PathBuf {
        if self.clips_dir.trim().is_empty() {
            self.recs_folder()
        } else {
            PathBuf::from(self.clips_dir.trim())
        }
    }

    /// Carpeta donde se guardan las grabaciones.
    pub fn recs_folder(&self) -> PathBuf {
        if self.recs_dir.trim().is_empty() {
            rec_dir()
        } else {
            PathBuf::from(self.recs_dir.trim())
        }
    }

    /// Deja la salida dentro de lo que el encoder acepta: tamaño par y entre los límites, fps de 10 a 60.
    pub fn fix_video(&mut self) {
        self.width = self.width.clamp(MIN_W, MAX_W) & !1;
        self.height = self.height.clamp(MIN_H, MAX_H) & !1;
        self.fps = self.fps.clamp(MIN_FPS, MAX_FPS);
        self.canvas_h = if self.canvas_h == 720 { 720 } else { 1080 };
    }

    pub fn load() -> Self {
        let mut s = Settings::default();
        let path = path();
        let Ok(bytes) = std::fs::read(&path) else { return s };
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        // Si quedó vacío o dañado (se cortó la luz al guardar), el respaldo del último arranque.
        let ok = |t: &str| t.lines().any(|l| l.starts_with("ancho=")) && !t.contains('\0');
        let backup = backup_path(&path);
        if ok(&text) {
            let _ = std::fs::copy(&path, &backup);
        } else if let Some(old) = std::fs::read_to_string(&backup).ok().filter(|t| ok(t)) {
            log::warn!("vivo.ini estaba dañado: se usó el respaldo");
            text = old;
        }
        s.panel_seen = false;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let b = v == "1";
            match k {
                "monitor" => s.monitor = v.parse().unwrap_or(0),
                "ancho" => s.width = v.parse().unwrap_or(1920),
                "alto" => s.height = v.parse().unwrap_or(1080),
                "fps" => s.fps = v.parse().unwrap_or(30),
                "kbps" => s.kbps = v.parse().unwrap_or(6000),
                "calidad" => s.quality = v.parse().unwrap_or(50),
                "cursor" => s.cursor = b,
                "mic" => s.mic = b,
                "escritorio" => s.desktop = b,
                "grabar" => s.record = b,
                "diseno" => {
                    s.layout = match v {
                        "estudio" => 1,
                        "clasico" => 0,
                        "panel" => 3,
                        _ => 2,
                    }
                }
                "panel_visto" => s.panel_seen = b,
                "tema" => s.theme = v.to_string(),
                "plugins" => s.plugins = v.split('|').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
                "canal_kick" => s.kick_channel = v.to_string(),
                "kick_app_id" => s.kick_app_id = v.to_string(),
                "kick_app_secreto" => s.kick_app_secret = v.to_string(),
                "kick_acceso" => s.kick_access = v.to_string(),
                "kick_renovar" => s.kick_refresh = v.to_string(),
                "kick_vence" => s.kick_expires = v.parse().unwrap_or(0),
                "lienzo" => s.canvas_h = v.parse().unwrap_or(1080),
                "vancho" => s.vwidth = v.parse().unwrap_or(1080),
                "valto" => s.vheight = v.parse().unwrap_or(1920),
                "vkbps" => s.vkbps = v.parse().unwrap_or(6000),
                "clip_vertical" => s.clip_vertical = b,
                "pistas_separadas" => s.split_tracks = b,
                "formato_grabacion" if REC_FORMATS.iter().any(|(f, _)| *f == v) => s.rec_format = v.to_string(),
                "escena_auto" => s.auto_scene = b,
                "escena_auto_adelante" => s.auto_front = b,
                "escena_auto_volver" => s.auto_back = v.to_string(),
                "escena_auto_reglas" => {
                    s.auto_rules = v.split(";;").filter_map(|r| r.split_once("=>")).map(|(e, sc)| (e.trim().to_string(), sc.trim().to_string())).filter(|r| !r.0.is_empty()).collect()
                }
                "carpeta_grabaciones" => s.recs_dir = v.to_string(),
                "carpeta_clips" => s.clips_dir = v.to_string(),
                "idioma" => s.lang = v.trim().to_string(),
                "avisar_version" => s.update_notice = b,
                "camara_virtual_usada" => s.vcam_used = b,
                "ayuda_mover_vista" => s.move_hint_seen = b,
                "repeticion_seg" => s.replay_secs = v.parse::<u32>().unwrap_or(30).clamp(5, MAX_REPLAY),
                "repeticion_auto" => s.replay_auto = b,
                "modo_estudio" => s.studio = b,
                "transicion_ms" => s.transition_ms = v.parse::<u32>().unwrap_or(300).min(3000),
                k if k.starts_with("atajo_") => {
                    let action = &k["atajo_".len()..];
                    if let Some(h) = s.hotkeys.iter_mut().find(|(a, _)| a == action) {
                        h.1 = v.to_string();
                    }
                }
                "destino" => {
                    // nombre|url[|plataforma|vertical|prendido]
                    let f: Vec<&str> = v.split('|').collect();
                    if f.len() >= 2 {
                        let mut d = Destination::new(f[0], f[1]);
                        d.platform = f.get(2).map(|p| p.to_string()).unwrap_or_default();
                        d.vertical = f.get(3).is_some_and(|x| *x == "1");
                        d.enabled = f.get(4).map_or(true, |x| *x == "1");
                        s.dests.push(d);
                    }
                }
                _ => {}
            }
        }
        s.fix_video();
        // Hay un solo diseño: el dashboard de vidrio.
        s.layout = 3;
        s.panel_seen = true;
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        let mut t = String::from("# Configuración de WALD. Tiene tus claves de stream: no la compartas.\n");
        let b = |v: bool| if v { 1 } else { 0 };
        t += &format!("monitor={}\nancho={}\nalto={}\nfps={}\nkbps={}\ncalidad={}\n", self.monitor, self.width, self.height, self.fps, self.kbps, self.quality);
        t += &format!("cursor={}\nmic={}\nescritorio={}\ngrabar={}\n", b(self.cursor), b(self.mic), b(self.desktop), b(self.record));
        t += &format!("diseno={}\n", ["clasico", "estudio", "vivo", "panel"][self.layout.min(3) as usize]);
        t += "panel_visto=1\n";
        if !self.plugins.is_empty() {
            t += &format!("plugins={}\n", self.plugins.join("|").replace(['\n', '\r'], " "));
        }
        if !self.theme.is_empty() {
            t += &format!("tema={}\n", self.theme.replace(['\n', '\r'], " "));
        }
        t += &format!("canal_kick={}\n", self.kick_channel);
        t += &format!("kick_app_id={}\nkick_app_secreto={}\n", self.kick_app_id, self.kick_app_secret);
        t += &format!("kick_acceso={}\nkick_renovar={}\nkick_vence={}\n", self.kick_access, self.kick_refresh, self.kick_expires);
        t += &format!("lienzo={}\n", self.canvas_h);
        t += &format!("vancho={}\nvalto={}\nvkbps={}\n", self.vwidth, self.vheight, self.vkbps);
        t += &format!("repeticion_seg={}\nrepeticion_auto={}\ntransicion_ms={}\nmodo_estudio={}\n", self.replay_secs, b(self.replay_auto), self.transition_ms, b(self.studio));
        t += &format!("clip_vertical={}\ncarpeta_grabaciones={}\ncarpeta_clips={}\nidioma={}\npistas_separadas={}\nformato_grabacion={}\n", b(self.clip_vertical), self.recs_dir, self.clips_dir, self.lang, b(self.split_tracks), self.rec_format);
        t += &format!("avisar_version={}\ncamara_virtual_usada={}\n", b(self.update_notice), b(self.vcam_used));
        t += &format!("ayuda_mover_vista={}\n", b(self.move_hint_seen));
        let rules: Vec<String> = self.auto_rules.iter().map(|(e, sc)| format!("{e}=>{sc}")).collect();
        t += &format!("escena_auto={}\nescena_auto_adelante={}\nescena_auto_volver={}\nescena_auto_reglas={}\n", b(self.auto_scene), b(self.auto_front), self.auto_back, rules.join(";;"));
        for (a, k) in &self.hotkeys {
            t += &format!("atajo_{a}={k}\n");
        }
        for d in &self.dests {
            t += &format!("destino={}|{}|{}|{}|{}\n", d.name, d.url, d.platform, b(d.vertical), b(d.enabled));
        }
        write_whole(&path(), &t)
    }
}

/// Une servidor y clave en una URL de publicación.
pub fn join_url(server: &str, key: &str) -> String {
    let key = key.trim().lines().next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'');
    // Pegaron la dirección completa en el lugar de la clave.
    if key.starts_with("rtmp://") || key.starts_with("rtmps://") {
        return key.to_string();
    }
    let server = server.trim();
    let scheme = if server.contains("://") {
        ""
    } else if server.split('/').next().unwrap_or("").ends_with(":1935") {
        "rtmp://"
    } else {
        "rtmps://"
    };
    let mut server = format!("{scheme}{}", server.trim_end_matches('/'));
    // Kick (Amazon IVS) muestra a veces el servidor sin la aplicación «/app» ni el puerto.
    let rest = server.split_once("://").map(|(_, r)| r).unwrap_or(&server);
    if rest.contains("live-video.net") && !rest.contains('/') {
        if !rest.contains(':') {
            server.push_str(":443");
        }
        server.push_str("/app");
    }
    format!("{server}/{key}")
}

#[cfg(test)]
mod tests {
    use super::join_url;

    #[test]
    fn carpeta_de_las_grabaciones() {
        let mut s = super::Settings::default();
        assert_eq!((s.recs_folder(), s.clips_folder()), (super::rec_dir(), super::rec_dir()));
        s.recs_dir = "D:\\mis grabaciones".into();
        assert_eq!(s.clips_folder(), s.recs_folder(), "sin carpeta propia, los clips van con las grabaciones");
        // Quien ya había elegido una para los clips sigue igual.
        let s = super::Settings { clips_dir: "D:\\clips".into(), ..Default::default() };
        assert_eq!((s.recs_folder(), s.clips_folder()), (super::rec_dir(), "D:\\clips".into()));
    }

    #[test]
    fn kick_server_without_app() {
        let full = "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app/sk_x";
        assert_eq!(join_url("rtmps://fa723fc1b171.global-contribute.live-video.net", "sk_x"), full);
        assert_eq!(join_url("rtmps://fa723fc1b171.global-contribute.live-video.net:443/app/", " sk_x "), full);
        assert_eq!(join_url("fa723fc1b171.global-contribute.live-video.net", "\"sk_x\"\n"), full);
        assert_eq!(join_url("rtmp://otro/app", full), full);
        assert_eq!(join_url("192.168.0.5:1935/live", "k\notra linea"), "rtmp://192.168.0.5:1935/live/k");
        for vacio in ["", "rtmp://", "rtmps://"] {
            assert!(crate::rtmp::parse_url(&join_url(vacio, "k")).is_err());
        }
        let u = crate::rtmp::parse_url(full).unwrap();
        assert!(u.tls);
        assert_eq!((u.port, u.app.as_str(), u.key.as_str()), (443, "app", "sk_x"));
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;

    #[test]
    fn video_a_eleccion() {
        assert_eq!(suggested_kbps(1920, 1080, 30), 6000);
        assert_eq!(suggested_kbps(1920, 1080, 60), 8000);
        assert!((3000..=3500).contains(&suggested_kbps(1280, 720, 30)));
        assert!(suggested_kbps(640, 360, 10) >= 800);
        let mut s = Settings::default();
        (s.width, s.height, s.fps) = (1367, 3000, 5);
        s.fix_video();
        assert_eq!((s.width, s.height, s.fps), (1366, 1080, 10));
        (s.width, s.height, s.fps) = (100, 100, 144);
        s.fix_video();
        assert_eq!((s.width, s.height, s.fps), (320, 180, 60));
    }
}
