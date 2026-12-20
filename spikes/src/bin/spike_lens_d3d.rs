//! Prove actual RGB displacement in the native lens shader on owned texels.
//! No windows, user pixels, capture APIs, network, or generated files.
use anyhow::{Context, Result, bail};
use std::{ffi::c_void, mem::size_of};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
                D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
            },
            Direct3D11::*,
            Dxgi::{
                Common::{
                    DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT,
                    DXGI_SAMPLE_DESC,
                },
                IDXGIAdapter, IDXGIDevice,
            },
        },
    },
    core::{HRESULT, Interface, PCSTR, s},
};

const W: u32 = 256;
const H: u32 = 128;
const SOURCE: &str = include_str!("../../../crates/muelle-shell/src/lens_shader.hlsl");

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
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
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
        bail!("shader compiler failed {ret:?}: {detail}");
    }
    if out.is_null() {
        bail!("D3DCompile returned no shader")
    }
    Ok(unsafe { ID3DBlob::from_raw(out) })
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

#[repr(C)]
struct Lens {
    origin: [f32; 4],
    valid: [f32; 4],
    round: [f32; 4],
    control: [f32; 4],
    capture: [f32; 2],
    radius: f32,
    flags: u32,
}

fn backend() -> Result<(ID3D11Device, ID3D11DeviceContext, String)> {
    for (driver, label) in [
        (D3D_DRIVER_TYPE_HARDWARE, "hardware"),
        (D3D_DRIVER_TYPE_WARP, "WARP software"),
    ] {
        let (mut dev, mut ctx) = (None, None);
        let create = unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if create.is_ok()
            && let (Some(dev), Some(ctx)) = (dev, ctx)
        {
            let dx: IDXGIDevice = dev.cast()?;
            let a = unsafe { dx.GetAdapter()? };
            let d = unsafe { a.GetDesc()? };
            let s = String::from_utf16_lossy(&d.Description);
            return Ok((dev, ctx, format!("{label}: {}", s.trim_end_matches('\0'))));
        }
    }
    bail!("neither hardware D3D11 nor WARP could start")
}

fn texture(
    device: &ID3D11Device,
    format: DXGI_FORMAT,
    bind: u32,
    usage: D3D11_USAGE,
    cpu: u32,
    data: Option<(*const c_void, u32)>,
) -> Result<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: W,
        Height: H,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: 0,
    };
    let seed = data.map(|(ptr, pitch)| D3D11_SUBRESOURCE_DATA {
        pSysMem: ptr,
        SysMemPitch: pitch,
        SysMemSlicePitch: 0,
    });
    let mut result = None;
    unsafe { device.CreateTexture2D(&d, seed.as_ref().map(|x| x as *const _), Some(&mut result))? }
    result.context("texture creation produced no resource")
}

