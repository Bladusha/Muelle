//! D3D11 edge lens renderer. It accepts a GPU texture from its caller, and
//! produces a premultiplied composition surface. It never acquires a capture
//! session, maps backdrop pixels, writes files, or sends frames anywhere.
use std::{ffi::c_void, mem::size_of};
use windows::{
    UI::Composition::{CompositionStretch, CompositionSurfaceBrush, Compositor},
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HMODULE},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob},
            Direct3D11::*,
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
                },
                DXGI_ERROR_WAS_STILL_DRAWING, DXGI_PRESENT_DO_NOT_WAIT, DXGI_SCALING_STRETCH,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter, IDXGIDevice, IDXGIFactory2,
                IDXGIOutput, IDXGISwapChain1,
            },
        },
        System::WinRT::Composition::ICompositorInterop,
    },
    core::{Error, HRESULT, Interface, PCSTR, Result, s},
};

const HLSL: &str = include_str!("lens_shader.hlsl");

#[link(name = "d3dcompiler")]
unsafe extern "system" {
    fn D3DCompile(
        data: *const c_void,
        len: usize,
        name: PCSTR,
        defines: *const c_void,
        includes: *const c_void,
        entry: PCSTR,
        profile: PCSTR,
        flags1: u32,
        flags2: u32,
        bytecode: *mut *mut c_void,
        diagnostics: *mut *mut c_void,
    ) -> HRESULT;
}

fn compile(entry: PCSTR, profile: PCSTR) -> Result<ID3DBlob> {
    let (mut out, mut diag) = (std::ptr::null_mut(), std::ptr::null_mut());
    let ret = unsafe {
        D3DCompile(
            HLSL.as_ptr().cast(),
            HLSL.len(),
            s!("lens_shader.hlsl"),
            std::ptr::null(),
            std::ptr::null(),
            entry,
            profile,
            1 << 15,
            0,
            &mut out,
            &mut diag,
        )
    };
    let messages = if diag.is_null() {
        None
    } else {
        Some(unsafe { ID3DBlob::from_raw(diag) })
    };
    if ret.is_err() {
        let detail = messages
            .as_ref()
            .map(blob_bytes)
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        return Err(Error::new(ret, detail.as_ref()));
    }
    if out.is_null() {
        return Err(E_FAIL.into());
    }
    Ok(unsafe { ID3DBlob::from_raw(out) })
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LensUniforms {
    pub origin: [f32; 4],
    pub valid: [f32; 4],
    pub round: [f32; 4],
    pub control: [f32; 4],
    pub capture: [f32; 2],
    pub radius: f32,
    pub flags: u32,
}

impl LensUniforms {
    #[must_use]
    pub fn rounded(
        size: [u32; 2],
        bounds: [f32; 4],
        radius: f32,
        width: f32,
        bend: f32,
        spectral: f32,
        opacity: f32,
    ) -> Self {
        let [x, y, w, h] = bounds;
        let (sx, sy) = (size[0] as f32, size[1] as f32);
        Self {
            origin: [0.0; 4],
            valid: [0.0, 0.0, sx, sy],
            round: [x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5],
            control: [width, bend, spectral, opacity],
            capture: [sx, sy],
            radius,
            flags: 2,
        }
    }
}

pub struct LensDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
}

pub struct LensTarget {
    shape: [u32; 2],
    swap: IDXGISwapChain1,
    view: ID3D11RenderTargetView,
    crop: ID3D11Texture2D,
    crop_view: ID3D11ShaderResourceView,
    edge_row: ID3D11Texture2D,
    edge_view: ID3D11ShaderResourceView,
    pub brush: CompositionSurfaceBrush,
}

impl LensTarget {
    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        self.shape
    }
}

