//! Dock visual tree: shadow, glass, specular border, dividers, icons, indicators,
//! and labels. It is built once per configuration; only its elements move per frame.

#[cfg(test)]
#[path = "scene/material_tests.rs"]
mod material_tests;
#[path = "scene/optics.rs"]
mod optics;
#[path = "scene/wave.rs"]
mod wave;
pub use wave::WaveConfig;
pub(crate) use wave::WaveProfile;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::Result;
use muelle_core::{
    frame::{DockEdge, Frame as DockFrame},
    layout::{ItemKind, Layout, Rect},
    magnify::{Magnified, Magnifier},
};
use windows::{
    Foundation::TimeSpan,
    UI::{
        Color,
        Composition::{
            AnimationIterationBehavior, CompositionBrush, CompositionColorSpace,
            CompositionGeometricClip, CompositionGradientExtendMode,
            CompositionLinearGradientBrush, CompositionMappingMode, CompositionPathGeometry,
            CompositionRoundedRectangleGeometry, CompositionSpriteShape, CompositionStretch,
            CompositionSurfaceBrush, ContainerVisual, ShapeVisual, SpriteVisual, Visual,
        },
    },
    Win32::Graphics::Direct2D::ID2D1Factory,
    core::{Interface, h},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    appearance::{Glass, Look, Material},
    gfx::{Gfx, LabelBrush},
};
use muelle_shell::{
    app_badges::Badge,
    icons::IconImage,
    taskband::{Progress, ProgressState},
};

#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub light: bool,
    /// Native DWM blur, translucent alpha without a host backdrop, or opaque.
    glass: Glass,
    tint: Color,
    /// A light body with a directional optical contour, not a second tint plane.
    lens: bool,
    optical: Option<optics::Lens>,
    /// Shared text-panel tint over the native blurred backdrop,
    /// with a denser frosted preset and a lighter clear/liquid coating.
    panel_tint: Color,
    /// Top of the light that falls on the glass, fading by the middle.
    sheen: u8,
    /// The rim's brightness at its corners and sides (see `GlassSurface`).
    rim: [u8; 4],
    separator: Color,
    shadow: Color,
    indicator: Color,
    blur_radius: f32,
    saturation: f32,
    noise: f32,
    border_enabled: bool,
    border_width: f32,
    border_color: [u8; 3],
    border_specular: bool,
}

impl Theme {
    pub fn group_style(self) -> crate::gfx::GroupStyle {
        crate::gfx::GroupStyle {
            fill: self.tint,
            sheen: rgba(255, 255, 255, self.sheen),
            rim_top: rgba(255, 255, 255, self.rim[0]),
            rim_bottom: if self.light {
                rgba(0, 0, 0, 38)
            } else {
                rgba(255, 255, 255, self.rim[2])
            },
            slot: if self.light {
                rgba(0, 0, 0, 20)
            } else {
                rgba(255, 255, 255, 22)
            },
            ink: if self.light {
                rgba(20, 24, 30, 235)
            } else {
                rgba(245, 248, 252, 245)
            },
        }
    }
    /// With `Glass::Solid` (`Appearance::Auto` while Windows transparency is
    /// off or energy saver is on) the material is opaque. With
    /// `Glass::Translucent` (explicit themes without DWM host backdrop) it
    /// keeps its translucent finish without attaching a host backdrop brush.
    pub fn new(look: Look) -> Self {
        let Look {
            material,
            light,
            glass,
        } = look;
        let translucent = glass.is_translucent();
        let style = crate::appearance::glass();
        let pick = |clear: Color, solid: Color| if translucent { clear } else { solid };
        let mut tint = match (material, light) {
            (Material::Standard, true) => pick(rgba(255, 255, 255, 46), rgba(226, 226, 228, 255)),
            (Material::Standard, false) => pick(rgba(28, 28, 30, 82), rgba(44, 44, 46, 255)),
            (Material::Frosted, true) => pick(rgba(250, 251, 253, 104), rgba(236, 238, 242, 255)),
            (Material::Frosted, false) => pick(rgba(34, 38, 46, 144), rgba(40, 44, 52, 255)),
            (Material::Clear, _) => pick(rgba(255, 255, 255, 14), rgba(38, 40, 46, 255)),
            (Material::LiquidGlass, true) => {
                pick(rgba(245, 249, 255, 36), rgba(230, 234, 240, 255))
            }
            (Material::LiquidGlass, false) => pick(rgba(22, 28, 38, 68), rgba(34, 40, 50, 255)),
        };
        let (base_sheen, base_rim): (u8, [u8; 4]) = match (material, light) {
            (Material::Standard, _) => (38, [150, 40, 30, 105]),
            (Material::Frosted, true) => (46, [190, 60, 50, 135]),
            (Material::Frosted, false) => (30, [115, 35, 28, 90]),
            // All the light is on the edge, like a lens.
            (Material::Clear, _) => (56, [235, 80, 60, 190]),
            (Material::LiquidGlass, _) if !translucent => (0, [100, 30, 25, 70]),
            (Material::LiquidGlass, true) => (36, [245, 95, 25, 220]),
            (Material::LiquidGlass, false) => (30, [220, 70, 20, 185]),
        };
        let mut panel_tint = match (material, light) {
            // A single translucent coating over the native blur. Do not add
            // another luminosity/tint layer: it makes these panels look solid.
            (Material::Standard, true) => pick(rgba(246, 246, 248, 140), tint),
            (Material::Standard, false) => pick(rgba(40, 40, 44, 128), tint),
            (Material::Frosted, true) => pick(rgba(246, 248, 252, 160), tint),
            (Material::Frosted, false) => pick(rgba(38, 42, 50, 148), tint),
            (Material::Clear, _) => pick(rgba(24, 24, 28, 112), tint),
            (Material::LiquidGlass, true) => pick(rgba(245, 249, 255, 132), tint),
            (Material::LiquidGlass, false) => pick(rgba(26, 32, 42, 120), tint),
        };
        if let Some([r, g, b]) = style
            .tint_color
            .as_deref()
            .and_then(muelle_config::parse_hex_color)
        {
            tint = rgba(r, g, b, tint.A);
            panel_tint = rgba(r, g, b, panel_tint.A);
        }
        if translucent && let Some(pct) = style.tint_opacity {
            let alpha = ((u16::from(pct.min(100)) * 255 + 50) / 100) as u8;
            tint.A = alpha;
            panel_tint.A = alpha.max(24);
        }
        let sheen = ((u32::from(base_sheen) * style.sheen.min(200)) / 100).min(255) as u8;
        let mut rim = base_rim.map(|a| {
            if !style.border_enabled {
                0
            } else {
                ((u32::from(a) * style.border_opacity.min(200)) / 100).min(255) as u8
            }
        });
        if style.border_enabled && !style.border_specular {
            let sum: u32 = rim.iter().map(|&v| u32::from(v)).sum();
            let avg = (sum / 4) as u8;
            rim = [avg; 4];
        }
        let border_color = style
            .border_color
            .as_deref()
            .and_then(muelle_config::parse_hex_color)
            .unwrap_or([255, 255, 255]);
        let liquid =
            (material == Material::LiquidGlass).then(|| optics::Lens::new(light, glass, &style));
        let optical = liquid.filter(|_| translucent);
        Self {
            light,
            glass,
            tint: liquid.map_or(tint, |p| p.body),
            lens: optical.is_some(),
            optical,
            panel_tint: liquid.map_or(panel_tint, |p| p.panel),
            sheen: if liquid.is_some() { 0 } else { sheen },
            rim: liquid.map_or(rim, |p| p.rim),
            separator: if light {
                rgba(0, 0, 0, 56)
            } else {
                rgba(255, 255, 255, 64)
            },
            shadow: if light {
                rgba(0, 0, 0, 56)
            } else {
                rgba(0, 0, 0, 96)
            },
            indicator: if light {
                rgba(0, 0, 0, 170)
            } else {
                rgba(255, 255, 255, 215)
            },
            blur_radius: style.blur_radius.min(60) as f32,
            saturation: style.saturation.min(200) as f32 / 100.0,
            noise: liquid.map_or(style.noise.min(100) as f32 / 100.0, |p| p.grain),
            border_enabled: style.border_enabled,
            border_width: style.border_width.clamp(5, 30) as f32 / 10.0,
            border_color,
            border_specular: style.border_specular,
        }
    }

    /// The menu bar: the same material, a little denser so that the clock
    /// and the status items stay readable over any wallpaper.
    pub(crate) fn for_bar(look: Look) -> Self {
        let pick = |clear: Color, solid: Color| {
            if look.glass.is_translucent() {
                clear
            } else {
                solid
            }
        };
        let tint = match (look.material, look.light) {
            (Material::Standard, true) => pick(rgba(255, 255, 255, 110), rgba(236, 236, 238, 255)),
            (Material::Standard, false) => pick(rgba(24, 24, 26, 120), rgba(36, 36, 38, 255)),
            (Material::Frosted, true) => pick(rgba(250, 251, 253, 136), rgba(238, 240, 244, 255)),
            (Material::Frosted, false) => pick(rgba(28, 32, 40, 184), rgba(38, 42, 50, 255)),
            (Material::Clear, _) => pick(rgba(0, 0, 0, 38), rgba(30, 32, 38, 255)),
            (Material::LiquidGlass, true) => {
                pick(rgba(245, 249, 255, 112), rgba(236, 240, 246, 255))
            }
            (Material::LiquidGlass, false) => pick(rgba(22, 28, 38, 136), rgba(30, 36, 46, 255)),
        };
        let base = Self::new(look);
        let style = crate::appearance::glass();
        let mut tint = base.optical.map_or(tint, |p| p.bar);
        if style.tint_color.is_some() {
            tint = rgba(base.tint.R, base.tint.G, base.tint.B, tint.A);
        }
        if style.tint_opacity.is_some() {
            tint.A = base.tint.A;
        }
        Self { tint, ..base }
    }

    /// The bar in exactly the colour of the window under it: opaque and
    /// without coating, so the wallpaper cannot shade it unevenly.
    pub(crate) fn tinted(self, [r, g, b]: [u8; 3]) -> Self {
        Self {
            tint: rgba(r, g, b, 255),
            lens: false,
            optical: None,
            ..self
        }
    }

    /// One live backdrop and one tint. Liquid Glass has no full-plate white
    /// coating or extra blur pass; its reflections are built on the contour.
    pub(crate) fn fills(&self, gfx: &Gfx) -> Result<Vec<CompositionBrush>> {
        let c = &gfx.compositor;
        let mut fills = Vec::with_capacity(3);
        if self.glass.has_backdrop() {
            fills.push(self.backdrop_brush(gfx)?);
        }
        fills.push(c.CreateColorBrushWithColor(self.tint)?.cast()?);
        Ok(fills)
    }

    /// Inside the frame around the icon a dragged app would join.
    fn merge_fill(&self) -> Color {
        if self.light {
            rgba(255, 255, 255, 120)
        } else {
            rgba(255, 255, 255, 46)
        }
    }

    pub(crate) fn popup_fill(&self) -> Color {
        self.panel_tint
    }

