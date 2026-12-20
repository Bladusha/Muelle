//! Native Windows.UI.Composition GPU glass effect engine:
//! `GaussianBlur` + `Saturation` over `HostBackdropBrush`, plus 1:1 physical-pixel
//! tiled frosted Acrylic micro-grain noise.

use std::sync::RwLock;

use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{
    IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
};
use windows::UI::Composition::{
    CompositionBrush, CompositionEffectBrush, CompositionEffectSourceParameter, CompositionStretch,
    CompositionSurfaceBrush, Compositor,
};
use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Border, CLSID_D2D1GaussianBlur, CLSID_D2D1Saturation, D2D1_BORDER_EDGE_MODE_WRAP,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED,
};
const D2D1_BORDER_MODE_HARD: u32 = 1;
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    GRAPHICS_EFFECT_PROPERTY_MAPPING, IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, Result, h, implement};

#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct D2D1Effect {
    name: RwLock<HSTRING>,
    effect_id: GUID,
    properties: Vec<IPropertyValue>,
    sources: Vec<IGraphicsEffectSource>,
}

impl D2D1Effect {
    fn new(
        name: &HSTRING,
        effect_id: GUID,
        properties: Vec<IPropertyValue>,
        sources: Vec<IGraphicsEffectSource>,
    ) -> IGraphicsEffect {
        Self {
            name: RwLock::new(name.clone()),
            effect_id,
            properties,
            sources,
        }
        .into()
    }
}

impl IGraphicsEffectSource_Impl for D2D1Effect_Impl {}

impl IGraphicsEffect_Impl for D2D1Effect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.read().map(|g| g.clone()).unwrap_or_default())
    }

    fn SetName(&self, name: &HSTRING) -> Result<()> {
        if let Ok(mut guard) = self.name.write() {
            *guard = name.clone();
        }
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for D2D1Effect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.effect_id)
    }

    fn GetNamedPropertyMapping(
        &self,
        _name: &PCWSTR,
        _index: *mut u32,
        _mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.properties.len() as u32)
    }

    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        self.properties
            .get(index as usize)
            .cloned()
            .ok_or_else(|| E_INVALIDARG.into())
    }

    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        self.sources
            .get(index as usize)
            .cloned()
            .ok_or_else(|| E_INVALIDARG.into())
    }

    fn GetSourceCount(&self) -> Result<u32> {
        Ok(self.sources.len() as u32)
    }
}

fn try_create_effect_backdrop(
    compositor: &Compositor,
    host: &windows::UI::Composition::CompositionBackdropBrush,
    blur_radius: f32,
    saturation: f32,
) -> Result<CompositionBrush> {
    let source = CompositionEffectSourceParameter::Create(h!("Backdrop"))?;
    let mut current: IGraphicsEffectSource = source.cast()?;
    let mut root_effect: Option<IGraphicsEffect> = None;

    if (saturation - 1.0).abs() >= 0.01 {
        let sat_prop: IPropertyValue =
            PropertyValue::CreateSingle(saturation.clamp(0.0, 2.0))?.cast()?;
        let sat = D2D1Effect::new(
            h!("Saturation"),
            CLSID_D2D1Saturation,
            vec![sat_prop],
            vec![current],
        );
        current = sat.cast()?;
        root_effect = Some(sat);
    }

    if blur_radius > 0.1 {
        let sigma: IPropertyValue =
            PropertyValue::CreateSingle((blur_radius / 3.0).clamp(0.0, 40.0))?.cast()?;
        let opt: IPropertyValue =
            PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32)?
                .cast()?;
        let border: IPropertyValue = PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD)?.cast()?;
        let blur = D2D1Effect::new(
            h!("GaussianBlur"),
            CLSID_D2D1GaussianBlur,
            vec![sigma, opt, border],
            vec![current],
        );
        root_effect = Some(blur);
    }

    let Some(effect) = root_effect else {
        return Ok(host.cast()?);
    };
    let factory = compositor.CreateEffectFactory(&effect)?;
    let brush = factory.CreateBrush()?;
    brush.SetSourceParameter(h!("Backdrop"), host)?;
    Ok(brush.cast()?)
}

/// Builds a GPU-accelerated `HostBackdropBrush` wrapped in `Saturation` and
/// `GaussianBlur` effects, gracefully falling back to a bare host backdrop brush.
pub fn create_backdrop_brush(
    compositor: &Compositor,
    blur_radius: f32,
    saturation: f32,
) -> Result<CompositionBrush> {
    let host = compositor.CreateHostBackdropBrush()?;
    if blur_radius <= 0.1 && (saturation - 1.0).abs() < 0.01 {
        return Ok(host.cast()?);
    }
    match try_create_effect_backdrop(compositor, &host, blur_radius, saturation) {
        Ok(brush) => Ok(brush),
        Err(_) => Ok(host.cast()?),
    }
}

