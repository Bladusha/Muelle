//! Liquid wave dock background contour that smoothly wraps around magnified
//! icons without clipping any icon corners or forming angular ledges.

use anyhow::Result;
use muelle_core::{
    frame::Frame as DockFrame,
    layout::{ItemKind, Layout, Rect},
    magnify::{Magnified, Magnifier, magnify},
    spring::Spring,
};
use windows::{
    Graphics::{IGeometrySource2D, IGeometrySource2D_Impl},
    UI::Composition::CompositionPath,
    Win32::{
        Graphics::Direct2D::{
            Common::{D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED},
            ID2D1Factory, ID2D1Geometry, ID2D1PathGeometry,
        },
        System::WinRT::Graphics::Direct2D::{
            IGeometrySource2DInterop, IGeometrySource2DInterop_Impl,
        },
    },
    core::{Interface, Ref, Result as WinResult, implement},
};
use windows_numerics::Vector2;

const KAPPA: f32 = 0.552_284_8;
const CURVE_STEPS: usize = 21;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveConfig {
    pub enabled: bool,
    /// Decorative clearance above the protected icon envelope (0.0..=1.5).
    pub clearance: f32,
    pub spread: f32,
}

impl Default for WaveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            clearance: 1.0,
            spread: 1.15,
        }
    }
}

impl WaveConfig {
    // At 100% add 22% of the protected rise. Reserve the full slider range
    // at stage creation so live changes do not need to rebuild the dock.
    const EXTRA_PER_UNIT: f32 = 0.22;
    const BASE_ROUNDING: f32 = 0.20;

    /// Half of the total additional icon width, plus room for both end caps.
    pub(crate) fn side_room(mag: &Magnifier, icon: f32, gap: f32, height: f32) -> f32 {
        if !mag.focused || mag.max_scale <= 1.0 {
            return (mag.max_growth() * 0.5).ceil();
        }
        let reach = (mag.range / (icon + gap)).clamp(1.5, 6.0);
        let rise = icon * (mag.max_scale - 1.0);
        (0.5 * reach * rise + height * 0.36).ceil()
    }

    pub(crate) fn maximum_extra(rise: f32) -> f32 {
        rise * (Self::BASE_ROUNDING + 1.5 * Self::EXTRA_PER_UNIT)
    }

    /// One progress value keeps the artwork and the glass together on
    /// entry, exit and reversals. In particular there is no glass-only frame.
    pub(crate) fn hover_amounts(self, progress: f32) -> (f32, f32) {
        let amount = progress.clamp(0.0, 1.0);
        (amount, amount)
    }

    pub(crate) fn retarget_hover(self, spring: &mut Spring, target: f32) {
        if self.enabled
            && spring.target != target
            && (target - spring.value) * spring.velocity < 0.0
        {
            // Discard only momentum in the old direction. Keep the current
            // position, including when a quick leave interrupts the lead.
            spring.velocity = 0.0;
        }
        spring.target = target;
    }

    pub(crate) fn hover_magnify(
        self,
        layout: &Layout,
        cursor: f32,
        progress: f32,
        magnifier: &Magnifier,
        gap: f32,
    ) -> Magnified {
        let amount = progress.clamp(0.0, 1.0);
        let mut icons = layout.slots.iter().filter(|s| s.kind == ItemKind::Icon);
        let Some(first) = icons.next().filter(|_| {
            self.enabled && magnifier.focused && amount > 0.0 && magnifier.max_scale > 1.0
        }) else {
            return magnify(layout, cursor, amount, magnifier);
        };
        let icon = first.rect.width;
        let pitch = (icon + gap).max(0.001);
        let reach = (magnifier.range / pitch).clamp(1.5, 6.0);
        let rise = icon * (magnifier.max_scale - 1.0) * amount;

        // Measure the pointer in fractional app positions. A divider adds
        // travel time but never becomes an empty magnification target.
        let mut start = first.rect.x + icon * 0.5;
        let mut focus = 0.0;
        let mut center = start;
        for slot in icons {
            let end = slot.rect.x + icon * 0.5;
            center = cursor.clamp(start, end);
            if cursor < end {
                focus += ((cursor - start) / (end - start)).clamp(0., 1.);
                break;
            }
            start = end;
            focus += 1.0;
        }
        // For integer radii, weights a radius apart add to one. Blending
        // neighbouring radii keeps the sum constant for fractional settings
        // too. The whole row no longer breathes as the crest crosses a gap.
        let inner = reach.floor();
        let growth = |index: f32| {
            let distance = (index - focus).abs();
            let weight = |r: f32| smootherstep((1.0 - distance / r).max(0.0));
            let w = weight(inner);
            rise * (w + (weight(inner + 1.0) - w) * (reach - inner))
        };
        // Account for missing neighbours beyond the first app. Only the
        // near end retracts, without pulling the opposite end back and forth.
        let left = -0.5 * reach * rise + (1..=6).map(|i| growth(-(i as f32))).sum::<f32>();
        let mut offset = left;
        let mut index = 0.0;
        let mut peak = 0.0_f32;
        let mut rects = Vec::with_capacity(layout.slots.len());
        for slot in &layout.slots {
            let mut r = slot.rect;
            r.x += offset;
            if slot.kind == ItemKind::Icon {
                let add = growth(index);
                r.width += add;
                r.height += add;
                r.y -= add;
                offset += add;
                peak = peak.max(add);
                index += 1.0;
            }
            rects.push(r);
        }
        let right = layout.width + offset;
        Magnified {
            left,
            right,
            wave_left: left,
            wave_right: right,
            wave_center: center,
            wave_radius: reach * (pitch + 0.5 * rise),
            wave_strength: rise.min(peak + (0.05 * rise).min(first.rect.y * 0.42)) / icon,
            rects,
        }
    }
}