    pub(crate) fn popup_border(&self) -> Color {
        if !self.border_enabled || self.rim == [0; 4] {
            return rgba(0, 0, 0, 0);
        }
        let [r, g, b] = self.border_color;
        if self.light && self.border_color == [255, 255, 255] {
            rgba(
                0,
                0,
                0,
                ((34 * u32::from(self.rim[1].max(1))) / 40).min(255) as u8,
            )
        } else {
            rgba(r, g, b, self.rim[1])
        }
    }

    pub(crate) fn backdrop_brush(&self, gfx: &Gfx) -> Result<CompositionBrush> {
        Ok(muelle_shell::glass_fx::create_backdrop_brush(
            &gfx.compositor,
            self.blur_radius,
            self.saturation,
        )?)
    }

    pub(crate) fn noise_opacity(&self) -> f32 {
        if self.glass.is_translucent() {
            self.noise
        } else {
            0.0
        }
    }

    pub(crate) fn effective_stroke(&self, scale: f32) -> f32 {
        if self.border_enabled {
            (scale * self.border_width).max(0.5)
        } else {
            0.0
        }
    }

    fn optical_edge(&self) -> Option<optics::Lens> {
        self.optical.filter(|p| {
            self.border_enabled && self.border_specular && self.rim[0] > 0 && p.has_sheen()
        })
    }

    pub(crate) fn has_backdrop(&self) -> bool {
        self.glass.has_backdrop()
    }

    pub(crate) fn tint_color(&self) -> Color {
        self.tint
    }

    /// All custom popups share the owner's material and text-panel translucency.
    /// No second context-menu palette; Windows' solid fallback is preserved.
    pub(crate) fn for_popup_look(look: Look) -> Self {
        let theme = Self::new(look);
        Self {
            tint: theme.panel_tint,
            ..theme
        }
    }

    /// A fixed-size blurred panel using the owner's tint, coating and rim.
    pub fn panel(
        &self,
        gfx: &Gfx,
        size: Vector2,
        radius: f32,
        scale: f32,
    ) -> Result<ContainerVisual> {
        let stroke = self.effective_stroke(scale);
        let panel = Self {
            tint: self.panel_tint,
            // Keep the native blur visible without a second milky coating.
            sheen: if self.lens { self.sheen } else { 0 },
            ..*self
        };
        let material =
            GlassSurface::build(gfx, panel, radius, stroke, DockEdge::Bottom, scale, false)?;
        material.glass.SetSize(size)?;
        material.outline.SetSize(size)?;
        material.rim.SetSize(size)?;
        material
            .rim_geometry
            .SetSize(v2(size.X - stroke, size.Y - stroke))?;
        let root = gfx.compositor.CreateContainerVisual()?;
        root.SetSize(size)?;
        root.Children()?.InsertAtTop(&material.glass)?;
        if self.border_enabled {
            root.Children()?.InsertAtTop(&material.rim)?;
        }
        Ok(root)
    }
}

/// The material is shared so dock and preview panels follow the same theme
/// and opaque fallback when Windows transparency is disabled.
struct GlassSurface {
    glass: ContainerVisual,
    gpu_lens: Option<SpriteVisual>,
    outline: CompositionRoundedRectangleGeometry,
    outline_clip: CompositionGeometricClip,
    rim: ShapeVisual,
    rim_shape: CompositionSpriteShape,
    bevel: Option<[CompositionSpriteShape; 2]>,
    lens_accents: [Option<CompositionSpriteShape>; 2],
    lens_lights: Vec<AnchoredLensLight>,
    rim_geometry: CompositionRoundedRectangleGeometry,
}

impl GlassSurface {
    fn build(
        gfx: &Gfx,
        theme: Theme,
        radius: f32,
        stroke: f32,
        edge: DockEdge,
        scale: f32,
        dock_lens: bool,
    ) -> Result<Self> {
        let c = &gfx.compositor;
        let glass = c.CreateContainerVisual()?;
        let outline = c.CreateRoundedRectangleGeometry()?;
        outline.SetCornerRadius(v2(radius, radius))?;
        let outline_clip = c.CreateGeometricClipWithGeometry(&outline)?;
        glass.SetClip(&outline_clip)?;
        let mut lens_lights = Vec::new();

        let mut fills = theme.fills(gfx)?;
        if theme.sheen > 0 {
            let sheen = c.CreateLinearGradientBrush()?;
            let (start, end) = reflection_axis(edge);
            sheen.SetStartPoint(start)?;
            sheen.SetEndPoint(end)?;
            let stops = sheen.ColorStops()?;
            stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(
                0.0,
                rgba(255, 255, 255, theme.sheen),
            )?)?;
            let falloff = 0.55;
            stops.Append(
                &c.CreateColorGradientStopWithOffsetAndColor(falloff, rgba(255, 255, 255, 0))?,
            )?;
            fills.push(sheen.cast()?);
        }
        let gpu_lens = if dock_lens
            && theme.optical.is_some_and(|p| p.clear_enabled)
            && theme.has_backdrop()
        {
            let sprite = c.CreateSpriteVisual()?;
            sprite.SetIsVisible(false)?;
            Some(sprite)
        } else {
            None
        };
        for (index, brush) in fills.iter().enumerate() {
            let fill = c.CreateSpriteVisual()?;
            fill.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            fill.SetBrush(brush)?;
            glass.Children()?.InsertAtTop(&fill)?;
            // Below the existing tint and glints, above normal DWM backdrop.
            if index == 0
                && let Some(lens) = &gpu_lens
            {
                glass.Children()?.InsertAtTop(lens)?;
            }
        }
        if theme.noise_opacity() > 0.01
            && let Ok(noise_brush) = gfx.frosted_noise_brush()
        {
            let noise = c.CreateSpriteVisual()?;
            noise.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            noise.SetBrush(&noise_brush)?;
            noise.SetOpacity(theme.noise_opacity() * 0.85)?;
            glass.Children()?.InsertAtTop(&noise)?;
        }

        // A shape centred on the outline is clipped to its inner half. The
        // wide shoulder plus narrower crease give depth without fogging the body.
        // Both shapes share the clip path, including every hover-wave transition.
        let bevel = if let Some(optics) = theme.optical_edge()
            && stroke > 0.0
        {
            let (start, end) = reflection_axis(edge);
            let mut edge_shape = |colors: [Color; 4], width: f32| -> Result<_> {
                let brush = c.CreateLinearGradientBrush()?;
                brush.SetStartPoint(start)?;
                brush.SetEndPoint(end)?;
                let stops = brush.ColorStops()?;
                for (offset, color) in optics::STOPS.into_iter().zip(colors) {
                    stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(offset, color)?)?;
                }
                let shape = c.CreateSpriteShapeWithGeometry(&outline)?;
                shape.SetStrokeBrush(&brush)?;
                shape.SetStrokeThickness(2.0 * width * scale)?;
                keep_dock_light(&brush, &mut lens_lights, dock_lens, false)?;
                Ok(shape)
            };
            let [shoulder, crease] = optics::Lens::inset_dips(theme.border_width);
            let shapes = [
                edge_shape(optics.shoulder, shoulder)?,
                edge_shape(optics.crease, crease)?,
            ];
            let layer = c.CreateShapeVisual()?;
            layer.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            for shape in &shapes {
                layer.Shapes()?.Append(shape)?;
            }
            glass.Children()?.InsertAtTop(&layer)?;
            Some(shapes)
        } else {
            None
        };

        // Separate low-cost interior strokes; no extra blur or capture.
        // On the dock they share exactly the same live glass contour.
        let mut lens_accents = [None, None];
        if dock_lens
            && let Some(lens) = theme.optical
            && lens.accents.iter().any(Option::is_some)
        {
            let layer = c.CreateShapeVisual()?;
            layer.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            let (start, end) = reflection_axis(edge);
            for (index, (slot, accent)) in lens_accents.iter_mut().zip(lens.accents).enumerate() {
                if let Some(accent) = accent {
                    let brush = c.CreateLinearGradientBrush()?;
                    brush.SetStartPoint(start)?;
                    brush.SetEndPoint(end)?;
                    brush.SetInterpolationSpace(CompositionColorSpace::RgbLinear)?;
                    let stops = brush.ColorStops()?;
                    for (at, color) in optics::STOPS.into_iter().zip(accent.colors) {
                        stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(at, color)?)?;
                    }
                    let shape = c.CreateSpriteShapeWithGeometry(&outline)?;
                    shape.SetStrokeBrush(&brush)?;
                    shape.SetStrokeThickness(2.0 * scale * accent.width)?;
                    keep_dock_light(&brush, &mut lens_lights, true, index == 1)?;
                    layer.Shapes()?.Append(&shape)?;
                    *slot = Some(shape);
                }
            }
            glass.Children()?.InsertAtTop(&layer)?;
        }

        let rim_brush = c.CreateLinearGradientBrush()?;
        let (start, end) = if theme.lens {
            reflection_axis(edge)
        } else {
            (v2(0.0, 0.0), v2(1.0, 1.0))
        };
        rim_brush.SetStartPoint(start)?;
        rim_brush.SetEndPoint(end)?;
        rim_brush.SetInterpolationSpace(CompositionColorSpace::RgbLinear)?;
        let stops = rim_brush.ColorStops()?;
        let [br, bg, bb] = theme.border_color;
        for (at, alpha) in [0.0, 0.35, 0.65, 1.0].into_iter().zip(theme.rim) {
            stops.Append(
                &c.CreateColorGradientStopWithOffsetAndColor(at, rgba(br, bg, bb, alpha))?,
            )?;
        }
        let rim_geometry = c.CreateRoundedRectangleGeometry()?;
        rim_geometry.SetOffset(v2(stroke / 2.0, stroke / 2.0))?;
        rim_geometry.SetCornerRadius(v2(
            (radius - stroke / 2.0).max(0.5),
            (radius - stroke / 2.0).max(0.5),
        ))?;
        let rim_shape = c.CreateSpriteShapeWithGeometry(&rim_geometry)?;
        rim_shape.SetStrokeBrush(&rim_brush)?;
        rim_shape.SetStrokeThickness(stroke)?;
        keep_dock_light(
            &rim_brush,
            &mut lens_lights,
            dock_lens && theme.lens && stroke > 0.0,
            false,
        )?;
        let rim = c.CreateShapeVisual()?;
        rim.Shapes()?.Append(&rim_shape)?;
        rim.SetIsVisible(theme.border_enabled && stroke > 0.0)?;
        Ok(Self {
            glass,
            gpu_lens,
            outline,
            outline_clip,
            rim,
            rim_shape,
            bevel,
            lens_accents,
            lens_lights,
            rim_geometry,
        })
    }
}

#[cfg(test)]
mod liquid_edge_tests {
    use super::*;
    use muelle_core::{
        layout::{Metrics, layout},
        magnify::{Magnifier, magnify},
    };

