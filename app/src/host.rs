//! Ventana de Win32 que dibuja la interfaz de egui con Direct3D 11 (la misma GPU que el video).
//! Traduce mouse, teclado y portapapeles de Windows a eventos de egui.

use crate::gfx;
use anyhow::{Context, Result};
use egui::epaint::{ImageData, Primitive};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, TextureId};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Lo que la interfaz tiene que implementar.
pub trait App {
    fn ui(&mut self, ctx: &egui::Context, host: &mut HostInfo);
    /// La ventana se está cerrando: devolver false para cancelar.
    fn on_close(&mut self) -> bool;
    /// Se apaga la PC o se cierra la sesión: guardar lo que falte, sin preguntar nada.
    fn on_end_session(&mut self) {}
    /// La ventana no se ve (minimizada o tapada por un juego): lo que tiene que seguir andando
    /// igual (atajos, escena automática, avisos), sin armar ni dibujar la interfaz.
    fn idle(&mut self, _ctx: &egui::Context, _host: &mut HostInfo) {}
    /// Cambia cuando la vista previa tiene algo nuevo: si no cambió, no se vuelve a pintar.
    fn canvas_version(&self) -> u64 {
        0
    }
}

/// Datos de la ventana que la interfaz puede usar.
pub struct HostInfo {
    pub hwnd: HWND,
    /// Textura (SRV) a mostrar como `TextureId::User(1)`, con su tamaño.
    pub preview: Option<(ID3D11ShaderResourceView, u32, u32)>,
    /// Vista previa vertical, como `TextureId::User(2)`.
    pub vpreview: Option<ID3D11ShaderResourceView>,
    /// La preparación del modo estudio, horizontal y vertical, como `TextureId::User(3)` y `User(4)`.
    pub prep: [Option<ID3D11ShaderResourceView>; 2],
    pub close: bool,
    /// Cada cuántos ms se redibuja sin que haya movimiento del usuario.
    pub frame_ms: u64,
    /// Color de fondo (premultiplicado). Con vidrio, un alfa bajo deja ver el acrílico de Windows.
    pub clear: [f32; 4],
    /// La ventana tiene fondo de vidrio (acrílico de Windows 11).
    pub glass: bool,
    /// La ventana no se ve: minimizada, o tapada entera por el programa que está adelante.
    pub hidden: bool,
    /// Atajos de teclado globales que se apretaron (su número de registro).
    pub hotkeys: Vec<i32>,
    /// Se está eligiendo un atajo: las teclas no van a la interfaz, la última queda en `captured`.
    pub capture: bool,
    pub captured: Option<(Modifiers, u32)>,
}

struct Painter {
    /// Composición de DirectComposition (para el vidrio); se mantiene viva con la ventana.
    _dcomp: Option<(windows::Win32::Graphics::DirectComposition::IDCompositionDevice, windows::Win32::Graphics::DirectComposition::IDCompositionTarget, windows::Win32::Graphics::DirectComposition::IDCompositionVisual)>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    vb: Option<(ID3D11Buffer, usize)>,
    ib: Option<(ID3D11Buffer, usize)>,
    textures: HashMap<TextureId, (ID3D11Texture2D, ID3D11ShaderResourceView, [usize; 2])>,
    size: (u32, u32),
}