/// A smooth maximum with zero; majorizes the hard maximum so rounding the
/// shoulder cannot make it cut into an icon.
fn soft_floor_zero(value: f32, radius: f32) -> f32 {
    if value <= -radius {
        0.0
    } else if value >= radius {
        value
    } else {
        let t = (value + radius) / (2.0 * radius);
        radius * t * t
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaveProfile {
    pub left: f32,
    pub right: f32,
    pub radius: f32,
    pub top_ext: f32,
    /// `(u, bulge, db_du)` along the dock's top inner edge.
    pub samples: Vec<(f32, f32, f32)>,
    start_cap: EndCap,
    end_cap: EndCap,
}

/// Rounded wall measured inward from either edge. The second Bézier control
/// carries exactly the tangent of the dome, not a forced horizontal ledge.
#[derive(Clone, Copy, Debug, PartialEq)]
struct EndCap {
    radius: f32,
    slope: f32,
    curvature: f32,
    reach: f32,
    wall_control: f32,
}

impl EndCap {
    fn new(radius: f32, slope: f32, curvature: f32) -> Self {
        let reach = (radius * KAPPA / (1.0 + slope * slope).sqrt())
            .max(radius * 0.15)
            .min(0.9 * radius / slope.max(1.0));
        let y2 = reach * slope;
        let quarter = (radius * (1.0 - KAPPA)).max(y2);
        // Given P0=(0,r), P1=(0,a), P2=(r−s,s*m), P3=(r,0),
        // y'' at the join is 2(a−m*r)/(3*s²). Match when feasible,
        // keeping a monotone wall and the familiar shape on the flat plate.
        let matched = (slope * radius + 1.5 * reach * reach * curvature).clamp(y2, radius * 0.99);
        let mix = smootherstep((slope / 0.08).clamp(0.0, 1.0));
        Self {
            radius,
            slope,
            curvature,
            reach,
            wall_control: quarter + (matched - quarter) * mix,
        }
    }

    fn inset(self, radius: f32) -> Self {
        if self.radius == radius {
            self
        } else {
            Self::new(radius, self.slope, self.curvature)
        }
    }

    fn rise_at(self, inward: f32) -> f32 {
        if inward >= self.radius {
            return 0.0;
        }
        if inward <= 0.0 {
            return self.radius;
        }
        // Invert the wall's exact monotone x Bézier. Evaluate the smaller
        // parameter bracket to remain conservative for anti-aliasing.
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..11 {
            let t = (lo + hi) * 0.5;
            let x = t * t * (3.0 * (1.0 - t) * (self.radius - self.reach) + t * self.radius);
            if x < inward {
                lo = t;
            } else {
                hi = t;
            }
        }
        let q = 1.0 - lo;
        q * (q * q * self.radius
            + 3.0 * q * lo * self.wall_control
            + 3.0 * lo * lo * self.reach * self.slope)
    }
}

/// A single normalized bell from apex through both shoulders. Its height,
/// slope and curvature have no change of formula at the padded icon corner.
#[derive(Clone, Copy)]
struct DropCurve {
    height: f32,
    half_width: f32,
    quadratic: f32,
    quartic: f32,
    sextic: f32,
    flat_fade: f32,
}

impl DropCurve {
    fn new(height: f32, protected: f32, half_width: f32, spread: f32, flat_fade: f32) -> Self {
        // At one padded half-width the bell still covers every point of the
        // selected icon. Width only mixes the outer tail, not crest height.
        let drop = (height / protected.max(0.001)).ln().max(0.0);
        let quadratic = drop * 0.64;
        let quartic = (drop - quadratic) * (0.08 + 0.12 * (spread - 0.5) / 1.3);
        Self {
            height,
            half_width,
            quadratic,
            quartic,
            sextic: drop - quadratic - quartic,
            flat_fade,
        }
    }

    fn sample(self, offset: f32) -> (f32, f32) {
        let t = offset / self.half_width;
        let t2 = t * t;
        // Outside the tail there is no bell. Bound powers for far dock items.
        if t2 >= 9.0 {
            return (0.0, 0.0);
        }
        let raw =
            self.height * (-t2 * (self.quadratic + t2 * (self.quartic + t2 * self.sextic))).exp();
        let slope = raw
            * (-2.0 * t / self.half_width)
            * (self.quadratic + t2 * (2.0 * self.quartic + t2 * 3.0 * self.sextic));
        if raw <= self.flat_fade {
            (0.0, 0.0)
        } else if raw < 2.0 * self.flat_fade {
            // Fade only the subpixel tail to exactly flat. The first two
            // derivatives agree at both ends of this small final fade.
            let z = (raw - self.flat_fade) / self.flat_fade;
            let f = smootherstep(z);
            let one_minus_z = 1.0 - z;
            let df = 30.0 * z * z * one_minus_z * one_minus_z / self.flat_fade;
            (raw * f, slope * (f + raw * df))
        } else {
            (raw, slope)
        }
    }
}

/// Preset for a resting end slot. Computed once from a full-scale, static
/// reference layout, never from successively fitted/rendered frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EndLobe {
    left: bool,
    fade_from: f32,
    fade_to: f32,
    full_nominal: f32,
    peak: f32,
    supported: f32,
    half_width: f32,
    outer_ease: f32,
}

impl EndLobe {
    pub(super) fn blend(self, cursor: f32) -> Option<(Self, f32)> {
        let t = ((cursor - self.fade_from) / (self.fade_to - self.fade_from)).clamp(0.0, 1.0);
        let weight = 1.0 - smootherstep(t);
        (weight > 0.001).then_some((self, weight))
    }
}

/// A/B calibration at the resting center of either outer slot. Check the
/// proposed profile against the same physical rectangle the original would
/// display; rounding or a soft shoulder may not steal its pixels.
pub(super) fn calibrate_ends(
    layout: &Layout,
    mag: &Magnifier,
    height: f32,
    radius: f32,
    rest_top: f32,
    rest_icon: f32,
    padding: f32,
    wave: WaveConfig,
) -> [Option<EndLobe>; 2] {
    if !wave.enabled || layout.slots.len() < 3 || mag.max_scale <= 1.03 {
        return [None; 2];
    }
    let fit_end = |left: bool| -> Option<EndLobe> {
        let it = || {
            (0..layout.slots.len())
                .map(move |i| if left { i } else { layout.slots.len() - 1 - i })
                .filter(|&i| layout.slots[i].kind == ItemKind::Icon)
        };
        let mut indexes = it();
        let idx = indexes.next()?;
        let next = indexes.next()?;
        let _third = indexes.next()?;
        let center_of = |i: usize| {
            let r = layout.slots[i].rect;
            r.x + r.width * 0.5
        };
        let center = center_of(idx);
        let sign = if left { 1.0 } else { -1.0 };
        let state = magnify(layout, center, 1.0, mag);
        let reference = compute_profile(&state, height, radius, rest_top, rest_icon, wave)?;
        let prior = reference.fit_icon(state.rects[idx], height, rest_icon, padding);
        let needed = (padding - prior.y).max(0.0);
        if prior.width < rest_icon * 0.85 || needed < 3.0 {
            return None;
        }
        let offset = if left {
            prior.x - padding - reference.samples[0].0
        } else {
            reference.samples.last()?.0 - prior.x - prior.width - padding
        };
        if offset <= 0.5 {
            return None;
        }
        let (first, next) = (
            center + sign * rest_icon * 0.34,
            center_of(next) - sign * rest_icon * 0.04,
        );
        if (next - first) * sign < 1.0 {
            return None;
        }
        let affordance = (rest_top - (rest_top * 0.35).min(reference.radius) - 0.75).max(0.0);
        let full_nominal = soft_floor_zero(
            rest_icon * (mag.max_scale - 1.0) - affordance,
            (rest_top * 0.15).clamp(0.5, 2.0),
        );
        let safe_gap = (rest_icon * 0.26).clamp(8.0, 18.0);
        let capped = (needed + safe_gap).min(reference.top_ext);
        if reference.top_ext - capped < 4.0 {
            return None;
        }
        // Keep a single bell. Shorten only the outboard C2 ramp until it
        // supports the original square corners; the interior stays rounded.
        for (span, over) in [(0.61, 1.26), (0.64, 1.15), (0.69, 1.08)] {
            let plan = EndLobe {
                left,
                fade_from: first,
                fade_to: next,
                full_nominal,
                peak: capped,
                supported: needed,
                half_width: (prior.width + 2.0 * padding) * span,
                outer_ease: (offset * over).max(3.0),
            };
            let candidate = compute_profile_derived(
                &state,
                height,
                radius,
                rest_top,
                rest_icon,
                wave,
                Some((plan, 1.0)),
            )?;
            // Leave a fraction of a pixel extra room for rasterization and
            // the 12-iteration proportional fit.
            if candidate.contains_rect(prior, height, (padding - 0.18).max(0.5))
                && candidate
                    .fit_icon(state.rects[idx], height, rest_icon, padding)
                    .width
                    >= prior.width - 0.35
            {
                return Some(plan);
            }
        }
        None
    };
    [fit_end(true), fit_end(false)]
}

/// One analytic drop follows the pointer without reading any icon bounds.
/// Icon containment is handled by fitting the independent visual geometry.
#[must_use]
pub fn compute_profile(
    state: &Magnified,
    height: f32,
    radius: f32,
    rest_top: f32,
    rest_icon: f32,
    wave: WaveConfig,
) -> Option<WaveProfile> {
    compute_profile_derived(state, height, radius, rest_top, rest_icon, wave, None)
}

pub(super) fn compute_profile_derived(
    state: &Magnified,
    height: f32,
    radius: f32,
    rest_top: f32,
    rest_icon: f32,
    wave: WaveConfig,
    adapted: Option<(EndLobe, f32)>,
) -> Option<WaveProfile> {
    let zoom = state.wave_strength.max(0.0);
    if !wave.enabled || zoom <= 0.0 || state.wave_right <= state.wave_left {
        return None;
    }

    // Only the nominal elastic plate, pointer and animation drive this shape.
    // Rectangles (including shifts from reordering) never change the contour.
    let left = state.wave_left;
    let right = state.wave_right;
    let radius = radius
        .min(height * 0.5)
        .min(rest_top * 2.7)
        .max(1.0)
        .min((right - left) * 0.5);
    let start = left + radius;
    let end = right - radius;
    let center = state.wave_center.clamp(start, end);
    let softness = (rest_top * 0.15).clamp(0.5, 2.0);
    let spread = wave.spread.clamp(0.5, 1.8);
    let padding = (rest_top * 0.20).max(1.5);
    let affordance = (rest_top - (rest_top * 0.35).min(radius) - 0.75).max(0.0);
    let basis = soft_floor_zero(rest_icon * zoom - affordance, softness);
    let round = (basis * WaveConfig::BASE_ROUNDING).min(rest_top * 1.8);
    let amount = WaveConfig::EXTRA_PER_UNIT * wave.clearance.clamp(0.0, 1.5);
    let (mut nominal, mut crown, mut extra) = (basis, basis + round, basis * amount);
    let mut half_width = 0.5 * rest_icon * (1.0 + zoom) + padding;
    let mut adapted_ease = None;
    if let Some((end, weight)) = adapted {
        let progress = (basis / end.full_nominal.max(0.001)).clamp(0.0, 1.0);
        let mix = |a, b| a + (b - a) * weight;
        nominal = mix(nominal, end.supported * progress);
        crown = mix(crown, end.peak * progress);
        extra = mix(extra, end.supported * progress * amount);
        half_width = mix(
            half_width,
            (0.5 * rest_icon + padding) + (end.half_width - (0.5 * rest_icon + padding)) * progress,
        );
        adapted_ease = Some((end.left, end.outer_ease, weight));
    }
    let maximum = crown + extra;
    if maximum <= 0.25 {
        return None;
    }

    let flat_fade = (rest_top * 0.10).clamp(0.65, 1.8).min(crown * 0.15);
    let curve = DropCurve::new(crown, nominal, half_width, spread, flat_fade);
    let half_drop = 2.5 * half_width;
    let extra_gain = 1.0 + extra / curve.height;
    // Blend to the body before we reach either rounded cap. A C2 window
    // keeps the normal plate wall, instead of cutting a tall drop in half.
    // It only changes a near-edge dome; central shape and width are untouched.
    let edge_ease = (1.12 * half_width).min((end - start) * 0.46).max(0.05);
    let (mut ease_left, mut ease_right) = (edge_ease, edge_ease);
    if let Some((left, sizing, weight)) = adapted_ease {
        let outboard = if left {
            &mut ease_left
        } else {
            &mut ease_right
        };
        *outboard += (sizing.min((end - start) * 0.46).max(0.05) - *outboard) * weight;
    }
    sample_profile(
        left, right, radius, center, curve, half_drop, extra_gain, ease_left, ease_right,
    )
}

/// Follow the enlarged artwork, including the space between neighbouring
/// icons. The profile is resolved once, before bounce and drag corrections.
pub(super) fn supported_profile(
    state: &Magnified,
    layout: &Layout,
    radius: f32,
    icon: f32,
    padding: f32,
    wave: WaveConfig,
) -> Option<WaveProfile> {
    let rise = state.wave_strength * icon;
    if rise < 0.25 {
        return None;
    }
    // A broad crest travels at the pointer's speed. Its cross section is
    // fixed during a sweep, including at the gaps and the two dividers.
    let spread = wave.spread.clamp(0.5, 1.8);
    let extra = rise * WaveConfig::EXTRA_PER_UNIT * wave.clearance.clamp(0.0, 1.5);
    let height = rise + (rise * 0.03).min(padding * 0.28);
    let width = (0.5 * (icon + rise) + 0.43 * state.wave_radius) * (1.0 + 0.15 * (spread - 0.5));
    let curve = DropCurve::new(height, height * 0.87, width, spread, height.min(1.0) * 0.5);
    let radius = radius.min(layout.height * 0.5);
    let margin = (radius - padding + 1.0).max(0.0) * smootherstep((rise / icon).min(1.0));
    let left = state.left - margin;
    let right = state.right + margin;
    sample_profile(
        left,
        right,
        radius,
        state.wave_center,
        curve,
        2.5 * width,
        1.0 + extra / height,
        0.,
        0.,
    )
}

fn sample_profile(
    left: f32,
    right: f32,
    radius: f32,
    center: f32,
    curve: DropCurve,
    half_drop: f32,
    extra_gain: f32,
    ease_left: f32,
    ease_right: f32,
) -> Option<WaveProfile> {
    let start = left + radius;
    let end = right - radius;
    let center = center.clamp(start, end);
    let fade = |distance: f32, sign: f32, extent: f32| {
        // An open end joins the rounded wall at the curve's actual
        // height and slope instead of falling to a ledge at the base.
        if extent <= 0.0 {
            return (1.0, 0.0);
        }
        let t = (distance / extent).clamp(0.0, 1.0);
        let q = 1.0 - t;
        (smootherstep(t), sign * 30.0 * t * t * q * q / extent)
    };
    let mut knots = Vec::with_capacity(2 * CURVE_STEPS + 5);
    knots.extend([start, start + ease_left, center, end - ease_right, end]);
    for i in 1..8 {
        let t = i as f32 / 8.0;
        knots.extend([start + ease_left * t, end - ease_right * t]);
    }
    for i in 1..=CURVE_STEPS {
        let offset = half_drop * i as f32 / CURVE_STEPS as f32;
        knots.extend([center - offset, center + offset]);
    }
    for x in &mut knots {
        *x = x.clamp(start, end);
        if (*x - center).abs() < 0.001 {
            *x = center;
        }
    }
    knots.sort_unstable_by(f32::total_cmp);
    knots.dedup_by(|a, b| (*a - *b).abs() < 0.001);
    let mut samples: Vec<_> = knots
        .into_iter()
        .map(|x| {
            let (bulge, slope) = curve.sample(x - center);
            let (left_gate, left_slope) = fade(x - start, 1.0, ease_left);
            let (right_gate, right_slope) = fade(end - x, -1.0, ease_right);
            let gate = left_gate * right_gate;
            let d_gate = left_slope * right_gate + left_gate * right_slope;
            (
                x,
                bulge * gate * extra_gain,
                (slope * gate + bulge * d_gate) * extra_gain,
            )
        })
        .collect();

    // The rounded ends use these same analytic tangents, unless a cubic
    // would overshoot and requires limiting at that sample.
    let top_ext = samples
        .iter()
        .map(|sample| sample.1)
        .fold(0.0_f32, f32::max);
    if top_ext <= 0.25 {
        return None;
    }
    let n = samples.len();
    for i in 0..n - 1 {
        let slope = (samples[i + 1].1 - samples[i].1) / (samples[i + 1].0 - samples[i].0);
        let direction = slope.signum();
        let a = (samples[i].2 * direction).max(0.0);
        let b = (samples[i + 1].2 * direction).max(0.0);
        let limit = 3.0 * slope.abs();
        let f = if a + b > limit { limit / (a + b) } else { 1.0 };
        samples[i].2 = a * f * direction;
        samples[i + 1].2 = b * f * direction;
    }
    let (a, b) = if n > 1 {
        (samples[0], samples[1])
    } else {
        (samples[0], samples[0])
    };
    let dx = (b.0 - a.0).max(0.001);
    let curvature_start = -6.0 * (b.1 - a.1) / (dx * dx) + (4.0 * a.2 + 2.0 * b.2) / dx;
    let (a, b) = if n > 1 {
        (samples[n - 2], samples[n - 1])
    } else {
        (samples[0], samples[0])
    };
    let dx = (b.0 - a.0).max(0.001);
    let curvature_end = 6.0 * (b.1 - a.1) / (dx * dx) - (2.0 * a.2 + 4.0 * b.2) / dx;
    let start_cap = EndCap::new(radius, samples[0].2.abs(), curvature_start);
    let end_cap = EndCap::new(radius, samples[n - 1].2.abs(), curvature_end);
    Some(WaveProfile {
        left,
        right,
        radius,
        top_ext,
        samples,
        start_cap,
        end_cap,
    })
}

impl WaveProfile {
    /// Top of the exact native Bezier at this position in dock coordinates.
    pub(crate) fn top_at(&self, x: f32, height: f32) -> f32 {
        self.limits_at(x, height).0
    }

    /// Test the full rounded side, not just its maximum along/across box.
    /// A small physical halo covers anti-aliasing and mouse quantization.
    pub(crate) fn holds_at(&self, x: f32, y: f32, height: f32, halo: f32) -> bool {
        if x < self.left - halo || x > self.right + halo {
            return false;
        }
        let (top, bottom) = self.limits_at(x.clamp(self.left, self.right), height);
        y >= top - halo && y <= bottom + halo
    }

    /// Uses the very same Hermite cubic sent to Direct2D by the shape, along
    /// with a conservative circular bound for the rounded end caps.
    pub(super) fn limits_at(&self, x: f32, height: f32) -> (f32, f32) {
        let n = self.samples.len();
        let i = self.samples.partition_point(|s| s.0 < x);
        if i == 0 || i == n {
            let ((u, bulge, _), cap, inward) = if i == 0 {
                (self.samples[0], self.start_cap, x - self.left)
            } else {
                (self.samples[n - 1], self.end_cap, self.right - x)
            };
            let d = (u - x).abs().min(self.radius);
            let lower_inset = self.radius - (self.radius * self.radius - d * d).max(0.0).sqrt();
            return (cap.rise_at(inward) - bulge, height - lower_inset);
        }
        let (x0, b0, m0) = self.samples[i - 1];
        let (x1, b1, m1) = self.samples[i];
        let dx = x1 - x0;
        let t = (x - x0) / dx;
        let q = 1.0 - t;
        let bulge = b0 * q * q * (1.0 + 2.0 * t)
            + b1 * t * t * (1.0 + 2.0 * q)
            + dx * t * q * (q * m0 - t * m1);
        (-bulge, height)
    }

    /// Same native contour used by the fitter. A spacing change is accepted
    /// only when it can keep the *exact* size and cover all four corners.
    fn contains_rect(&self, rect: Rect, height: f32, padding: f32) -> bool {
        let left = rect.x - padding;
        let right = rect.x + rect.width + padding;
        if left < self.left || right > self.right {
            return false;
        }
        [left, right].into_iter().all(|u| {
            let (top, bottom) = self.limits_at(u, height);
            rect.y - padding >= top && rect.y + rect.height + padding <= bottom
        })
    }

    /// Keep a fitting rectangle untouched. Otherwise find the largest padded
    /// aspect-preserving rectangle with this center and bottom anchor.
    /// No scan of the curve and no Direct2D calls: its two outer edges are
    /// the worst case across the entire rectangle because the dome has one peak.
    pub(crate) fn fit_icon(&self, rect: Rect, height: f32, rest_icon: f32, margin: f32) -> Rect {
        let margin = margin.max(0.5);
        let mut center = rect.x + rect.width * 0.5;
        let mut base = rect.y + rect.height;
        let fits = |center: f32, base: f32, scale: f32| {
            let half = rect.width * scale * 0.5 + margin;
            let (left, right) = (center - half, center + half);
            if left < self.left || right > self.right {
                return false;
            }
            let top = base - rect.height * scale - margin;
            let bottom = base + margin;
            [left, right].into_iter().all(|u| {
                let (limit_top, limit_bottom) = self.limits_at(u, height);
                top >= limit_top && bottom <= limit_bottom
            })
        };
        if fits(center, base, 1.0) {
            return rect;
        }

        // Real hover slots already have an interior baseline. This fallback
        // only handles a slot translated past a rounded end during reordering
        // or lifted beyond the pane, without collapsing it to a zero-size dot.
        let min_width = rest_icon.min(rect.width) * 0.35;
        let min_scale = (min_width / rect.width.max(1.0)).min(1.0);
        if !fits(center, base, min_scale) {
            let r = self.radius;
            let safe_half = min_width * 0.5 + r + margin;
            let midpoint = (self.left + self.right) * 0.5;
            center = center.clamp(
                (self.left + safe_half).min(midpoint),
                (self.right - safe_half).max(midpoint),
            );
            let minimum_base = rect.height * min_scale + margin;
            base = base.clamp(minimum_base.min(height * 0.5), height - margin);
        }

        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..12 {
            let mid = (low + high) * 0.5;
            if fits(center, base, mid) {
                low = mid;
            } else {
                high = mid;
            }
        }
        let width = rect.width * low;
        let fitted_height = rect.height * low;
        Rect {
            x: center - width * 0.5,
            y: base - fitted_height,
            width,
            height: fitted_height,
        }
    }
}

/// Close gaps near an end from the *fitted* icon widths, not from requested
/// zoom boxes. The maximum motion fades with distance from that end. The
/// curve and the icon zoom amounts are anchors, never outputs of spacing.
pub(super) fn compact_end_icons(
    profile: &WaveProfile,
    layout: &Layout,
    rects: &mut [Rect],
    center: f32,
    icon: f32,
    height: f32,
    padding: f32,
    lifts: &[f32],
) {
    if rects.len() < 2 {
        return;
    }
    let left = center - profile.left;
    let right = profile.right - center;
    let excess_t = ((3.90 * icon - left.min(right)) / (2.45 * icon)).clamp(0.0, 1.0);
    // At the center of a short dock neither end wins; fade to zero
    // continuously rather than changing the side that owns the spacing.
    let dominance = ((left - right).abs() / (1.1 * icon)).clamp(0.0, 1.0);
    let shift_limit = 0.95 * icon * smootherstep(excess_t) * smootherstep(dominance);
    if shift_limit < 0.05 {
        return;
    }
    let forward = left <= right;
    let len = rects.len();
    let idx = |i| if forward { i } else { len - 1 - i };
    // These are normal app clusters. The divider, launch bounce and drag
    // are not moved as side effects of trying to close a neighboring gap.
    for i in 1..len.min(9) {
        let (a, b) = (idx(i - 1), idx(i));
        if layout.slots[a].kind != ItemKind::Icon
            || layout.slots[b].kind != ItemKind::Icon
            || lifts.get(a).copied().unwrap_or(0.0) > 0.01
            || lifts.get(b).copied().unwrap_or(0.0) > 0.01
        {
            break;
        }
        let (previous, current) = (rects[a], rects[b]);
        let rest_gap = if forward {
            layout.slots[b].rect.x - layout.slots[a].rect.x - layout.slots[a].rect.width
        } else {
            layout.slots[a].rect.x - layout.slots[b].rect.x - layout.slots[b].rect.width
        }
        .max(padding * 2.0);
        let gap = if forward {
            current.x - previous.x - previous.width
        } else {
            previous.x - current.x - current.width
        };
        // Return a little of the shift at each step instead of moving a
        // new large gap to the opposite end of the app strip.
        let taper = (1.0 - 0.13 * (i - 1) as f32).max(0.0);
        let pull = (gap - rest_gap).max(0.0).min(shift_limit * taper);
        if pull < 0.05 {
            continue;
        }
        let shift = |amount: f32| Rect {
            x: current.x + if forward { -amount } else { amount },
            ..current
        };
        let candidate = shift(pull);
        if profile.contains_rect(candidate, height, padding) {
            rects[b] = candidate;
        } else {
            let (mut lo, mut hi) = (0.0, pull);
            for _ in 0..7 {
                let mid = (lo + hi) * 0.5;
                if profile.contains_rect(shift(mid), height, padding) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            if lo > 0.05 {
                rects[b] = shift(lo);
            }
        }
    }
}

fn smootherstep(t: f32) -> f32 {
    t * t * t * (10.0 + t * (-15.0 + 6.0 * t))
}

/// Builds a closed Direct2D path geometry for the liquid wave dock contour
/// in `plate`-local pixel coordinates across bottom, left, and right edges.
pub fn build_d2d_wave_geometry(
    factory: &ID2D1Factory,
    frame: &DockFrame,
    plate: Rect,
    height: f32,
    profile: &WaveProfile,
    inset: f32,
) -> Result<ID2D1PathGeometry> {
    let (left, right, r) = (profile.left, profile.right, profile.radius);
    let r_in = (r - inset).max(1.0);
    let bottom_y = (height - inset).max(inset + r_in * 2.0);

    let pt = |u: f32, v: f32| -> Vector2 {
        let (wx, wy) = frame.point(u, v);
        Vector2 {
            X: wx - plate.x,
            Y: wy - plate.y,
        }
    };

    let b_first = profile.samples.first().map_or(0.0, |s| s.1);
    let b_last = profile.samples.last().map_or(0.0, |s| s.1);
    let v_first = -b_first + inset;
    let v_last = -b_last + inset;
    let start_cap = profile.start_cap.inset(r_in);
    let end_cap = profile.end_cap.inset(r_in);
    let k = r_in * KAPPA;

    // SAFETY: Geometry and sink stay alive for the duration of construction.
    unsafe {
        let geometry = factory.CreatePathGeometry()?;
        let sink = geometry.Open()?;

        // Start on left vertical edge just below top-left rounded corner.
        let p_left_start = pt(left + inset, v_first + r_in);
        sink.BeginFigure(p_left_start, D2D1_FIGURE_BEGIN_FILLED);

        if profile.samples.len() < 2 {
            let u_mid = (left + right) * 0.5;
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(left + inset, v_first + r_in - k),
                point2: pt(u_mid - k, v_first),
                point3: pt(u_mid, v_first),
            });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(u_mid + k, v_last),
                point2: pt(right - inset, v_last + r_in - k),
                point3: pt(right - inset, v_last + r_in),
            });
        } else {
            let (u_first, _, _) = profile.samples[0];
            // Rounded wall matching the incoming analytic wave derivative.
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(left + inset, v_first + start_cap.wall_control),
                point2: pt(
                    u_first - start_cap.reach,
                    v_first + start_cap.reach * start_cap.slope,
                ),
                point3: pt(u_first, v_first),
            });

            // Exact analytical Hermite cubic Beziers along the top wave samples.
            let n = profile.samples.len() - 1;
            let clamp_v = |v: f32| v.min(bottom_y - r_in);
            for i in 0..n {
                let (u0, b0, db0) = profile.samples[i];
                let (u1, b1, db1) = profile.samples[i + 1];
                let y0 = -b0 + inset;
                let y1 = -b1 + inset;
                let dy0 = -db0;
                let dy1 = -db1;
                let third = (u1 - u0) / 3.0;
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(u0 + third, clamp_v(y0 + dy0 * third)),
                    point2: pt(u1 - third, clamp_v(y1 - dy1 * third)),
                    point3: pt(u1, y1),
                });
            }

            // The opposite wall is the same construction, in reverse order.
            let u_last = profile.samples[n].0;
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(
                    u_last + end_cap.reach,
                    v_last + end_cap.reach * end_cap.slope,
                ),
                point2: pt(right - inset, v_last + end_cap.wall_control),
                point3: pt(right - inset, v_last + r_in),
            });
        }

        // Right edge down to bottom-right corner.
        sink.AddLine(pt(right - inset, bottom_y - r_in));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(right - inset, bottom_y - r_in + k),
            point2: pt(right - r + k, bottom_y),
            point3: pt(right - r, bottom_y),
        });

        // Bottom edge across to bottom-left corner.
        sink.AddLine(pt(left + r, bottom_y));
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(left + r - k, bottom_y),
            point2: pt(left + inset, bottom_y - r_in + k),
            point3: pt(left + inset, bottom_y - r_in),
        });

        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(geometry)
    }
}