    #[test]
    fn lens_bevel_respects_opacity_and_material_controls() {
        for light in [false, true] {
            for material in Material::ALL {
                for glass in Glass::ALL {
                    let theme = Theme::new(Look {
                        material,
                        light,
                        glass,
                    });
                    let enabled = material == Material::LiquidGlass && glass.is_translucent();
                    assert_eq!(theme.optical_edge().is_some(), enabled);
                    if let Some(optics) = theme.optical_edge() {
                        assert!(optics.body.A <= 31 && optics.panel.A >= 112);
                        assert!(optics.rim[0] > optics.crease[0].A);
                        assert!(optics.crease[0].A > optics.shoulder[0].A);
                        assert_eq!(theme.sheen, 0, "avoid a second plate coating");
                    }
                    for muted in [
                        Theme {
                            border_enabled: false,
                            ..theme
                        },
                        Theme {
                            border_specular: false,
                            ..theme
                        },
                        Theme {
                            rim: [0; 4],
                            ..theme
                        },
                    ] {
                        assert!(muted.optical_edge().is_none());
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "Offscreen Windows compositor; no visible window or preference changes"]
    fn liquid_bevel_reuses_clip_geometry_through_wave_transitions() -> Result<()> {
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        };
        // SAFETY: this test owns a dispatcher and compositor on its private thread.
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let scale = 1.25;
        let layout = layout(&[ItemKind::Icon; 4], &Metrics::DEFAULT.scaled(scale));
        let icon = layout.slots[1].rect;
        let magnifier = Magnifier {
            range: 144.0 * scale,
            max_scale: 1.6,
            focused: false,
        };
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for border_enabled in [true, false] {
                let lens_style = muelle_config::GlassStyle {
                    border_enabled,
                    lens: muelle_config::LensStyle {
                        enabled: true,
                        spectral: 40,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let theme = Theme {
                    border_enabled,
                    optical: Some(optics::Lens::new(true, Glass::Blurred, &lens_style)),
                    ..Theme::new(Look {
                        material: Material::LiquidGlass,
                        light: true,
                        glass: Glass::Blurred,
                    })
                };
                let scene = Scene::build(
                    &gfx,
                    &SceneInput {
                        layout: &layout,
                        contents: &[SlotContent::default(); 4],
                        theme,
                        scale,
                        frame: DockFrame::new(edge, (0.0, 0.0), layout.height),
                        remove_label: None,
                    },
                )?;
                assert_eq!(scene.bevel.is_some(), border_enabled);
                assert_eq!(
                    scene.lens_accents.iter().flatten().count(),
                    if border_enabled { 2 } else { 0 }
                );
                for amount in [0.0, 0.015, 0.13, 0.55, 1.0, 0.85, 0.013, 0.0] {
                    let state = magnify(&layout, icon.x + icon.width / 2.0, amount, &magnifier);
                    scene.apply(&Frame {
                        state: &state,
                        hovered: None,
                        lifts: &[0.0; 4],
                        drag: None,
                        target: None,
                        slide: 0.0,
                        snap: false,
                        show_labels: false,
                        wave: WaveConfig::default(),
                    })?;
                    let using_wave = scene.wave_profile(&state, WaveConfig::default()).is_some();
                    assert_eq!(scene.using_wave.get(), using_wave);
                    if let Some([shoulder, crease]) = &scene.bevel {
                        let clip = if using_wave {
                            &scene.wave_clip
                        } else {
                            &scene.outline_clip
                        };
                        let outline = clip.Geometry()?;
                        assert!(shoulder.Geometry()? == outline && crease.Geometry()? == outline);
                        for shape in scene.lens_accents.iter().flatten() {
                            assert!(shape.Geometry()? == outline);
                            let brush = shape
                                .StrokeBrush()?
                                .cast::<CompositionLinearGradientBrush>()?;
                            assert!(brush.ColorStops()?.GetAt(0)?.Color()?.A > 0);
                        }
                        assert!(shoulder.StrokeThickness()? > crease.StrokeThickness()?);
                        let (base, pane) = scene.lens_light_frame.get().unwrap();
                        let expected = lens_light_points(edge, base, pane, false);
                        let brush = crease
                            .StrokeBrush()?
                            .cast::<CompositionLinearGradientBrush>()?;
                        assert_eq!(brush.MappingMode()?, CompositionMappingMode::Absolute);
                        assert_eq!(brush.ExtendMode()?, CompositionGradientExtendMode::Clamp);
                        assert_eq!((brush.StartPoint()?, brush.EndPoint()?), expected);
                        let start = brush.StartPoint()?;
                        match edge {
                            DockEdge::Bottom => assert!((pane.y + start.Y - base.y).abs() < 0.001),
                            DockEdge::Left => {
                                assert!((pane.x + start.X - base.x - base.width).abs() < 0.001)
                            }
                            DockEdge::Right => assert!((pane.x + start.X - base.x).abs() < 0.001),
                        }
                    } else {
                        assert!(scene.wave_rim_geometry.Path().is_err());
                    }
                }
            }
        }
        Ok(())
    }
}

/// Outline of the icon a dragged app would join in a group.
const MERGE_ACCENT: Color = rgba(80, 150, 255, 230);

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

/// The highlight follows the dock's depth, even when its long axis is vertical.
fn reflection_axis(edge: DockEdge) -> (Vector2, Vector2) {
    match edge {
        DockEdge::Bottom => (v2(0.0, 0.0), v2(0.0, 1.0)),
        DockEdge::Left => (v2(1.0, 0.0), v2(0.0, 0.0)),
        DockEdge::Right => (v2(0.0, 0.0), v2(1.0, 0.0)),
    }
}

struct AnchoredLensLight {
    brush: CompositionLinearGradientBrush,
    along: bool,
}

fn keep_dock_light(
    brush: &CompositionLinearGradientBrush,
    lights: &mut Vec<AnchoredLensLight>,
    enabled: bool,
    along: bool,
) -> Result<()> {
    if enabled {
        brush.SetMappingMode(CompositionMappingMode::Absolute)?;
        brush.SetExtendMode(CompositionGradientExtendMode::Clamp)?;
        lights.push(AnchoredLensLight {
            brush: brush.clone(),
            along,
        });
    }
    Ok(())
}

fn lens_light_points(
    edge: DockEdge,
    baseline: Rect,
    pane: Rect,
    along: bool,
) -> (Vector2, Vector2) {
    let x = baseline.x - pane.x;
    let y = baseline.y - pane.y;
    if along {
        return if edge.is_vertical() {
            (v2(0.0, y), v2(0.0, y + baseline.height))
        } else {
            (v2(x, 0.0), v2(x + baseline.width, 0.0))
        };
    }
    // Refer to the resting plate, not the current bounding box of the dome.
    // Upper raised points clamp to the same highlight as the flat top rail.
    match edge {
        DockEdge::Bottom => (v2(0.0, y), v2(0.0, y + baseline.height)),
        DockEdge::Left => (v2(x + baseline.width, 0.0), v2(x, 0.0)),
        DockEdge::Right => (v2(x, 0.0), v2(x + baseline.width, 0.0)),
    }
}

#[derive(Clone, Copy, Default)]
pub struct SlotContent<'a> {
    pub icon: Option<&'a CompositionSurfaceBrush>,
    pub label: Option<&'a LabelBrush>,
    pub running: bool,
    /// App icon shown in the corner of a minimized-window thumbnail.
    pub badge: Option<&'a CompositionSurfaceBrush>,
}

pub struct SceneInput<'a> {
    pub layout: &'a Layout,
    pub contents: &'a [SlotContent<'a>],
    pub theme: Theme,
    pub scale: f32,
    /// Where the resting dock sits in the visual window, and on which edge:
    /// every position the scene draws goes through it.
    pub frame: DockFrame,
    /// Shown above an icon dragged out of the dock.
    pub remove_label: Option<&'a LabelBrush>,
}

/// Diameter of the open-app indicator dot, in physical pixels.
pub(crate) fn indicator_size(scale: f32) -> f32 {
    (4.0 * scale).round()
}

/// Space between the open-app indicator dot and the outer edge of the dock glass.
fn indicator_edge_margin(scale: f32) -> f32 {
    (2.0 * scale).round()
}

/// Minimum screen-edge padding so the open-app dot sits cleanly inside the dock
/// glass with breathing room below icons, even in compact density or when a
/// crowded dock shrinks to fit the display.
pub(crate) fn indicator_gutter(scale: f32) -> f32 {
    3.0 * scale + indicator_size(scale) + indicator_edge_margin(scale)
}

/// Cross-axis position of the open-app dot in dock coordinates.
fn indicator_y(dock_height: f32, scale: f32) -> f32 {
    dock_height - indicator_size(scale) - indicator_edge_margin(scale)
}

/// App badge on a minimized-window thumbnail: side relative to the slot, and
/// how much of it lies inside the slot.
pub const BADGE_SIZE: f32 = 0.42;
pub const BADGE_INSIDE: f32 = 0.85;

/// A native attention request, deliberately without a fabricated unread count.
/// Its vector is allocated on first use and only transformed during animation.
pub(crate) struct AttentionBadge {
    pub(crate) visual: ShapeVisual,
    visible: bool,
}

impl AttentionBadge {
    pub(crate) fn new(gfx: &Gfx, theme: Theme) -> Result<Self> {
        let c = &gfx.compositor;
        let circle = c.CreateEllipseGeometry()?;
        circle.SetCenter(v2(0.5, 0.5))?;
        circle.SetRadius(v2(0.43, 0.43))?;
        let shape = c.CreateSpriteShapeWithGeometry(&circle)?;
        shape.SetFillBrush(&c.CreateColorBrushWithColor(if theme.light {
            rgba(255, 59, 48, 255)
        } else {
            rgba(255, 69, 58, 255)
        })?)?;
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(if theme.light {
            rgba(255, 255, 255, 245)
        } else {
            rgba(38, 38, 40, 245)
        })?)?;
        shape.SetStrokeThickness(0.12)?;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(1.0, 1.0))?;
        visual.Shapes()?.Append(&shape)?;
        visual.SetIsVisible(false)?;
        Ok(Self {
            visual,
            visible: false,
        })
    }

    pub(crate) fn set_visible(&mut self, visible: bool) -> Result<()> {
        if self.visible != visible {
            self.visual.SetIsVisible(visible)?;
            self.visible = visible;
        }
        Ok(())
    }

    pub(crate) fn place(&self, icon: Rect, scale: f32, opacity: f32, snap: bool) -> Result<()> {
        if !self.visible {
            return Ok(());
        }
        let rect = attention_rect(icon, scale);
        let fit = |value: f32| if snap { value.round() } else { value };
        self.visual
            .SetScale(Vector3::new(fit(rect.width), fit(rect.height), 1.0))?;
        self.visual.SetOffset(v3(fit(rect.x), fit(rect.y)))?;
        self.visual.SetOpacity(opacity)?;
        Ok(())
    }
}

/// Where an app's own overlay icon goes (issue #65): its unread count or
/// status, at the top right of the dock icon as a macOS badge, a little
/// past its corner so it reads as on top of the icon.
fn overlay_rect(icon: Rect) -> Rect {
    let side = icon.width.min(icon.height) * 0.42;
    Rect {
        x: icon.x + icon.width - side * 0.85,
        y: icon.y - side * 0.15,
        width: side,
        height: side,
    }
}

/// Where an app's progress bar goes: across the bottom of its icon, inside
/// it, as macOS draws a download's.
fn progress_rect(icon: Rect, scale: f32) -> Rect {
    let width = icon.width * 0.78;
    let height = (icon.height * 0.1)
        .clamp(3.0 * scale, 8.0 * scale)
        .min(icon.height * 0.2);
    Rect {
        x: icon.x + (icon.width - width) / 2.0,
        y: icon.y + icon.height * 0.92 - height,
        width,
        height,
    }
}

