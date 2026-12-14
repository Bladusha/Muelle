//! Liquid wave dock background contour that stretches smoothly behind
//! magnified icons and wraps back to the resting pill.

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
const SAMPLES: usize = 96;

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
/// Returns `None` when the dock is at rest or the wave effect is disabled.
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

    let max_icon_bulge = state
        .rects
        .iter()
        .filter(|rect| rect.width > 4.0)
        .map(|rect| (rest_top - rect.y).max(0.0))
        .fold(0.0_f32, f32::max);
    if max_icon_bulge < 0.25 {
        return None;
    }

    let theoretical_bulge = rest_icon * state.wave_strength.max(0.0);
    let base_bulge = if theoretical_bulge > 0.0 {
        theoretical_bulge.min(max_icon_bulge * 1.25)
    } else {
        max_icon_bulge
    };
    let amp = base_bulge * wave.strength * 1.05;
    if amp < 0.25 {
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
            top_ext: amp,
            samples: vec![(mid, amp, 0.0)],
        });
    }

    let center = state.wave_center.clamp(left, right);
    let r_wave = (state.wave_radius * 1.25 * wave.spread)
        .max(rest_icon * 2.6)
        .max(24.0);

    let count = SAMPLES + 1;
    let mut top_ext = 0.0_f32;
    let mut samples = Vec::with_capacity(count);
    for i in 0..count {
        let t = i as f32 / SAMPLES as f32;
        let u = u_start + (u_end - u_start) * t;
        let (b, db_du) = triweight_bell(u, center, r_wave, amp);
        top_ext = top_ext.max(b);
        samples.push((u, b, db_du));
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
    fn center_magnification_produces_unimodal_c2_smooth_wave() {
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

        assert!(profile.top_ext > M.icon * 0.5);
        assert!(
            profile
                .samples
                .iter()
                .all(|(u, b, db)| u.is_finite() && b.is_finite() && db.is_finite() && *b >= 0.0)
        );

        // Single unimodal peak: non-decreasing up to peak, non-increasing after peak (no secondary bumps).
        let (peak_idx, _) = profile
            .samples
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.1.total_cmp(&b.1.1))
            .unwrap();
        for w in profile.samples[..=peak_idx].windows(2) {
            assert!(
                w[1].1 >= w[0].1 - 1e-5,
                "bump/dip before peak: {} -> {}",
                w[0].1,
                w[1].1
            );
        }
        for w in profile.samples[peak_idx..].windows(2) {
            assert!(
                w[1].1 <= w[0].1 + 1e-5,
                "bump/dip after peak: {} -> {}",
                w[0].1,
                w[1].1
            );
        }

        // Derivative continuity: no sudden slope jumps / kinks anywhere.
        let max_db_step = profile
            .samples
            .windows(2)
            .map(|w| (w[1].2 - w[0].2).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_db_step < 0.05, "slope jump detected: {max_db_step}");
    }

    #[test]
    fn edge_icon_magnification_keeps_valid_smooth_profile() {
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
            if idx == 0 {
                assert!(profile.samples[0].1 > profile.samples.last().unwrap().1);
            } else {
                assert!(profile.samples.last().unwrap().1 > profile.samples[0].1);
            }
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
