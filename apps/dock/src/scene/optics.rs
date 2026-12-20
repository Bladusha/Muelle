//! Static optical profile for Liquid Glass. It uses the compositor's live
//! backdrop once, then shapes reflections at grazing angles along the lip.
//! The thin passes imitate a glass edge; they do not capture or warp the desktop.

use muelle_config::{Glass, GlassStyle, parse_hex_color};
use windows::UI::Color;

pub(super) const STOPS: [f32; 4] = [0.0, 0.29, 0.68, 1.0];

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Accent {
    pub colors: [Color; 4],
    pub width: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Lens {
    pub body: Color,
    pub bar: Color,
    pub panel: Color,
    pub rim: [u8; 4],
    pub crease: [Color; 4],
    pub shoulder: [Color; 4],
    pub grain: f32,
    pub accents: [Option<Accent>; 2],
    pub clear_enabled: bool,
}

fn color([r, g, b]: [u8; 3], a: f32) -> Color {
    Color {
        A: a.round().clamp(0.0, 255.0) as u8,
        R: r,
        G: g,
        B: b,
    }
}

fn fresnel(cosine: f32) -> f32 {
    // Schlick's air-to-glass approximation, n=1.5. Evaluated at build time.
    let q = 1.0 - cosine;
    0.04 + 0.96 * q * q * q * q * q
}

impl Lens {
    pub(super) fn new(light: bool, glass: Glass, settings: &GlassStyle) -> Self {
        let clear = glass.is_translucent();
        let fallback_body = if light { [248, 250, 255] } else { [20, 25, 33] };
        let opaque_body = if light { [228, 233, 241] } else { [35, 40, 50] };
        let rgb = settings
            .tint_color
            .as_deref()
            .and_then(parse_hex_color)
            .unwrap_or(if clear { fallback_body } else { opaque_body });
        let tint = |base: f32, text: bool| {
            let a = if clear {
                settings.tint_opacity.map_or(base, |p| {
                    let a = f32::from(p.min(100)) * 2.55;
                    if text { a.max(24.0) } else { a }
                })
            } else {
                255.0
            };
            color(rgb, a)
        };
        let edge = settings
            .border_color
            .as_deref()
            .and_then(parse_hex_color)
            .unwrap_or([255; 3]);
        let shadow = if light { [13, 27, 44] } else { [0, 7, 17] };
        let border_gain = if settings.border_enabled {
            settings.border_opacity.min(200) as f32 * 0.01
        } else {
            0.0
        };
        let specular_gain = if clear && settings.border_specular {
            border_gain
        } else {
            0.0
        };
        let sheen = settings.sheen.min(200) as f32 * 0.01;
        let lens = settings.lens.sanitized();
        let clean = clear && lens.enabled;
        let thin = 255.0 * fresnel(0.115) * border_gain;
        let bright = 255.0 * fresnel(0.31) * specular_gain * sheen;
        let soft = 255.0 * fresnel(0.56) * specular_gain * sheen;
        let gradient = if settings.border_specular {
            [1.0, 0.31, 0.16, 0.51]
        } else {
            [0.54; 4]
        };
        let accents_enabled = clean && settings.border_enabled && border_gain > 0.0;
        let glow_gain = f32::from(lens.glow) * 0.01 * border_gain.min(1.0);
        let glint_gain = f32::from(lens.spectral) * 0.01 * border_gain.min(1.0);
        let glow = (accents_enabled && glow_gain > 0.0).then(|| Accent {
            colors: [
                color([239, 248, 255], 64.0 * glow_gain),
                color([213, 230, 255], 18.0 * glow_gain),
                color([226, 238, 255], 5.0 * glow_gain),
                color([255, 247, 234], 24.0 * glow_gain),
            ],
            width: f32::from(lens.glow_width_tenths) * 0.1,
        });
        // A directional colored reflection, not sampled RGB displacement.
        let glint = (accents_enabled && glint_gain > 0.0).then(|| Accent {
            colors: [
                color([104, 221, 255], 48.0 * glint_gain),
                color([103, 167, 255], 11.0 * glint_gain),
                color([255, 191, 131], 9.0 * glint_gain),
                color([255, 142, 194], 43.0 * glint_gain),
            ],
            width: f32::from(lens.spectral_width_tenths) * 0.1,
        });
        let body = if clean {
            if light { 12.0 } else { 23.0 }
        } else if light {
            22.0
        } else {
            31.0
        };
        Self {
            body: tint(body, false),
            bar: tint(if light { 94.0 } else { 109.0 }, true),
            panel: tint(if light { 112.0 } else { 120.0 }, true),
            rim: gradient.map(|v| color(edge, thin * v).A),
            crease: [
                color(edge, bright),
                color(edge, bright * 0.20),
                color(shadow, bright * 0.20),
                color(shadow, bright * 0.73),
            ],
            shoulder: [
                color(edge, soft * 0.83),
                color(edge, soft * 0.12),
                color(shadow, soft * 0.23),
                color(shadow, soft),
            ],
            grain: if clear {
                settings.noise.min(100) as f32 * 0.0030
            } else {
                0.0
            },
            accents: [glow, glint],
            clear_enabled: clean,
        }
    }

    pub(super) fn has_sheen(&self) -> bool {
        self.crease[0].A > 0
    }

    pub(super) fn inset_dips(width: f32) -> [f32; 2] {
        [width + 1.15, width + 0.35]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muelle_config::LensStyle;

    #[test]
    fn zero_sheen_removes_the_bevel_without_losing_the_rim() {
        let settings = GlassStyle {
            sheen: 0,
            ..Default::default()
        };
        let lens = Lens::new(false, Glass::Blurred, &settings);
        assert!(lens.rim[0] > 0);
        assert!(!lens.has_sheen());
        assert!(lens.shoulder.iter().all(|c| c.A == 0));
    }

    #[test]
    fn lens_accents_are_independent_and_do_not_change_user_tint() {
        let original = GlassStyle {
            tint_opacity: Some(0),
            ..GlassStyle::default()
        };
        let old = Lens::new(false, Glass::Blurred, &original);
        assert!(old.accents.iter().all(Option::is_none));
        let with_glow = GlassStyle {
            lens: LensStyle {
                enabled: true,
                glow: 55,
                glow_width_tenths: 79,
                ..LensStyle::default()
            },
            ..original.clone()
        };
        let glowing = Lens::new(false, Glass::Blurred, &with_glow);
        assert_eq!(glowing.body, old.body);
        assert_eq!(glowing.body.A, 0);
        assert!((glowing.accents[0].unwrap().width - 7.9).abs() < 0.001);
        assert!(glowing.accents[1].is_none());
        let only_glint = GlassStyle {
            lens: LensStyle {
                glow: 0,
                spectral: 70,
                spectral_width_tenths: 16,
                ..with_glow.lens
            },
            ..with_glow.clone()
        };
        let spectrum = Lens::new(false, Glass::Blurred, &only_glint);
        assert!(spectrum.accents[0].is_none());
        assert_eq!(spectrum.accents[1].unwrap().width, 1.6);
        assert_eq!(spectrum.rim, old.rim);
        assert_eq!(spectrum.body, old.body);
        assert!(
            Lens::new(false, Glass::Solid, &only_glint)
                .accents
                .iter()
                .all(Option::is_none)
        );
        assert!(
            Lens::new(
                false,
                Glass::Blurred,
                &GlassStyle {
                    border_enabled: false,
                    ..only_glint
                }
            )
            .accents
            .iter()
            .all(Option::is_none)
        );
    }
}