#[implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct D2DGeometrySource(ID2D1Geometry);

impl IGeometrySource2D_Impl for D2DGeometrySource_Impl {}

impl IGeometrySource2DInterop_Impl for D2DGeometrySource_Impl {
    fn GetGeometry(&self) -> WinResult<ID2D1Geometry> {
        Ok(self.0.clone())
    }

    fn TryGetGeometryUsingFactory(&self, _factory: Ref<ID2D1Factory>) -> WinResult<ID2D1Geometry> {
        Ok(self.0.clone())
    }
}

pub fn to_composition_path(geometry: ID2D1PathGeometry) -> Result<CompositionPath> {
    let source: IGeometrySource2D = D2DGeometrySource(geometry.cast()?).into();
    Ok(CompositionPath::Create(&source)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use muelle_core::{
        frame::DockEdge,
        layout::{ItemKind, Layout, Metrics, layout},
        magnify::{Magnifier, magnify},
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory,
    };

    const M: Metrics = Metrics::DEFAULT;
    const RADIUS: f32 = 18.0;
    const MAGNIFIER: Magnifier = Magnifier {
        range: 210.0,
        max_scale: 1.6,
        focused: true,
    };

    fn make_layout(count: usize) -> Layout {
        layout(&vec![ItemKind::Icon; count], &M)
    }

    fn icon_center(layout: &Layout, idx: usize) -> f32 {
        let r = layout.slots[idx].rect;
        r.x + r.width * 0.5
    }

    // Evaluate the actual cubic, not a straight line between Hermite knots.
    fn rendered_height(profile: &WaveProfile, x: f32) -> f32 {
        for pair in profile.samples.windows(2) {
            let (x0, b0, m0) = pair[0];
            let (x1, b1, m1) = pair[1];
            if x >= x0 && x <= x1 {
                let dx = x1 - x0;
                let t = (x - x0) / dx;
                let q = 1.0 - t;
                return b0 * q * q * (1.0 + 2.0 * t)
                    + b1 * t * t * (1.0 + 2.0 * q)
                    + dx * t * q * (q * m0 - t * m1);
            }
        }
        panic!("probe outside the wave");
    }

    #[test]
    fn cursor_sweep_has_a_stable_crest_and_one_rise_at_a_fixed_point() {
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 125.0 / 48.0,
            focused: true,
        };
        let wave = WaveConfig {
            enabled: true,
            clearance: 1.03,
            spread: 1.8,
        };
        let midpoint = icon_center(&dock, 8);
        let mut baseline = None;
        let mut before_apex: Option<f32> = None;
        let mut previous = 0.0;
        for offset in -192..=192 {
            let state = magnify(&dock, midpoint + offset as f32, 1.0, &mag);
            let profile = compute_profile(
                &state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                wave,
            )
            .unwrap();
            let crest = *baseline.get_or_insert(profile.top_ext);
            assert!((profile.top_ext - crest).abs() < 0.01);
            let apex = profile
                .samples
                .iter()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap()
                .0;
            if let Some(before) = before_apex {
                assert!(
                    apex >= before - 0.13 && apex - before < 3.2,
                    "crest jumped: {before} -> {apex}"
                );
            }
            before_apex = Some(apex);
            let y = rendered_height(&profile, midpoint);
            if offset <= 0 {
                assert!(
                    y >= previous - 0.08,
                    "secondary rise at {offset}: {previous} -> {y}"
                );
            } else {
                assert!(
                    y <= previous + 0.08,
                    "secondary rise at {offset}: {previous} -> {y}"
                );
            }
            previous = y;
            for pair in profile.samples.windows(2) {
                let (x0, b0, m0) = pair[0];
                let (x1, b1, m1) = pair[1];
                let dx = x1 - x0;
                let sign = (b1 - b0).signum();
                // Ordered Bézier control points imply no intermediate overshoot.
                assert!(dx > 0.0 && sign * m0 >= -0.001 && sign * m1 >= -0.001);
                assert!(((m0 + m1) * dx / 3.0).abs() <= (b1 - b0).abs() + 0.001);
            }
        }
        let mut last = 0.0;
        for step in 0..=50 {
            let state = magnify(&dock, midpoint, step as f32 * 0.001, &mag);
            let y = compute_profile(
                &state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                wave,
            )
            .map_or(0.0, |p| p.top_ext);
            assert!(y >= last && y - last < 0.5, "activation pop: {last} -> {y}");
            last = y;
        }
    }

    #[test]
    fn native_round_cap_meets_wave_tangents_for_first_two_slots_and_mirrors() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 10], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 1.8,
        };
        let shape = |i: usize, delta: f32| {
            let state = magnify(&dock, icon_center(&dock, i) + delta, 1.0, &mag);
            compute_profile(
                &state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                config,
            )
            .unwrap()
        };
        let mut tested_flat_join = false;
        for (i, d) in [
            (0, 0.0),
            (1, -12.0),
            (1, 8.0),
            (8, 12.0),
            (8, -8.0),
            (9, 0.0),
        ] {
            let profile = shape(i, d);
            for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                let frame = DockFrame::new(edge, (120.0, 120.0), dock.height);
                let top = profile.top_ext.ceil() + 1.0;
                let plate = frame.rect(Rect {
                    x: profile.left,
                    y: -top,
                    width: profile.right - profile.left,
                    height: dock.height + top,
                });
                let path =
                    build_d2d_wave_geometry(&factory, &frame, plate, dock.height, &profile, 0.0)?;
                let top_at = |u: f32| -> Result<f32> {
                    let (mut lo, mut hi) = (-top, dock.height * 0.45);
                    for _ in 0..15 {
                        let t = (lo + hi) * 0.5;
                        let (x, y) = frame.point(u, t);
                        let hit = unsafe {
                            path.FillContainsPoint(
                                Vector2::new(x - plate.x, y - plate.y),
                                None,
                                0.002,
                            )?
                        }
                        .as_bool();
                        if hit {
                            hi = t;
                        } else {
                            lo = t;
                        }
                    }
                    Ok(hi)
                };
                for (u, _, expected) in [profile.samples[0], *profile.samples.last().unwrap()] {
                    let y = top_at(u)?;
                    let (l, r) = ((y - top_at(u - 0.7)?) / 0.7, (top_at(u + 0.7)? - y) / 0.7);
                    tested_flat_join |= expected.abs() < 0.001;
                    assert!(
                        y.abs() < 0.1,
                        "wall still extends outside the normal plate at {i}: {y}"
                    );
                    assert!(
                        (l + expected).abs() < 0.17 && (r + expected).abs() < 0.17,
                        "native cap kink at icon {i}, {edge:?}, {u}: {l:.3} -> {r:.3}, expected {:.3}",
                        -expected
                    );
                }
            }
        }
        assert!(
            tested_flat_join,
            "fixture must include a true body tangency"
        );
        Ok(())
    }

    // Sweep the 40 -> 160 px recording, including the two dividers. Looking
    // only at icon centres misses the dip twice per crossing.
    #[test]
    fn broad_wave_glides_across_icons_and_dividers() {
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 1.15,
        };
        let metrics = Metrics {
            icon: 40.,
            gap: 16.,
            padding: 12.,
            ..M
        };
        let mut items = [ItemKind::Icon; 15];
        items[9] = ItemKind::Separator;
        items[13] = ItemKind::Separator;
        let dock = layout(&items, &metrics);
        let mag = Magnifier {
            range: 168.,
            max_scale: 4.,
            focused: true,
        };
        let mut low = f32::INFINITY;
        let mut high = 0.0_f32;
        let mut movement = 0.0_f32;
        let mut bend = 0.0_f32;
        let mut jump = 0.0_f32;
        let mut lost = 0.0_f32;
        let mut previous: Option<WaveProfile> = None;
        let mut neighbours = 0.;
        let mut min_size = f32::INFINITY;
        for x in 12..=(dock.width as usize - 12) {
            let state = config.hover_magnify(&dock, x as f32, 1., &mag, metrics.gap);
            let shape =
                supported_profile(&state, &dock, dock.height * 0.36, 40., 12., config).unwrap();
            let peak = shape.top_ext;
            low = low.min(peak);
            high = high.max(peak);
            let mut size = 0.0_f32;
            for (r, slot) in state.rects.iter().zip(&dock.slots) {
                if slot.kind != ItemKind::Icon {
                    continue;
                }
                let art = shape.fit_icon(*r, dock.height, 40., 0.9);
                lost = lost.max(r.width - art.width);
                size = size.max(art.width);
            }
            min_size = min_size.min(size);
            if x == icon_center(&dock, 5) as usize {
                neighbours = state.rects[4].width.min(state.rects[6].width);
            }
            if let Some(last) = &previous {
                let left = shape.left - last.left;
                let right = shape.right - last.right;
                movement = movement.max(left.abs()).max(right.abs());
                // Both ends move left or stand still in a left-to-right
                // sweep. In the interior neither end should move at all.
                bend = bend.max(left).max(right);
                if (225..=440).contains(&x) {
                    assert!(left.abs() < 0.01 && right.abs() < 0.01);
                }
                for i in 1..96 {
                    let u = (dock.width / 96.) * i as f32;
                    jump = jump
                        .max((last.top_at(u, dock.height) - shape.top_at(u, dock.height)).abs());
                }
            }
            previous = Some(shape);
        }
        eprintln!(
            "crest {low:.2}..{high:.2}, max edge step {movement:.2}, reversal {bend:.2}, contour step {jump:.2}, neighbours {neighbours:.2}, min largest {min_size:.2}, fitting loss {lost:.2}"
        );
        assert!(high - low < 0.5);
        assert!(neighbours >= 120. && min_size > 154.);
        assert!(movement < 2.5 && bend < 0.01 && jump < 1.5);
        assert!(lost < 0.5);
    }

    #[test]
    fn spacious_wave_tracks_visible_art_at_four_times_zoom() {
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 0.5,
        };
        let metrics = Metrics {
            icon: 40.0,
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 12], &metrics);
        let mag = Magnifier {
            range: 84.0,
            max_scale: 4.0,
            focused: true,
        };
        let height = dock.height;
        let radius = height * 0.36;
        let mut largest_gap = 0.0_f32;
        let mut largest_empty = 0.0_f32;
        for progress in [0.05, 0.15, 0.4, 0.7, 1.0] {
            for x in 12..=(dock.width as usize - 12) {
                let cursor = x as f32;
                let mut state = config.hover_magnify(&dock, cursor, progress, &mag, metrics.gap);
                let profile = supported_profile(&state, &dock, radius, 40.0, 12.0, config).unwrap();
                for r in &mut state.rects {
                    *r = profile.fit_icon(*r, height, 40.0, 0.9);
                }
                let empty = profile.top_ext
                    + state
                        .rects
                        .iter()
                        .map(|r| r.y)
                        .fold(f32::INFINITY, f32::min);
                let gap = state
                    .rects
                    .windows(2)
                    .map(|p| p[1].x - p[0].x - p[0].width)
                    .fold(0.0, f32::max);
                largest_gap = largest_gap.max(gap);
                largest_empty = largest_empty.max(empty);
                assert!(
                    empty <= 21.,
                    "cursor {cursor}, progress {progress}, empty {empty}"
                );
                assert!(gap < 21., "cursor {cursor}, progress {progress}, gap {gap}");
                assert!(
                    state
                        .rects
                        .iter()
                        .all(|r| profile.contains_rect(*r, height, 0.5))
                );
            }
        }
        eprintln!("Max gap {largest_gap:.2}, max empty crown {largest_empty:.2}");
        for index in 0..dock.slots.len() {
            let state =
                config.hover_magnify(&dock, icon_center(&dock, index), 1.0, &mag, metrics.gap);
            let shape = supported_profile(&state, &dock, radius, 40.0, 12.0, config).unwrap();
            assert!(shape.fit_icon(state.rects[index], height, 40.0, 0.9).width > 159.5);
        }
    }

    #[test]
    fn glass_and_icons_track_the_same_progress_without_rebound() {
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 1.8,
        };
        let plain = WaveConfig {
            enabled: false,
            ..config
        };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let cursor = icon_center(&dock, 8);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let target_zoom = metrics.icon * (mag.max_scale - 1.0);
        let profile_for = |state: &Magnified| {
            compute_profile(
                state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                config,
            )
        };
        for hz in [60., 120., 144., 1000.] {
            let dt = 1.0 / hz;
            let mut s = Spring::at(0.0, 28.0);
            config.retarget_hover(&mut s, 1.0);
            let mut first_cap = None;
            let mut first_icon = None;
            let mut half_cap = None;
            let mut half_icon = None;
            let mut previous = (0.0, 0.0);
            for frame in 1..=hz as usize {
                s.step(dt);
                let (cap, icons) = config.hover_amounts(s.value);
                assert!(0.0 <= icons && icons <= cap && cap <= 1.0);
                assert!(previous.0 <= cap && previous.1 <= icons);
                assert_eq!(plain.hover_amounts(s.value), (s.value, s.value));
                let state = config.hover_magnify(&dock, cursor, s.value, &mag, metrics.gap);
                if profile_for(&state).is_some_and(|p| p.top_ext > 0.5) {
                    first_cap.get_or_insert(frame);
                }
                if state.rects[8].width - metrics.icon > 0.5 {
                    first_icon.get_or_insert(frame);
                }
                if cap >= 0.5 {
                    half_cap.get_or_insert(frame);
                }
                if icons >= 0.5 {
                    half_icon.get_or_insert(frame);
                }
                previous = (cap, icons);
            }
            assert!(s.is_settled() && previous == (1.0, 1.0));
            assert_eq!(half_icon, half_cap);
            assert!(first_icon.unwrap() <= first_cap.unwrap());
            config.retarget_hover(&mut s, 0.0);
            let mut first_cap_move = None;
            let mut first_icon_move = None;
            let mut first_flat_icon = None;
            let mut first_flat_cap = None;
            for frame in 1..=hz as usize {
                s.step(dt);
                let (cap, icons) = config.hover_amounts(s.value);
                assert!(
                    0.0 <= icons
                        && icons <= cap
                        && cap <= 1.0
                        && cap <= previous.0
                        && icons <= previous.1
                );
                if (1.0 - cap) * target_zoom > 1.0 {
                    first_cap_move.get_or_insert(frame);
                }
                if (1.0 - icons) * target_zoom > 1.0 {
                    first_icon_move.get_or_insert(frame);
                }
                if icons == 0.0 {
                    first_flat_icon.get_or_insert(frame);
                }
                if cap == 0.0 {
                    first_flat_cap.get_or_insert(frame);
                }
                previous = (cap, icons);
            }
            assert_eq!(first_icon_move, first_cap_move);
            assert_eq!(first_flat_icon, first_flat_cap);
            assert!(s.is_settled() && previous == (0.0, 0.0));
        }

        // Rapid reversals in both directions keep the same pose immediately,
        // never run backwards, and survive a delayed frame.
        let mut s = Spring::at(0.0, 28.0);
        for (target, intervals) in [
            (1.0, [0.009, 0.017, 0.014]),
            (0.0, [0.006, 0.012, 0.024]),
            (1.0, [0.071, 0.010, 0.014]),
            (0.0, [0.059, 0.015, 0.017]),
            (1.0, [0.008, 0.009, 0.060]),
            (0.0, [0.041, 0.016, 0.075]),
        ] {
            let previous = s.value;
            config.retarget_hover(&mut s, target);
            assert_eq!(s.value, previous);
            for dt in intervals {
                let p = s.value;
                s.step(dt);
                let (cap, icons) = config.hover_amounts(s.value);
                assert!(0.0 <= icons && icons <= cap && cap <= 1.0);
                assert!((s.value - p) * (target - p) >= 0.0);
            }
        }
        let full = config.hover_magnify(&dock, cursor, 1.0, &mag, metrics.gap);
        assert_eq!(full.rects[8].width, 160.0);
        assert_eq!(
            config.hover_magnify(&dock, cursor, 0.0, &mag, metrics.gap),
            magnify(&dock, cursor, 0.0, &mag)
        );
    }

    #[test]
    fn staged_motion_fits_real_geometry_on_all_edges_during_cursor_sweeps() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 1.8,
        };
        let mut motion = Spring::at(0.0, 28.0);
        for (phase, target) in [1.0, 0.0, 1.0, 0.0].into_iter().enumerate() {
            config.retarget_hover(&mut motion, target);
            for i in 0..24 {
                // Both brief and jitter-frame transitions around the active cap.
                motion.step([0.0083, 0.075, 0.0167, 0.0069][i % 4]);
                let hovered = [0, 8, 16][(i + phase) % 3];
                let cursor = icon_center(&dock, hovered) + (i as f32 - 12.0) * 3.25;
                let state = config.hover_magnify(&dock, cursor, motion.value, &mag, metrics.gap);
                let Some(profile) = compute_profile(
                    &state,
                    dock.height,
                    dock.height * 0.36,
                    metrics.padding,
                    metrics.icon,
                    config,
                ) else {
                    continue;
                };
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let frame = DockFrame::new(edge, (130.0, 150.0), dock.height);
                    let top = profile.top_ext.ceil() + 1.0;
                    let plate = frame.rect(Rect {
                        x: profile.left,
                        y: -top,
                        width: profile.right - profile.left,
                        height: dock.height + top,
                    });
                    let path = build_d2d_wave_geometry(
                        &factory,
                        &frame,
                        plate,
                        dock.height,
                        &profile,
                        0.0,
                    )?;
                    for wanted in &state.rects {
                        let rect = profile.fit_icon(*wanted, dock.height, metrics.icon, 0.9);
                        for u in [rect.x, rect.x + rect.width] {
                            for v in [rect.y, rect.y + rect.height] {
                                let (x, y) = frame.point(u, v);
                                let point = Vector2 {
                                    X: x - plate.x,
                                    Y: y - plate.y,
                                };
                                let contained =
                                    unsafe { path.FillContainsPoint(point, None, 0.05)? }.as_bool();
                                assert!(
                                    contained,
                                    "phase {phase}, frame {i}, edge {edge:?}, rect {rect:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn oversized_icons_do_not_deform_the_cap_and_normally_fitting_icons_are_untouched() {
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let cursor = icon_center(&dock, 8);
        let state = magnify(
            &dock,
            cursor,
            1.0,
            &Magnifier {
                range: 96.0,
                max_scale: 160.0 / 48.0,
                focused: true,
            },
        );
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 1.8,
        };
        let profile_for = |state: &Magnified| {
            compute_profile(
                state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                config,
            )
            .unwrap()
        };
        let original = profile_for(&state);
        assert_eq!(
            original.fit_icon(state.rects[8], dock.height, metrics.icon, 0.9),
            state.rects[8]
        );
        assert_eq!(
            original.fit_icon(state.rects[2], dock.height, metrics.icon, 0.9),
            state.rects[2]
        );
        let mut oversized = state.clone();
        let wanted = Rect {
            x: state.rects[9].x - 54.0,
            y: -160.0,
            width: 220.0,
            height: 220.0,
        };
        oversized.rects[9] = wanted;
        oversized.rects[1].x = -200.0;
        oversized.left -= 200.0;
        oversized.right += 200.0;
        assert_eq!(
            original,
            profile_for(&oversized),
            "a visual icon box may never reshape the glass"
        );
        let fit = original.fit_icon(wanted, dock.height, metrics.icon, 0.9);
        assert!(fit.width >= 24.0 && fit.width < wanted.width - 30.0);
        assert_eq!(fit.width, fit.height);
        assert!(((fit.y + fit.height) - (wanted.y + wanted.height)).abs() < 0.001);
        assert!(((fit.x + fit.width * 0.5) - (wanted.x + wanted.width * 0.5)).abs() < 0.001);
        let shifted = original.fit_icon(oversized.rects[1], dock.height, metrics.icon, 0.9);
        assert!(shifted.width >= 15.0 && shifted.x > original.left);
    }

    #[test]
    fn fitting_changes_size_continuously_at_hover_boundary() {
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 1.8,
        };
        for index in [0, 8, 16] {
            let at = icon_center(&dock, index);
            let mut last: Option<f32> = None;
            let mut shortened = false;
            for step in -320..=320 {
                let state = magnify(&dock, at + step as f32 * 0.125, 1.0, &mag);
                let profile = compute_profile(
                    &state,
                    dock.height,
                    dock.height * 0.36,
                    metrics.padding,
                    metrics.icon,
                    config,
                )
                .unwrap();
                let wanted = state.rects[index];
                let fitted = profile.fit_icon(wanted, dock.height, metrics.icon, 0.9);
                assert!(fitted.width > 20.0);
                if let Some(old) = last {
                    assert!(
                        (old - fitted.width).abs() < 1.5,
                        "jump at icon {index}, step {step}: {old} -> {}",
                        fitted.width
                    );
                }
                shortened |= wanted.width - fitted.width > 0.5;
                last = Some(fitted.width);
            }
            assert!(shortened);
        }
    }

    #[test]
    fn zero_clearance_has_real_crown_curvature_at_both_width_extremes() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let cursor = icon_center(&dock, 8);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let exact = magnify(&dock, cursor, 1.0, &mag);
        let mut widths = Vec::new();
        for spread in [0.5, 1.8] {
            let wave = WaveConfig {
                enabled: true,
                clearance: 0.0,
                spread,
            };
            let profile = |state: &Magnified| {
                compute_profile(
                    state,
                    dock.height,
                    dock.height * 0.36,
                    metrics.padding,
                    metrics.icon,
                    wave,
                )
                .unwrap()
            };

            for target in [cursor, cursor + 32.0, icon_center(&dock, 16)] {
                let state = magnify(&dock, target, 1.0, &mag);
                let profile = profile(&state);
                let top = profile.top_ext.ceil() + 1.0;
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let frame = DockFrame::new(edge, (100.0, 100.0), dock.height);
                    let plate = frame.rect(Rect {
                        x: profile.left,
                        y: -top,
                        width: profile.right - profile.left,
                        height: dock.height + top,
                    });
                    let path = build_d2d_wave_geometry(
                        &factory,
                        &frame,
                        plate,
                        dock.height,
                        &profile,
                        0.0,
                    )?;
                    let hit = |u, v| {
                        let (x, y) = frame.point(u, v);
                        unsafe {
                            path.FillContainsPoint(
                                Vector2 {
                                    X: x - plate.x,
                                    Y: y - plate.y,
                                },
                                None,
                                0.05,
                            )
                        }
                    };
                    for rect in &state.rects {
                        let rect = profile.fit_icon(
                            *rect,
                            dock.height,
                            metrics.icon,
                            (metrics.icon / 48.0 * 0.9).max(0.75),
                        );
                        assert!(rect.width > metrics.icon * 0.34);
                        for u in [rect.x, rect.x + rect.width] {
                            for v in [rect.y, rect.y + rect.height] {
                                assert!(
                                    hit(u, v)?.as_bool(),
                                    "corner at {u},{v} clipped at spread {spread}, {edge:?}"
                                );
                            }
                        }
                    }
                    if target == cursor && edge == DockEdge::Bottom {
                        let x = exact.rects[8].x + exact.rects[8].width * 0.5;
                        let mut heights = Vec::new();
                        for offset in [0.0, 20.0, 40.0, 60.0, 80.0] {
                            let (mut low, mut high) = (0.0, top);
                            for _ in 0..15 {
                                let test = (low + high) * 0.5;
                                if hit(x + offset, -test)?.as_bool() {
                                    low = test
                                } else {
                                    high = test
                                }
                            }
                            heights.push(low);
                        }
                        let sag = heights[0] - heights[4];
                        assert!(
                            (16.0..=23.0).contains(&sag),
                            "visibly flat or oversized cap: {heights:?}"
                        );
                        assert!(
                            heights.windows(2).all(|p| p[0] - p[1] > 0.8),
                            "roof has a flat part: {heights:?}"
                        );
                        let mut w95 = 0;
                        for offset in -300..=300 {
                            w95 += i32::from(
                                hit(x + offset as f32, -profile.top_ext * 0.95)?.as_bool(),
                            );
                        }
                        assert!((70..=110).contains(&w95), "crest width {w95}");
                        eprintln!(
                            "spread {spread:.2}, zero clearance: arc sag={sag:.2}px, W95={w95}px"
                        );
                        widths.push(w95);

                        if spread > 1.7 && std::env::var_os("MUELLE_WAVE_PROOF").is_some() {
                            let mut native = Vec::new();
                            for offset in -200..=200 {
                                let (mut low, mut high) = (0.0, top);
                                for _ in 0..15 {
                                    let test = (low + high) * 0.5;
                                    if hit(x + offset as f32, -test)?.as_bool() {
                                        low = test;
                                    } else {
                                        high = test;
                                    }
                                }
                                native.push(format!("[{offset},{low:.2}]"));
                            }
                            eprintln!("MUELLE_NATIVE_OUTLINE:[{}]", native.join(","));
                        }
                    }
                }
            }
        }
        assert!(
            (widths[0] - widths[1]).abs() <= 3,
            "shoulder spread must not stretch the roof: {widths:?}"
        );
        Ok(())
    }

    #[test]
    fn shoulder_turns_evenly_through_the_old_knee() {
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let cursor = icon_center(&dock, 8);
        let state = magnify(
            &dock,
            cursor,
            1.0,
            &Magnifier {
                range: 96.0,
                max_scale: 160.0 / 48.0,
                focused: true,
            },
        );
        let center = state.rects[8].x + 80.0;
        for spread in [0.5, 1.8] {
            let wave = compute_profile(
                &state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                WaveConfig {
                    enabled: true,
                    clearance: 0.0,
                    spread,
                },
            )
            .unwrap();

            // Interrogate the cubic shape sent to Direct2D, including both
            // sides of the old roof/shoulder join, not just control points.
            let differential = |offset: f32, step: f32| {
                let x = center + offset;
                let a = rendered_height(&wave, x - step);
                let b = rendered_height(&wave, x);
                let c = rendered_height(&wave, x + step);
                ((c - a) / (step * 2.0), (c - 2.0 * b + a) / (step * step))
            };
            for side in [-1.0, 1.0] {
                let mut max_turn = 0.0_f32;
                let mut max_slope = 0.0_f32;
                for x in 58..=154 {
                    let (slope, turn) = differential(x as f32 * side, 1.5);
                    max_turn = max_turn.max(turn.abs());
                    max_slope = max_slope.max(slope.abs());
                    assert!(slope * side < -0.05, "flat or reversed at {x}: {slope}");
                }
                assert!(
                    max_turn < 0.062,
                    "hard shoulder at width {spread}: {max_turn}"
                );
                assert!(
                    max_slope < 1.95,
                    "steep shoulder at width {spread}: {max_slope}"
                );
                let (_, before) = differential(side * 80.0, 1.0);
                let (_, after) = differential(side * 84.8, 1.0);
                assert!(
                    (before - after).abs() < 0.018,
                    "knee at icon edge: {before}, {after}"
                );
                eprintln!(
                    "spread {spread:.2}: shoulder |db/du|={max_slope:.3}, |d²b/du²|={max_turn:.3}"
                );
            }
        }
    }

    #[test]
    fn selected_drop_is_narrow_at_actual_high_zoom() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let cursor = icon_center(&dock, 8);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let wave = WaveConfig {
            enabled: true,
            clearance: 0.01,
            spread: 0.5,
        };
        let state = magnify(&dock, cursor, 1.0, &mag);
        let profile = compute_profile(
            &state,
            dock.height,
            dock.height * 0.36,
            metrics.padding,
            metrics.icon,
            wave,
        )
        .unwrap();
        let top = profile.top_ext.ceil() + 1.0;
        let frame = DockFrame::new(DockEdge::Bottom, (0.0, 0.0), dock.height);
        let plate = frame.rect(Rect {
            x: profile.left,
            y: -top,
            width: profile.right - profile.left,
            height: dock.height + top,
        });
        let path = build_d2d_wave_geometry(&factory, &frame, plate, dock.height, &profile, 0.0)?;
        let center = state.rects[8].x + state.rects[8].width * 0.5;
        let native_width = |part: f32| -> Result<i32> {
            let mut width = 0;
            for x in (center as i32 - 400)..=(center as i32 + 400) {
                let (x, y) = frame.point(x as f32, -profile.top_ext * part);
                let hit = unsafe {
                    path.FillContainsPoint(
                        Vector2 {
                            X: x - plate.x,
                            Y: y - plate.y,
                        },
                        None,
                        0.05,
                    )?
                };
                width += i32::from(hit.as_bool());
            }
            Ok(width)
        };
        let w50 = native_width(0.5)?;
        let w95 = native_width(0.95)?;
        eprintln!("48->160 local glass drop: W50={w50}px, W95={w95}px");
        assert!((158..=250).contains(&w50), "half-height width {w50}px");
        assert!(
            w95 < 160,
            "95% crest should be a rounded drop, not a wide terrace: {w95}px"
        );
        assert!(rendered_height(&profile, center + 170.0) < 20.0);
        let apex = profile
            .samples
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!((apex.0 - center).abs() < 0.01);
        Ok(())
    }

    #[test]
    fn zero_clearance_keeps_protection_and_the_first_percent_moves_only_a_fraction() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 17], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 125.0 / 48.0,
            focused: true,
        };
        let center = icon_center(&dock, 8);
        let state = magnify(&dock, center, 1.0, &mag);
        let wave_at = |state: &Magnified, enabled, clearance| {
            compute_profile(
                state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                WaveConfig {
                    enabled,
                    clearance,
                    spread: 1.39,
                },
            )
        };
        assert!(wave_at(&state, false, 1.5).is_none());
        let min = wave_at(&state, true, 0.0).unwrap();
        let normal = wave_at(&state, true, 1.0).unwrap();
        let range = normal.top_ext - min.top_ext;
        assert!(min.top_ext > 78.0 && min.top_ext < 87.0);
        assert!(range > 10.0 && range < 20.0);
        for amount in [0.0, 0.01, 0.02, 0.05, 0.5, 1.0, 1.5] {
            let wave = wave_at(&state, true, amount).unwrap();
            assert!((wave.top_ext - min.top_ext - range * amount).abs() < 0.001);
            for offset in -256..=256 {
                let x = state.wave_center + offset as f32;
                let rise = rendered_height(&wave, x) - rendered_height(&min, x);
                assert!(rise >= -0.02 && rise <= amount * range + 0.02);
                if amount <= 0.02 {
                    assert!(rise < 0.35);
                }
            }
        }
        let mut last = 0.0;
        for i in 0..=100 {
            let state = magnify(&dock, center, i as f32 * 0.002, &mag);
            let h = wave_at(&state, true, 0.0).map_or(0.0, |p| p.top_ext);
            assert!(
                h >= last && h - last < 0.42,
                "minimum engagement jumped: {last} -> {h}"
            );
            last = h;
        }
        assert!(wave_at(&magnify(&dock, center, 0.01, &mag), true, 0.0).is_none());

        // Test the actual native path, including the endcaps and coordinate transforms,
        // at zero and the initially reported 2% (also verify the top of the range).
        for cursor in [0.0, center, center + 32.0, dock.width] {
            let state = magnify(&dock, cursor, 1.0, &mag);
            for amount in [0.0, 0.01, 0.02, 1.5] {
                let profile = wave_at(&state, true, amount).unwrap();
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let frame = DockFrame::new(edge, (100.0, 100.0), dock.height);
                    let top = profile.top_ext.ceil() + 1.0;
                    let plate = frame.rect(Rect {
                        x: profile.left,
                        y: -top,
                        width: profile.right - profile.left,
                        height: dock.height + top,
                    });
                    let geometry = build_d2d_wave_geometry(
                        &factory,
                        &frame,
                        plate,
                        dock.height,
                        &profile,
                        0.0,
                    )?;
                    for rect in &state.rects {
                        let rect = profile.fit_icon(
                            *rect,
                            dock.height,
                            metrics.icon,
                            (metrics.icon / 48.0 * 0.9).max(0.75),
                        );
                        assert!(rect.width > metrics.icon * 0.34);
                        for u in [rect.x, rect.x + rect.width] {
                            for v in [rect.y, rect.y + rect.height] {
                                let (x, y) = frame.point(u, v);
                                let point = Vector2 {
                                    X: x - plate.x,
                                    Y: y - plate.y,
                                };
                                let inside =
                                    unsafe { geometry.FillContainsPoint(point, None, 0.05)? };
                                assert!(
                                    inside.as_bool(),
                                    "corner escaped at {amount}, {edge:?}, cursor {cursor}, {u}/{v}"
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn direct2d_contains_all_icon_corners_at_edges_and_between_apps() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        for (count, icon, zoom, gap, padding, range, spread, strength, dpi) in [
            (17, 48.0, 125.0, 16.0, 12.0, 1.5, 1.8, 1.03, 1.0),
            (17, 48.0, 160.0, 16.0, 12.0, 1.5, 0.5, 0.01, 1.25),
            (9, 48.0, 77.0, 12.0, 9.0, 1.5, 0.5, 0.5, 1.5),
            (6, 32.0, 128.0, 8.0, 6.0, 1.5, 0.5, 1.0, 1.0),
            (1, 32.0, 128.0, 12.0, 9.0, 6.0, 0.5, 1.0, 1.0),
            (5, 96.0, 128.0, 8.0, 6.0, 3.0, 1.15, 1.5, 1.5),
        ] {
            let metrics = Metrics {
                icon,
                gap,
                padding,
                ..M
            }
            .scaled(dpi);
            let dock = layout(&vec![ItemKind::Icon; count], &metrics);
            let mag = Magnifier {
                range: range * (metrics.icon + metrics.gap),
                max_scale: zoom / icon,
                focused: true,
            };
            let wave = WaveConfig {
                enabled: true,
                clearance: strength,
                spread,
            };
            for i in 0..=24 {
                let cursor = dock.width * i as f32 / 24.0;
                let state = magnify(&dock, cursor, 1.0, &mag);
                let profile = compute_profile(
                    &state,
                    dock.height,
                    dock.height * 0.36,
                    metrics.padding,
                    metrics.icon,
                    wave,
                )
                .unwrap();
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let frame = DockFrame::new(edge, (100.0, 100.0), dock.height);
                    let top = profile.top_ext.ceil() + 1.0;
                    let plate = frame.rect(Rect {
                        x: profile.left,
                        y: -top,
                        width: profile.right - profile.left,
                        height: dock.height + top,
                    });
                    let geometry = build_d2d_wave_geometry(
                        &factory,
                        &frame,
                        plate,
                        dock.height,
                        &profile,
                        0.0,
                    )?;
                    for rect in &state.rects {
                        let rect = profile.fit_icon(
                            *rect,
                            dock.height,
                            metrics.icon,
                            (metrics.icon / 48.0 * 0.9).max(0.75),
                        );
                        assert!(rect.width > metrics.icon * 0.34);
                        for u in [rect.x, rect.x + rect.width] {
                            for v in [rect.y, rect.y + rect.height] {
                                let (x, y) = frame.point(u, v);
                                let point = Vector2 {
                                    X: x - plate.x,
                                    Y: y - plate.y,
                                };
                                let inside =
                                    unsafe { geometry.FillContainsPoint(point, None, 0.05)? };
                                assert!(
                                    inside.as_bool(),
                                    "outside: {edge:?}, {icon}->{zoom} cursor {cursor}, corner {u}/{v}"
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn resting_dock_produces_no_wave_profile() {
        let dock = make_layout(6);
        let state = magnify(&dock, 100.0, 0.0, &MAGNIFIER);
        let profile = compute_profile(
            &state,
            dock.height,
            RADIUS,
            M.padding,
            M.icon,
            WaveConfig::default(),
        );
        assert!(profile.is_none());
    }

    #[test]
    fn disabled_wave_returns_none_even_when_magnified() {
        let dock = make_layout(6);
        let state = magnify(&dock, icon_center(&dock, 2), 1.0, &MAGNIFIER);
        let off = WaveConfig {
            enabled: false,
            ..WaveConfig::default()
        };
        assert!(compute_profile(&state, dock.height, RADIUS, M.padding, M.icon, off).is_none());
    }

    #[test]
    fn fitted_icons_are_inside_the_analytic_shape_even_between_icons() {
        let dock = make_layout(9);
        // Test hovering directly on an icon AND directly on the gap between icons.
        let cursors = [
            icon_center(&dock, 4),
            (icon_center(&dock, 3) + icon_center(&dock, 4)) * 0.5,
            icon_center(&dock, 0),
            icon_center(&dock, 8),
        ];
        for cursor in cursors {
            let state = magnify(&dock, cursor, 1.0, &MAGNIFIER);
            let profile = compute_profile(
                &state,
                dock.height,
                RADIUS,
                M.padding,
                M.icon,
                WaveConfig::default(),
            )
            .expect("expected active wave");

            for rect in &state.rects {
                if rect.width <= 4.0 {
                    continue;
                }
                let rect = profile.fit_icon(*rect, dock.height, M.icon, 0.9);
                for x in [rect.x, rect.x + rect.width * 0.5, rect.x + rect.width] {
                    let (top, bottom) = profile.limits_at(x, dock.height);
                    assert!(
                        rect.y >= top && rect.y + rect.height <= bottom,
                        "fitted icon protruded at x={x}, cursor={cursor}"
                    );
                }
            }
        }
    }

    #[test]
    fn center_magnification_produces_smooth_monotone_wave_without_kinks() {
        let dock = make_layout(9);
        let state = magnify(&dock, icon_center(&dock, 4), 1.0, &MAGNIFIER);
        let profile = compute_profile(
            &state,
            dock.height,
            RADIUS,
            M.padding,
            M.icon,
            WaveConfig::default(),
        )
        .expect("expected active wave");

        assert!(
            profile
                .samples
                .iter()
                .all(|(u, b, db)| u.is_finite() && b.is_finite() && db.is_finite() && *b >= 0.0)
        );

        // Strict unimodality: zero valleys/dimples anywhere along the wave.
        let (peak_idx, _) = profile
            .samples
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.1.total_cmp(&b.1.1))
            .unwrap();
        for w in profile.samples[..=peak_idx].windows(2) {
            assert!(
                w[1].1 >= w[0].1 - 1e-5,
                "valley/dip before peak: {} -> {}",
                w[0].1,
                w[1].1
            );
        }
        for w in profile.samples[peak_idx..].windows(2) {
            assert!(
                w[1].1 <= w[0].1 + 1e-5,
                "valley/dip after peak: {} -> {}",
                w[0].1,
                w[1].1
            );
        }

        let max_slope = profile
            .samples
            .iter()
            .map(|sample| sample.2.abs())
            .fold(0.0_f32, f32::max);
        assert!(max_slope < 1.85, "overly sharp shoulder: {max_slope}");
        assert_eq!(profile.samples[0].2, 0.0);
        assert_eq!(profile.samples.last().unwrap().2, 0.0);
    }

    #[test]
    fn the_smaller_end_lobe_preserves_the_icon_and_renders_a_closed_smooth_hood() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 10], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let radius = dock.height * 0.36;
        let guard = 0.9;
        for spread in [0.50, 1.8] {
            let wave = WaveConfig {
                enabled: true,
                clearance: 0.0,
                spread,
            };
            let ends = calibrate_ends(
                &dock,
                &mag,
                dock.height,
                radius,
                metrics.padding,
                metrics.icon,
                guard,
                wave,
            );
            assert!(
                ends.iter().all(Option::is_some),
                "no conforming calibrated plan at spread {spread}"
            );
            for (index, end) in [0, 9].into_iter().zip(ends.into_iter().flatten()) {
                let cursor = icon_center(&dock, index);
                let state = magnify(&dock, cursor, 1.0, &mag);
                let before = compute_profile(
                    &state,
                    dock.height,
                    radius,
                    metrics.padding,
                    metrics.icon,
                    wave,
                )
                .unwrap();
                let after = compute_profile_derived(
                    &state,
                    dock.height,
                    radius,
                    metrics.padding,
                    metrics.icon,
                    wave,
                    end.blend(cursor),
                )
                .unwrap();
                let old = before.fit_icon(state.rects[index], dock.height, metrics.icon, guard);
                let art = after.fit_icon(state.rects[index], dock.height, metrics.icon, guard);
                let old_gap = before.top_ext + old.y;
                let new_gap = after.top_ext + art.y;
                assert!(
                    art.width >= old.width - 0.35 && art.width >= 82.6,
                    "fit lost icon width: {:.2} -> {:.2}, spread {spread}",
                    old.width,
                    art.width
                );
                assert!(
                    old_gap - new_gap >= 55.0 && new_gap <= 21.0 && new_gap >= 2.0,
                    "empty crown not reduced: {old_gap:.2} -> {new_gap:.2}"
                );
                assert_eq!((before.left, before.right), (after.left, after.right));
                let mut falling = false;
                for pair in after.samples.windows(2) {
                    let delta = pair[1].1 - pair[0].1;
                    if delta < -0.02 {
                        falling = true;
                    }
                    if falling {
                        assert!(delta <= 0.02, "secondary peak at {pair:?}");
                    }
                }
                let first = after.samples.first().unwrap();
                let last = after.samples.last().unwrap();
                assert!(first.1.abs() < 0.001 && last.1.abs() < 0.001);
                assert!(first.2.abs() < 0.001 && last.2.abs() < 0.001);
                let bound = after.top_ext.ceil() + 1.0;
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let frame = DockFrame::new(edge, (120.0, 120.0), dock.height);
                    let plate = frame.rect(Rect {
                        x: after.left,
                        y: -bound,
                        width: after.right - after.left,
                        height: dock.height + bound,
                    });
                    let geometry =
                        build_d2d_wave_geometry(&factory, &frame, plate, dock.height, &after, 0.0)?;
                    let hit = |u, v| -> Result<bool> {
                        let (x, y) = frame.point(u, v);
                        Ok(unsafe {
                            geometry.FillContainsPoint(
                                Vector2::new(x - plate.x, y - plate.y),
                                None,
                                0.06,
                            )?
                        }
                        .as_bool())
                    };
                    for x in [art.x, art.x + art.width] {
                        for y in [art.y, art.y + art.height] {
                            assert!(
                                hit(x, y)?,
                                "calibrated {edge:?} cap clipped icon {index}, ({x},{y})"
                            );
                        }
                    }
                    assert!(hit((after.left + after.right) * 0.5, dock.height - 1.0)?);
                    assert!(!hit(after.left - 1.0, dock.height * 0.5)?);
                }
                let center = icon_center(&dock, 5);
                assert!(end.blend(center).is_none());
                eprintln!(
                    "END_LOBE_AB slot={index} spread={spread:.2} width {:.2} -> {:.2} peak {:.2} -> {:.2} empty {old_gap:.2} -> {new_gap:.2}",
                    old.width, art.width, before.top_ext, after.top_ext
                );
                if index == 0 && spread == 0.50 {
                    let origin = before.left;
                    let outline = |p: &WaveProfile| {
                        (0..=100)
                            .map(|t| {
                                let u = 3.0 * t as f32;
                                [u, p.top_at(origin + u, dock.height)]
                            })
                            .collect::<Vec<_>>()
                    };
                    let visual = |r: Rect| [r.x - origin, r.y, r.width, r.height];
                    eprintln!(
                        "END_LOBE_AB_POINTS {}",
                        serde_json::json!({
                            "before":outline(&before),"after":outline(&after),
                            "iconBefore":visual(old),"iconAfter":visual(art),"baseHeight":dock.height,
                        })
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn the_end_gap_compacts_without_moving_the_cap_or_scaling_the_art_again() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let metrics = Metrics {
            gap: 16.0,
            padding: 12.0,
            ..M
        };
        let dock = layout(&[ItemKind::Icon; 10], &metrics);
        let mag = Magnifier {
            range: 96.0,
            max_scale: 160.0 / 48.0,
            focused: true,
        };
        let config = WaveConfig {
            enabled: true,
            clearance: 0.0,
            spread: 0.5,
        };
        let padding = 0.9;
        for (focus, adjoining, forward) in [(0, 1, true), (9, 8, false)] {
            let state = magnify(&dock, icon_center(&dock, focus), 1.0, &mag);
            let shape = compute_profile(
                &state,
                dock.height,
                dock.height * 0.36,
                metrics.padding,
                metrics.icon,
                config,
            )
            .unwrap();
            let gap = |rects: &[Rect]| {
                if forward {
                    rects[adjoining].x - rects[focus].x - rects[focus].width
                } else {
                    rects[focus].x - rects[adjoining].x - rects[adjoining].width
                }
            };
            let mut shown: Vec<_> = state
                .rects
                .iter()
                .map(|&r| shape.fit_icon(r, dock.height, metrics.icon, padding))
                .collect();
            let before = shown.clone();
            compact_end_icons(
                &shape,
                &dock,
                &mut shown,
                state.wave_center,
                metrics.icon,
                dock.height,
                padding,
                &[],
            );
            assert_eq!(before[focus], shown[focus]);
            assert!(
                gap(&before) - gap(&shown) > 22.0,
                "gap {} -> {}",
                gap(&before),
                gap(&shown)
            );
            assert!(gap(&shown) >= metrics.gap - 0.1);
            for (old, new) in before.iter().zip(&shown) {
                assert_eq!(
                    (old.y, old.width, old.height),
                    (new.y, new.width, new.height)
                );
                if old.x != new.x {
                    assert!(shape.contains_rect(*new, dock.height, padding));
                }
            }
            assert!(
                shown
                    .windows(2)
                    .all(|p| p[0].x + p[0].width <= p[1].x + 0.001)
            );
            let slack = shape.top_ext.ceil() + 1.0;
            for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                let frame = DockFrame::new(edge, (120.0, 120.0), dock.height);
                let plate = frame.rect(Rect {
                    x: shape.left,
                    y: -slack,
                    width: shape.right - shape.left,
                    height: dock.height + slack,
                });
                let path =
                    build_d2d_wave_geometry(&factory, &frame, plate, dock.height, &shape, 0.0)?;
                for (old, new) in before
                    .iter()
                    .zip(&shown)
                    .filter(|(old, new)| old.x != new.x)
                {
                    for u in [new.x, new.x + new.width] {
                        for v in [new.y, new.y + new.height] {
                            let (x, y) = frame.point(u, v);
                            assert!(
                                unsafe {
                                    path.FillContainsPoint(
                                        Vector2::new(x - plate.x, y - plate.y),
                                        None,
                                        0.08,
                                    )?
                                }
                                .as_bool(),
                                "compacting {old:?} to {new:?} escaped {edge:?}"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn edge_icon_magnification_stays_bounded_to_icon_height() {
        let dock = make_layout(6);
        for idx in [0, 5] {
            let state = magnify(&dock, icon_center(&dock, idx), 1.0, &MAGNIFIER);
            let profile = compute_profile(
                &state,
                dock.height,
                RADIUS,
                M.padding,
                M.icon,
                WaveConfig::default(),
            )
            .expect("expected edge wave");
            let max_icon_rise = state
                .rects
                .iter()
                .map(|r| (M.padding - r.y).max(0.0))
                .fold(0.0_f32, f32::max);
            assert!(
                profile.top_ext <= max_icon_rise * 1.35 + 4.0,
                "edge bulge too tall: top_ext={}, max_icon_rise={max_icon_rise}",
                profile.top_ext
            );
        }
    }

    #[test]
    fn d2d_wave_geometry_builds_for_all_dock_edges_edge_hover_and_single_icon() -> Result<()> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dock = make_layout(5);
        for hover_idx in [0, 2, 4] {
            let state = magnify(&dock, icon_center(&dock, hover_idx), 1.0, &MAGNIFIER);
            let profile = compute_profile(
                &state,
                dock.height,
                RADIUS,
                M.padding,
                M.icon,
                WaveConfig::default(),
            )
            .expect("expected wave");
            let top_ext = profile.top_ext.ceil() + 1.0;
            for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                let frame = DockFrame::new(edge, (100.0, 100.0), dock.height);
                let plate = frame.rect(Rect {
                    x: state.left,
                    y: -top_ext,
                    width: state.right - state.left,
                    height: dock.height + top_ext,
                });
                let geom =
                    build_d2d_wave_geometry(&factory, &frame, plate, dock.height, &profile, 0.5)?;
                let area = unsafe { geom.ComputeArea(None, 0.5)? };
                assert!(area > 1000.0, "hover={hover_idx} edge={edge:?} area={area}");
            }
        }

        // Single-icon dock edge case.
        let single_dock = make_layout(1);
        let single_state = magnify(&single_dock, icon_center(&single_dock, 0), 1.0, &MAGNIFIER);
        let single_profile = compute_profile(
            &single_state,
            single_dock.height,
            RADIUS,
            M.padding,
            M.icon,
            WaveConfig::default(),
        )
        .expect("expected single-icon wave");
        let frame = DockFrame::new(DockEdge::Bottom, (0.0, 0.0), single_dock.height);
        let top_ext = single_profile.top_ext.ceil() + 1.0;
        let plate = frame.rect(Rect {
            x: single_state.left,
            y: -top_ext,
            width: single_state.right - single_state.left,
            height: single_dock.height + top_ext,
        });
        let single_geom = build_d2d_wave_geometry(
            &factory,
            &frame,
            plate,
            single_dock.height,
            &single_profile,
            0.0,
        )?;
        let area = unsafe { single_geom.ComputeArea(None, 0.5)? };
        assert!(area > 500.0);
        Ok(())
    }
}
