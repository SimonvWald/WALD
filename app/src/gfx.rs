//! Dibujo de rectángulos texturizados en la GPU: el cursor sobre la captura y la vista previa.

use anyhow::{Context, Result};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// Los sombreadores van compilados adentro del programa (`src/shaders/*.cso`): WALD abre antes y no
/// carga el compilador de DirectX. Si se cambia un `.hlsl`, se regeneran con
/// `WALD_SHADERS=1 cargo test --release sombreadores`.
pub const QUAD_VS: &[u8] = include_bytes!("shaders/quad_vs.cso");
pub const QUAD_PS: &[u8] = include_bytes!("shaders/quad_ps.cso");
pub const UI_VS: &[u8] = include_bytes!("shaders/ui_vs.cso");
pub const UI_PS: &[u8] = include_bytes!("shaders/ui_ps.cso");
pub const YUV_VS: &[u8] = include_bytes!("shaders/yuv_vs.cso");
pub const YUV_NV12: &[u8] = include_bytes!("shaders/yuv_ps_nv12.cso");
pub const YUV_YUY2: &[u8] = include_bytes!("shaders/yuv_ps_yuy2.cso");

pub fn vertex_shader(device: &ID3D11Device, code: &[u8]) -> Result<ID3D11VertexShader> {
    let mut s = None;
    unsafe { device.CreateVertexShader(code, None, Some(&mut s))? };
    s.context("sombreador vacío")
}

pub fn pixel_shader(device: &ID3D11Device, code: &[u8]) -> Result<ID3D11PixelShader> {
    let mut s = None;
    unsafe { device.CreatePixelShader(code, None, Some(&mut s))? };
    s.context("sombreador vacío")
}

/// Lo que el sombreador le hace al color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Se suma (0 = igual).
    pub brightness: f32,
    /// Se multiplica desde el gris medio (1 = igual).
    pub contrast: f32,
    /// 0 = blanco y negro, 1 = igual.
    pub saturation: f32,
    /// -1 = más azul, 1 = más naranja.
    pub warmth: f32,
    /// Exponente: menos de 1 aclara las sombras.
    pub gamma: f32,
}

/// Fondo de un color que el sombreador vuelve transparente (pantalla verde).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// El color sin su luz (Cb y Cr, de -0,5 a 0,5).
    pub chroma: [f32; 2],
    /// Hasta qué distancia de ese color es todo fondo.
    pub similarity: f32,
    /// En cuánto más pasa de transparente a lleno.
    pub smoothness: f32,
    /// En cuánto más se le saca el tinte a lo que queda.
    pub spill: f32,
}

pub struct Quad {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    /// La próxima textura viene con alfa premultiplicado (páginas web): el sombreador lo deshace.
    pub premul: std::cell::Cell<bool>,
    /// Ajuste de imagen de la próxima textura (la cámara); None = tal cual.
    pub look: std::cell::Cell<Option<Look>>,
    /// Fondo que se le quita a la próxima textura.
    pub key: std::cell::Cell<Option<Key>>,
}

impl Quad {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let cbd = D3D11_BUFFER_DESC {
                ByteWidth: 112,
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
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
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
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device.CreateRasterizerState(&rd, Some(&mut raster))?;