impl Painter {
    fn new(device: &ID3D11Device, hwnd: HWND, glass: bool) -> Result<Self> {
        unsafe {
            let context = device.GetImmediateContext()?;
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let (w, h) = ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let (swap, dcomp) = match glass.then(|| Self::composition(device, &factory, hwnd, &desc)) {
                Some(Ok((s, d))) => (s, Some(d)),
                other => {
                    if let Some(Err(e)) = other {
                        log::warn!("sin vidrio: {e:#}");
                    }
                    (factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None)?, None)
                }
            };
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

            let elems = [
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: s!("POSITION"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 0,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: s!("TEXCOORD"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 8,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: s!("COLOR"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    InputSlot: 0,
                    AlignedByteOffset: 16,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
            ];
            let mut layout = None;
            device.CreateInputLayout(&elems, gfx::UI_VS, Some(&mut layout))?;

            let cbd = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut cb = None;
            device.CreateBuffer(&cbd, None, Some(&mut cb))?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sd, Some(&mut sampler))?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device.CreateBlendState(&bd, Some(&mut blend))?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                ScissorEnable: true.into(),
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device.CreateRasterizerState(&rd, Some(&mut raster))?;
            Ok(Self {
                _dcomp: dcomp,
                device: device.clone(),
                context,
                swap,
                rtv: None,
                vs: gfx::vertex_shader(device, gfx::UI_VS)?,
                ps: gfx::pixel_shader(device, gfx::UI_PS)?,
                layout: layout.unwrap(),
                cb: cb.unwrap(),
                sampler: sampler.unwrap(),
                blend: blend.unwrap(),
                raster: raster.unwrap(),
                vb: None,
                ib: None,
                textures: HashMap::new(),
                size: (w, h),
            })
        }
    }

    /// Cadena de intercambio con transparencia, mostrada con DirectComposition: así lo que la
    /// interfaz deja transparente muestra el fondo acrílico que pinta Windows.
    #[allow(clippy::type_complexity)]
    unsafe fn composition(
        device: &ID3D11Device,
        factory: &IDXGIFactory2,
        hwnd: HWND,
        desc: &DXGI_SWAP_CHAIN_DESC1,
    ) -> Result<(IDXGISwapChain1, (windows::Win32::Graphics::DirectComposition::IDCompositionDevice, windows::Win32::Graphics::DirectComposition::IDCompositionTarget, windows::Win32::Graphics::DirectComposition::IDCompositionVisual))> {
        use windows::Win32::Graphics::DirectComposition::*;
        let mut d = *desc;
        d.AlphaMode = DXGI_ALPHA_MODE_PREMULTIPLIED;
        d.Scaling = DXGI_SCALING_STRETCH;
        let swap = factory.CreateSwapChainForComposition(device, &d, None)?;
        let dxgi: IDXGIDevice = device.cast()?;
        let dc: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
        let target = dc.CreateTargetForHwnd(hwnd, true)?;
        let visual = dc.CreateVisual()?;
        visual.SetContent(&swap)?;
        target.SetRoot(&visual)?;
        dc.Commit()?;
        Ok((swap, (dc, target, visual)))
    }

    fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w, h) == self.size {
            return;
        }
        self.rtv = None;
        unsafe {
            if self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0)).is_ok() {
                self.size = (w, h);
            }
        }
    }

    fn set_texture(&mut self, id: TextureId, delta: &egui::epaint::ImageDelta) -> Result<()> {
        let (w, h, pixels): (usize, usize, Vec<egui::Color32>) = match &delta.image {
            ImageData::Color(img) => (img.size[0], img.size[1], img.pixels.clone()),
            ImageData::Font(img) => (img.size[0], img.size[1], img.srgba_pixels(None).collect()),
        };
        if w == 0 || h == 0 {
            return Ok(());
        }
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(pixels.as_ptr() as *const u8, pixels.len() * 4) };
        let _lock = gfx::GpuLock::new(&self.device);
        match delta.pos {
            Some([x, y]) => {
                if let Some((tex, _, _)) = self.textures.get(&id) {
                    let b = D3D11_BOX { left: x as u32, top: y as u32, front: 0, right: (x + w) as u32, bottom: (y + h) as u32, back: 1 };
                    unsafe { self.context.UpdateSubresource(tex, 0, Some(&b), bytes.as_ptr() as *const _, (w * 4) as u32, 0) };
                }
            }
            None => {
                let tex = gfx::texture(
                    &self.device,
                    w as u32,
                    h as u32,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    D3D11_BIND_SHADER_RESOURCE,
                    Some((bytes, (w * 4) as u32)),
                )?;
                let srv = gfx::srv(&self.device, &tex)?;
                self.textures.insert(id, (tex, srv, [w, h]));
            }
        }
        Ok(())
    }

    fn buffer(device: &ID3D11Device, slot: &mut Option<(ID3D11Buffer, usize)>, bytes: usize, bind: D3D11_BIND_FLAG) -> Result<ID3D11Buffer> {
        if slot.as_ref().map_or(true, |(_, cap)| *cap < bytes) {
            let cap = bytes.next_power_of_two().max(65536);
            let d = D3D11_BUFFER_DESC {
                ByteWidth: cap as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: bind.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut b = None;
            unsafe { device.CreateBuffer(&d, None, Some(&mut b))? };
            *slot = Some((b.unwrap(), cap));
        }
        Ok(slot.as_ref().unwrap().0.clone())
    }

    fn paint(&mut self, prims: &[egui::ClippedPrimitive], ppp: f32, views: &[Option<ID3D11ShaderResourceView>; 4], clear: [f32; 4]) -> Result<()> {
        let lock = gfx::GpuLock::new(&self.device);
        unsafe {
            if self.rtv.is_none() {
                let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                self.rtv = Some(gfx::rtv(&self.device, &back)?);
            }
            let rtv = self.rtv.clone().unwrap();
            let ctx = &self.context;
            ctx.ClearRenderTargetView(&rtv, &clear);

            let meshes: Vec<(&egui::Rect, &egui::Mesh)> = prims
                .iter()
                .filter_map(|p| match &p.primitive {
                    Primitive::Mesh(m) if !m.indices.is_empty() => Some((&p.clip_rect, m)),
                    _ => None,
                })
                .collect();
            let nv: usize = meshes.iter().map(|(_, m)| m.vertices.len()).sum();
            let ni: usize = meshes.iter().map(|(_, m)| m.indices.len()).sum();
            if nv > 0 {
                let vb = Self::buffer(&self.device, &mut self.vb, nv * 20, D3D11_BIND_VERTEX_BUFFER)?;
                let ib = Self::buffer(&self.device, &mut self.ib, ni * 4, D3D11_BIND_INDEX_BUFFER)?;
                let mut mv = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mv))?;
                let mut mi = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&ib, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mi))?;
                let (mut vo, mut io) = (0usize, 0usize);
                for (_, m) in &meshes {
                    std::ptr::copy_nonoverlapping(m.vertices.as_ptr() as *const u8, (mv.pData as *mut u8).add(vo * 20), m.vertices.len() * 20);
                    std::ptr::copy_nonoverlapping(m.indices.as_ptr(), (mi.pData as *mut u32).add(io), m.indices.len());
                    vo += m.vertices.len();
                    io += m.indices.len();
                }
                ctx.Unmap(&vb, 0);
                ctx.Unmap(&ib, 0);

                let (w, h) = (self.size.0 as f32, self.size.1 as f32);
                ctx.IASetInputLayout(&self.layout);
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.IASetVertexBuffers(0, 1, Some(&Some(vb.clone())), Some(&20), Some(&0));
                ctx.IASetIndexBuffer(&ib, DXGI_FORMAT_R32_UINT, 0);
                ctx.VSSetShader(&self.vs, None);
                ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
                ctx.PSSetShader(&self.ps, None);
                ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
                ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                ctx.RSSetState(&self.raster);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w, Height: h, MinDepth: 0.0, MaxDepth: 1.0 }]));
                ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
                ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);

                let (mut vo, mut io) = (0i32, 0u32);
                let mut last_opaque = -1.0f32;
                for (clip, m) in &meshes {
                    let srv = match m.texture_id {
                        TextureId::User(n) => views.get((n as usize).wrapping_sub(1)).cloned().flatten(),
                        id => self.textures.get(&id).map(|t| t.1.clone()),
                    };
                    let opaque = if matches!(m.texture_id, TextureId::User(_)) { 1.0 } else { 0.0 };
                    if opaque != last_opaque {
                        let cb = [w / ppp, h / ppp, opaque, 0.0];
                        ctx.UpdateSubresource(&self.cb, 0, None, cb.as_ptr() as *const _, 0, 0);
                        last_opaque = opaque;
                    }
                    let r = RECT {
                        left: (clip.min.x * ppp).round().max(0.0) as i32,
                        top: (clip.min.y * ppp).round().max(0.0) as i32,
                        right: (clip.max.x * ppp).round().min(w) as i32,
                        bottom: (clip.max.y * ppp).round().min(h) as i32,
                    };
                    if let Some(srv) = srv {
                        if r.right > r.left && r.bottom > r.top {
                            ctx.RSSetScissorRects(Some(&[r]));
                            ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
                            ctx.DrawIndexed(m.indices.len() as u32, io, vo);
                        }
                    }
                    vo += m.vertices.len() as i32;
                    io += m.indices.len() as u32;
                }
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(None, None);
            }
            drop(lock);
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