fn main() -> Result<()> {
    let (device, ctx, adapter) = backend()?;
    println!("D3D11 source: {adapter}");
    let vsb = compile(s!("lens_vertex"), s!("vs_4_0"))?;
    let psb = compile(s!("lens_pixel"), s!("ps_4_0"))?;
    let (mut vs, mut ps) = (None, None);
    unsafe {
        device.CreateVertexShader(blob_bytes(&vsb), None::<&ID3D11ClassLinkage>, Some(&mut vs))?;
        device.CreatePixelShader(blob_bytes(&psb), None::<&ID3D11ClassLinkage>, Some(&mut ps))?;
    }
    let vs = vs.context("vertex shader not created")?;
    let ps = ps.context("pixel shader not created")?;
    let mut input = Vec::with_capacity((W * H) as usize);
    let mut field = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            input.push([x as u8, (x + 2 * y) as u8, (2 * x + y) as u8, 255]);
            // Fake inner rim with known physical normal; all other pixels stay
            // untouched. This fixture is created by this executable alone.
            field.push([
                0.0_f32,
                -1.0,
                0.0,
                if (33..44).contains(&y) { 1.0 } else { 0.0 },
            ]);
        }
    }
    // Row zero is the dock's compact two-edge field. The other rows
    // remain the original full 2D fixture for the dispersion check.
    field[..W as usize].fill([37.0, 91.0, 0.0, 0.0]);
    let source = texture(
        &device,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        D3D11_BIND_SHADER_RESOURCE.0 as u32,
        D3D11_USAGE_IMMUTABLE,
        0,
        Some((input.as_ptr().cast(), W * 4)),
    )?;
    let field = texture(
        &device,
        DXGI_FORMAT_R32G32B32A32_FLOAT,
        D3D11_BIND_SHADER_RESOURCE.0 as u32,
        D3D11_USAGE_IMMUTABLE,
        0,
        Some((field.as_ptr().cast(), W * 16)),
    )?;
    let target = texture(
        &device,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        D3D11_BIND_RENDER_TARGET.0 as u32,
        D3D11_USAGE_DEFAULT,
        0,
        None,
    )?;
    let staging = texture(
        &device,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        0,
        D3D11_USAGE_STAGING,
        D3D11_CPU_ACCESS_READ.0 as u32,
        None,
    )?;
    let (mut src_view, mut field_view, mut target_view, mut sampler, mut cb) =
        (None, None, None, None, None);
    let sample = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        MaxAnisotropy: 1,
        ..Default::default()
    };
    let const_desc = D3D11_BUFFER_DESC {
        ByteWidth: size_of::<Lens>() as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    unsafe {
        device.CreateShaderResourceView(&source, None, Some(&mut src_view))?;
        device.CreateShaderResourceView(&field, None, Some(&mut field_view))?;
        device.CreateRenderTargetView(&target, None, Some(&mut target_view))?;
        device.CreateSamplerState(&sample, Some(&mut sampler))?;
        device.CreateBuffer(&const_desc, None, Some(&mut cb))?;
    }
    let cb = cb.context("no lens constants")?;
    let viewport = D3D11_VIEWPORT {
        Width: W as f32,
        Height: H as f32,
        MaxDepth: 1.0,
        ..Default::default()
    };
    let render = |bend: f32, spec: f32, flags: u32| -> Result<[[u8; 4]; 3]> {
        let params = Lens {
            origin: [0.0; 4],
            valid: [0.0, 0.0, W as f32, H as f32],
            round: [0.0; 4],
            control: [8.0, bend, spec, 1.0],
            capture: [W as f32, H as f32],
            radius: 0.0,
            flags,
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            ctx.CopyResource(&target, &source);
            ctx.UpdateSubresource(&cb, 0, None, (&params as *const Lens).cast(), 0, 0);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.RSSetViewports(Some(&[viewport]));
            ctx.VSSetShader(&vs, None);
            ctx.PSSetShader(&ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
            ctx.PSSetShaderResources(0, Some(&[src_view.clone(), field_view.clone()]));
            ctx.PSSetSamplers(0, Some(&[sampler.clone()]));
            ctx.OMSetRenderTargets(
                Some(&[target_view.clone()]),
                None::<&ID3D11DepthStencilView>,
            );
            ctx.Draw(3, 0);
            ctx.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            ctx.CopyResource(&staging, &target);
            // Read only the generated proof result. No such CPU read is
            // needed or used when presenting GPU frames to a real surface.
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let sample = |x: usize, y: usize| {
                *mapped
                    .pData
                    .cast::<u8>()
                    .add(y * mapped.RowPitch as usize + 4 * x)
                    .cast::<[u8; 4]>()
            };
            let samples = if flags & 8 == 0 {
                [sample(80, 37), sample(80, 64), sample(80, 90)]
            } else {
                [sample(37, 50), sample(64, 50), sample(90, 50)]
            };
            ctx.Unmap(&staging, 0);
            Ok(samples)
        }
    };
    for (bend, spec, expected) in [
        (0.0, 0.0, [80, 154, 197, 255]),
        (6.0, 0.0, [86, 160, 209, 255]),
        (6.0, 2.0, [88, 160, 205, 255]),
    ] {
        let [inside, outside, _] = render(bend, spec, 3)?;
        println!(
            "bend={bend:.0}, spectrum={spec:.0}: {:?}; outside {:?}",
            inside, outside
        );
        if inside.iter().zip(expected).any(|(&a, b)| a.abs_diff(b) > 1)
            || outside != input[(64 * W + 80) as usize]
        {
            bail!(
                "measured pixels don't match shader target: {inside:?} vs {expected:?}; cap outside sample {outside:?}"
            );
        }
    }
    for (flags, points) in [
        (6, [(80, 42), (80, 64), (80, 85)]),
        (14, [(42, 50), (64, 50), (85, 50)]),
    ] {
        let samples = render(6.0, 0.0, flags)?;
        for (pixel, (x, y)) in samples.into_iter().zip(points) {
            let expected = input[(y * W + x) as usize];
            if pixel.iter().zip(expected).any(|(&a, b)| a.abs_diff(b) > 1) {
                bail!("contour {flags}: got {pixel:?}, expected {expected:?}");
            }
        }
        println!("dual-edge flags={flags}: {samples:?}");
    }
    println!("SYNTHETIC_LENS_RGB_GPU_VERIFIED");
    Ok(())
}
