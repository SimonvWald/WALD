//! API oficial de Kick (api.kick.com/public/v1) para leer y cambiar el título del stream.
//! La conexión usa OAuth 2.1 con PKCE: la persona inicia sesión en la página de Kick y Kick
//! vuelve a http://localhost:53682/callback, donde WALD espera el código. WALD nunca ve la
//! contraseña. La app de Kick (Client ID y Secret) la crea la persona en kick.com → Configuración
//! → Desarrollador, con esa dirección de retorno.
use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const REDIRECT: &str = "http://localhost:53682/callback";
const PORT: u16 = 53682;
const SCOPES: &str = "user:read channel:read channel:write";

#[derive(Clone, Debug, Default)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// Segundos desde 1970 en que vence el acceso.
    pub expires: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub slug: String,
    pub title: String,
    pub category: String,
    pub category_id: u64,
    pub live: bool,
    /// Espectadores ahora (solo si está en vivo).
    pub viewers: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Category {
    pub id: u64,
    pub name: String,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ----- HTTPS mínimo -----

pub fn https(method: &str, host: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<(u16, Vec<u8>)> {
    let tcp = TcpStream::connect((host, 443)).with_context(|| format!("no se pudo conectar a {host}"))?;
    tcp.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut s = native_tls::TlsConnector::new()?.connect(host, tcp)?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: WALD\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    req += "\r\n";
    s.write_all(req.as_bytes())?;
    s.write_all(body)?;
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let p = raw.windows(4).position(|w| w == b"\r\n\r\n").context("respuesta incompleta")?;
    let head = String::from_utf8_lossy(&raw[..p]).to_string();
    let mut data = raw[p + 4..].to_vec();
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        data = dechunk(&data);
    }
    Ok((code, data))
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(nl) = b[i..].windows(2).position(|w| w == b"\r\n") {
        let size = usize::from_str_radix(String::from_utf8_lossy(&b[i..i + nl]).trim(), 16).unwrap_or(0);
        i += nl + 2;
        if size == 0 || i + size > b.len() {
            break;
        }
        out.extend_from_slice(&b[i..i + size]);
        i += size + 2;
    }
    out
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k}={}", urlenc(v))).collect::<Vec<_>>().join("&")
}

fn urlenc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

// ----- PKCE -----

/// Texto al azar con el generador del sistema (RandomState toma sus claves de Windows).
fn random(len: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut out = String::new();
    while out.len() < len {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::Instant::now().elapsed().as_nanos() ^ now() as u128);
        let mut v = h.finish();
        for _ in 0..8 {
            out.push(ABC[(v % ABC.len() as u64) as usize] as char);
            v /= ABC.len() as u64;
        }
    }
    out.truncate(len);
    out
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

fn b64url(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

// ----- OAuth -----

pub fn open_browser(url: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

/// Abre la página de Kick para iniciar sesión y espera la vuelta (hasta 5 minutos).
pub fn connect(client_id: &str, client_secret: &str) -> Result<Tokens> {
    if client_id.trim().is_empty() || client_secret.trim().is_empty() {
        bail!("faltan el Client ID y el Client Secret de tu app de Kick");
    }
    let listener = TcpListener::bind(("127.0.0.1", PORT)).context("el puerto 53682 está ocupado")?;
    listener.set_nonblocking(true)?;
    let verifier = random(64);
    let state = random(24);
    let challenge = b64url(&sha256(verifier.as_bytes()));
    let url = format!(
        "https://id.kick.com/oauth/authorize?{}",
        form(&[
            ("response_type", "code"),
            ("client_id", client_id.trim()),
            ("redirect_uri", REDIRECT),
            ("scope", SCOPES),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &state),
        ])
    );
    open_browser(&url);
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    let code = loop {
        if std::time::Instant::now() > deadline {
            bail!("se terminó el tiempo para iniciar sesión en Kick");
        }
        let (mut s, _) = match listener.accept() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        s.set_nonblocking(false)?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap_or(0);
        let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
        let path = line.split_whitespace().nth(1).unwrap_or("");
        if !path.starts_with("/callback") {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            continue;
        }
        let q = path.split('?').nth(1).unwrap_or("");
        let get = |k: &str| q.split('&').find_map(|kv| kv.strip_prefix(&format!("{k}="))).map(|v| v.replace('+', " ")).map(|v| urldec(&v));
        let ok = get("state").as_deref() == Some(state.as_str()) && get("code").is_some();
        let html = if ok {
            "<h2 style='font-family:sans-serif'>Listo: WALD quedó conectado a Kick. Ya podés cerrar esta pestaña.</h2>"
        } else {
            "<h2 style='font-family:sans-serif'>No se pudo conectar. Volvé a WALD y probá de nuevo.</h2>"
        };
        let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len()).as_bytes());
        if let Some(e) = get("error") {
            bail!("Kick no dio permiso: {e}");
        }
        if !ok {
            bail!("la respuesta de Kick no coincide (probá de nuevo)");
        }
        break get("code").unwrap();
    };
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id.trim()),
        ("client_secret", client_secret.trim()),
        ("redirect_uri", REDIRECT),
        ("code_verifier", &verifier),
        ("code", &code),
    ]);
    token_request(&body)
}