/// A diagnostic fixed affine translation of the live host backdrop. Successful
/// creation proves only graph support, not that visible pixels were refracted.
pub fn try_translated_host_brush(
    compositor: &Compositor,
    dx: f32,
    dy: f32,
) -> Result<CompositionBrush> {
    use windows::Win32::Graphics::Direct2D::CLSID_D2D12DAffineTransform;
    if !dx.is_finite() || !dy.is_finite() {
        return Err(E_INVALIDARG.into());
    }
    let source = CompositionEffectSourceParameter::Create(h!("Backdrop"))?;
    let matrix = [1.0, 0.0, 0.0, 1.0, dx, dy];
    let props = vec![
        PropertyValue::CreateUInt32(1)? // D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR
            .cast()?,
        PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD)?.cast()?,
        PropertyValue::CreateSingleArray(&matrix)?.cast()?,
        PropertyValue::CreateSingle(0.0)?.cast()?,
    ];
    let affine = D2D1Effect::new(
        h!("AffineProbe"),
        CLSID_D2D12DAffineTransform,
        props,
        vec![source.cast()?],
    );
    let brush = compositor.CreateEffectFactory(&affine)?.CreateBrush()?;
    brush.SetSourceParameter(h!("Backdrop"), &compositor.CreateHostBackdropBrush()?)?;
    brush.cast()
}

/// Refreshes the underlying `HostBackdropBrush` source on a GPU effect brush.
/// Returns `Ok(true)` if `brush` was a backdrop effect brush that was refreshed.
pub fn refresh_backdrop_brush(compositor: &Compositor, brush: &CompositionBrush) -> Result<bool> {
    let Ok(effect) = brush.cast::<CompositionEffectBrush>() else {
        return Ok(false);
    };
    let host = compositor.CreateHostBackdropBrush()?;
    Ok(effect.SetSourceParameter(h!("Backdrop"), &host).is_ok())
}

/// Generates a deterministic premultiplied BGRA monochrome frosted-glass noise tile.
#[must_use]
pub fn noise_tile_bgra(side: usize) -> Vec<u8> {
    let pixels = side * side;
    let mut bgra = Vec::with_capacity(pixels * 4);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let alpha: u16 = 38;
    for _ in 0..pixels {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let lum = (state & 0xFF) as u16;
        let c = ((lum * alpha) / 255) as u8;
        bgra.push(c);
        bgra.push(c);
        bgra.push(c);
        bgra.push(alpha as u8);
    }
    bgra
}

/// Wraps a `CompositionSurfaceBrush` in a `CLSID_D2D1Border` wrap effect so the
/// micro-grain texture tiles 1:1 at physical pixels across any surface size.
pub fn create_tiled_noise_brush(
    compositor: &Compositor,
    surface_brush: &CompositionSurfaceBrush,
) -> Result<CompositionBrush> {
    surface_brush.SetStretch(CompositionStretch::None)?;
    surface_brush.SetHorizontalAlignmentRatio(0.0)?;
    surface_brush.SetVerticalAlignmentRatio(0.0)?;

    let try_wrap = || -> Result<CompositionBrush> {
        let source = CompositionEffectSourceParameter::Create(h!("Noise"))?;
        let wrap_x: IPropertyValue =
            PropertyValue::CreateUInt32(D2D1_BORDER_EDGE_MODE_WRAP.0 as u32)?.cast()?;
        let wrap_y: IPropertyValue =
            PropertyValue::CreateUInt32(D2D1_BORDER_EDGE_MODE_WRAP.0 as u32)?.cast()?;
        let border = D2D1Effect::new(
            h!("TileNoise"),
            CLSID_D2D1Border,
            vec![wrap_x, wrap_y],
            vec![source.cast()?],
        );
        let factory = compositor.CreateEffectFactory(&border)?;
        let brush = factory.CreateBrush()?;
        brush.SetSourceParameter(h!("Noise"), surface_brush)?;
        Ok(brush.cast()?)
    };

    match try_wrap() {
        Ok(brush) => Ok(brush),
        Err(_) => {
            surface_brush.SetStretch(CompositionStretch::UniformToFill)?;
            Ok(surface_brush.cast()?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_tile_bgra_produces_expected_premultiplied_buffer() {
        let buf = noise_tile_bgra(64);
        assert_eq!(buf.len(), 64 * 64 * 4);
        for px in buf.chunks_exact(4) {
            assert_eq!(px[3], 38);
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
            assert_eq!(px[0], px[1]);
            assert_eq!(px[1], px[2]);
        }
    }

    #[test]
    #[ignore = "Requires Windows desktop composition"]
    fn compositor_builds_gpu_blur_saturation_and_refreshes_backdrop() -> Result<()> {
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        };
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let compositor = Compositor::new()?;
        let brush = create_backdrop_brush(&compositor, 24.0, 1.25)?;
        assert!(
            brush.cast::<CompositionEffectBrush>().is_ok(),
            "expected GPU CompositionEffectBrush for blur+saturation"
        );
        assert!(refresh_backdrop_brush(&compositor, &brush)?);
        Ok(())
    }
}
