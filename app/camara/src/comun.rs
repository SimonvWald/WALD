//! Lo que comparten WALD (escribe la imagen) y la cámara virtual (la lee desde Discord, Zoom…): un
//! pedazo de memoria con los últimos tres cuadros en NV12. No sale de la PC ni pasa por el disco.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemInformation::GetTickCount64;

pub const W: usize = 1280;
pub const H: usize = 720;
pub const FPS: i64 = 30;
/// Un cuadro NV12.
pub const FRAME: usize = W * H * 3 / 2;
const SLOTS: usize = 3;

#[repr(C)]
struct Head {
    /// Cuál de los tres cuadros es el más nuevo, más uno (0 = todavía ninguno, como nace la memoria).
    latest: AtomicU32,
    /// Cuántos cuadros se escribieron: la cámara lo mira para mandar cada uno apenas llega.
    count: AtomicU32,
    /// Última señal de vida de cada lado, en milisegundos desde que se prendió la PC.
    writer: AtomicU64,
    reader: AtomicU64,
    _rest: [u8; 40],
}

pub struct Shared {
    map: HANDLE,
    base: *mut u8,
}
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

fn tick() -> u64 {
    unsafe { GetTickCount64() }
}

impl Shared {
    /// Abre la memoria compartida, o la crea si el otro lado todavía no la abrió.
    pub fn open() -> windows::core::Result<Self> {
        Self::named("Local\\WALD-camara-1")
    }

    pub fn named(name: &str) -> windows::core::Result<Self> {
        unsafe {
            let size = std::mem::size_of::<Head>() + SLOTS * FRAME;
            let map = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, size as u32, &HSTRING::from(name))?;
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, size);
            if view.Value.is_null() {
                let e = windows::core::Error::from_win32();
                let _ = CloseHandle(map);
                return Err(e);
            }
            Ok(Self { map, base: view.Value as *mut u8 })
        }
    }

    fn head(&self) -> &Head {
        unsafe { &*(self.base as *const Head) }
    }

    fn slot(&self, i: usize) -> *mut u8 {
        unsafe { self.base.add(std::mem::size_of::<Head>() + i * FRAME) }
    }

    /// Lado de WALD: escribe un cuadro con `fill` y lo publica.
    #[allow(dead_code)]
    pub fn write(&self, fill: impl FnOnce(&mut [u8])) {
        let h = self.head();
        let i = h.latest.load(Ordering::Acquire) as usize % SLOTS;
        fill(unsafe { std::slice::from_raw_parts_mut(self.slot(i), FRAME) });
        h.latest.store(i as u32 + 1, Ordering::Release);
        h.writer.store(tick(), Ordering::Release);
        h.count.fetch_add(1, Ordering::AcqRel);
    }

    /// Cuántos cuadros se escribieron hasta ahora.
    #[allow(dead_code)]
    pub fn count(&self) -> u32 {
        self.head().count.load(Ordering::Acquire)
    }

    /// Lado de WALD: la imagen no cambió, pero sigue siendo la actual.
    #[allow(dead_code)]
    pub fn beat(&self) {
        self.head().writer.store(tick(), Ordering::Release);
    }

    /// Lado de WALD: hay algún programa mirando la cámara.
    #[allow(dead_code)]
    pub fn watched(&self) -> bool {
        let seen = self.head().reader.load(Ordering::Acquire);
        seen != 0 && tick().saturating_sub(seen) < 2000
    }

    /// Lado de WALD: la cámara se apagó; los programas vuelven al cartel enseguida.
    #[allow(dead_code)]
    pub fn off(&self) {
        self.head().writer.store(0, Ordering::Release);
    }

    /// Lado de la cámara: avisa que está mirando y copia el último cuadro, si WALD está mandando.
    #[allow(dead_code)]
    pub fn read(&self, out: &mut [u8]) -> bool {
        let h = self.head();
        h.reader.store(tick(), Ordering::Release);
        let n = h.latest.load(Ordering::Acquire);
        if n == 0 || tick().saturating_sub(h.writer.load(Ordering::Acquire)) > 1500 || out.len() < FRAME {
            return false;
        }
        unsafe { std::ptr::copy_nonoverlapping(self.slot((n as usize - 1) % SLOTS), out.as_mut_ptr(), FRAME) };
        true
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.base as *mut _ });
            let _ = CloseHandle(self.map);
        }
    }
}
