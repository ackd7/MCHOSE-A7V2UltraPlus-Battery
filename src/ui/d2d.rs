//! Hardware-accelerated Direct2D 1.1 + DirectWrite + WIC rendering primitives
//! strictly implementing `DESIGN.md` ("Native").

use windows::core::{w, Interface, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1LinearGradientBrush, ID2D1PathGeometry, ID2D1RadialGradientBrush, ID2D1RenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DASH_STYLE_SOLID, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    IDWriteTextLayout1, IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use super::tokens::{spacing, typography, ColorToken, NativePalette, TypeToken};

#[derive(Clone, Copy, Debug, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }

    pub fn rounded(self, r: f32) -> D2D1_ROUNDED_RECT {
        let clamped = r.min(self.w * 0.5).min(self.h * 0.5);
        D2D1_ROUNDED_RECT {
            rect: self.to_d2d(),
            radiusX: clamped,
            radiusY: clamped,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

pub struct D2dEngine {
    pub d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
    pub round_stroke: ID2D1StrokeStyle,
    pub dotted_stroke: ID2D1StrokeStyle,
    pub font_family: String,
    pub rt: Option<ID2D1HwndRenderTarget>,
}

impl D2dEngine {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory 失败: {e}"))?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory 失败: {e}"))?;

            let round_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 2.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let round_stroke = d2d_factory
                .CreateStrokeStyle(&round_props, None)
                .map_err(|e| format!("CreateStrokeStyle 失败: {e}"))?;

            // DESIGN.md §4 Charts: future dotted stroke (0.1 on / 3.0 off in stroke multiples, round caps)
            let dashes = [0.08f32, 3.0f32];
            let dotted_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 2.0,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                dashOffset: 0.0,
            };
            let dotted_stroke = d2d_factory
                .CreateStrokeStyle(&dotted_props, Some(&dashes))
                .map_err(|e| format!("CreateStrokeStyle(dotted) 失败: {e}"))?;

            let font_family = resolve_system_font(&dwrite_factory);

            Ok(Self {
                d2d_factory,
                dwrite_factory,
                round_stroke,
                dotted_stroke,
                font_family,
                rt: None,
            })
        }
    }

    pub fn discard_target(&mut self) {
        self.rt = None;
    }

    pub fn ensure_target(&mut self, hwnd: HWND, dpi: f32) -> Result<&ID2D1HwndRenderTarget, String> {
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;

            if self.rt.is_none() {
                let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width, height },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                let target = self
                    .d2d_factory
                    .CreateHwndRenderTarget(&rt_props, &hwnd_props)
                    .map_err(|e| format!("CreateHwndRenderTarget 失败: {e}"))?;
                target.SetDpi(dpi, dpi);
                self.rt = Some(target);
            } else if let Some(rt) = &self.rt {
                rt.SetDpi(dpi, dpi);
                let cur = rt.GetPixelSize();
                if cur.width != width || cur.height != height {
                    let _ = rt.Resize(&D2D_SIZE_U { width, height });
                }
            }
            Ok(self.rt.as_ref().unwrap())
        }
    }

    pub fn solid(&self, rt: &ID2D1RenderTarget, color: ColorToken) -> Option<ID2D1SolidColorBrush> {
        unsafe { rt.CreateSolidColorBrush(&color.to_d2d(), None).ok() }
    }

    pub fn linear_gradient(
        &self,
        rt: &ID2D1RenderTarget,
        start: (f32, f32),
        end: (f32, f32),
        stops: &[(f32, ColorToken)],
    ) -> Option<ID2D1LinearGradientBrush> {
        unsafe {
            let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|&(pos, col)| D2D1_GRADIENT_STOP {
                    position: pos,
                    color: col.to_d2d(),
                })
                .collect();
            let coll = rt
                .CreateGradientStopCollection(&d2d_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F {
                    x: start.0,
                    y: start.1,
                },
                endPoint: D2D_POINT_2F { x: end.0, y: end.1 },
            };
            rt.CreateLinearGradientBrush(&props, None, &coll).ok()
        }
    }

    pub fn radial_gradient(
        &self,
        rt: &ID2D1RenderTarget,
        center: (f32, f32),
        radius_x: f32,
        radius_y: f32,
        stops: &[(f32, ColorToken)],
    ) -> Option<ID2D1RadialGradientBrush> {
        unsafe {
            let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|&(pos, col)| D2D1_GRADIENT_STOP {
                    position: pos,
                    color: col.to_d2d(),
                })
                .collect();
            let coll = rt
                .CreateGradientStopCollection(&d2d_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: D2D_POINT_2F {
                    x: center.0,
                    y: center.1,
                },
                gradientOriginOffset: D2D_POINT_2F { x: 0.0, y: 0.0 },
                radiusX: radius_x.max(1.0),
                radiusY: radius_y.max(1.0),
            };
            rt.CreateRadialGradientBrush(&props, None, &coll).ok()
        }
    }

    /// Paint the Atmosphere Backdrop (`DESIGN.md` §4: Scenic on Hero screen, Quiet on List/Form screens).
    pub fn draw_atmosphere(
        &self,
        rt: &ID2D1RenderTarget,
        pal: &NativePalette,
        width: f32,
        height: f32,
        scenic: bool,
    ) {
        unsafe {
            rt.Clear(Some(&pal.canvas.to_d2d()));

            if scenic {
                // 1) Scenic vertical mist gradient over top 580pt: mist (0%) -> scenic_mid (56%) -> canvas (88%)
                let top_h = 560.0f32.min(height * 0.95);
                if let Some(mist_brush) = self.linear_gradient(
                    rt,
                    (0.0, 0.0),
                    (0.0, top_h),
                    &[
                        (0.0, pal.mist),
                        (0.56, pal.scenic_mid),
                        (0.88, pal.canvas),
                        (1.0, pal.canvas.with_alpha(0.0)),
                    ],
                ) {
                    rt.FillRectangle(
                        &RectF::new(0.0, 0.0, width, top_h).to_d2d(),
                        &mist_brush,
                    );
                }

                // 2) Warm radial sun glow positioned on the upper-right of the hero column, clear of digits
                let sun_cx = if width >= spacing::WIDE_LAYOUT_THRESHOLD {
                    width * 0.41
                } else {
                    width * 0.80
                };
                let sun_cy = 148.0;
                let glow_r = (width * 0.36).clamp(180.0, 310.0);

                if let Some(glow_brush) = self.radial_gradient(
                    rt,
                    (sun_cx, sun_cy),
                    glow_r,
                    glow_r,
                    &[
                        (0.0, pal.glow.with_alpha(pal.scenic_glow_center_alpha)),
                        (0.35, pal.glow.with_alpha(pal.scenic_glow_mid_alpha)),
                        (1.0, pal.glow.with_alpha(0.0)),
                    ],
                ) {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: sun_cx,
                                y: sun_cy,
                            },
                            radiusX: glow_r,
                            radiusY: glow_r,
                        },
                        &glow_brush,
                    );
                }

                // 3) Softly blurred 30pt cream sun disc (`#FFFBF0`) inside the glow pool (`native.jpg` Screen 1)
                let disc_r = 22.0;
                if let Some(disc_brush) = self.radial_gradient(
                    rt,
                    (sun_cx, sun_cy),
                    disc_r,
                    disc_r,
                    &[
                        (0.0, pal.sun_disc.with_alpha(if pal.is_dark { 0.34 } else { 0.92 })),
                        (0.62, pal.sun_disc.with_alpha(if pal.is_dark { 0.16 } else { 0.62 })),
                        (1.0, pal.sun_disc.with_alpha(0.0)),
                    ],
                ) {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: sun_cx,
                                y: sun_cy,
                            },
                            radiusX: disc_r,
                            radiusY: disc_r,
                        },
                        &disc_brush,
                    );
                }

                // 4) Soft organic hazy horizon bands (`#AEBDBC` fading gently to 0 within 110pt below)
                self.draw_hazy_horizon_band(
                    rt,
                    width,
                    256.0,
                    108.0,
                    pal.horizon_haze.with_alpha(if pal.is_dark { 0.20 } else { 0.26 }),
                    0.0,
                );
                self.draw_hazy_horizon_band(
                    rt,
                    width,
                    274.0,
                    116.0,
                    pal.horizon_haze.with_alpha(if pal.is_dark { 0.14 } else { 0.18 }),
                    1.4,
                );
            } else {
                // Quiet atmosphere (`DESIGN.md` §4): top 330pt mist 90% -> 0% + subtle corner glow 34% -> 0%
                let top_h = 330.0f32.min(height);
                if let Some(mist_brush) = self.linear_gradient(
                    rt,
                    (0.0, 0.0),
                    (0.0, top_h),
                    &[
                        (0.0, pal.mist.with_alpha(0.90)),
                        (0.65, pal.mist.with_alpha(0.28)),
                        (1.0, pal.mist.with_alpha(0.0)),
                    ],
                ) {
                    rt.FillRectangle(
                        &RectF::new(0.0, 0.0, width, top_h).to_d2d(),
                        &mist_brush,
                    );
                }

                let gx = width * 0.90;
                let gy = 85.0;
                let gr = 250.0;
                if let Some(glow_brush) = self.radial_gradient(
                    rt,
                    (gx, gy),
                    gr,
                    gr,
                    &[
                        (0.0, pal.glow.with_alpha(pal.quiet_glow_alpha)),
                        (0.45, pal.glow.with_alpha(pal.quiet_glow_alpha * 0.35)),
                        (1.0, pal.glow.with_alpha(0.0)),
                    ],
                ) {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: gx, y: gy },
                            radiusX: gr,
                            radiusY: gr,
                        },
                        &glow_brush,
                    );
                }
            }
        }
    }

    fn draw_hazy_horizon_band(
        &self,
        rt: &ID2D1RenderTarget,
        width: f32,
        ridge_y: f32,
        fade_h: f32,
        top_col: ColorToken,
        phase: f32,
    ) {
        unsafe {
            let Ok(geom): Result<ID2D1PathGeometry, _> = self.d2d_factory.CreatePathGeometry()
            else {
                return;
            };
            let Ok(sink) = geom.Open() else {
                return;
            };
            let y0 = ridge_y + (phase.sin() * 6.0);
            sink.BeginFigure(
                D2D_POINT_2F { x: 0.0, y: y0 },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: D2D_POINT_2F {
                    x: width * 0.18,
                    y: ridge_y - 16.0 - phase * 3.0,
                },
                point2: D2D_POINT_2F {
                    x: width * 0.34,
                    y: ridge_y + 10.0,
                },
                point3: D2D_POINT_2F {
                    x: width * 0.52,
                    y: ridge_y - 9.0,
                },
            });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: D2D_POINT_2F {
                    x: width * 0.70,
                    y: ridge_y - 22.0 + phase * 4.0,
                },
                point2: D2D_POINT_2F {
                    x: width * 0.86,
                    y: ridge_y + 6.0,
                },
                point3: D2D_POINT_2F {
                    x: width,
                    y: ridge_y - 4.0,
                },
            });
            sink.AddLine(D2D_POINT_2F {
                x: width,
                y: ridge_y + fade_h,
            });
            sink.AddLine(D2D_POINT_2F {
                x: 0.0,
                y: ridge_y + fade_h,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }

            if let Some(brush) = self.linear_gradient(
                rt,
                (0.0, ridge_y - 22.0),
                (0.0, ridge_y + fade_h),
                &[
                    (0.0, top_col),
                    (0.45, top_col.with_alpha(top_col.a * 0.42)),
                    (1.0, top_col.with_alpha(0.0)),
                ],
            ) {
                rt.FillGeometry(&geom, &brush, None);
            }
        }
    }

    /// Paint a floating frosted-glass panel, tile, capsule, or circle (`DESIGN.md` §4 & §6):
    /// - Single wide soft shadow `0 10pt 30pt rgba(17,17,19,0.07)` (light mode only!)
    /// - Translucent frosted fill (`glass_clear` or `glass_fallback`) with subtle top frost sheen
    /// - `0.5pt` top-lit vertical gradient white rim (`95% -> 25%` light, `18% -> 4%` dark)
    pub fn draw_glass_surface(
        &self,
        rt: &ID2D1RenderTarget,
        pal: &NativePalette,
        rect: RectF,
        corner_r: f32,
        clear_glass: bool,
        opacity: f32,
    ) {
        unsafe {
            // 1) Wide soft shadow (light appearance only per §6)
            if !pal.is_dark && pal.panel_shadow.a > 0.001 {
                let base_a = pal.panel_shadow.a * opacity;
                // Smooth 5-ring soft Gaussian approximation (offset y = +10pt, spread = 24pt)
                for step in (1..=5).rev() {
                    let t = (step as f32) / 5.0;
                    let spread = t * 18.0;
                    let offset_y = 3.0 + t * 7.0;
                    let ring_rect = RectF::new(
                        rect.x - spread,
                        rect.y + offset_y - spread * 0.55,
                        rect.w + spread * 2.0,
                        rect.h + spread * 1.65,
                    );
                    let ring_alpha = base_a * (1.0 - t * 0.72) * 0.28;
                    if let Some(sb) = self.solid(rt, pal.panel_shadow.with_alpha(ring_alpha)) {
                        rt.FillRoundedRectangle(&ring_rect.rounded(corner_r + spread), &sb);
                    }
                }
            }

            // 2) Frosted translucent body fill
            let base_fill = if clear_glass {
                pal.glass_clear
            } else {
                pal.glass_fallback
            };
            let top_fill = if pal.is_dark {
                ColorToken::rgba(56, 56, 62, (base_fill.a + 0.06).min(0.86) * opacity)
            } else {
                ColorToken::rgba(255, 255, 255, (base_fill.a + 0.07).min(0.90) * opacity)
            };
            let bot_fill = base_fill.with_alpha(base_fill.a * opacity);

            if let Some(fill_brush) = self.linear_gradient(
                rt,
                (rect.x, rect.y),
                (rect.x, rect.bottom()),
                &[(0.0, top_fill), (1.0, bot_fill)],
            ) {
                rt.FillRoundedRectangle(&rect.rounded(corner_r), &fill_brush);
            }

            // 3) 0.5pt top-lit vertical gradient white rim (`95% -> 25%` light, `18% -> 4%` dark)
            let rim_rect = rect.inset(0.4, 0.4);
            if let Some(rim_brush) = self.linear_gradient(
                rt,
                (rim_rect.x, rim_rect.y),
                (rim_rect.x, rim_rect.bottom()),
                &[
                    (0.0, pal.rim_top.with_alpha(pal.rim_top.a * opacity)),
                    (1.0, pal.rim_bottom.with_alpha(pal.rim_bottom.a * opacity)),
                ],
            ) {
                rt.DrawRoundedRectangle(
                    &rim_rect.rounded((corner_r - 0.4).max(0.0)),
                    &rim_brush,
                    spacing::RIM_STROKE_PT,
                    Some(&self.round_stroke),
                );
            }
        }
    }

    pub fn draw_solid_rounded(
        &self,
        rt: &ID2D1RenderTarget,
        rect: RectF,
        corner_r: f32,
        color: ColorToken,
    ) {
        if let Some(b) = self.solid(rt, color) {
            unsafe {
                rt.FillRoundedRectangle(&rect.rounded(corner_r), &b);
            }
        }
    }

    /// Raised white segment pill (`0 1pt 3pt rgba(0,0,0,0.08)` per `DESIGN.md` §4 & §6).
    pub fn draw_raised_pill(
        &self,
        rt: &ID2D1RenderTarget,
        pal: &NativePalette,
        rect: RectF,
        corner_r: f32,
        fill: ColorToken,
    ) {
        unsafe {
            for s in [2.5f32, 1.2f32] {
                let sh = RectF::new(
                    rect.x - s * 0.5,
                    rect.y + 1.0,
                    rect.w + s,
                    rect.h + s * 0.7,
                );
                if let Some(sb) = self.solid(rt, pal.segment_shadow.with_alpha(pal.segment_shadow.a * 0.45)) {
                    rt.FillRoundedRectangle(&sh.rounded(corner_r + s), &sb);
                }
            }
            self.draw_solid_rounded(rt, rect, corner_r, fill);
        }
    }

    /// Signature `DESIGN.md` §4 `Now` marker: 13pt amber dot inside 20pt white disc over radial glow.
    pub fn draw_now_marker(
        &self,
        rt: &ID2D1RenderTarget,
        pal: &NativePalette,
        cx: f32,
        cy: f32,
        breathe_scale: f32,
    ) {
        unsafe {
            let glow_r = spacing::NOW_GLOW_RADIUS * breathe_scale;
            if let Some(gb) = self.radial_gradient(
                rt,
                (cx, cy),
                glow_r,
                glow_r,
                &[
                    (0.0, pal.glow.with_alpha(if pal.is_dark { 0.55 } else { 0.80 })),
                    (0.48, pal.glow.with_alpha(if pal.is_dark { 0.18 } else { 0.28 })),
                    (1.0, pal.glow.with_alpha(0.0)),
                ],
            ) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: glow_r,
                        radiusY: glow_r,
                    },
                    &gb,
                );
            }

            let disc_r = spacing::NOW_DISC_DIAM * 0.5;
            let ring_col = if pal.is_dark {
                ColorToken::hex(0xF5F5F7)
            } else {
                ColorToken::hex(0xFFFFFF)
            };
            if let Some(wb) = self.solid(rt, ring_col) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: disc_r,
                        radiusY: disc_r,
                    },
                    &wb,
                );
            }

            let dot_r = spacing::NOW_DOT_DIAM * 0.5;
            if let Some(ab) = self.solid(rt, pal.tint) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: dot_r,
                        radiusY: dot_r,
                    },
                    &ab,
                );
            }
        }
    }

    pub fn draw_hairline(
        &self,
        rt: &ID2D1RenderTarget,
        pal: &NativePalette,
        x1: f32,
        y: f32,
        x2: f32,
    ) {
        if let Some(b) = self.solid(rt, pal.hairline) {
            unsafe {
                rt.DrawLine(
                    D2D_POINT_2F { x: x1, y },
                    D2D_POINT_2F { x: x2, y },
                    &b,
                    spacing::HAIRLINE_STROKE_PT,
                    None,
                );
            }
        }
    }

    fn build_text_layout(
        &self,
        text: &str,
        token: TypeToken,
        max_w: f32,
        max_h: f32,
        align: TextAlign,
        vertical_center: bool,
        wrap: bool,
    ) -> Option<IDWriteTextLayout> {
        unsafe {
            let family_h = HSTRING::from(&self.font_family);
            let fmt: IDWriteTextFormat = self
                .dwrite_factory
                .CreateTextFormat(
                    &family_h,
                    None,
                    DWRITE_FONT_WEIGHT(token.weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    token.size_pt,
                    w!("zh-CN"),
                )
                .ok()?;

            let _ = fmt.SetTextAlignment(match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(if vertical_center {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });

            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = self
                .dwrite_factory
                .CreateTextLayout(&wide, &fmt, max_w.max(1.0), max_h.max(1.0))
                .ok()?;

            let full_range = DWRITE_TEXT_RANGE {
                startPosition: 0,
                length: wide.len() as u32,
            };

            // OpenType `tnum` (tabular numerals) per `DESIGN.md` §3
            if token.tabular_nums && !wide.is_empty() {
                if let Ok(typo) = self.dwrite_factory.CreateTypography() {
                    let _: Result<(), _> = (&typo as &IDWriteTypography).AddFontFeature(
                        DWRITE_FONT_FEATURE {
                            nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                            parameter: 1,
                        },
                    );
                    let _ = layout.SetTypography(&typo, full_range);
                }
            }

            // Negative character tracking applies only to Latin & digits per `DESIGN.md` §3
            if token.tracking_pt.abs() > 0.01
                && !wide.is_empty()
                && text.chars().all(|c| c.is_ascii())
            {
                if let Ok(layout1) = layout.cast::<IDWriteTextLayout1>() {
                    let _ =
                        layout1.SetCharacterSpacing(0.0, token.tracking_pt, 0.0, full_range);
                }
            }

            Some(layout)
        }
    }

    pub fn measure_text(&self, text: &str, token: TypeToken, max_w: f32, wrap: bool) -> (f32, f32) {
        let Some(layout) =
            self.build_text_layout(text, token, max_w, 2000.0, TextAlign::Left, false, wrap)
        else {
            return (0.0, token.size_pt * token.line_height_ratio);
        };
        unsafe {
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                (m.widthIncludingTrailingWhitespace, m.height)
            } else {
                (0.0, token.size_pt * token.line_height_ratio)
            }
        }
    }

    pub fn draw_text(
        &self,
        rt: &ID2D1RenderTarget,
        text: &str,
        token: TypeToken,
        color: ColorToken,
        rect: RectF,
        align: TextAlign,
        vertical_center: bool,
        wrap: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let Some(layout) = self.build_text_layout(
            text,
            token,
            rect.w,
            rect.h,
            align,
            vertical_center,
            wrap,
        ) else {
            return;
        };
        let Some(brush) = self.solid(rt, color) else {
            return;
        };
        unsafe {
            rt.DrawTextLayout(
                D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y,
                },
                &layout,
                &brush,
                Default::default(),
            );
        }
    }

    /// Split Number + Unit on the exact same baseline (`DESIGN.md` §3 & §4 Figure):
    /// Digits in medium weight (`500`) Ink, `3pt` gap, Unit at ~40% size in Ink 2 on the baseline.
    /// Returns `(total_width, line_height)`.
    pub fn draw_split_figure(
        &self,
        rt: &ID2D1RenderTarget,
        digits: &str,
        unit: &str,
        fig_token: TypeToken,
        unit_token: TypeToken,
        digits_color: ColorToken,
        unit_color: ColorToken,
        x: f32,
        y: f32,
    ) -> (f32, f32) {
        let Some(fig_layout) = self.build_text_layout(
            digits,
            fig_token,
            600.0,
            fig_token.size_pt * 1.4,
            TextAlign::Left,
            false,
            false,
        ) else {
            return (0.0, fig_token.size_pt);
        };
        let Some(unit_layout) = self.build_text_layout(
            unit,
            unit_token,
            240.0,
            unit_token.size_pt * 1.4,
            TextAlign::Left,
            false,
            false,
        ) else {
            return (0.0, fig_token.size_pt);
        };

        unsafe {
            let mut fm = DWRITE_TEXT_METRICS::default();
            let _ = fig_layout.GetMetrics(&mut fm);
            let mut um = DWRITE_TEXT_METRICS::default();
            let _ = unit_layout.GetMetrics(&mut um);

            let mut fig_line = [Default::default(); 1];
            let mut fig_cnt = 0u32;
            let _ = fig_layout.GetLineMetrics(Some(&mut fig_line), &mut fig_cnt);
            let fig_baseline = if fig_cnt > 0 {
                fig_line[0].baseline
            } else {
                fm.height * 0.82
            };

            let mut unit_line = [Default::default(); 1];
            let mut unit_cnt = 0u32;
            let _ = unit_layout.GetLineMetrics(Some(&mut unit_line), &mut unit_cnt);
            let unit_baseline = if unit_cnt > 0 {
                unit_line[0].baseline
            } else {
                um.height * 0.82
            };

            if let Some(db) = self.solid(rt, digits_color) {
                rt.DrawTextLayout(D2D_POINT_2F { x, y }, &fig_layout, &db, Default::default());
            }

            let unit_x = x + fm.widthIncludingTrailingWhitespace + 3.0;
            let unit_y = y + (fig_baseline - unit_baseline);
            if let Some(ub) = self.solid(rt, unit_color) {
                rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: unit_x,
                        y: unit_y,
                    },
                    &unit_layout,
                    &ub,
                    Default::default(),
                );
            }

            (
                fm.widthIncludingTrailingWhitespace + 3.0 + um.widthIncludingTrailingWhitespace,
                fm.height,
            )
        }
    }

    pub fn with_scale<F: FnOnce()>(&self, rt: &ID2D1RenderTarget, cx: f32, cy: f32, scale: f32, f: F) {
        if (scale - 1.0).abs() < 0.001 {
            f();
            return;
        }
        unsafe {
            let mut prev = Matrix3x2::identity();
            rt.GetTransform(&mut prev);
            let m = Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: cx - cx * scale,
                M32: cy - cy * scale,
            } * prev;
            rt.SetTransform(&m);
            f();
            rt.SetTransform(&prev);
        }
    }
}

fn resolve_system_font(dwrite: &IDWriteFactory) -> String {
    unsafe {
        let mut coll = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_ok() {
            if let Some(c) = coll {
                for &candidate in typography::PRIMARY_FONT_CANDIDATES {
                    let name = HSTRING::from(candidate);
                    let mut idx = 0u32;
                    let mut exists = false.into();
                    if c.FindFamilyName(&name, &mut idx, &mut exists).is_ok() && exists.as_bool() {
                        return candidate.to_string();
                    }
                }
            }
        }
    }
    "Segoe UI".to_string()
}