            Ok(Self {
                vs: vertex_shader(device, QUAD_VS)?,
                ps: pixel_shader(device, QUAD_PS)?,
                cb: cb.unwrap(),
                sampler: sampler.unwrap(),
                blend: blend.unwrap(),
                raster: raster.unwrap(),
                premul: std::cell::Cell::new(false),
                look: std::cell::Cell::new(None),
                key: std::cell::Cell::new(None),
            })
        }
    }

    /// Dibuja la parte `uv` (u0, v0, u1, v1) de `src` en el rectángulo `rect`, medido en `base`
    /// (ancho, alto), sobre un target de `size` píxeles, con opción de ignorar su alfa.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_ex(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        base: (u32, u32),
        size: (u32, u32),
        src: &ID3D11ShaderResourceView,
        rect: [f32; 4],
        uv: [f32; 4],
        alpha_blend: bool,
        opaque: bool,
    ) {
        self.draw_alpha(ctx, rtv, base, size, src, rect, uv, alpha_blend, opaque, 1.0)
    }

    /// Igual que `draw_ex`, con opacidad global (para las transiciones).
    pub fn draw_alpha(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        base: (u32, u32),
        size: (u32, u32),
        src: &ID3D11ShaderResourceView,
        rect: [f32; 4],
        uv: [f32; 4],
        alpha_blend: bool,
        opaque: bool,
        alpha: f32,
    ) {
        let alpha_blend = alpha_blend || alpha < 1.0;
        let (w, h) = (base.0 as f32, base.1 as f32);
        let look = self.look.get();
        let l = look.unwrap_or(Look { brightness: 0.0, contrast: 1.0, saturation: 1.0, warmth: 0.0, gamma: 1.0 });
        let key = self.key.get();
        let k = key.unwrap_or(Key { chroma: [0.0; 2], similarity: 0.0, smoothness: 1.0, spill: 1.0 });
        let cb = [
            rect[0] / w * 2.0 - 1.0,
            1.0 - rect[1] / h * 2.0,
            rect[2] / w * 2.0 - 1.0,
            1.0 - rect[3] / h * 2.0,
            uv[0],
            uv[1],
            uv[2],
            uv[3],
            if opaque { 1.0 } else { 0.0 },
            alpha,
            if self.premul.get() { 1.0 } else { 0.0 },
            if look.is_some() { 1.0 } else { 0.0 },
            l.brightness,
            l.contrast,
            l.saturation,
            l.warmth,
            l.gamma,
            0.0,
            0.0,
            0.0,
            k.chroma[0],
            k.chroma[1],
            k.similarity,
            k.smoothness.max(0.001),
            k.spill.max(0.001),
            if key.is_some() { 1.0 } else { 0.0 },
            0.0,
            0.0,
        ];
        unsafe {
            ctx.UpdateSubresource(&self.cb, 0, None, cb.as_ptr() as *const _, 0, 0);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(&self.vs, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.RSSetState(&self.raster);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: size.0 as f32,
                Height: size.1 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.OMSetBlendState(if alpha_blend { Some(&self.blend) } else { None }, None, 0xffff_ffff);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.Draw(4, 0);
            // Suelta las referencias para que las texturas se puedan usar en otro lado.
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        }
    }
}

pub fn texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
    init: Option<(&[u8], u32)>,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = init.map(|(bytes, pitch)| D3D11_SUBRESOURCE_DATA {
        pSysMem: bytes.as_ptr() as *const _,
        SysMemPitch: pitch,
        SysMemSlicePitch: 0,
    });
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, data.as_ref().map(|d| d as *const _), Some(&mut tex))? };
    Ok(tex.unwrap())
}

pub fn srv(device: &ID3D11Device, tex: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut v = None;
    unsafe { device.CreateShaderResourceView(tex, None, Some(&mut v))? };
    Ok(v.unwrap())
}

pub fn rtv(device: &ID3D11Device, tex: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
    let mut v = None;
    unsafe { device.CreateRenderTargetView(tex, None, Some(&mut v))? };
    Ok(v.unwrap())
}

/// Exclusión sobre el contexto inmediato: el compositor y la interfaz dibujan con el mismo dispositivo.
pub struct GpuLock(ID3D11Multithread);

impl GpuLock {
    pub fn new(device: &ID3D11Device) -> Option<Self> {
        let m: ID3D11Multithread = device.cast().ok()?;
        unsafe { m.Enter() };
        Some(Self(m))
    }
}

impl Drop for GpuLock {
    fn drop(&mut self) {
        unsafe { self.0.Leave() };
    }
}

/// Cuántas referencias tiene una textura (para saber si el encoder todavía la está usando).
pub fn refs(tex: &ID3D11Texture2D) -> u32 {
    let raw = tex.clone().into_raw();
    // `into_raw` deja nuestra referencia sin soltar; `Release` la suelta y devuelve las que quedan.
    unsafe { ((**(raw as *const *const windows::core::IUnknown_Vtbl)).Release)(raw) }
}