/// The colours of the taskbar's own progress bars: green while working,
/// yellow when paused, red on an error.
fn progress_color(state: ProgressState) -> Color {
    match state {
        ProgressState::Normal | ProgressState::Indeterminate => rgba(52, 199, 89, 255),
        ProgressState::Paused => rgba(255, 204, 0, 255),
        ProgressState::Error => rgba(255, 69, 58, 255),
    }
}

/// How long an indeterminate bar takes to fade out and back.
const BUSY_PULSE: TimeSpan = TimeSpan {
    Duration: 14_000_000,
};

/// An app's progress bar on its icon (see `overlays`): a dark track with a
/// coloured fill. An indeterminate bar is full and pulses; the compositor
/// runs that animation, so it costs the dock no frames.
struct ProgressBar {
    shown: Progress,
    visual: ContainerVisual,
    /// Rounds the bar's ends; sized with it.
    clip: CompositionRoundedRectangleGeometry,
    fill: SpriteVisual,
}

impl ProgressBar {
    fn new(gfx: &Gfx, progress: Progress) -> Result<Self> {
        let c = &gfx.compositor;
        let visual = c.CreateContainerVisual()?;
        let clip = c.CreateRoundedRectangleGeometry()?;
        visual.SetClip(&c.CreateGeometricClipWithGeometry(&clip)?)?;
        let track = c.CreateSpriteVisual()?;
        track.SetBrush(&c.CreateColorBrushWithColor(rgba(24, 24, 26, 175))?)?;
        track.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        let fill = c.CreateSpriteVisual()?;
        let children = visual.Children()?;
        children.InsertAtTop(&track)?;
        children.InsertAtTop(&fill)?;
        let bar = Self {
            shown: progress,
            visual,
            clip,
            fill,
        };
        bar.paint(gfx, progress, None)?;
        Ok(bar)
    }

    /// Shows `progress`; a repeated value changes nothing.
    fn show(&mut self, gfx: &Gfx, progress: Progress) -> Result<()> {
        if progress != self.shown {
            self.paint(gfx, progress, Some(self.shown))?;
            self.shown = progress;
        }
        Ok(())
    }

    fn paint(&self, gfx: &Gfx, progress: Progress, before: Option<Progress>) -> Result<()> {
        let busy = progress.state == ProgressState::Indeterminate;
        if before.map(|before| before.state) != Some(progress.state) {
            let c = &gfx.compositor;
            self.fill
                .SetBrush(&c.CreateColorBrushWithColor(progress_color(progress.state))?)?;
            self.fill.StopAnimation(h!("Opacity"))?;
            self.fill.SetOpacity(1.0)?;
            if busy {
                let pulse = c.CreateScalarKeyFrameAnimation()?;
                pulse.InsertKeyFrame(0.0, 1.0)?;
                pulse.InsertKeyFrame(0.5, 0.35)?;
                pulse.InsertKeyFrame(1.0, 1.0)?;
                pulse.SetDuration(BUSY_PULSE)?;
                pulse.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                self.fill.StartAnimation(h!("Opacity"), &pulse)?;
            }
        }
        let done = if busy {
            1.0
        } else {
            progress.fraction.clamp(0.0, 1.0)
        };
        self.fill.SetRelativeSizeAdjustment(v2(done, 1.0))?;
        Ok(())
    }

    fn place(&self, icon: Rect, scale: f32, opacity: f32, snap: bool) -> Result<()> {
        let rect = progress_rect(icon, scale);
        let fit = |value: f32| if snap { value.round() } else { value };
        let size = v2(fit(rect.width), fit(rect.height));
        self.visual.SetOffset(v3(fit(rect.x), fit(rect.y)))?;
        self.visual.SetSize(size)?;
        self.clip.SetSize(size)?;
        self.clip.SetCornerRadius(v2(size.Y / 2.0, size.Y / 2.0))?;
        self.visual.SetOpacity(opacity)?;
        Ok(())
    }
}

fn attention_rect(icon: Rect, scale: f32) -> Rect {
    let side = (icon.width * 0.25)
        .clamp(8.0 * scale, 14.0 * scale)
        .min(icon.width.min(icon.height) * 0.45);
    let inset = scale.min((icon.width - side) / 2.0).max(0.0);
    Rect {
        x: icon.x + icon.width - side - inset,
        y: icon.y + inset,
        width: side,
        height: side,
    }
}

#[cfg(test)]
mod attention_tests {
    use super::*;
    use muelle_core::{
        layout::{Metrics, layout},
        magnify::{Magnifier, magnify},
    };

