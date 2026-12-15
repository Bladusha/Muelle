//! What a theme looks like once Windows' own preferences are taken into
//! account: shared by everything Muelle draws.

use serde::{Deserialize, Serialize};

/// What the glass is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    /// The dock as it always was: the light or dark macOS glass.
    Standard,
    Frosted,
    Clear,
    LiquidGlass,
}

impl Material {
    pub const ALL: [Self; 4] = [
        Self::Standard,
        Self::Frosted,
        Self::Clear,
        Self::LiquidGlass,
    ];
}

/// How a surface blends with what lies behind it.
///
/// Windows disables `CreateHostBackdropBrush` when Energy Saver is active,
/// transparency effects are off, or the OS lacks host backdrop support
/// (rendering the brush solid black instead of blurring). Only
/// `Appearance::Auto` switches to opaque solid surfaces in that state;
/// explicit themes omit the host backdrop brush to avoid black boxes while
/// keeping their translucent per-pixel alpha finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glass {
    /// Native DWM host backdrop blur behind a translucent material tint.
    Blurred,
    /// Per-pixel alpha translucency without a DWM host backdrop brush.
    Translucent,
    /// Opaque solid fallback (used by `Appearance::Auto` when Windows
    /// transparency is unavailable, or when glass is explicitly disabled).
    Solid,
}

impl Glass {
    pub const ALL: [Self; 3] = [Self::Blurred, Self::Translucent, Self::Solid];

    /// Whether the compositor can safely attach `CreateHostBackdropBrush`.
    #[must_use]
    pub const fn has_backdrop(self) -> bool {
        matches!(self, Self::Blurred)
    }

    /// Whether the surface keeps its translucent tint, sheen and optical
    /// coating rather than falling back to an opaque solid fill.
    #[must_use]
    pub const fn is_translucent(self) -> bool {
        !matches!(self, Self::Solid)
    }
}

/// What a surface is drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub material: Material,
    /// Light surfaces with dark content; otherwise the reverse.
    pub light: bool,
    /// How the surface blends with the desktop behind it.
    pub glass: Glass,
}

#[must_use]
pub fn resolve(choice: Appearance, system_light: bool, host_backdrop: bool) -> Look {
    let (material, light) = match choice {
        Appearance::Auto => (Material::Standard, system_light),
        Appearance::Light => (Material::Standard, true),
        Appearance::Dark => (Material::Standard, false),
        Appearance::Frosted => (Material::Frosted, system_light),
        Appearance::Clear => (Material::Clear, false),
        Appearance::LiquidGlass => (Material::LiquidGlass, system_light),
    };
    let glass = match (host_backdrop, choice) {
        (true, _) => Glass::Blurred,
        (false, Appearance::Auto) => Glass::Solid,
        (false, _) => Glass::Translucent,
    };
    Look {
        material,
        light,
        glass,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_turns_solid_only_for_auto_when_host_backdrop_is_unavailable() {
        for system_light in [false, true] {
            let auto = resolve(Appearance::Auto, system_light, false);
            assert_eq!(auto.glass, Glass::Solid);
            assert!(!auto.glass.has_backdrop());
            assert!(!auto.glass.is_translucent());

            for explicit in [
                Appearance::Light,
                Appearance::Dark,
                Appearance::Frosted,
                Appearance::Clear,
                Appearance::LiquidGlass,
            ] {
                let look = resolve(explicit, system_light, false);
                assert_eq!(look.glass, Glass::Translucent);
                assert!(!look.glass.has_backdrop());
                assert!(look.glass.is_translucent());
            }
        }
    }

    #[test]
    fn resolve_enables_backdrop_blur_for_all_themes_when_available() {
        for choice in [
            Appearance::Auto,
            Appearance::Light,
            Appearance::Dark,
            Appearance::Frosted,
            Appearance::Clear,
            Appearance::LiquidGlass,
        ] {
            for system_light in [false, true] {
                let look = resolve(choice, system_light, true);
                assert_eq!(look.glass, Glass::Blurred);
                assert!(look.glass.has_backdrop());
                assert!(look.glass.is_translucent());
            }
        }
    }
}

/// The themes Settings offers, as macOS offers its appearances. Every glass
/// theme falls back to a solid one while Windows has transparency off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    Dark,
    /// Diffuse glass following Windows' light or dark palette.
    Frosted,
    /// Barely tinted glass with a bright rim. Light content.
    Clear,
    /// Neutral lens-like glass. Older Aurora preferences migrate on read.
    #[serde(rename = "liquidGlass", alias = "aurora")]
    LiquidGlass,
    /// Follow Windows' light or dark mode. Also what a theme added by a newer
    /// version reads as (serde needs this fallback last).
    #[default]
    #[serde(other)]
    Auto,
}