#[cfg(test)]
mod tests {
    use windows::core::PCSTR;
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;

    fn compile(src: &str, entry: &str, target: &str) -> Vec<u8> {
        let (entry, target) = (format!("{entry}\0"), format!("{target}\0"));
        let (mut code, mut errors) = (None, None);
        unsafe {
            let r = D3DCompile(src.as_ptr() as *const _, src.len(), PCSTR(b"wald\0".as_ptr()), None, None, PCSTR(entry.as_ptr()), PCSTR(target.as_ptr()), 1 << 15, 0, &mut code, Some(&mut errors));
            r.expect("el sombreador no compila");
            let b = code.unwrap();
            std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec()
        }
    }

    /// Pinta un color con los ajustes de la cámara y lee cómo quedó (con el dibujante por procesador
    /// de Windows, así no depende de la placa).
    #[test]
    fn ajustes_de_camara() {
        use super::*;
        use crate::scene::CamLook;
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, windows::Win32::Foundation::HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).unwrap();
            let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
            let quad = Quad::new(&dev).unwrap();
            let paint = |bgr: [u8; 3], look: CamLook| -> [i32; 3] {
                let src = texture(&dev, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, Some((&[bgr[0], bgr[1], bgr[2], 255], 4))).unwrap();
                let dst = texture(&dev, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET, None).unwrap();
                quad.look.set(look.shader());
                quad.draw_ex(&ctx, &rtv(&dev, &dst).unwrap(), (4, 4), (4, 4), &srv(&dev, &src).unwrap(), [0.0, 0.0, 4.0, 4.0], [0.0, 0.0, 1.0, 1.0], false, true);
                let mut d = D3D11_TEXTURE2D_DESC::default();
                dst.GetDesc(&mut d);
                (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
                let mut st = None;
                dev.CreateTexture2D(&d, None, Some(&mut st)).unwrap();
                let st = st.unwrap();
                ctx.CopyResource(&st, &dst);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                let p = std::slice::from_raw_parts(m.pData as *const u8, 4);
                let out = [p[0] as i32, p[1] as i32, p[2] as i32];
                ctx.Unmap(&st, 0);
                out
            };
            let c = [60, 100, 150];
            let base = CamLook::default();
            assert_eq!(paint(c, base), [60, 100, 150], "sin ajustes no cambia nada");
            assert!(paint(c, CamLook { brightness: 40, ..base }).iter().zip([60, 100, 150]).all(|(a, b)| *a > b + 20));
            assert!(paint(c, CamLook { brightness: -40, ..base }).iter().zip([60, 100, 150]).all(|(a, b)| *a < b - 20));
            let k = paint(c, CamLook { contrast: 50, ..base });
            assert!(k[0] < 60 && k[2] > 150, "{k:?}");
            let g = paint(c, CamLook { saturation: -100, ..base });
            assert!((g[0] - g[2]).abs() <= 1 && (g[0] - g[1]).abs() <= 1, "blanco y negro: {g:?}");
            let w = paint(c, CamLook { warmth: 100, ..base });
            assert!(w[2] > 170 && w[0] < 50, "{w:?}");
            let s = paint(c, CamLook { shadows: 60, ..base });
            assert!(s[0] - 60 > 20 && s[0] - 60 > s[2] - 150, "aclara más lo oscuro: {s:?}");
            assert!(paint([0, 0, 0], CamLook { shadows: 100, ..base })[1] <= 1, "el negro sigue negro");
        }
    }

    /// Pantalla verde: lo verde deja ver lo de atrás, la piel y los grises quedan.
    #[test]
    fn pantalla_verde() {
        use super::*;
        use crate::scene::Chroma;
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, windows::Win32::Foundation::HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).unwrap();
            let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
            let quad = Quad::new(&dev).unwrap();
            // Fondo violeta (azul 200, verde 0, rojo 100): se ve donde la imagen queda transparente.
            let paint = |rgb: [u8; 3], c: Option<Chroma>| -> [i32; 3] {
                let src = texture(&dev, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, Some((&[rgb[2], rgb[1], rgb[0], 255], 4))).unwrap();
                let dst = texture(&dev, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET, None).unwrap();
                let rt = rtv(&dev, &dst).unwrap();
                ctx.ClearRenderTargetView(&rt, &[100.0 / 255.0, 0.0, 200.0 / 255.0, 1.0]);
                quad.key.set(c.map(|c| c.shader()));
                quad.draw_ex(&ctx, &rt, (4, 4), (4, 4), &srv(&dev, &src).unwrap(), [0.0, 0.0, 4.0, 4.0], [0.0, 0.0, 1.0, 1.0], c.is_some(), true);
                let mut d = D3D11_TEXTURE2D_DESC::default();
                dst.GetDesc(&mut d);
                (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
                let mut st = None;
                dev.CreateTexture2D(&d, None, Some(&mut st)).unwrap();
                let st = st.unwrap();
                ctx.CopyResource(&st, &dst);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                let p = std::slice::from_raw_parts(m.pData as *const u8, 4);
                let out = [p[2] as i32, p[1] as i32, p[0] as i32];
                ctx.Unmap(&st, 0);
                out
            };
            let near = |a: [i32; 3], b: [i32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 3);
            let (back, green, blue) = ([100, 0, 200], Chroma::default(), Chroma { color: [0, 0, 255], ..Default::default() });
            assert!(near(paint([0, 255, 0], None), [0, 255, 0]), "sin el ajuste queda igual");
            // Verde puro, una tela bien iluminada y la misma tela en sombra.
            for c in [[0, 255, 0], [70, 175, 75], [25, 95, 35]] {
                let p = paint(c, Some(green));
                assert!(near(p, back), "{c:?} tendría que ser fondo: {p:?}");
            }
            // Pieles, blanco, negro, gris y ropa de otros colores.
            for c in [[224, 172, 140], [120, 75, 50], [250, 250, 250], [8, 8, 8], [128, 128, 128], [200, 30, 40], [40, 60, 160]] {
                let p = paint(c, Some(green));
                assert!(near(p, c.map(|v| v as i32)), "{c:?} se tendría que ver: {p:?}");
            }
            assert!(near(paint([20, 50, 220], Some(blue)), back), "pantalla azul");
            assert!(near(paint([70, 175, 75], Some(blue)), [70, 175, 75]), "con azul, el verde queda");
        }
    }

    /// Los `.cso` guardados tienen que salir de los `.hlsl` de hoy.
    #[test]
    fn sombreadores_al_dia() {
        let (quad, ui, yuv) = (include_str!("shaders/quad.hlsl"), include_str!("shaders/ui.hlsl"), include_str!("shaders/yuv.hlsl"));
        let start = std::time::Instant::now();
        let list = [
            ("quad_vs", quad, "vs", "vs_4_0", super::QUAD_VS),
            ("quad_ps", quad, "ps", "ps_4_0", super::QUAD_PS),
            ("ui_vs", ui, "vs", "vs_4_0", super::UI_VS),
            ("ui_ps", ui, "ps", "ps_4_0", super::UI_PS),
            ("yuv_vs", yuv, "vs", "vs_4_0", super::YUV_VS),
            ("yuv_ps_nv12", yuv, "ps_nv12", "ps_4_0", super::YUV_NV12),
            ("yuv_ps_yuy2", yuv, "ps_yuy2", "ps_4_0", super::YUV_YUY2),
        ];
        let built: Vec<_> = list.iter().map(|(n, src, e, t, old)| (n, compile(&src.replace("\r\n", "\n"), e, t), old)).collect();
        println!("compilar los {} sombreadores: {:.1} ms", built.len(), start.elapsed().as_secs_f64() * 1000.0);
        for (name, code, old) in built {
            if std::env::var_os("WALD_SHADERS").is_some() {
                std::fs::write(format!("src/shaders/{name}.cso"), &code).unwrap();
            } else {
                assert!(code == **old, "{name}.cso no coincide con su .hlsl: regeneralo con WALD_SHADERS=1");
            }
        }
    }
}