    #[test]
    fn attention_stays_inside_small_magnified_and_high_dpi_icons() {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            for width in [16.0, 32.0, 48.0, 96.0] {
                let icon = Rect {
                    x: 17.0,
                    y: -32.0,
                    width: width * scale,
                    height: width * scale,
                };
                let overlay = overlay_rect(icon);
                assert!(
                    overlay.width > 0.0 && overlay.x + overlay.width > icon.x + icon.width * 0.8
                );
                assert!(overlay.y <= icon.y && overlay.y + overlay.height > icon.y);
                let badge = attention_rect(icon, scale);
                assert!(badge.x >= icon.x && badge.y >= icon.y);
                assert!(badge.x + badge.width <= icon.x + icon.width);
                assert!(badge.y + badge.height <= icon.y + icon.height);
                assert!(badge.width > 0.0);
            }
        }
    }

    #[test]
    #[ignore = "Requires Windows desktop composition"]
    fn windows_app_badges_show_counts_and_dots_at_the_icons_corner() -> Result<()> {
        use muelle_shell::app_badges::Badge;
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
        let gfx = Gfx::new()?;
        let scale = 1.25;
        let layout = layout(
            &[ItemKind::Icon, ItemKind::Icon],
            &Metrics::DEFAULT.scaled(scale),
        );
        let contents = [SlotContent::default(); 2];
        let mut scene = Scene::build(
            &gfx,
            &SceneInput {
                layout: &layout,
                contents: &contents,
                theme: Theme::new(Look {
                    material: crate::appearance::Material::Standard,
                    light: true,
                    glass: Glass::Blurred,
                }),
                scale,
                frame: DockFrame::new(DockEdge::Bottom, (0.0, 0.0), layout.height),
                remove_label: None,
            },
        )?;
        let visual = |scene: &Scene, index: usize| {
            scene.counts[index]
                .as_ref()
                .map(|(_, visual, aspect)| (visual.clone(), *aspect))
        };
        scene.set_counts(&gfx, [Some(Badge::Count(7)), Some(Badge::Dot)].into_iter())?;
        let (seven, round) = visual(&scene, 0).ok_or_else(|| anyhow::anyhow!("no count"))?;
        let (_, dot) = visual(&scene, 1).ok_or_else(|| anyhow::anyhow!("no dot"))?;
        // One digit and a dot are circles.
        assert!((round - 1.0).abs() < 0.01 && (dot - 1.0).abs() < 0.01);
        // The same badge keeps its visual; another count makes a new one,
        // wider for more digits.
        scene.set_counts(&gfx, [Some(Badge::Count(7)), Some(Badge::Dot)].into_iter())?;
        assert!(visual(&scene, 0).is_some_and(|(kept, _)| kept == seven));
        scene.set_counts(
            &gfx,
            [Some(Badge::Count(128)), Some(Badge::Dot)].into_iter(),
        )?;
        let (many, wide) = visual(&scene, 0).ok_or_else(|| anyhow::anyhow!("no count"))?;
        assert!(many != seven && wide > 1.3);
        let state = magnify(
            &layout,
            24.0 * scale,
            1.0,
            &Magnifier {
                range: 144.0 * scale,
                max_scale: 1.6,
                focused: false,
            },
        );
        scene.apply(&Frame {
            state: &state,
            hovered: None,
            lifts: &[0.0, 0.0],
            drag: None,
            target: None,
            slide: 0.0,
            snap: true,
            show_labels: false,
            wave: WaveConfig::default(),
        })?;
        // At the icon's top right, ending where an overlay would.
        let icon = state.rects[0];
        let corner = overlay_rect(icon);
        let (size, offset) = (many.Size()?, many.Offset()?);
        assert!(size.Y > 0.0 && size.X > size.Y);
        assert!((offset.X + size.X - (corner.x + corner.width)).abs() <= 1.0);
        assert!(offset.Y <= icon.y + 1.0);
        scene.set_counts(&gfx, [None, None].into_iter())?;
        assert!(scene.counts.iter().all(Option::is_none));
        Ok(())
    }

    #[test]
    #[ignore = "Requires Windows desktop composition"]
    fn native_app_overlays_keep_their_visual_follow_the_icon_and_go() -> Result<()> {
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
        let gfx = Gfx::new()?;
        let scale = 1.25;
        let layout = layout(
            &[ItemKind::Icon, ItemKind::Icon],
            &Metrics::DEFAULT.scaled(scale),
        );
        let contents = [SlotContent::default(); 2];
        let mut scene = Scene::build(
            &gfx,
            &SceneInput {
                layout: &layout,
                contents: &contents,
                theme: Theme::new(Look {
                    material: crate::appearance::Material::Standard,
                    light: true,
                    glass: Glass::Blurred,
                }),
                scale,
                frame: DockFrame::new(DockEdge::Bottom, (0.0, 0.0), layout.height),
                remove_label: None,
            },
        )?;
        let root = scene.root.clone();
        // A red dot with an unread count, as Slack sends it.
        let image = Rc::new(IconImage {
            width: 16,
            height: 16,
            bgra: [60u8, 59, 255, 255].repeat(256),
        });
        scene.set_overlays(&gfx, [Some(image.clone()), None].into_iter())?;
        let visual = scene.overlays[0]
            .as_ref()
            .map(|(_, visual)| visual.clone())
            .ok_or_else(|| anyhow::anyhow!("missing overlay"))?;
        assert!(scene.overlays[1].is_none());
        // The same image again keeps its visual.
        scene.set_overlays(&gfx, [Some(image), None].into_iter())?;
        assert!(
            scene.overlays[0]
                .as_ref()
                .is_some_and(|(_, kept)| *kept == visual)
        );
        let state = magnify(
            &layout,
            24.0 * scale,
            1.0,
            &Magnifier {
                range: 144.0 * scale,
                max_scale: 1.6,
                focused: false,
            },
        );
        scene.apply(&Frame {
            state: &state,
            hovered: None,
            lifts: &[0.0, 0.0],
            drag: None,
            target: None,
            slide: 0.0,
            snap: true,
            show_labels: false,
            wave: WaveConfig::default(),
        })?;
        let icon = state.rects[0];
        assert!(visual.Size()?.X > 0.0);
        assert!(visual.Offset()?.X > icon.x);
        scene.set_overlays(&gfx, [None, None].into_iter())?;
        assert!(scene.overlays.iter().all(Option::is_none));
        assert!(scene.root == root);
        Ok(())
    }

    #[test]
    fn progress_bars_sit_inside_the_bottom_of_small_magnified_and_high_dpi_icons() {
        for (side, scale) in [(24.0, 1.0), (48.0, 1.0), (77.0, 1.6), (40.0, 2.5)] {
            let icon = Rect {
                x: 10.0,
                y: 5.0,
                width: side,
                height: side,
            };
            let bar = progress_rect(icon, scale);
            assert!(bar.x >= icon.x && bar.x + bar.width <= icon.x + icon.width);
            assert!(bar.y >= icon.y + icon.height / 2.0, "in the lower half");
            assert!(bar.y + bar.height <= icon.y + icon.height);
            assert!(bar.height >= 2.0 && bar.height <= 8.0 * scale);
            assert!(bar.width > bar.height * 4.0, "reads as a bar");
        }
    }

    #[test]
    fn open_app_indicators_keep_clear_of_icons_and_rim_in_compact_and_shrunk_docks() {
        use muelle_config::DockDensity;

        let densities = [
            DockDensity::Compact,
            DockDensity::Normal,
            DockDensity::Spacious,
        ];
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
            let dot_size = indicator_size(scale);
            let gutter = indicator_gutter(scale);
            let stroke = scale.max(1.0);
            for icon_size in [24.0_f32, 32.0, 45.0, 47.0, 48.0, 64.0, 96.0] {
                let mut heights = Vec::new();
                for density in densities {
                    let (gap, padding) = density.spacing();
                    for shrink in [1.0_f32, 0.72] {
                        let mut metrics = Metrics {
                            icon: icon_size,
                            gap,
                            padding,
                            ..Metrics::DEFAULT
                        }
                        .scaled(scale * shrink);
                        metrics.edge_padding = gutter;
                        let mut dock = layout(&[ItemKind::Icon; 3], &metrics);
                        dock.height = dock.height.round();
                        if shrink == 1.0 {
                            heights.push(dock.height);
                        }

                        let dot_v = indicator_y(dock.height, scale);
                        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                            let frame = DockFrame::new(edge, (100.0, 200.0), dock.height);
                            let slot = dock.slots[0].rect;
                            let icon = frame.rect(slot);
                            let dot = frame.rect(Rect {
                                x: slot.x + (slot.width - dot_size) / 2.0,
                                y: dot_v,
                                width: dot_size,
                                height: dot_size,
                            });
                            let plate = frame.rect(Rect {
                                x: 0.0,
                                y: 0.0,
                                width: dock.width.round(),
                                height: dock.height,
                            });

                            let (icon_to_dot, dot_to_outer) = match edge {
                                DockEdge::Bottom => (
                                    dot.y.round() - (icon.y.round() + icon.height.round()),
                                    (plate.y + plate.height) - (dot.y.round() + dot_size),
                                ),
                                DockEdge::Left => (
                                    icon.x.round() - (dot.x.round() + dot_size),
                                    dot.x.round() - plate.x,
                                ),
                                DockEdge::Right => (
                                    dot.x.round() - (icon.x.round() + icon.width.round()),
                                    (plate.x + plate.width) - (dot.x.round() + dot_size),
                                ),
                            };
                            assert!(
                                icon_to_dot >= (2.0 * scale).floor().max(2.0),
                                "dot crowded icon ({icon_to_dot}px) for {density:?} {edge:?} scale={scale} icon={icon_size} shrink={shrink}"
                            );
                            assert!(
                                dot_to_outer >= stroke,
                                "dot overlapped dock rim ({dot_to_outer}px < {stroke}px) for {density:?} {edge:?} scale={scale}"
                            );
                        }
                    }
                }
                assert!(
                    heights[0] < heights[1] && heights[1] < heights[2],
                    "compact should stay shorter than normal and spacious: {heights:?} (scale={scale}, icon={icon_size})"
                );
            }
        }
    }

    #[test]
    #[ignore = "Requires Windows desktop composition"]
    fn progress_bars_keep_their_visual_follow_the_icon_and_go() -> Result<()> {
        use muelle_shell::taskband::{Progress, ProgressState};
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
        let gfx = Gfx::new()?;
        let scale = 1.25;
        let layout = layout(
            &[ItemKind::Icon, ItemKind::Icon],
            &Metrics::DEFAULT.scaled(scale),
        );
        let contents = [SlotContent::default(); 2];
        let mut scene = Scene::build(
            &gfx,
            &SceneInput {
                layout: &layout,
                contents: &contents,
                theme: Theme::new(Look {
                    material: crate::appearance::Material::Standard,
                    light: true,
                    glass: Glass::Blurred,
                }),
                scale,
                frame: DockFrame::new(DockEdge::Bottom, (0.0, 0.0), layout.height),
                remove_label: None,
            },
        )?;
        let downloading = Progress {
            state: ProgressState::Normal,
            fraction: 0.4,
        };
        scene.set_progress(&gfx, [Some(downloading), None].into_iter())?;
        let visual = scene.progress[0]
            .as_ref()
            .map(|bar| bar.visual.clone())
            .ok_or_else(|| anyhow::anyhow!("missing progress bar"))?;
        assert!(scene.progress[1].is_none());
        assert_eq!(
            scene.progress[0].as_ref().map(|bar| bar
                .fill
                .RelativeSizeAdjustment()
                .map(|size| size.X)
                .ok()),
            Some(Some(0.4))
        );
        // More done, then paused: the same visual, redrawn.
        let paused = Progress {
            state: ProgressState::Paused,
            fraction: 0.7,
        };
        scene.set_progress(&gfx, [Some(paused), None].into_iter())?;
        let bar = scene.progress[0]
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("progress bar dropped"))?;
        assert!(bar.visual == visual);
        assert_eq!(bar.shown, paused);
        assert_eq!(bar.fill.RelativeSizeAdjustment()?.X, 0.7);
        // An indeterminate bar is full.
        let busy = Progress {
            state: ProgressState::Indeterminate,
            fraction: 0.7,
        };
        scene.set_progress(&gfx, [Some(busy), None].into_iter())?;
        assert_eq!(
            scene.progress[0].as_ref().map(|bar| bar
                .fill
                .RelativeSizeAdjustment()
                .map(|size| size.X)
                .ok()),
            Some(Some(1.0))
        );
        let state = magnify(
            &layout,
            24.0 * scale,
            1.0,
            &Magnifier {
                range: 144.0 * scale,
                max_scale: 1.6,
                focused: false,
            },
        );
        scene.apply(&Frame {
            state: &state,
            hovered: None,
            lifts: &[0.0, 0.0],
            drag: None,
            target: None,
            slide: 0.0,
            snap: true,
            show_labels: false,
            wave: WaveConfig::default(),
        })?;
        let icon = state.rects[0];
        assert!(visual.Size()?.X > 0.0 && visual.Size()?.X < icon.width);
        assert!(visual.Offset()?.X > icon.x);
        assert_eq!(visual.Opacity()?, 1.0);
        scene.set_progress(&gfx, [None, None].into_iter())?;
        assert!(scene.progress.iter().all(Option::is_none));
        Ok(())
    }

    #[test]
    #[ignore = "Requires Windows desktop composition; creates no visible window"]
    fn native_attention_badges_reuse_visuals_follow_drag_and_hide_without_rebuilding() -> Result<()>
    {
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
        let gfx = Gfx::new()?;
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for (material, light) in crate::appearance::Material::ALL
                .into_iter()
                .flat_map(|material| [(material, false), (material, true)])
            {
                let layout = layout(
                    &[ItemKind::Icon, ItemKind::Icon],
                    &Metrics::DEFAULT.scaled(scale),
                );
                let contents = [SlotContent::default(); 2];
                let mut scene = Scene::build(
                    &gfx,
                    &SceneInput {
                        layout: &layout,
                        contents: &contents,
                        theme: Theme::new(Look {
                            material,
                            light,
                            glass: Glass::Blurred,
                        }),
                        scale,
                        frame: DockFrame::new(DockEdge::Bottom, (0.0, 0.0), layout.height),
                        remove_label: None,
                    },
                )?;
                let root = scene.root.clone();
                scene.set_attention(&gfx, [true, false].into_iter())?;
                let visual = scene.attention[0]
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("missing badge"))?
                    .visual
                    .clone();
                scene.set_attention(&gfx, [true, false].into_iter())?;
                assert!(
                    scene.attention[0]
                        .as_ref()
                        .is_some_and(|badge| badge.visual == visual)
                );
                assert!(scene.attention[1].is_none());
                let state = magnify(
                    &layout,
                    24.0 * scale,
                    1.0,
                    &Magnifier {
                        range: 144.0 * scale,
                        max_scale: 1.6,
                        focused: false,
                    },
                );
                scene.apply(&Frame {
                    state: &state,
                    hovered: None,
                    lifts: &[8.0 * scale, 0.0],
                    drag: Some(Drag {
                        index: 0,
                        center: (80.0 * scale, 20.0 * scale),
                        removing: false,
                        ghost: false,
                    }),
                    target: None,
                    slide: 0.0,
                    snap: false,
                    show_labels: false,
                    wave: WaveConfig::default(),
                })?;
                assert!(visual.IsVisible()?);
                assert!(visual.Scale()?.X > 0.0);
                scene.set_attention(&gfx, [false, false].into_iter())?;
                assert!(!visual.IsVisible()?);
                assert!(scene.root == root);
            }
        }
        Ok(())
    }
}

/// An icon following the cursor while it is dragged.
#[derive(Clone, Copy)]
pub struct Drag {
    pub index: usize,
    /// Icon center in dock coordinates (along, across the dock).
    pub center: (f32, f32),
    /// Released here, the icon would leave the dock.
    pub removing: bool,
    /// Taken out of a group: a window of its own follows the pointer (see
    /// `group_view::DragGhost`), and the slot only shows, faded, where the
    /// app will land.
    pub ghost: bool,
}

/// Everything that changes from one frame to the next.
pub struct Frame<'a> {
    pub state: &'a Magnified,
    pub hovered: Option<usize>,
    pub lifts: &'a [f32],
    pub drag: Option<Drag>,
    /// The icon the dragged app would join in a group if released now.
    pub target: Option<usize>,
    /// How far the whole dock has slid toward the screen edge (auto-hide),
    /// in pixels.
    pub slide: f32,
    /// Align to whole pixels; only at rest, where sharpness matters.
    pub snap: bool,
    pub show_labels: bool,
    pub wave: WaveConfig,
}

struct Label {
    visual: SpriteVisual,
    width: f32,
    height: f32,
}

impl Label {
    fn new(c: &windows::UI::Composition::Compositor, brush: &LabelBrush) -> Result<Self> {
        let visual = c.CreateSpriteVisual()?;
        visual.SetSize(v2(brush.width, brush.height))?;
        visual.SetBrush(&brush.brush)?;
        visual.SetIsVisible(false)?;
        Ok(Self {
            visual,
            width: brush.width,
            height: brush.height,
        })
    }
}