/// Unified glass and border customization shared across all glass surfaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct GlassStyle {
    /// Gaussian blur radius in logical px (0..=60). Default: 24.
    pub blur_radius: u32,
    /// Backdrop color saturation percentage (0..=200; 100 = neutral). Default: 125.
    pub saturation: u32,
    /// Optional global glass tint opacity override (0..=100%). `None` keeps theme default.
    pub tint_opacity: Option<u8>,
    /// Optional global tint color `#rrggbb`. `None` keeps theme palette.
    pub tint_color: Option<String>,
    /// Frosted Acrylic micro-grain noise intensity (0..=100%). Default: 18.
    pub noise: u32,
    /// Specular top highlight / lens sheen intensity (0..=200%; 100 = theme default). Default: 100.
    pub sheen: u32,
    /// Enable glass border / rim stroke around glass surfaces. Default: true.
    pub border_enabled: bool,
    /// Border thickness in tenths of a logical pixel (5..=30 => 0.5..=3.0 px). Default: 10.
    pub border_width: u32,
    /// Border brightness / opacity percentage (0..=200%; 100 = theme default). Default: 100.
    pub border_opacity: u32,
    /// Optional custom border color `#rrggbb`. `None` uses theme-adaptive rim.
    pub border_color: Option<String>,
    /// Directional specular gradient + subtle outer bevel definition. Default: true.
    pub border_specular: bool,
}

impl Default for GlassStyle {
    fn default() -> Self {
        Self {
            blur_radius: 24,
            saturation: 125,
            tint_opacity: None,
            tint_color: None,
            noise: 18,
            sheen: 100,
            border_enabled: true,
            border_width: 10,
            border_opacity: 100,
            border_color: None,
            border_specular: true,
        }
    }
}

impl GlassStyle {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.blur_radius = self.blur_radius.min(60);
        self.saturation = self.saturation.min(200);
        self.tint_opacity = self.tint_opacity.map(|v| v.min(100));
        self.tint_color = self
            .tint_color
            .filter(|c| crate::parse_hex_color(c).is_some());
        self.noise = self.noise.min(100);
        self.sheen = self.sheen.min(200);
        self.border_width = self.border_width.clamp(5, 30);
        self.border_opacity = self.border_opacity.min(200);
        self.border_color = self
            .border_color
            .filter(|c| crate::parse_hex_color(c).is_some());
        self
    }
}

#[cfg(test)]
mod glass_style_tests {
    use super::*;

    #[test]
    fn glass_style_defaults_sanitize_and_round_trip() -> serde_json::Result<()> {
        let def = GlassStyle::default();
        assert_eq!(def.blur_radius, 24);
        assert_eq!(def.saturation, 125);
        assert_eq!(def.noise, 18);
        assert!(def.border_enabled);
        assert_eq!(def.border_width, 10);

        let dirty = GlassStyle {
            blur_radius: 999,
            saturation: 999,
            tint_opacity: Some(150),
            tint_color: Some("not-a-color".to_owned()),
            noise: 200,
            sheen: 500,
            border_enabled: true,
            border_width: 1,
            border_opacity: 400,
            border_color: Some("#AABBCC".to_owned()),
            border_specular: false,
        }
        .sanitized();
        assert_eq!(dirty.blur_radius, 60);
        assert_eq!(dirty.saturation, 200);
        assert_eq!(dirty.tint_opacity, Some(100));
        assert_eq!(dirty.tint_color, None);
        assert_eq!(dirty.noise, 100);
        assert_eq!(dirty.sheen, 200);
        assert_eq!(dirty.border_width, 5);
        assert_eq!(dirty.border_opacity, 200);
        assert_eq!(dirty.border_color.as_deref(), Some("#AABBCC"));

        let json = serde_json::to_string(&dirty)?;
        let decoded: GlassStyle = serde_json::from_str(&json)?;
        assert_eq!(decoded, dirty);
        Ok(())
    }
}