fn urldec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn token_request(body: &str) -> Result<Tokens> {
    let (code, data) = https("POST", "id.kick.com", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], body.as_bytes())?;
    let v: serde_json::Value = serde_json::from_slice(&data).unwrap_or_default();
    if code != 200 {
        bail!("Kick rechazó el permiso ({code}): {}", v["error_description"].as_str().or(v["message"].as_str()).unwrap_or("revisá el Client ID, el Secret y la dirección de retorno"));
    }
    Ok(Tokens {
        access: v["access_token"].as_str().context("Kick no devolvió el acceso")?.to_string(),
        refresh: v["refresh_token"].as_str().unwrap_or("").to_string(),
        expires: now() + v["expires_in"].as_u64().unwrap_or(3600),
    })
}

/// Renueva el acceso si vence en menos de 5 minutos. Devuelve si cambió.
pub fn ensure_fresh(client_id: &str, client_secret: &str, t: &mut Tokens) -> Result<bool> {
    if t.access.is_empty() {
        bail!("WALD no está conectado a Kick");
    }
    if t.expires > now() + 300 {
        return Ok(false);
    }
    if t.refresh.is_empty() {
        bail!("el permiso de Kick venció: conectá de nuevo");
    }
    let body = form(&[("grant_type", "refresh_token"), ("client_id", client_id.trim()), ("client_secret", client_secret.trim()), ("refresh_token", &t.refresh)]);
    *t = token_request(&body).context("no se pudo renovar el permiso de Kick: conectá de nuevo")?;
    Ok(true)
}

pub fn get_channel(t: &Tokens) -> Result<Channel> {
    let auth = format!("Bearer {}", t.access);
    let (code, data) = https("GET", "api.kick.com", "/public/v1/channels", &[("Authorization", &auth)], b"")?;
    if code != 200 {
        bail!("Kick respondió {code} al leer tu canal");
    }
    let v: serde_json::Value = serde_json::from_slice(&data).context("respuesta de Kick ilegible")?;
    let c = &v["data"][0];
    // Ojo: «stream» también trae la clave de transmisión; no se lee ni se guarda.
    let live = c["stream"]["is_live"].as_bool().unwrap_or(false);
    Ok(Channel {
        slug: c["slug"].as_str().unwrap_or("").to_string(),
        title: c["stream_title"].as_str().unwrap_or("").to_string(),
        category: c["category"]["name"].as_str().unwrap_or("").to_string(),
        category_id: c["category"]["id"].as_u64().unwrap_or(0),
        live,
        viewers: if live { c["stream"]["viewer_count"].as_u64() } else { None },
    })
}

/// Busca categorías (juegos) por nombre. Usa la búsqueda libre (v1); si Kick ya no la
/// atiende, prueba la v2, que solo encuentra el nombre exacto.
pub fn search_categories(t: &Tokens, query: &str) -> Result<Vec<Category>> {
    let q = query.trim();
    if q.chars().count() < 2 {
        return Ok(Vec::new());
    }
    let auth = format!("Bearer {}", t.access);
    let parse = |data: &[u8]| -> Vec<Category> {
        let v: serde_json::Value = serde_json::from_slice(data).unwrap_or_default();
        v["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| Some(Category { id: c["id"].as_u64()?, name: c["name"].as_str()?.to_string() }))
                    .take(30)
                    .collect()
            })
            .unwrap_or_default()
    };
    let (code, data) = https("GET", "api.kick.com", &format!("/public/v1/categories?q={}&page=1", urlenc(q)), &[("Authorization", &auth)], b"")?;
    if code == 200 {
        return Ok(parse(&data));
    }
    let (code2, data2) = https("GET", "api.kick.com", &format!("/public/v2/categories?name={}&limit=25", urlenc(q)), &[("Authorization", &auth)], b"")?;
    if code2 == 200 {
        return Ok(parse(&data2));
    }
    bail!("Kick respondió {code} al buscar categorías")
}

pub fn set_category(t: &Tokens, id: u64) -> Result<()> {
    let auth = format!("Bearer {}", t.access);
    let body = serde_json::json!({ "category_id": id }).to_string();
    let (code, data) = https("PATCH", "api.kick.com", "/public/v1/channels", &[("Authorization", &auth), ("Content-Type", "application/json")], body.as_bytes())?;
    if !(200..300).contains(&code) {
        let v: serde_json::Value = serde_json::from_slice(&data).unwrap_or_default();
        bail!("Kick no aceptó la categoría ({code}): {}", v["message"].as_str().unwrap_or(""));
    }
    Ok(())
}

pub fn set_title(t: &Tokens, title: &str) -> Result<()> {
    let title = title.trim();
    if title.is_empty() {
        bail!("el título está vacío");
    }
    let auth = format!("Bearer {}", t.access);
    let body = serde_json::json!({ "stream_title": title }).to_string();
    let (code, data) = https("PATCH", "api.kick.com", "/public/v1/channels", &[("Authorization", &auth), ("Content-Type", "application/json")], body.as_bytes())?;
    if !(200..300).contains(&code) {
        let v: serde_json::Value = serde_json::from_slice(&data).unwrap_or_default();
        bail!("Kick no aceptó el título ({code}): {}", v["message"].as_str().unwrap_or(""));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce() {
        // Ejemplo del RFC 7636 (apéndice B).
        let c = b64url(&sha256(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
        assert_eq!(c, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(urlenc("a b:c"), "a%20b%3Ac");
        assert_eq!(urldec("hola%20mundo"), "hola mundo");
        assert_eq!(random(64).len(), 64);
    }
}