impl LensDevice {
    /// Require a real GPU for live use. WARP is suitable for the separate
    /// synthetic proof, not for rendering a live monitor repeatedly.
    pub fn new() -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?
        }
        let device = device.ok_or(E_FAIL)?;
        let context = context.ok_or(E_FAIL)?;
        let vsb = compile(s!("lens_vertex"), s!("vs_4_0"))?;
        let psb = compile(s!("lens_pixel"), s!("ps_4_0"))?;
        let (mut vs, mut ps, mut sampler, mut constants) = (None, None, None, None);
        let sample = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxAnisotropy: 1,
            ..Default::default()
        };
        let constant = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<LensUniforms>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        unsafe {
            device.CreateVertexShader(
                blob_bytes(&vsb),
                None::<&ID3D11ClassLinkage>,
                Some(&mut vs),
            )?;
            device.CreatePixelShader(
                blob_bytes(&psb),
                None::<&ID3D11ClassLinkage>,
                Some(&mut ps),
            )?;
            device.CreateSamplerState(&sample, Some(&mut sampler))?;
            device.CreateBuffer(&constant, None, Some(&mut constants))?;
        }
        Ok(Self {
            device,
            context,
            vs: vs.ok_or(E_FAIL)?,
            ps: ps.ok_or(E_FAIL)?,
            sampler: sampler.ok_or(E_FAIL)?,
            constants: constants.ok_or(E_FAIL)?,
        })
    }

    #[must_use]
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn create_target(&self, c: &Compositor, shape: [u32; 2]) -> Result<LensTarget> {
        let [width, height] = shape;
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || u64::from(width) * u64::from(height) > 4_194_304
        {
            return Err(E_INVALIDARG.into());
        }
        let dx: IDXGIDevice = self.device.cast()?;
        let adapter = unsafe { dx.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap = unsafe {
            factory.CreateSwapChainForComposition(&self.device, &desc, None::<&IDXGIOutput>)?
        };
        let surface = unsafe {
            c.cast::<ICompositorInterop>()?
                .CreateCompositionSurfaceForSwapChain(&swap)?
        };
        let brush = c.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(CompositionStretch::None)?;
        brush.SetHorizontalAlignmentRatio(0.0)?;
        brush.SetVerticalAlignmentRatio(0.0)?;
        let draw: ID3D11Texture2D = unsafe { swap.GetBuffer(0)? };
        let (mut view, mut crop, mut crop_view) = (None, None, None);
        let (mut edge_row, mut edge_view) = (None, None);
        let tex = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            self.device
                .CreateRenderTargetView(&draw, None, Some(&mut view))?;
            self.device.CreateTexture2D(&tex, None, Some(&mut crop))?;
        }
        let crop = crop.ok_or(E_FAIL)?;
        unsafe {
            self.device
                .CreateShaderResourceView(&crop, None, Some(&mut crop_view))?
        }
        let row_desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(height),
            Height: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32A32_FLOAT,
            ..tex
        };
        unsafe {
            self.device
                .CreateTexture2D(&row_desc, None, Some(&mut edge_row))?
        }
        let edge_row = edge_row.ok_or(E_FAIL)?;
        unsafe {
            self.device
                .CreateShaderResourceView(&edge_row, None, Some(&mut edge_view))?
        }
        Ok(LensTarget {
            shape,
            swap,
            view: view.ok_or(E_FAIL)?,
            crop,
            crop_view: crop_view.ok_or(E_FAIL)?,
            edge_row,
            edge_view: edge_view.ok_or(E_FAIL)?,
            brush,
        })
    }

    /// One row of analytical contour normals (not backdrop data).
    pub fn update_edge_row(&self, target: &LensTarget, row: &[[f32; 4]]) -> Result<()> {
        let w = target.shape[0].max(target.shape[1]);
        if row.len() != w as usize {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            self.context.UpdateSubresource(
                &target.edge_row,
                0,
                None,
                row.as_ptr().cast(),
                16 * w,
                0,
            )
        }
        Ok(())
    }

    /// Enqueue one GPU-only copy of the validated ROI, followed by one draw.
    /// Returns false if the compositor is still reading the swapchain.
    pub fn draw(
        &self,
        target: &LensTarget,
        source: &ID3D11Texture2D,
        source_origin: [u32; 2],
        valid_content: [u32; 2],
        params: &LensUniforms,
        edge_field: Option<&ID3D11ShaderResourceView>,
    ) -> Result<bool> {
        let [width, height] = target.shape;
        let [x, y] = source_origin;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) }
        let right = x.checked_add(width).ok_or(E_INVALIDARG)?;
        let bottom = y.checked_add(height).ok_or(E_INVALIDARG)?;
        if right > desc.Width.min(valid_content[0])
            || bottom > desc.Height.min(valid_content[1])
            || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || desc.SampleDesc.Count != 1
            || params.capture != [width as f32, height as f32]
            || (params.flags & 1 != 0 && edge_field.is_none())
        {
            return Err(E_INVALIDARG.into());
        }
        let edge_field = if params.flags & 4 != 0 {
            Some(&target.edge_view)
        } else {
            edge_field
        };
        let viewport = D3D11_VIEWPORT {
            Width: width as f32,
            Height: height as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        let roi = D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right,
            bottom,
            back: 1,
        };
        unsafe {
            self.context
                .CopySubresourceRegion(&target.crop, 0, 0, 0, 0, source, 0, Some(&roi));
            self.context
                .ClearRenderTargetView(&target.view, &[0.0, 0.0, 0.0, 0.0]);
            self.context.UpdateSubresource(
                &self.constants,
                0,
                None,
                (params as *const LensUniforms).cast(),
                0,
                0,
            );
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.RSSetViewports(Some(&[viewport]));
            self.context.VSSetShader(&self.vs, None);
            self.context.PSSetShader(&self.ps, None);
            self.context
                .PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.context.PSSetShaderResources(
                0,
                Some(&[Some(target.crop_view.clone()), edge_field.cloned()]),
            );
            self.context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context.OMSetRenderTargets(
                Some(&[Some(target.view.clone())]),
                None::<&ID3D11DepthStencilView>,
            );
            self.context.Draw(3, 0);
            self.context.PSSetShaderResources(0, Some(&[None, None]));
            self.context
                .OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            let result = target.swap.Present(0, DXGI_PRESENT_DO_NOT_WAIT);
            if result == DXGI_ERROR_WAS_STILL_DRAWING {
                return Ok(false);
            }
            result.ok()?;
        }
        Ok(true)
    }
}
