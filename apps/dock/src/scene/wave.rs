//! Liquid wave dock background contour that smoothly wraps around magnified
//! icons without clipping any icon corners or forming angular ledges.

use anyhow::Result;
use muelle_core::{frame::Frame as DockFrame, layout::Rect, magnify::Magnified};
use windows::{
    Graphics::{IGeometrySource2D, IGeometrySource2D_Impl},
    UI::Composition::CompositionPath,
    Win32::{
        Graphics::Direct2D::{
            Common::{
                D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
            },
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
const SAMPLES: usize = 128;
const BLEND_POWER: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveConfig {
    pub enabled: bool,
    pub strength: f32,
    pub spread: f32,
}

impl Default for WaveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: 1.0,
            spread: 1.15,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaveProfile {
    pub top_ext: f32,
    /// `(u, bulge, db_du)` along the dock's top inner edge.
    pub samples: Vec<(f32, f32, f32)>,
}

/// Pure C^2 triweight bell: zero 1st AND 2nd derivatives at d = ±1, smooth dome at d = 0.
/// Returns `(value, d_value / d_u)`.
fn triweight_bell(u: f32, center: f32, radius: f32, amp: f32) -> (f32, f32) {
    let d = (u - center) / radius;
    if d.abs() >= 1.0 {
        return (0.0, 0.0);
    }
    let q = 1.0 - d * d;
    let q2 = q * q;
    let val = amp * q2 * q;
    let deriv = -6.0 * amp * d * q2 / radius;
    (val, deriv)
}

/// Computes the outward vertical bulge along the inner edge of the dock.
/// Binds smoothly to the actual magnified icon rects via an Lp-norm smooth max
/// so no icon corner ever protrudes outside the glass contour and no sharp
/// corners or edge artifacts appear.
#[must_use]
pub fn compute_profile(
    state: &Magnified,
    height: f32,
    radius: f32,
    rest_top: f32,
    rest_icon: f32,
    wave: WaveConfig,
) -> Option<WaveProfile> {
    if !wave.enabled || wave.strength <= 0.0 || state.rects.is_empty() {
        return None;
    }

    // Build one smooth C^2 bell per magnified icon, calibrated so that even at
    // the icon's left and right edges `g_i(c_i ± hw_i) >= rise_i + clearance`.
    let mut bells: Vec<(f32, f32, f32)> = Vec::new();
    let mut max_bulge = 0.0_f32;
    let clearance = 3.0 * wave.strength.min(1.0);
    for rect in &state.rects {
        // Ignore 1px separators and resting icons.
        if rect.width <= 4.0 || rect.y >= rest_top - 0.1 {
            continue;
        }
        let rise = (rest_top - rect.y).max(0.0);
        if rise < 0.15 {
            continue;
        }
        let target_edge = (rise + clearance) * wave.strength;
        max_bulge = max_bulge.max(target_edge);

        let center = rect.x + rect.width * 0.5;
        // Include a small horizontal pad around the icon so its corners stay
        // comfortably inside the curve and away from the border stroke.
        let half_span = rect.width * 0.5 + 3.0;
        let bell_radius = (half_span * 3.2 * wave.spread)
            .max(rest_icon * 2.1 * wave.spread)
            .max(half_span * 1.6);
        let d_edge = (half_span / bell_radius).min(0.45);
        let q_edge = 1.0 - d_edge * d_edge;
        let edge_factor = (q_edge * q_edge * q_edge).max(0.84);
        let peak_amp = target_edge / edge_factor;
        bells.push((center, bell_radius, peak_amp));
    }

    if max_bulge < 0.25 || bells.is_empty() {
        return None;
    }

    let left = state.left;
    let right = state.right;
    let width = (right - left).max(1.0);
    let r = radius.min(width * 0.5).min(height * 0.5).max(1.0);
    let u_start = left + r;
    let u_end = right - r;
    if u_end - u_start < 1.0 {
        let mid = (left + right) * 0.5;
        return Some(WaveProfile {
            top_ext: max_bulge,
            samples: vec![(mid, max_bulge, 0.0)],
        });
    }

    let count = SAMPLES + 1;
    let mut us = Vec::with_capacity(count);
    let mut raw = Vec::with_capacity(count);
    for i in 0..count {
        let t = i as f32 / SAMPLES as f32;
        let u = u_start + (u_end - u_start) * t;

        // Smooth Lp-norm envelope: S(u) = (sum_i g_i(u)^p)^(1/p) >= max_i g_i(u).
        let mut sum_p = 0.0_f32;
        for &(center, bell_radius, peak_amp) in &bells {
            let (g, _) = triweight_bell(u, center, bell_radius, peak_amp);
            if g > 1e-5 {
                sum_p += g.powf(BLEND_POWER);
            }
        }
        let b = if sum_p > 1e-8 {
            sum_p.powf(1.0 / BLEND_POWER)
        } else {
            0.0
        };
        us.push(u);
        raw.push(b);
    }

    // Eliminate any valley ("dimple") between adjacent magnified icons via the
    // exact minimal unimodal majorant `min(prefix_max, suffix_max)`, then apply
    // 3 binomial smoothing passes (which preserve unimodality) so the filled
    // bridge is C2-smooth everywhere.
    let mut prefix = vec![0.0_f32; count];
    let mut suffix = vec![0.0_f32; count];
    let mut p_max = 0.0_f32;
    for i in 0..count {
        p_max = p_max.max(raw[i]);
        prefix[i] = p_max;
    }
    let mut s_max = 0.0_f32;
    for i in (0..count).rev() {
        s_max = s_max.max(raw[i]);
        suffix[i] = s_max;
    }
    let mut env: Vec<f32> = (0..count).map(|i| prefix[i].min(suffix[i])).collect();

    for _ in 0..3 {
        let prev = env.clone();
        for i in 1..(count - 1) {
            env[i] = 0.25 * prev[i - 1] + 0.5 * prev[i] + 0.25 * prev[i + 1];
        }
    }

    let du = (u_end - u_start) / SAMPLES as f32;
    let mut top_ext = 0.0_f32;
    let mut samples = Vec::with_capacity(count);
    for i in 0..count {
        let b = env[i].max(0.0);
        let db_du = if i == 0 {
            (env[1] - env[0]) / du
        } else if i + 1 == count {
            (env[i] - env[i - 1]) / du
        } else {
            (env[i + 1] - env[i - 1]) / (2.0 * du)
        };
        top_ext = top_ext.max(b);
        samples.push((us[i], b, db_du));
    }

    if top_ext < 0.25 {
        return None;
    }

    Some(WaveProfile { top_ext, samples })
}

/// Builds a closed Direct2D path geometry for the liquid wave dock contour
/// in `plate`-local pixel coordinates across bottom, left, and right edges.
pub fn build_d2d_wave_geometry(
    factory: &ID2D1Factory,
    frame: &DockFrame,
    plate: Rect,
    left: f32,
    right: f32,
    height: f32,
    radius: f32,
    profile: &WaveProfile,
    inset: f32,
) -> Result<ID2D1PathGeometry> {
    let width = (right - left).max(2.0);
    let r = radius.min(width * 0.5).min(height * 0.5).max(1.0);
    let r_in = (r - inset).max(1.0);
    let bottom_y = (height - inset).max(inset + r_in * 2.0);

    let pt = |u: f32, v: f32| -> Vector2 {
        let (wx, wy) = frame.point(u, v);
        Vector2 {
            X: wx - plate.x,
            Y: wy - plate.y,
        }
    };

    let (b_first, db_first) = profile.samples.first().map_or((0.0, 0.0), |s| (s.1, s.2));
    let (b_last, db_last) = profile.samples.last().map_or((0.0, 0.0), |s| (s.1, s.2));
    let v_first = -b_first + inset;
    let v_last = -b_last + inset;
    let dy_first = -db_first;
    let dy_last = -db_last;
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
            // Top-left quadrant arc -> top wave start with exact tangent matching.
            let max_sy_left = if dy_first.abs() > 1e-4 {
                (r_in * 0.75) / dy_first.abs()
            } else {
                k
            };
            let s_left = (k / (1.0 + dy_first * dy_first).sqrt())
                .min(max_sy_left)
                .max(r_in * 0.15);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(left + inset, v_first + r_in - k),
                point2: pt(u_first - s_left, v_first - s_left * dy_first),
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

            // Top-right quadrant arc -> right vertical edge with exact tangent matching.
            let u_last = profile.samples[n].0;
            let max_sy_right = if dy_last.abs() > 1e-4 {
                (r_in * 0.75) / dy_last.abs()
            } else {
                k
            };
            let s_right = (k / (1.0 + dy_last * dy_last).sqrt())
                .min(max_sy_right)
                .max(r_in * 0.15);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(u_last + s_right, v_last + s_right * dy_last),
                point2: pt(right - inset, v_last + r_in - k),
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
    use windows::Win32::Graphics::Direct2D::{D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory};

    const M: Metrics = Metrics::DEFAULT;
    const RADIUS: f32 = 18.0;
    const MAGNIFIER: Magnifier = Magnifier {
        range: 210.0,
        max_scale: 1.6,
    };

    fn make_layout(count: usize) -> Layout {
        layout(&vec![ItemKind::Icon; count], &M)
    }

    fn icon_center(layout: &Layout, idx: usize) -> f32 {
        let r = layout.slots[idx].rect;
        r.x + r.width * 0.5
    }

    fn sample_bulge_at(profile: &WaveProfile, u: f32) -> f32 {
        if u <= profile.samples[0].0 {
            return profile.samples[0].1;
        }
        for w in profile.samples.windows(2) {
            if u <= w[1].0 {
                let t = (u - w[0].0) / (w[1].0 - w[0].0).max(1e-5);
                return w[0].1 + (w[1].1 - w[0].1) * t;
            }
        }
        profile.samples.last().unwrap().1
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
    fn wave_encloses_every_magnified_icon_corner_even_between_icons() {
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
                let needed_bulge = (M.padding - rect.y).max(0.0);
                for x in [rect.x, rect.x + rect.width * 0.5, rect.x + rect.width] {
                    let wave_bulge = sample_bulge_at(&profile, x);
                    assert!(
                        wave_bulge + 0.25 >= needed_bulge,
                        "icon protruded at x={x} (cursor={cursor}): wave={wave_bulge} < needed={needed_bulge}"
                    );
                }
            }
        }
    }

    #[test]
    fn center_magnification_produces_smooth_c2_wave_without_kinks() {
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

        let max_db_step = profile
            .samples
            .windows(2)
            .map(|w| (w[1].2 - w[0].2).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_db_step < 0.15, "slope jump detected: {max_db_step}");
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
                let geom = build_d2d_wave_geometry(
                    &factory,
                    &frame,
                    plate,
                    state.left,
                    state.right,
                    dock.height,
                    RADIUS,
                    &profile,
                    0.5,
                )?;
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
            single_state.left,
            single_state.right,
            single_dock.height,
            RADIUS,
            &single_profile,
            0.0,
        )?;
        let area = unsafe { single_geom.ComputeArea(None, 0.5)? };
        assert!(area > 500.0);
        Ok(())
    }
}