pub struct Scene {
    pub root: ContainerVisual,
    frame: DockFrame,
    d2d_factory: ID2D1Factory,
    height: f32,
    radius: f32,
    rest_top: f32,
    rest_icon: f32,
    end_lobes: Cell<Option<(Magnifier, WaveConfig, [Option<wave::EndLobe>; 2])>>,
    stroke: f32,
    label_gap: f32,
    indicator_size: f32,
    indicator_y: f32,
    shadow_host: Visual,
    glass_visual: ContainerVisual,
    gpu_lens: Option<SpriteVisual>,
    gpu_keep_profile: Cell<bool>,
    gpu_layer_visible: Cell<bool>,
    gpu_profile: RefCell<Option<(Rect, Option<WaveProfile>)>>,
    gpu_profile_generation: Cell<u64>,
    rim_visual: ShapeVisual,
    outline: CompositionRoundedRectangleGeometry,
    outline_clip: CompositionGeometricClip,
    rim_shape: CompositionSpriteShape,
    bevel: Option<[CompositionSpriteShape; 2]>,
    lens_accents: [Option<CompositionSpriteShape>; 2],
    lens_lights: Vec<AnchoredLensLight>,
    lens_light_frame: Cell<Option<(Rect, Rect)>>,
    rim_geometry: CompositionRoundedRectangleGeometry,
    wave_clip_geometry: CompositionPathGeometry,
    wave_clip: CompositionGeometricClip,
    wave_rim_geometry: CompositionPathGeometry,
    using_wave: Cell<bool>,
    content: ContainerVisual,
    /// Frame drawn around the icon a dragged app would join.
    merge: ShapeVisual,
    merge_geometry: CompositionRoundedRectangleGeometry,
    merge_stroke: f32,
    /// The slot brought to the front for the current drag, so it passes
    /// over the icons it is dropped on.
    raised: Cell<Option<usize>>,
    slots: Vec<SpriteVisual>,
    /// Fitted icon rectangles in dock coordinates, including active lifts.
    fitted_icons: RefCell<Vec<Rect>>,
    badges: Vec<Option<SpriteVisual>>,
    attention: Vec<Option<AttentionBadge>>,
    /// Each app's own overlay icon, from its taskbar button, and the image
    /// it shows (see `overlays`).
    overlays: Vec<Option<(Rc<IconImage>, SpriteVisual)>>,
    /// Each app's notification badge (issue #74): what it shows, its visual
    /// and its width for its height.
    counts: Vec<Option<(Badge, SpriteVisual, f32)>>,
    /// Each app's progress bar, from its taskbar button.
    progress: Vec<Option<ProgressBar>>,
    attention_theme: Theme,
    scale: f32,
    indicators: Vec<Option<ShapeVisual>>,
    labels: Vec<Option<Label>>,
    remove_label: Option<Label>,
}

impl Scene {
    /// Where the slot is drawn now, along the dock, in dock coordinates.
    pub fn slot_along(&self, index: usize) -> Option<f32> {
        let offset = self.slots.get(index)?.Offset().ok()?;
        let size = self.slots.get(index)?.Size().ok()?;
        // The box's top-left maps from a different dock corner on each edge;
        // its centre maps from its centre on all of them.
        let (along, _) = self
            .frame
            .to_dock(offset.X + size.X / 2.0, offset.Y + size.Y / 2.0);
        let length = if self.frame.edge.is_vertical() {
            size.Y
        } else {
            size.X
        };
        Some(along - length / 2.0)
    }

    pub fn build(gfx: &Gfx, input: &SceneInput<'_>) -> Result<Self> {
        let c = &gfx.compositor;
        let SceneInput {
            layout,
            theme,
            scale,
            frame,
            ..
        } = *input;
        let radius = layout.height * 0.36;

        let root = c.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        let layers = root.Children()?;

        let shadow = c.CreateDropShadow()?;
        let mask = c.CreateNineGridBrush()?;
        mask.SetSource(&gfx.rounded_mask(radius)?)?;
        mask.SetInsets(radius.ceil() + 1.0)?;
        shadow.SetMask(&mask)?;
        shadow.SetBlurRadius(22.0 * scale)?;
        shadow.SetOffset(v3(0.0, 8.0 * scale))?;
        shadow.SetColor(theme.shadow)?;
        let shadow_host = c.CreateSpriteVisual()?;
        shadow_host.SetShadow(&shadow)?;
        layers.InsertAtTop(&shadow_host)?;

        let stroke = theme.effective_stroke(scale);
        let GlassSurface {
            glass,
            gpu_lens,
            outline,
            outline_clip,
            rim,
            rim_shape,
            bevel,
            lens_accents,
            lens_lights,
            rim_geometry,
        } = GlassSurface::build(gfx, theme, radius, stroke, frame.edge, scale, true)?;
        layers.InsertAtTop(&glass)?;
        layers.InsertAtTop(&rim)?;
        let d2d_factory = gfx.d2d_factory()?;
        let wave_clip_geometry = c.CreatePathGeometry()?;
        let wave_clip = c.CreateGeometricClipWithGeometry(&wave_clip_geometry)?;
        let wave_rim_geometry = c.CreatePathGeometry()?;
        let (rest_top, rest_icon) = layout
            .slots
            .iter()
            .find(|slot| slot.kind == ItemKind::Icon)
            .map_or((layout.height * 0.14, layout.height * 0.72), |slot| {
                (slot.rect.y, slot.rect.height)
            });

        // Children are placed in window coordinates through `frame`.
        let content = c.CreateContainerVisual()?;
        let children = content.Children()?;
        let indicator_size = indicator_size(scale);
        let dot = c.CreateEllipseGeometry()?;
        dot.SetCenter(v2(indicator_size / 2.0, indicator_size / 2.0))?;
        dot.SetRadius(v2(indicator_size / 2.0, indicator_size / 2.0))?;
        let dot_brush = c.CreateColorBrushWithColor(theme.indicator)?;

        // Below the icons: it frames the one under the dragged app.
        let merge_stroke = (2.0 * scale).max(1.0);
        let merge_geometry = c.CreateRoundedRectangleGeometry()?;
        merge_geometry.SetOffset(v2(merge_stroke / 2.0, merge_stroke / 2.0))?;
        let merge_shape = c.CreateSpriteShapeWithGeometry(&merge_geometry)?;
        merge_shape.SetFillBrush(&c.CreateColorBrushWithColor(theme.merge_fill())?)?;
        merge_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(MERGE_ACCENT)?)?;
        merge_shape.SetStrokeThickness(merge_stroke)?;
        let merge = c.CreateShapeVisual()?;
        merge.Shapes()?.Append(&merge_shape)?;
        merge.SetIsVisible(false)?;
        children.InsertAtTop(&merge)?;

        let mut slots = Vec::with_capacity(layout.slots.len());
        let mut badges = Vec::with_capacity(layout.slots.len());
        let mut indicators = Vec::with_capacity(layout.slots.len());
        let mut labels = Vec::with_capacity(layout.slots.len());
        for (slot, item) in layout.slots.iter().zip(input.contents) {
            let visual = c.CreateSpriteVisual()?;
            match (slot.kind, item.icon) {
                (ItemKind::Separator, _) => {
                    visual.SetBrush(&c.CreateColorBrushWithColor(theme.separator)?)?;
                }
                (ItemKind::Icon, Some(icon)) => visual.SetBrush(icon)?,
                (ItemKind::Icon, None) => {}
            }
            children.InsertAtTop(&visual)?;
            slots.push(visual);
            badges.push(match item.badge {
                Some(brush) => {
                    let badge = c.CreateSpriteVisual()?;
                    badge.SetBrush(brush)?;
                    children.InsertAtTop(&badge)?;
                    Some(badge)
                }
                None => None,
            });

            indicators.push(if item.running {
                let shape = c.CreateSpriteShapeWithGeometry(&dot)?;
                shape.SetFillBrush(&dot_brush)?;
                let visual = c.CreateShapeVisual()?;
                visual.SetSize(v2(indicator_size, indicator_size))?;
                visual.Shapes()?.Append(&shape)?;
                children.InsertAtTop(&visual)?;
                Some(visual)
            } else {
                None
            });

            labels.push(item.label.map(|label| Label::new(c, label)).transpose()?);
        }

        let remove_label = input
            .remove_label
            .map(|label| Label::new(c, label))
            .transpose()?;
        for label in labels.iter().flatten().chain(&remove_label) {
            children.InsertAtTop(&label.visual)?;
        }
        layers.InsertAtTop(&content)?;