// ---------- Portapapeles y diálogos ----------

pub fn clipboard_get() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let mut out = None;
        if let Ok(h) = GetClipboardData(13) {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

pub fn clipboard_set(text: &str) {
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(13, HANDLE(g.0));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Diálogo de Windows para elegir una imagen.
pub fn pick_image(owner: HWND) -> Option<String> {
    pick_file(owner, "Imágenes", "*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp")
}

/// Diálogo de Windows para elegir un archivo de cierto tipo (por ejemplo «*.mp3;*.wav»).
pub fn pick_file(owner: HWND, kind: &str, patterns: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = format!("{kind}\0{patterns}\0Todos los archivos\0*.*\0\0").encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe {
        if GetOpenFileNameW(&mut ofn).as_bool() {
            let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
            Some(String::from_utf16_lossy(&buf[..n]))
        } else {
            None
        }
    }
}

/// Diálogo de Windows para elegir una carpeta.
pub fn pick_folder(owner: HWND, start: &str) -> Option<String> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        if !start.is_empty() {
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&windows::core::HSTRING::from(start), None) {
                let _ = dlg.SetFolder(&item);
            }
        }
        dlg.Show(owner).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Diálogo de Windows «Guardar como», con un nombre propuesto.
pub fn pick_save(owner: HWND, kind: &str, patterns: &str, suggested: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    for (i, c) in suggested.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = format!("{kind}\0{patterns}\0\0").encode_utf16().collect();
    let ext: Vec<u16> = "json\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
            Some(String::from_utf16_lossy(&buf[..n]))
        } else {
            None
        }
    }
}

// ---------- Ventana ----------

struct Host<A: App> {
    app: A,
    ctx: egui::Context,
    painter: Painter,
    info: HostInfo,
    events: Vec<Event>,
    pointer: Option<Pos2>,
    ppp: f32,
    in_frame: bool,
    last_frame: Instant,
    input_pending: bool,
    /// Última interfaz armada: entre una corrida de la interfaz y otra se vuelve a dibujar
    /// así, con la vista previa nueva, sin recalcular todo.
    cached: Vec<egui::ClippedPrimitive>,
    cached_ppp: f32,
    last_ui: Instant,
    animating: bool,
    cursor: egui::CursorIcon,
    tracking: bool,
    start: Instant,
    high_surrogate: Option<u16>,
    minimized: bool,
    /// Cada cuántos ms despierta la ventana ahora.
    timer_ms: u32,
    /// Versión de la vista previa que ya está pintada.
    painted: u64,
}

/// Con la ventana en uso el reloj va rápido, para responder al mouse enseguida.
const TIMER_FAST: u32 = 10;

