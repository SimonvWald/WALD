//! Si WALD se cierra solo, deja anotado el motivo en `vivo-fallas.log` (el registro común se pisa al volver a abrirlo).
//! Solo escribe en la PC: no manda nada a ningún lado.
use crate::config;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, HMODULE};
use windows::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentThreadId;

/// Pasado este tamaño, el archivo empieza de nuevo.
const MAX: u64 = 64 << 10;

/// Se abre antes de que pase algo: con el programa roto ya no se puede contar con nada.
static FILE: OnceLock<std::fs::File> = OnceLock::new();
/// Al cerrar por un error interno, Windows avisa después otra vez: se anota solo el motivo real.
static DONE: AtomicBool = AtomicBool::new(false);
static MAIN: AtomicU32 = AtomicU32::new(0);
static SEEN: AtomicU32 = AtomicU32::new(0);

/// Texto armado sin pedir memoria.
struct Line {
    buf: [u8; 700],
    len: usize,
}

impl Write for Line {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = b.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&b[..n]);
        self.len += n;
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn note(what: std::fmt::Arguments) {
    let Some(mut f) = FILE.get() else { return };
    let t = unsafe { GetLocalTime() };
    let mut l = Line { buf: [0; 700], len: 0 };
    let _ = write!(l, "{:02}/{:02}/{} {:02}:{:02}:{:02} WALD {}: {what}", t.wDay, t.wMonth, t.wYear, t.wHour, t.wMinute, t.wSecond, env!("CARGO_PKG_VERSION"));
    let _ = f.write_all(&l.buf[..l.len]);
    let _ = f.write_all(b"\r\n");
}

/// Falla fuera del código de WALD (por ejemplo, en el controlador de la placa): en qué archivo y dónde.
unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    if !DONE.swap(true, Ordering::SeqCst) {
        fault(info, "se cerró por el error");
    }
    0 // que Windows siga con lo suyo
}

unsafe fn fault(info: *const EXCEPTION_POINTERS, what: &str) {
    if let Some(rec) = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
        let at = rec.ExceptionAddress as usize;
        let mut module = HMODULE::default();
        let mut path = [0u16; 260];
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        let n = match GetModuleHandleExW(flags, PCWSTR(at as *const u16), &mut module) {
            Ok(()) => GetModuleFileNameW(module, &mut path) as usize,
            Err(_) => 0,
        };
        // Solo el nombre del archivo: la carpeta puede tener el nombre de la persona.
        let name = path[..n].rsplit(|c| *c == b'\\' as u16).next().unwrap_or_default();
        let mut ascii = [b'?'; 64];
        let len = name.len().min(ascii.len());
        for (a, c) in ascii.iter_mut().zip(name) {
            *a = if (32..127).contains(c) { *c as u8 } else { b'?' };
        }
        let name = std::str::from_utf8(&ascii[..len]).unwrap_or("?");
        note(format_args!("{what} {:#010x} en {} +{:#x}", rec.ExceptionCode.0, if len == 0 { "?" } else { name }, at.wrapping_sub(module.0 as usize)));
    }
}

/// En el hilo principal el aviso de arriba no llega (lo tapa el arranque de C), así que se anota apenas pasa.
/// Otro programa metido en WALD puede atajar su propia falla: por eso solo cuenta los errores de memoria y con tope.
unsafe extern "system" fn on_first(info: *mut EXCEPTION_POINTERS) -> i32 {
    let code = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()).map_or(0, |r| r.ExceptionCode.0);
    if code == EXCEPTION_ACCESS_VIOLATION.0 && GetCurrentThreadId() == MAIN.load(Ordering::Relaxed) && SEEN.fetch_add(1, Ordering::Relaxed) < 3 {
        fault(info, "error de memoria en el hilo principal:");
    }
    0
}

pub fn watch() {
    let path = config::app_dir().join("vivo-fallas.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX) {
        let _ = std::fs::remove_file(&path);
    }
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    let _ = FILE.set(f);
    std::panic::set_hook(Box::new(|p| {
        let text = p.payload().downcast_ref::<&str>().copied().or_else(|| p.payload().downcast_ref::<String>().map(|s| s.as_str())).unwrap_or("?");
        if DONE.swap(true, Ordering::SeqCst) {
            return;
        }
        let at = p.location().map(|l| (l.file().rsplit(['/', '\\']).next().unwrap_or_default(), l.line())).unwrap_or_default();
        let thread = std::thread::current();
        note(format_args!("se cerró por un error interno en {}:{} (hilo {}): {text}", at.0, at.1, thread.name().unwrap_or("?")));
    }));
    unsafe {
        SetUnhandledExceptionFilter(Some(on_exception));
        MAIN.store(GetCurrentThreadId(), Ordering::Relaxed);
        AddVectoredExceptionHandler(0, Some(on_first));
    }
    // Para probar que quede anotado.
    match std::env::var("WALD_PRUEBA_FALLA").as_deref() {
        Ok("panico") => panic!("falla de prueba"),
        Ok("hilo") => drop(std::thread::spawn(|| unsafe { std::ptr::null_mut::<u32>().write_volatile(1) }).join()),
        Ok("memoria") => unsafe { std::ptr::null_mut::<u32>().write_volatile(1) },
        _ => {}
    }
}