        Ok(Self {
            root,
            frame,
            d2d_factory,
            height: layout.height,
            radius,
            rest_top,
            rest_icon,
            end_lobes: Cell::new(None),
            stroke,
            label_gap: 8.0 * scale,
            indicator_size,
            indicator_y: indicator_y(layout.height, scale),
            shadow_host: shadow_host.cast()?,
            glass_visual: glass,
            gpu_lens,
            gpu_keep_profile: Cell::new(false),
            gpu_layer_visible: Cell::new(false),
            gpu_profile: RefCell::new(None),
            gpu_profile_generation: Cell::new(0),
            rim_visual: rim,
            outline,
            outline_clip,
            rim_shape,
            bevel,
            lens_accents,
            lens_lights,
            lens_light_frame: Cell::new(None),
            rim_geometry,
            wave_clip_geometry,
            wave_clip,
            wave_rim_geometry,
            using_wave: Cell::new(false),
            content,
            merge,
            merge_geometry,
            merge_stroke,
            raised: Cell::new(None),
            slots,
            fitted_icons: RefCell::new(Vec::with_capacity(layout.slots.len())),
            badges,
            attention: (0..layout.slots.len()).map(|_| None).collect(),
            overlays: (0..layout.slots.len()).map(|_| None).collect(),
            counts: (0..layout.slots.len()).map(|_| None).collect(),
            progress: (0..layout.slots.len()).map(|_| None).collect(),
            attention_theme: theme,
            scale,
            indicators,
            labels,
            remove_label,
        })
    }

    /// Changes only badge visuals: notifications never rebuild the layout or
    /// close an open window picker. Repeated events reuse the same visual.
    /// Shows each app's own overlay icon, as its taskbar button would. Only
    /// these visuals change; an unchanged image keeps its visual.
    pub fn set_overlays(
        &mut self,
        gfx: &Gfx,
        images: impl Iterator<Item = Option<Rc<IconImage>>>,
    ) -> Result<()> {
        for (slot, image) in self.overlays.iter_mut().zip(images) {
            let same = match (slot.as_ref(), image.as_ref()) {
                (Some((old, _)), Some(new)) => Rc::ptr_eq(old, new),
                (None, None) => true,
                _ => false,
            };
            if same {
                continue;
            }
            if let Some((_, visual)) = slot.take() {
                self.content.Children()?.Remove(&visual)?;
            }
            if let Some(image) = image {
                let c = &gfx.compositor;
                let brush = c.CreateSurfaceBrushWithSurface(&gfx.image_surface(&image)?)?;
                brush.SetStretch(CompositionStretch::Uniform)?;
                let visual = c.CreateSpriteVisual()?;
                visual.SetBrush(&brush)?;
                self.content.Children()?.InsertAtTop(&visual)?;
                *slot = Some((image, visual));
            }
        }
        Ok(())
    }

    /// Each slot's notification badge, if any (issue #74). A visual is made
    /// only when what it shows changes.
    pub fn set_counts(
        &mut self,
        gfx: &Gfx,
        badges: impl Iterator<Item = Option<Badge>>,
    ) -> Result<()> {
        for (slot, badge) in self.counts.iter_mut().zip(badges) {
            if slot.as_ref().map(|(shown, _, _)| *shown) == badge {
                continue;
            }
            if let Some((_, visual, _)) = slot.take() {
                self.content.Children()?.Remove(&visual)?;
            }
            if let Some(badge) = badge {
                let drawn = gfx.badge_brush(&badge.text(), self.attention_theme.light)?;
                drawn.brush.SetStretch(CompositionStretch::Fill)?;
                let visual = gfx.compositor.CreateSpriteVisual()?;
                visual.SetBrush(&drawn.brush)?;
                self.content.Children()?.InsertAtTop(&visual)?;
                *slot = Some((badge, visual, drawn.width / drawn.height));
            }
        }
        Ok(())
    }

    /// How much of an icon `side` pixels wide slot `index`'s notification
    /// badge covers at its top-right corner (an overlay, a count or the
    /// attention dot), as fractions of the icon: from its right edge, and
    /// from its top. A minimized window's thumbnail leaves that corner free:
    /// DWM draws it above everything the dock draws (issue #219).
    pub fn top_badge(&self, index: usize, side: f32) -> Option<(f32, f32)> {
        if side <= 0.0 {
            return None;
        }
        let icon = Rect {
            x: 0.0,
            y: 0.0,
            width: side,
            height: side,
        };
        let count = self.counts.get(index)?.as_ref().map(|(_, _, aspect)| {
            let corner = overlay_rect(icon);
            let wide = corner.height * aspect;
            Rect {
                x: corner.x + corner.width - wide,
                width: wide,
                ..corner
            }
        });
        let badges = [
            self.overlays
                .get(index)
                .and_then(Option::as_ref)
                .map(|_| overlay_rect(icon)),
            count,
            self.attention
                .get(index)
                .and_then(Option::as_ref)
                .filter(|badge| badge.visible)
                .map(|_| attention_rect(icon, self.scale)),
        ];
        badges.into_iter().flatten().fold(None, |covered, badge| {
            let (width, height) = covered.unwrap_or((0.0, 0.0));
            Some((
                ((side - badge.x) / side).clamp(width, 1.0),
                ((badge.y + badge.height) / side).clamp(height, 1.0),
            ))
        })
    }

    /// Each slot's progress bar, if any. A bar keeps its visual while it
    /// shows; only what changed is redrawn.
    pub fn set_progress(
        &mut self,
        gfx: &Gfx,
        bars: impl Iterator<Item = Option<Progress>>,
    ) -> Result<()> {
        for (slot, progress) in self.progress.iter_mut().zip(bars) {
            match (slot.as_mut(), progress) {
                (Some(bar), Some(progress)) => bar.show(gfx, progress)?,
                (None, Some(progress)) => {
                    let bar = ProgressBar::new(gfx, progress)?;
                    // Hidden until the next frame places it.
                    bar.visual.SetOpacity(0.0)?;
                    self.content.Children()?.InsertAtTop(&bar.visual)?;
                    *slot = Some(bar);
                }
                (Some(_), None) => {
                    if let Some(bar) = slot.take() {
                        self.content.Children()?.Remove(&bar.visual)?;
                    }
                }
                (None, None) => {}
            }
        }
        Ok(())
    }

    pub fn set_attention(&mut self, gfx: &Gfx, pending: impl Iterator<Item = bool>) -> Result<()> {
        for (notice, on) in self.attention.iter_mut().zip(pending) {
            if on && notice.is_none() {
                let badge = AttentionBadge::new(gfx, self.attention_theme)?;
                self.content.Children()?.InsertAtTop(&badge.visual)?;
                *notice = Some(badge);
            }
            if let Some(badge) = notice {
                badge.set_visible(on)?;
            }
        }
        Ok(())
    }

    fn wave_profile(&self, state: &Magnified, config: WaveConfig) -> Option<WaveProfile> {
        wave::compute_profile(
            state,
            self.height,
            self.radius,
            self.rest_top,
            self.rest_icon,
            config,
        )
    }

    /// The plate is decided first. Fit only the artwork/thumbnail boxes, so
    /// resizing can neither reshape the glass nor change logical hover slots.
    pub(crate) fn fit_wave_icons(
        &self,
        state: &mut Magnified,
        layout: &Layout,
        mag: &Magnifier,
        cursor: f32,
        config: WaveConfig,
        lifts: &[f32],
        floating_drag: Option<usize>,
        arrange_end: bool,
    ) -> Option<WaveProfile> {
        if !config.enabled || state.wave_strength <= 0.0 {
            return None;
        }
        let padding = (self.scale * 0.9).max(0.75);
        let follows_icons = arrange_end && mag.focused;
        let profile = if follows_icons {
            wave::supported_profile(
                state,
                layout,
                self.radius,
                self.rest_icon,
                self.rest_top,
                config,
            )?
        } else {
            let lobes = match self.end_lobes.get() {
                Some((old_mag, old_wave, lobes)) if old_mag == *mag && old_wave == config => lobes,
                _ => {
                    let lobes = wave::calibrate_ends(
                        layout,
                        mag,
                        self.height,
                        self.radius,
                        self.rest_top,
                        self.rest_icon,
                        padding,
                        config,
                    );
                    self.end_lobes.set(Some((*mag, config, lobes)));
                    lobes
                }
            };
            let blend = lobes
                .into_iter()
                .flatten()
                .find_map(|end| end.blend(cursor));
            wave::compute_profile_derived(
                state,
                self.height,
                self.radius,
                self.rest_top,
                self.rest_icon,
                config,
                blend,
            )?
        };
        for (index, (rect, slot)) in state.rects.iter_mut().zip(&layout.slots).enumerate() {
            if slot.kind != ItemKind::Icon || Some(index) == floating_drag {
                continue;
            }
            let lift = lifts.get(index).copied().unwrap_or(0.0);
            let raised = Rect {
                y: rect.y - lift,
                ..*rect
            };
            let mut shown = profile.fit_icon(raised, self.height, self.rest_icon, padding);
            shown.y += lift;
            *rect = shown;
        }
        if arrange_end && !follows_icons {
            wave::compact_end_icons(
                &profile,
                layout,
                &mut state.rects,
                state.wave_center,
                self.rest_icon,
                self.height,
                padding,
                lifts,
            );
        }
        Some(profile)
    }

    pub(crate) fn prepare_gpu_lens(&self, keep: bool) -> Result<bool> {
        let Some(sprite) = &self.gpu_lens else {
            return Ok(false);
        };
        let previous = self.gpu_keep_profile.replace(keep);
        if previous == keep {
            return Ok(true);
        }
        if !keep {
            self.gpu_layer_visible.set(false);
            self.gpu_profile.replace(None);
            sprite.SetIsVisible(false)?;
            sprite.SetBrush(None::<&CompositionBrush>)?;
        }
        Ok(true)
    }

    pub(crate) fn show_gpu_lens(
        &self,
        brush: &CompositionSurfaceBrush,
        size: [u32; 2],
    ) -> Result<bool> {
        let Some(lens) = &self.gpu_lens else {
            return Ok(false);
        };
        if !self.gpu_keep_profile.get() {
            return Ok(false);
        }
        lens.SetSize(v2(size[0] as f32, size[1] as f32))?;
        lens.SetBrush(brush)?;
        lens.SetIsVisible(true)?;
        self.gpu_layer_visible.set(true);
        Ok(true)
    }

    pub(crate) fn gpu_lens_visible(&self) -> bool {
        self.gpu_layer_visible.get()
    }

    pub(crate) fn gpu_lens_uniforms(
        &self,
        size: [u32; 2],
        width: f32,
        bend: f32,
        spectral: f32,
        uploaded_row: Option<(u64, [u32; 2])>,
        row: &mut Vec<[f32; 4]>,
    ) -> Option<(
        muelle_shell::lens_gpu::LensUniforms,
        Option<(u64, [u32; 2])>,
    )> {
        let saved = self.gpu_profile.borrow();
        let (pane, profile) = saved.as_ref()?;
        let mut params = muelle_shell::lens_gpu::LensUniforms::rounded(
            size,
            [pane.x, pane.y, pane.width, pane.height],
            self.radius,
            width,
            bend,
            spectral,
            0.59,
        );
        row.clear();
        let mut row_changed = None;
        if let Some(profile) = profile {
            let vertical = self.frame.edge.is_vertical();
            params.flags |= 4;
            if vertical {
                params.flags |= 8;
            }
            let next_key = (self.gpu_profile_generation.get(), size);
            if uploaded_row == Some(next_key) {
                return Some((params, None));
            }
            row_changed = Some(next_key);
            for index in 0..size[0].max(size[1]) {
                let along = index as f32 + 0.5;
                let (x, y) = if vertical { (0.5, along) } else { (along, 0.5) };
                let (u, _) = self.frame.to_dock(x, y);
                if u < profile.left + 0.05 || u > profile.right - 0.05 {
                    row.push([0.0; 4]);
                    continue;
                }
                // Store both boundaries in physical screen order. A left-edge
                // dock reverses the across axis, and thus also their slopes.
                let bounds = |u| {
                    let (lo, hi) = profile.limits_at(u, self.height);
                    let across = |v| {
                        let (x, y) = self.frame.point(u, v);
                        if vertical { x } else { y }
                    };
                    let (a, b) = (across(lo), across(hi));
                    (a.min(b), a.max(b))
                };
                let (lo, hi) = bounds(u);
                let a = (u - 0.3).max(profile.left);
                let b = (u + 0.3).min(profile.right);
                let (lo_a, hi_a) = bounds(a);
                let (lo_b, hi_b) = bounds(b);
                row.push([lo, hi, (lo_b - lo_a) / (b - a), (hi_b - hi_a) / (b - a)]);
            }
        }
        Some((params, row_changed))
    }

    pub(crate) fn rendered_icon(&self, index: usize) -> Option<Rect> {
        self.fitted_icons.borrow().get(index).copied()
    }

    #[cfg(test)]
    pub fn apply(&self, frame: &Frame<'_>) -> Result<()> {
        let profile = self.wave_profile(frame.state, frame.wave);
        self.apply_prepared(frame, profile.as_ref())
    }

    /// - `lifts`: how far each slot rises above its resting position (bounce).
    /// - `snap`: whether to align to pixels; fractional positions during movement.
    pub(crate) fn apply_prepared(
        &self,
        frame: &Frame<'_>,
        profile: Option<&WaveProfile>,
    ) -> Result<()> {
        let Frame {
            state,
            hovered,
            lifts,
            drag,
            target,
            slide,
            snap,
            show_labels,
            wave,
        } = *frame;
        debug_assert!(profile.is_none() || wave.enabled);
        let fit = |value: f32| if snap { value.round() } else { value };
        let place = |rect: Rect| self.frame.rect(rect);
        let (slide_x, slide_y) = self.frame.outward(slide);
        self.root.SetOffset(v3(slide_x, slide_y))?;
        self.raise(drag.map(|drag| drag.index))?;
        self.place_merge(target.and_then(|index| {
            Some((
                *state.rects.get(index)?,
                lifts.get(index).copied().unwrap_or(0.0),
            ))
        }))?;

        let (left, right) = profile.map_or((state.left, state.right), |p| (p.left, p.right));
        let base_plate = place(Rect {
            x: fit(left),
            y: 0.0,
            width: fit(right - left),
            height: self.height,
        });
        let base_size = v2(base_plate.width, base_plate.height);
        let base_offset = v3(base_plate.x, base_plate.y);
        self.shadow_host.SetSize(base_size)?;
        self.shadow_host.SetOffset(base_offset)?;

        let wave_plate = profile.map(|profile| {
            let top_ext = profile.top_ext.ceil() + 1.0;
            place(Rect {
                x: fit(profile.left),
                y: -top_ext,
                width: fit(profile.right - profile.left),
                height: self.height + top_ext,
            })
        });
        let pane = wave_plate.unwrap_or(base_plate);
        if self.gpu_keep_profile.get()
            && let Some(lens) = &self.gpu_lens
        {
            let changed = self
                .gpu_profile
                .borrow()
                .as_ref()
                .is_none_or(|(last, old)| *last != pane || old.as_ref() != profile);
            if changed {
                use std::sync::atomic::{AtomicU64, Ordering};
                static NEXT: AtomicU64 = AtomicU64::new(1);
                self.gpu_profile_generation
                    .set(NEXT.fetch_add(1, Ordering::Relaxed));
                self.gpu_profile.replace(Some((pane, profile.cloned())));
                lens.SetOffset(v3(-pane.x, -pane.y))?;
            }
        }
        if !self.lens_lights.is_empty() && self.lens_light_frame.get() != Some((base_plate, pane)) {
            for light in &self.lens_lights {
                let (start, end) =
                    lens_light_points(self.frame.edge, base_plate, pane, light.along);
                light.brush.SetStartPoint(start)?;
                light.brush.SetEndPoint(end)?;
            }
            self.lens_light_frame.set(Some((base_plate, pane)));
        }
        if let Some((profile, plate)) = profile.zip(wave_plate) {
            let size = v2(plate.width, plate.height);
            let offset = v3(plate.x, plate.y);
            self.glass_visual.SetSize(size)?;
            self.glass_visual.SetOffset(offset)?;
            self.rim_visual.SetSize(size)?;
            self.rim_visual.SetOffset(offset)?;

            let clip_d2d = wave::build_d2d_wave_geometry(
                &self.d2d_factory,
                &self.frame,
                plate,
                self.height,
                profile,
                0.0,
            )?;
            self.wave_clip_geometry
                .SetPath(&wave::to_composition_path(clip_d2d)?)?;
            if self.stroke > 0.0 {
                let rim_d2d = wave::build_d2d_wave_geometry(
                    &self.d2d_factory,
                    &self.frame,
                    plate,
                    self.height,
                    profile,
                    self.stroke / 2.0,
                )?;
                self.wave_rim_geometry
                    .SetPath(&wave::to_composition_path(rim_d2d)?)?;
            }
            if !self.using_wave.get() {
                self.glass_visual.SetClip(&self.wave_clip)?;
                if self.stroke > 0.0 {
                    self.rim_shape.SetGeometry(&self.wave_rim_geometry)?;
                }
                if let Some(bevel) = &self.bevel {
                    for shape in bevel {
                        shape.SetGeometry(&self.wave_clip_geometry)?;
                    }
                }
                for shape in self.lens_accents.iter().flatten() {
                    shape.SetGeometry(&self.wave_clip_geometry)?;
                }
                self.using_wave.set(true);
            }
        } else {
            self.glass_visual.SetSize(base_size)?;
            self.glass_visual.SetOffset(base_offset)?;
            self.rim_visual.SetSize(base_size)?;
            self.rim_visual.SetOffset(base_offset)?;
            if self.using_wave.get() {
                self.glass_visual.SetClip(&self.outline_clip)?;
                if self.stroke > 0.0 {
                    self.rim_shape.SetGeometry(&self.rim_geometry)?;
                }
                if let Some(bevel) = &self.bevel {
                    for shape in bevel {
                        shape.SetGeometry(&self.outline)?;
                    }
                }
                for shape in self.lens_accents.iter().flatten() {
                    shape.SetGeometry(&self.outline)?;
                }
                self.using_wave.set(false);
            }
            self.outline.SetSize(base_size)?;
            self.rim_geometry
                .SetSize(v2(base_size.X - self.stroke, base_size.Y - self.stroke))?;
        }

        let mut fitted = self.fitted_icons.borrow_mut();
        fitted.clear();
        for (index, rect) in state.rects.iter().enumerate() {
            let Rect {
                x,
                y,
                width,
                height,
            } = *rect;
            let dragged = drag.filter(|drag| drag.index == index);
            let (x, y) = match dragged.filter(|drag| !drag.ghost) {
                Some(drag) => (drag.center.0 - width / 2.0, drag.center.1 - height / 2.0),
                None => (x, y - lifts.get(index).copied().unwrap_or(0.0)),
            };
            fitted.push(Rect {
                x,
                y,
                width,
                height,
            });
            // In dock coordinates up to here; from here on, in the window.
            let dot = place(Rect {
                x: x + (width - self.indicator_size) / 2.0,
                y: self.indicator_y,
                width: self.indicator_size,
                height: self.indicator_size,
            });
            let Rect {
                x,
                y,
                width,
                height,
            } = place(Rect {
                x,
                y,
                width,
                height,
            });

            if let Some(visual) = self.slots.get(index) {
                visual.SetOffset(v3(fit(x), fit(y)))?;
                visual.SetSize(v2(fit(width), fit(height)))?;
                let opacity = match dragged {
                    Some(drag) if drag.removing => 0.55,
                    Some(drag) if drag.ghost => 0.35,
                    _ => 1.0,
                };
                visual.SetOpacity(opacity)?;
            }
            if let Some(Some(badge)) = self.badges.get(index) {
                let side = width * BADGE_SIZE;
                badge.SetSize(v2(fit(side), fit(side)))?;
                badge.SetOffset(v3(
                    fit(x + width - side * BADGE_INSIDE),
                    fit(y + height - side * BADGE_INSIDE),
                ))?;
            }
            if let Some(Some((_, overlay))) = self.overlays.get(index) {
                let badge = overlay_rect(Rect {
                    x,
                    y,
                    width,
                    height,
                });
                overlay.SetSize(v2(fit(badge.width), fit(badge.height)))?;
                overlay.SetOffset(v3(fit(badge.x), fit(badge.y)))?;
                overlay.SetOpacity(if dragged.is_some_and(|drag| drag.ghost) {
                    0.35
                } else if dragged.is_some_and(|drag| drag.removing) {
                    0.55
                } else {
                    1.0
                })?;
            }
            if let Some(Some((_, count, aspect))) = self.counts.get(index) {
                // Where an overlay would go, as tall; a longer count grows
                // to the left from the same right edge.
                let corner = overlay_rect(Rect {
                    x,
                    y,
                    width,
                    height,
                });
                let wide = corner.height * aspect;
                count.SetSize(v2(fit(wide), fit(corner.height)))?;
                count.SetOffset(v3(fit(corner.x + corner.width - wide), fit(corner.y)))?;
                count.SetOpacity(if dragged.is_some_and(|drag| drag.ghost) {
                    0.35
                } else if dragged.is_some_and(|drag| drag.removing) {
                    0.55
                } else {
                    1.0
                })?;
            }
            if let Some(Some(bar)) = self.progress.get(index) {
                bar.place(
                    Rect {
                        x,
                        y,
                        width,
                        height,
                    },
                    self.scale,
                    if dragged.is_some_and(|drag| drag.ghost) {
                        0.35
                    } else if dragged.is_some_and(|drag| drag.removing) {
                        0.55
                    } else {
                        1.0
                    },
                    snap,
                )?;
            }
            if let Some(Some(notice)) = self.attention.get(index) {
                notice.place(
                    Rect {
                        x,
                        y,
                        width,
                        height,
                    },
                    self.scale,
                    if dragged.is_some_and(|drag| drag.ghost) {
                        0.35
                    } else if dragged.is_some_and(|drag| drag.removing) {
                        0.55
                    } else {
                        1.0
                    },
                    snap,
                )?;
            }
            if let Some(Some(indicator)) = self.indicators.get(index) {
                indicator.SetIsVisible(dragged.is_none())?;
                indicator.SetOffset(v3(fit(dot.x), fit(dot.y)))?;
            }
            if let Some(Some(label)) = self.labels.get(index) {
                let shown = show_labels && hovered == Some(index) && drag.is_none();
                label.visual.SetIsVisible(shown)?;
                if shown {
                    self.place_label(
                        label,
                        Rect {
                            x,
                            y,
                            width,
                            height,
                        },
                    )?;
                }
            }
            if let (Some(label), Some(drag)) = (&self.remove_label, dragged) {
                label.visual.SetIsVisible(drag.removing)?;
                if drag.removing {
                    self.place_label(
                        label,
                        Rect {
                            x,
                            y,
                            width,
                            height,
                        },
                    )?;
                }
            }
        }
        if drag.is_none()
            && let Some(label) = &self.remove_label
        {
            label.visual.SetIsVisible(false)?;
        }
        Ok(())
    }

    /// Brings the dragged slot above the others, once per drag (the scene
    /// is rebuilt whenever the order changes).
    fn raise(&self, index: Option<usize>) -> Result<()> {
        if index.is_none() || self.raised.get() == index {
            return Ok(());
        }
        if let Some(visual) = index.and_then(|index| self.slots.get(index)) {
            let children = self.content.Children()?;
            children.Remove(visual)?;
            children.InsertAtTop(visual)?;
            if let Some(Some(badge)) = index.and_then(|index| self.badges.get(index)) {
                children.Remove(badge)?;
                children.InsertAtTop(badge)?;
            }
            if let Some(Some(badge)) = index.and_then(|index| self.attention.get(index)) {
                children.Remove(&badge.visual)?;
                children.InsertAtTop(&badge.visual)?;
            }
            if let Some(Some((_, overlay))) = index.and_then(|index| self.overlays.get(index)) {
                children.Remove(overlay)?;
                children.InsertAtTop(overlay)?;
            }
            if let Some(Some((_, count, _))) = index.and_then(|index| self.counts.get(index)) {
                children.Remove(count)?;
                children.InsertAtTop(count)?;
            }
            if let Some(Some(bar)) = index.and_then(|index| self.progress.get(index)) {
                children.Remove(&bar.visual)?;
                children.InsertAtTop(&bar.visual)?;
            }
        }
        self.raised.set(index);
        Ok(())
    }

    /// Frames `target` (its rectangle and how far it is lifted), or hides
    /// the frame.
    fn place_merge(&self, target: Option<(Rect, f32)>) -> Result<()> {
        let Some((rect, lift)) = target else {
            self.merge.SetIsVisible(false)?;
            return Ok(());
        };
        let rect = self.frame.rect(Rect {
            y: rect.y - lift,
            ..rect
        });
        let pad = (rect.width * 0.1).round();
        let size = v2(rect.width + 2.0 * pad, rect.height + 2.0 * pad);
        self.merge.SetOffset(v3(rect.x - pad, rect.y - pad))?;
        self.merge.SetSize(size)?;
        self.merge_geometry
            .SetSize(v2(size.X - self.merge_stroke, size.Y - self.merge_stroke))?;
        let radius = size.X * 0.26;
        self.merge_geometry.SetCornerRadius(v2(radius, radius))?;
        self.merge.SetIsVisible(true)?;
        Ok(())
    }

    /// Beside the icon, on the side away from the screen edge: above it on
    /// a bottom dock, to its right on a left dock, to its left on a right one.
    fn place_label(&self, label: &Label, icon: Rect) -> Result<()> {
        let Rect {
            x,
            y,
            width,
            height,
        } = icon;
        let middle = y + (height - label.height) / 2.0;
        let (left, top) = match self.frame.edge {
            DockEdge::Bottom => (
                x + (width - label.width) / 2.0,
                y - self.label_gap - label.height,
            ),
            DockEdge::Left => (x + width + self.label_gap, middle),
            DockEdge::Right => (x - self.label_gap - label.width, middle),
        };
        label.visual.SetOffset(v3(left.round(), top.round()))?;
        Ok(())
    }
}