/// La ventana de adelante tapa por completo a esta (por ejemplo, un juego a pantalla completa).
/// Ante la duda (ventanas transparentes, WALD siempre visible) dice que no.
fn covered(hwnd: HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() || front == hwnd || !IsWindowVisible(front).as_bool() || IsIconic(front).as_bool() {
            return false;
        }
        let style = |w: HWND| GetWindowLongPtrW(w, GWL_EXSTYLE) as u32;
        let see_through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOREDIRECTIONBITMAP.0;
        if style(hwnd) & WS_EX_TOPMOST.0 != 0 || style(front) & see_through != 0 {
            return false;
        }
        let bounds = |w: HWND| {
            let mut r = RECT::default();
            let ok = DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_ok();
            (ok && r.right > r.left && r.bottom > r.top).then_some(r)
        };
        let (Some(me), Some(f)) = (bounds(hwnd), bounds(front)) else { return false };
        if f.left > me.left || f.top > me.top || f.right < me.right || f.bottom < me.bottom {
            return false;
        }
        // El escritorio también puede estar «adelante» aunque quede debajo de todo: se mira el orden real.
        let mut w = hwnd;
        for _ in 0..1000 {
            match GetWindow(w, GW_HWNDPREV) {
                Ok(p) if p == front => return true,
                Ok(p) if !p.is_invalid() => w = p,
                _ => return false,
            }
        }
        false
    }
}

fn modifiers() -> Modifiers {
    unsafe {
        let down = |vk: VIRTUAL_KEY| GetKeyState(vk.0 as i32) < 0;
        let ctrl = down(VK_CONTROL);
        Modifiers { alt: down(VK_MENU), ctrl, shift: down(VK_SHIFT), mac_cmd: false, command: ctrl }
    }
}

fn key_of(vk: u16) -> Option<Key> {
    Some(match VIRTUAL_KEY(vk) {
        VK_BACK => Key::Backspace,
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_SPACE => Key::Space,
        VK_LEFT => Key::ArrowLeft,
        VK_RIGHT => Key::ArrowRight,
        VK_UP => Key::ArrowUp,
        VK_DOWN => Key::ArrowDown,
        VK_DELETE => Key::Delete,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_F2 => Key::F2,
        _ => match vk as u8 {
            b'A' => Key::A,
            b'C' => Key::C,
            b'V' => Key::V,
            b'X' => Key::X,
            b'Y' => Key::Y,
            b'Z' => Key::Z,
            _ => return None,
        },
    })
}

impl<A: App> Host<A> {
    fn pos(&self, lp: LPARAM) -> Pos2 {
        let x = (lp.0 & 0xffff) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32;
        Pos2::new(x / self.ppp, y / self.ppp)
    }

    /// Vuelve a dibujar la última interfaz con la vista previa al día.
    fn repaint_cached(&mut self) {
        if self.in_frame || self.info.hidden {
            return;
        }
        self.painted = self.app.canvas_version();
        let views = self.info.views();
        let clear = if self.info.glass { self.info.clear } else { [self.info.clear[0], self.info.clear[1], self.info.clear[2], 1.0] };
        let prims = std::mem::take(&mut self.cached);
        if let Err(e) = self.painter.paint(&prims, self.cached_ppp, &views, clear) {
            log::warn!("no se pudo dibujar la interfaz: {e}");
            self.painter.rtv = None;
        }
        self.cached = prims;
        self.last_frame = Instant::now();
    }

    fn set_timer(&mut self, ms: u32) {
        if ms != self.timer_ms {
            self.timer_ms = ms;
            unsafe { SetTimer(self.info.hwnd, 1, ms, None) };
        }
    }

    /// La ventana no se ve: corre solo lo que tiene que seguir andando.
    fn idle(&mut self) {
        self.in_frame = true;
        let Self { app, info, ctx, .. } = self;
        app.idle(ctx, info);
        self.last_ui = Instant::now();
        self.last_frame = Instant::now();
        self.input_pending = false;
        self.in_frame = false;
    }

