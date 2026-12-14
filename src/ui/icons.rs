//! Crisp 2pt round-cap / round-join vector line glyphs (`DESIGN.md` §4 & §8).
//! Bare glyphs only — never wrapped in coloured icon tiles or filled circles.

use std::f32::consts::PI;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Factory, ID2D1PathGeometry, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    BatteryTab,
    MouseTab,
    SettingsTab,
    Refresh,
    Close,
    MouseGlyph,
    ChipId,
    Bell,
    Rocket,
    TrayGrid,
    CloudUpdate,
    InfoCircle,
    ExternalLink,
    PowerExit,
    ChevronRight,
    Checkmark,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_icon(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    stroke_style: Option<&ID2D1StrokeStyle>,
    kind: IconKind,
    cx: f32,
    cy: f32,
    size: f32,
    brush: &ID2D1SolidColorBrush,
    stroke_width: f32,
) {
    let s = size.max(4.0);
    let left = cx - s * 0.5;
    let top = cy - s * 0.5;
    let pt = |nx: f32, ny: f32| D2D_POINT_2F {
        x: left + nx * s,
        y: top + ny * s,
    };
    let line = |x1: f32, y1: f32, x2: f32, y2: f32| unsafe {
        rt.DrawLine(pt(x1, y1), pt(x2, y2), brush, stroke_width, stroke_style);
    };
    let circle = |nx: f32, ny: f32, nr: f32| unsafe {
        rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: pt(nx, ny),
                radiusX: nr * s,
                radiusY: nr * s,
            },
            brush,
            stroke_width,
            stroke_style,
        );
    };
    let rrect = |x1: f32, y1: f32, x2: f32, y2: f32, nr: f32| unsafe {
        rt.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: left + x1 * s,
                    top: top + y1 * s,
                    right: left + x2 * s,
                    bottom: top + y2 * s,
                },
                radiusX: nr * s,
                radiusY: nr * s,
            },
            brush,
            stroke_width,
            stroke_style,
        );
    };

    match kind {
        IconKind::BatteryTab => {
            // Clean horizontal rounded battery gauge + positive terminal + charge bar
            rrect(0.12, 0.28, 0.80, 0.72, 0.12);
            line(0.88, 0.42, 0.88, 0.58);
            line(0.28, 0.50, 0.62, 0.50);
        }
        IconKind::MouseTab => {
            // Precision horizontal tuning sliders (2 tracks + circular knobs)
            line(0.16, 0.34, 0.84, 0.34);
            circle(0.62, 0.34, 0.10);
            line(0.16, 0.66, 0.84, 0.66);
            circle(0.38, 0.66, 0.10);
        }
        IconKind::SettingsTab => {
            // Crisp gear: inner ring + 8 radial ticks
            circle(0.50, 0.50, 0.20);
            for i in 0..8 {
                let ang = (i as f32) * (PI / 4.0);
                let c = ang.cos();
                let sn = ang.sin();
                line(
                    0.50 + c * 0.25,
                    0.50 + sn * 0.25,
                    0.50 + c * 0.38,
                    0.50 + sn * 0.38,
                );
            }
        }
        IconKind::Refresh => {
            // Circular 295-degree arc + arrowhead
            draw_arc(
                rt,
                factory,
                stroke_style,
                brush,
                stroke_width,
                cx,
                cy,
                s * 0.34,
                -55.0,
                290.0,
            );
            // Arrowhead at top-right (-55 deg -> around (0.69, 0.22))
            line(0.56, 0.20, 0.75, 0.20);
            line(0.75, 0.20, 0.75, 0.39);
        }
        IconKind::Close => {
            line(0.28, 0.28, 0.72, 0.72);
            line(0.72, 0.28, 0.28, 0.72);
        }
        IconKind::MouseGlyph => {
            // Wireless mouse capsule + scroll wheel tick
            rrect(0.26, 0.14, 0.74, 0.86, 0.24);
            line(0.50, 0.28, 0.50, 0.44);
        }
        IconKind::ChipId => {
            rrect(0.26, 0.26, 0.74, 0.74, 0.10);
            for t in [0.38f32, 0.62f32] {
                line(t, 0.14, t, 0.26);
                line(t, 0.74, t, 0.86);
                line(0.14, t, 0.26, t);
                line(0.74, t, 0.86, t);
            }
        }
        IconKind::Bell => {
            draw_arc(
                rt,
                factory,
                stroke_style,
                brush,
                stroke_width,
                left + 0.50 * s,
                top + 0.44 * s,
                s * 0.22,
                180.0,
                180.0,
            );
            line(0.28, 0.44, 0.24, 0.68);
            line(0.72, 0.44, 0.76, 0.68);
            line(0.20, 0.68, 0.80, 0.68);
            line(0.44, 0.78, 0.56, 0.78);
        }
        IconKind::Rocket => {
            // Startup upward bolt / arrow inside soft arc
            line(0.50, 0.78, 0.50, 0.24);
            line(0.32, 0.42, 0.50, 0.24);
            line(0.68, 0.42, 0.50, 0.24);
            line(0.26, 0.82, 0.74, 0.82);
        }
        IconKind::TrayGrid => {
            rrect(0.18, 0.18, 0.82, 0.82, 0.18);
            line(0.35, 0.52, 0.47, 0.52);
            line(0.55, 0.40, 0.66, 0.40);
            line(0.55, 0.62, 0.66, 0.62);
        }
        IconKind::CloudUpdate => {
            draw_arc(
                rt,
                factory,
                stroke_style,
                brush,
                stroke_width,
                cx,
                cy,
                s * 0.34,
                200.0,
                280.0,
            );
            line(0.50, 0.32, 0.50, 0.68);
            line(0.37, 0.46, 0.50, 0.32);
            line(0.63, 0.46, 0.50, 0.32);
        }
        IconKind::InfoCircle => {
            circle(0.50, 0.50, 0.36);
            line(0.50, 0.46, 0.50, 0.69);
            line(0.50, 0.31, 0.50, 0.33);
        }
        IconKind::ExternalLink => {
            line(0.30, 0.70, 0.72, 0.28);
            line(0.44, 0.28, 0.72, 0.28);
            line(0.72, 0.28, 0.72, 0.56);
        }
        IconKind::PowerExit => {
            draw_arc(
                rt,
                factory,
                stroke_style,
                brush,
                stroke_width,
                cx,
                top + 0.54 * s,
                s * 0.31,
                -52.0,
                284.0,
            );
            line(0.50, 0.16, 0.50, 0.48);
        }
        IconKind::ChevronRight => {
            line(0.38, 0.24, 0.64, 0.50);
            line(0.64, 0.50, 0.38, 0.76);
        }
        IconKind::Checkmark => {
            line(0.22, 0.52, 0.43, 0.72);
            line(0.43, 0.72, 0.78, 0.30);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_arc(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    stroke_style: Option<&ID2D1StrokeStyle>,
    brush: &ID2D1SolidColorBrush,
    stroke_width: f32,
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    sweep_deg: f32,
) {
    unsafe {
        let Ok(geom): Result<ID2D1PathGeometry, _> = factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geom.Open() else {
            return;
        };
        let a0 = start_deg.to_radians();
        let a1 = (start_deg + sweep_deg).to_radians();
        let p0 = D2D_POINT_2F {
            x: cx + r * a0.cos(),
            y: cy + r * a0.sin(),
        };
        let p1 = D2D_POINT_2F {
            x: cx + r * a1.cos(),
            y: cy + r * a1.sin(),
        };
        sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p1,
            size: D2D_SIZE_F {
                width: r,
                height: r,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: if sweep_deg.abs() > 180.0 {
                D2D1_ARC_SIZE_LARGE
            } else {
                D2D1_ARC_SIZE_SMALL
            },
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        if sink.Close().is_ok() {
            rt.DrawGeometry(&geom, brush, stroke_width, stroke_style);
        }
    }
}