    fn frame(&mut self) {
        if self.in_frame {
            return;
        }
        if self.info.hidden {
            return self.idle();
        }
        self.in_frame = true;
        let (w, h) = self.painter.size;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32 / self.ppp, h as f32 / self.ppp))),
            time: Some(self.start.elapsed().as_secs_f64()),
            modifiers: modifiers(),
            events: std::mem::take(&mut self.events),
            focused: true,
            ..Default::default()
        };
        if let Some(vp) = raw.viewports.get_mut(&egui::ViewportId::ROOT) {
            vp.native_pixels_per_point = Some(self.ppp);
        }
        let Self { app, info, ctx, .. } = self;
        let out = ctx.run(raw, |c| app.ui(c, info));
        for (id, delta) in &out.textures_delta.set {
            if let Err(e) = self.painter.set_texture(*id, delta) {
                log::warn!("textura de la interfaz: {e}");
            }
        }
        for c in &out.platform_output.commands {
            match c {
                egui::OutputCommand::CopyText(t) => clipboard_set(t),
                egui::OutputCommand::OpenUrl(url) if url.url.starts_with("https://") => {
                    let u: Vec<u16> = url.url.encode_utf16().chain(Some(0)).collect();
                    unsafe {
                        windows::Win32::UI::Shell::ShellExecuteW(None, w!("open"), PCWSTR(u.as_ptr()), None, None, SW_SHOWNORMAL);
                    }
                }
                _ => {}
            }
        }
        self.cursor = out.platform_output.cursor_icon;
        self.animating = out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.repaint_delay.is_zero());
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        self.painted = self.app.canvas_version();
        let views = self.info.views();
        let clear = if self.info.glass { self.info.clear } else { [self.info.clear[0], self.info.clear[1], self.info.clear[2], 1.0] };
        if let Err(e) = self.painter.paint(&prims, out.pixels_per_point, &views, clear) {
            log::warn!("no se pudo dibujar la interfaz: {e}");
            self.painter.rtv = None;
        }
        for id in &out.textures_delta.free {
            self.painter.textures.remove(id);
        }
        self.cached = prims;
        self.cached_ppp = out.pixels_per_point;
        self.last_ui = Instant::now();
        self.last_frame = Instant::now();
        self.input_pending = false;
        self.in_frame = false;
        if self.info.close {
            self.info.close = false;
            unsafe {
                let _ = PostMessageW(self.info.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let button = |m: u32| match m {
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => Some(PointerButton::Primary),
            WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK => Some(PointerButton::Secondary),
            WM_MBUTTONDOWN | WM_MBUTTONUP => Some(PointerButton::Middle),
            _ => None,
        };
        match msg {
            WM_MOUSEMOVE => {
                let p = self.pos(lp);
                self.pointer = Some(p);
                self.events.push(Event::PointerMoved(p));
                if !self.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                    self.tracking = true;
                }
            }
            0x02A3 => {
                // WM_MOUSELEAVE
                if std::env::var_os("WALD_PRUEBA_MOUSE").is_some() {
                    return Some(LRESULT(0)); // pruebas con el mouse simulado: el de verdad está en otro lado
                }
                self.tracking = false;
                self.pointer = None;
                self.events.push(Event::PointerGone);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK => {
                unsafe { SetCapture(hwnd) };
                let pos = self.pos(lp);
                self.events.push(Event::PointerButton { pos, button: button(msg)?, pressed: true, modifiers: modifiers() });
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                unsafe {
                    let _ = ReleaseCapture();
                }
                let pos = self.pos(lp);
                self.events.push(Event::PointerButton { pos, button: button(msg)?, pressed: false, modifiers: modifiers() });
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let d = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                let delta = if msg == WM_MOUSEWHEEL { egui::vec2(0.0, d) } else { egui::vec2(-d, 0.0) };
                self.events.push(Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, modifiers: modifiers() });
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR if self.info.capture => {
                let first = (lp.0 >> 30) & 1 == 0;
                if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && first && !is_modifier(VIRTUAL_KEY(wp.0 as u16)) {
                    self.info.captured = Some((modifiers(), wp.0 as u32));
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                let m = modifiers();
                if let Some(key) = key_of(wp.0 as u16) {
                    if pressed && m.ctrl {
                        match key {
                            Key::C => self.events.push(Event::Copy),
                            Key::X => self.events.push(Event::Cut),
                            Key::V => {
                                if let Some(t) = clipboard_get() {
                                    self.events.push(Event::Paste(t.replace("\r\n", "\n")));
                                }
                            }
                            _ => {}
                        }
                    }
                    let repeat = pressed && (lp.0 >> 30) & 1 == 1;
                    self.events.push(Event::Key { key, physical_key: None, pressed, repeat, modifiers: m });
                }
                if msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP {
                    return None;
                }
            }
            WM_CHAR => {
                let c = wp.0 as u16;
                let ch = if (0xD800..0xDC00).contains(&c) {
                    self.high_surrogate = Some(c);
                    None
                } else if (0xDC00..0xE000).contains(&c) {
                    self.high_surrogate.take().and_then(|h| char::decode_utf16([h, c]).next()?.ok())
                } else {
                    char::from_u32(c as u32)
                };
                if let Some(ch) = ch {
                    // Alt Gr es Ctrl+Alt: con él se escriben «@», «#» y otros.
                    let m = modifiers();
                    if !ch.is_control() && (!m.ctrl || m.alt) {
                        self.events.push(Event::Text(ch.to_string()));
                    }
                }
            }
            WM_SETCURSOR => {
                if (lp.0 & 0xffff) as u32 == HTCLIENT {
                    let id = match self.cursor {
                        egui::CursorIcon::PointingHand => IDC_HAND,
                        egui::CursorIcon::Text => IDC_IBEAM,
                        egui::CursorIcon::ResizeHorizontal | egui::CursorIcon::ResizeColumn => IDC_SIZEWE,
                        egui::CursorIcon::ResizeVertical | egui::CursorIcon::ResizeRow => IDC_SIZENS,
                        egui::CursorIcon::ResizeNwSe => IDC_SIZENWSE,
                        egui::CursorIcon::ResizeNeSw => IDC_SIZENESW,
                        egui::CursorIcon::Move | egui::CursorIcon::Grab | egui::CursorIcon::Grabbing => IDC_SIZEALL,
                        egui::CursorIcon::NotAllowed => IDC_NO,
                        egui::CursorIcon::None => {
                            unsafe { SetCursor(None) };
                            return Some(LRESULT(1));
                        }
                        _ => IDC_ARROW,
                    };
                    unsafe {
                        if let Ok(c) = LoadCursorW(None, id) {
                            SetCursor(c);
                        }
                    }
                    return Some(LRESULT(1));
                }
                return None;
            }
            WM_SIZE => {
                self.minimized = wp.0 == SIZE_MINIMIZED as usize;
                self.info.hidden = self.minimized;
                self.set_timer(TIMER_FAST);
                let (w, h) = ((lp.0 & 0xffff) as u32, ((lp.0 >> 16) & 0xffff) as u32);
                self.painter.resize(w, h);
                self.frame();
                return Some(LRESULT(0));
            }
            WM_DPICHANGED => {
                self.ppp = (wp.0 & 0xffff) as f32 / 96.0;
                let r = unsafe { &*(lp.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                return Some(LRESULT(0));
            }
            WM_ACTIVATE => {
                self.set_timer(TIMER_FAST);
                return None;
            }
            WM_TIMER => {
                let focused = unsafe { GetForegroundWindow() } == hwnd;
                let slow = self.timer_ms > TIMER_FAST;
                // Con el reloj lento, cada aviso ya llega cuando toca (con unos ms de diferencia).
                let due = slow || self.last_frame.elapsed() >= Duration::from_millis(self.info.frame_ms);
                if due || focused {
                    let hidden = self.minimized || (!focused && covered(hwnd));
                    if hidden != self.info.hidden {
                        self.info.hidden = hidden;
                        self.frame();
                        return Some(LRESULT(0));
                    }
                }
                // La interfaz (botones, medidores, chat) se recalcula 10 veces por segundo si no
                // la estás tocando; la vista previa sigue a 30 cuadros con la interfaz ya armada.
                let ui_due = slow || self.animating || self.last_ui.elapsed() >= Duration::from_millis(self.info.frame_ms.max(100));
                if self.input_pending && self.last_frame.elapsed() >= Duration::from_millis(8) {
                    self.frame();
                } else if due {
                    if ui_due || self.cached.is_empty() {
                        self.frame();
                    } else if self.app.canvas_version() != self.painted {
                        self.repaint_cached();
                    } else {
                        self.last_frame = Instant::now();
                    }
                }
                // En segundo plano y sin el mouse encima, la ventana despierta solo cuando le toca dibujar.
                let busy = focused || self.tracking || self.input_pending || (self.animating && !self.info.hidden);
                self.set_timer(if busy { TIMER_FAST } else { (self.info.frame_ms as u32).max(TIMER_FAST) });
                return Some(LRESULT(0));
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    BeginPaint(hwnd, &mut ps);
                    let _ = EndPaint(hwnd, &ps);
                }
                self.frame();
                return Some(LRESULT(0));
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_GETMINMAXINFO => {
                let mi = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                mi.ptMinTrackSize = POINT { x: (900.0 * self.ppp) as i32, y: (600.0 * self.ppp) as i32 };
                return Some(LRESULT(0));
            }
            WM_ENDSESSION if wp.0 != 0 => {
                self.app.on_end_session();
                return Some(LRESULT(0));
            }
            WM_CLOSE => {
                if self.app.on_close() {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                } else if self.minimized {
                    // Hay una pregunta para responder: se muestra la ventana.
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                }
                return Some(LRESULT(0));
            }
            WM_HOTKEY => {
                self.info.hotkeys.push(wp.0 as i32);
                self.frame();
                return Some(LRESULT(0));
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                return Some(LRESULT(0));
            }
            _ => return None,
        }
        self.input_pending = true;
        self.set_timer(TIMER_FAST);
        Some(LRESULT(0))
    }
}

unsafe extern "system" fn wndproc<A: App>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Host<A>;
    if let Some(host) = p.as_mut() {
        if let Some(r) = host.handle(hwnd, msg, wp, lp) {
            return r;
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Crea la ventana y corre el bucle de mensajes hasta que se cierra.
pub fn run<A: App>(title: &str, device: &ID3D11Device, clear: [f32; 4], make: impl FnOnce(HWND) -> A, style: impl FnOnce(&egui::Context)) -> Result<()> {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let inst = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("VivoEstudio");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc::<A>),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(inst, PCWSTR(1 as *const u16)).or_else(|_| LoadIconW(None, IDI_APPLICATION))?,
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let t: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        // Vidrio: Windows 11 22H2 o más nuevo (build 22621) pinta el acrílico detrás de la ventana.
        let glass = windows_build() >= 22621 && std::env::var_os("VIVO_SIN_VIDRIO").is_none();
        let hwnd = CreateWindowExW(
            if glass { WS_EX_NOREDIRECTIONBITMAP } else { WINDOW_EX_STYLE(0) },
            class,
            PCWSTR(t.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            None,
            None,
            inst,
            None,
        )
        .context("no se pudo crear la ventana")?;
        let ppp = GetDpiForWindow(hwnd) as f32 / 96.0;
        let _ = SetWindowPos(hwnd, None, 0, 0, (1360.0 * ppp) as i32, (860.0 * ppp) as i32, SWP_NOMOVE | SWP_NOZORDER);
        // Centrado en la pantalla.
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
        let _ = SetWindowPos(hwnd, None, ((sw - ww) / 2).max(0), ((sh - wh) / 2).max(0), 0, 0, SWP_NOSIZE | SWP_NOZORDER);

        // Barra de título oscura y, con vidrio, fondo acrílico en toda la ventana.
        let dark: BOOL = true.into();
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let mut glass = glass;
        if glass {
            let margins = windows::Win32::UI::Controls::MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let backdrop = DWMSBT_TRANSIENTWINDOW;
            glass = DwmExtendFrameIntoClientArea(hwnd, &margins).is_ok()
                && DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop as *const _ as _, 4).is_ok();
        }
        let ctx = egui::Context::default();
        style(&ctx);
        let painter = Painter::new(device, hwnd, glass)?;
        let glass = glass && painter._dcomp.is_some();
        let app = make(hwnd);
        let mut host = Box::new(Host {
            app,
            ctx,
            painter,
            info: HostInfo { hwnd, preview: None, vpreview: None, prep: [None, None], close: false, frame_ms: 33, clear, glass, hidden: false, hotkeys: Vec::new(), capture: false, captured: None },
            events: Vec::new(),
            pointer: None,
            ppp,
            in_frame: false,
            last_frame: Instant::now() - Duration::from_secs(1),
            input_pending: true,
            cached: Vec::new(),
            cached_ppp: 1.0,
            last_ui: Instant::now() - Duration::from_secs(1),
            animating: true,
            cursor: egui::CursorIcon::Default,
            tracking: false,
            start: Instant::now(),
            high_surrogate: None,
            minimized: false,
            timer_ms: TIMER_FAST,
            painted: 0,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *host as *mut Host<A> as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, 1, TIMER_FAST, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(host);
    }
    Ok(())
}

/// Número de compilación de Windows (sin el manifiesto de compatibilidad, GetVersionEx miente).
fn windows_build() -> u32 {
    use windows::Win32::System::Registry::*;
    let mut buf = [0u16; 16];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        let r = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        );
        if r.is_err() {
            return 0;
        }
    }
    String::from_utf16_lossy(&buf).trim_end_matches('\0').parse().unwrap_or(0)
}

/// Registra un atajo global (por ejemplo "Ctrl+Alt+M"). Devuelve false si no se pudo.
pub fn register_hotkey(hwnd: HWND, id: i32, combo: &str) -> bool {
    unsafe {
        let _ = UnregisterHotKey(hwnd, id);
    }
    let Some((mods, vk)) = parse_combo(combo) else { return false };
    unsafe { RegisterHotKey(hwnd, id, mods | MOD_NOREPEAT, vk).is_ok() }
}

/// Teclas que no son una letra, un número ni una F: su nombre en los atajos y si sirven solas, sin
/// Ctrl ni Alt, porque casi nadie las usa para escribir ni para moverse por un texto.
const KEYS: &[(VIRTUAL_KEY, &str, bool)] = &[
    (VK_SPACE, "Espacio", false),
    (VK_RETURN, "Enter", false),
    (VK_TAB, "Tab", false),
    (VK_BACK, "Retroceso", false),
    (VK_LEFT, "Izquierda", false),
    (VK_RIGHT, "Derecha", false),
    (VK_UP, "Arriba", false),
    (VK_DOWN, "Abajo", false),
    (VK_HOME, "Inicio", false),
    (VK_END, "Fin", false),
    (VK_PRIOR, "RePág", false),
    (VK_NEXT, "AvPág", false),
    (VK_INSERT, "Insert", true),
    (VK_DELETE, "Supr", false),
    (VK_PAUSE, "Pausa", true),
    (VK_SCROLL, "BloqDespl", true),
    (VK_NUMPAD0, "Num0", true),
    (VK_NUMPAD1, "Num1", true),
    (VK_NUMPAD2, "Num2", true),
    (VK_NUMPAD3, "Num3", true),
    (VK_NUMPAD4, "Num4", true),
    (VK_NUMPAD5, "Num5", true),
    (VK_NUMPAD6, "Num6", true),
    (VK_NUMPAD7, "Num7", true),
    (VK_NUMPAD8, "Num8", true),
    (VK_NUMPAD9, "Num9", true),
    (VK_MULTIPLY, "NumPor", true),
    (VK_ADD, "NumMás", true),
    (VK_SUBTRACT, "NumMenos", true),
    (VK_DIVIDE, "NumDividido", true),
    (VK_DECIMAL, "NumPunto", true),
];

pub fn parse_combo(combo: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk = None;
    for part in combo.split('+').map(|p| p.trim().to_uppercase()) {
        match part.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" | "MAYÚS" | "MAYUS" => mods |= MOD_SHIFT,
            "WIN" => mods |= MOD_WIN,
            p if p.len() > 1 && p.starts_with('F') && p[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
                vk = Some(VK_F1.0 as u32 + p[1..].parse::<u32>().unwrap() - 1)
            }
            p if p.len() == 1 && p.chars().all(|c| c.is_ascii_alphanumeric()) => vk = Some(p.as_bytes()[0] as u32),
            "HOME" => vk = Some(VK_HOME.0 as u32),
            "END" => vk = Some(VK_END.0 as u32),
            "PAUSE" => vk = Some(VK_PAUSE.0 as u32),
            p => vk = Some(KEYS.iter().find(|k| k.1.to_uppercase() == p).map(|k| k.0 .0 as u32).or_else(|| sign_key(p))?),
        }
    }
    vk.map(|v| (mods, v))
}

/// La tecla de un signo («,», «Ñ», «Más»…), según el teclado que tenga puesto Windows.
fn sign_key(p: &str) -> Option<u32> {
    let c = if p == "MÁS" { '+' } else { p.chars().next().filter(|_| p.chars().count() == 1)? };
    let r = unsafe { VkKeyScanW(u16::try_from(c as u32).ok()?) };
    (r != -1).then_some(r as u32 & 0xff)
}

/// Por qué una tecla no sirve para un atajo.
#[derive(Debug, PartialEq)]
pub enum BadKey {
    /// Es para escribir o moverse: sola, dejaría de andar en todos los demás programas.
    Alone,
    Unknown,
}

/// Arma el texto de un atajo a partir de la tecla apretada.
pub fn combo_text(m: Modifiers, vk: u32) -> Result<String, BadKey> {
    let (name, alone) = if (VK_F1.0 as u32..=VK_F24.0 as u32).contains(&vk) {
        (format!("F{}", vk - VK_F1.0 as u32 + 1), true)
    } else if let Some(k) = KEYS.iter().find(|k| k.0 .0 as u32 == vk) {
        (k.1.to_string(), k.2)
    } else if u8::try_from(vk).is_ok_and(|v| v.is_ascii_digit() || v.is_ascii_uppercase()) {
        ((vk as u8 as char).to_string(), false)
    } else {
        // Los signos cambian de tecla según el teclado. Los acentos (bit alto) no se pueden buscar después.
        let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) };
        let c = char::from_u32(c).filter(|c| !c.is_control() && !c.is_whitespace()).ok_or(BadKey::Unknown)?;
        (if c == '+' { "Más".to_string() } else { c.to_uppercase().to_string() }, false)
    };
    if !alone && !m.ctrl && !m.alt {
        return Err(BadKey::Alone);
    }
    let text = mods_text(m) + name.as_str();
    // Lo que se guarda tiene que volver a ser la misma tecla.
    if parse_combo(&text).is_some_and(|c| c.1 == vk) {
        Ok(text)
    } else {
        Err(BadKey::Unknown)
    }
}

pub fn mods_text(m: Modifiers) -> String {
    [(m.ctrl, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+")].iter().filter(|x| x.0).map(|x| x.1).collect()
}

/// Ctrl, Alt, Shift, Windows y los bloqueos: solos no son un atajo.
fn is_modifier(vk: VIRTUAL_KEY) -> bool {
    matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_NUMLOCK)
}

impl HostInfo {
    /// Las imágenes de los lienzos, en el orden de `TextureId::User(1)` en adelante.
    fn views(&self) -> [Option<ID3D11ShaderResourceView>; 4] {
        let [h, v] = self.prep.clone();
        [self.preview.as_ref().map(|p| p.0.clone()), self.vpreview.clone(), h, v]
    }
}

/// Le pasa a la interfaz la textura de la vista previa.
pub fn set_preview(info: &mut HostInfo, srv: Option<ID3D11ShaderResourceView>, w: u32, h: u32) {
    info.preview = srv.map(|s| (s, w, h));
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };

    /// Todas las letras, los números, las F y las demás teclas se pueden elegir, y lo que se guarda
    /// vuelve a ser la misma combinación.
    #[test]
    fn cualquier_tecla_sirve_para_un_atajo() {
        let keys = (b'A'..=b'Z').chain(b'0'..=b'9').map(u32::from).chain(VK_F1.0 as u32..=VK_F24.0 as u32).chain(KEYS.iter().map(|k| k.0 .0 as u32));
        for vk in keys {
            let text = combo_text(CTRL, vk).unwrap_or_else(|e| panic!("tecla {vk:#x}: {e:?}"));
            let (m, v) = parse_combo(&text).unwrap();
            assert_eq!((m, v), (MOD_CONTROL, vk), "{text}");
        }
        let all = Modifiers { alt: true, shift: true, ..CTRL };
        assert_eq!(combo_text(all, b'S' as u32).unwrap(), "Ctrl+Alt+Shift+S");
        assert_eq!(parse_combo("Ctrl+Alt+Shift+S").unwrap(), (MOD_CONTROL | MOD_ALT | MOD_SHIFT, b'S' as u32));
        // Los signos, según el teclado de esta PC: los que se aceptan vuelven a ser la misma tecla.
        for vk in (0xBA..=0xC0).chain(0xDB..=0xDF).chain([0xE2]) {
            if let Ok(t) = combo_text(CTRL, vk) {
                assert_eq!(parse_combo(&t).unwrap().1, vk, "{t}");
            }
        }
    }

    #[test]
    fn una_letra_sola_no_es_un_atajo() {
        let none = Modifiers::default();
        let shift = Modifiers { shift: true, ..none };
        for vk in [b'G' as u32, b'1' as u32, VK_SPACE.0 as u32, VK_RETURN.0 as u32, VK_LEFT.0 as u32] {
            assert_eq!(combo_text(none, vk), Err(BadKey::Alone));
            assert_eq!(combo_text(shift, vk), Err(BadKey::Alone));
        }
        assert_eq!(combo_text(none, VK_F9.0 as u32).unwrap(), "F9");
        assert_eq!(combo_text(none, VK_NUMPAD5.0 as u32).unwrap(), "Num5");
        // Los que ya se podían guardar antes siguen andando.
        for (t, vk) in [("Alt+F10", VK_F10), ("Ctrl+Alt+M", VK_M), ("Ctrl+Home", VK_HOME), ("Inicio", VK_HOME), ("Pause", VK_PAUSE)] {
            assert_eq!(parse_combo(t).unwrap().1, vk.0 as u32);
        }
    }
}
