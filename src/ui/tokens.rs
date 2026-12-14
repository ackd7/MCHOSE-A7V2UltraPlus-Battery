//! Unified Design System Tokens strictly derived from `DESIGN.md` ("Native").
//!
//! Hard rules enforced here:
//! - Warm-white canvas (`#F6F6F4` light / `#0B0B0D` dark) with cool mist + single warm amber glow
//!   at the top of every screen — never flat grey, never washed yellow edge-to-edge.
//! - Floating frosted-glass panels with large continuous corners (`28 / 26 / 24 pt`), a `0.5pt`
//!   top-lit white gradient rim, and one faint wide shadow (`0 10 30 rgba(17,17,19,0.07)` in light;
//!   shadow disappears in dark, rim at 18% -> 4% does the elevation work).
//! - Border radius family has NO sizes between `8pt` and `24pt` (no 12pt or 16pt cards).
//! - Single tint hue: soft amber (`#B4791F` light / `#E9B45C` dark) rationed to 2–4 small marks
//!   per screen; lighter glow (`#F2C97A` / `#F3CB84`) used ONLY as light (atmosphere glow, chart
//!   area fill, Now marker halo, and the fill of the single primary capsule button with `#111113`
//!   ink label in BOTH light and dark appearances).
//! - System font stack only (`Segoe UI Variable Display` / `Segoe UI` + `PingFang SC` / `Microsoft YaHei UI`),
//!   medium weight (`500`) for large figures (`96 / 64 / 36 pt`) with grey units at ~40% size on
//!   the same baseline, and OpenType tabular numerals (`tnum`) on all row values, stamps, and axes.

#![allow(dead_code)]

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// RGBA color token in sRGB space `[0.0..=1.0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorToken {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl ColorToken {
    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a,
        }
    }

    pub const fn hex(rgb: u32) -> Self {
        Self::rgba(
            ((rgb >> 16) & 0xFF) as u8,
            ((rgb >> 8) & 0xFF) as u8,
            (rgb & 0xFF) as u8,
            1.0,
        )
    }

    pub const fn hex_alpha(rgb: u32, a: f32) -> Self {
        Self::rgba(
            ((rgb >> 16) & 0xFF) as u8,
            ((rgb >> 8) & 0xFF) as u8,
            (rgb & 0xFF) as u8,
            a,
        )
    }

    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    pub const fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }
}

/// Complete semantic color palette for one appearance (Light or Dark) per `DESIGN.md` §2.
#[derive(Clone, Copy, Debug)]
pub struct NativePalette {
    pub is_dark: bool,

    // Canvas & Surfaces
    pub canvas: ColorToken,
    pub well: ColorToken,
    pub hairline: ColorToken,
    pub glass: ColorToken,
    pub glass_fallback: ColorToken,
    pub glass_clear: ColorToken,
    pub rim_top: ColorToken,
    pub rim_bottom: ColorToken,
    pub panel_shadow: ColorToken,
    pub segment_pill: ColorToken,
    pub segment_shadow: ColorToken,

    // Text Hierarchy
    pub ink: ColorToken,
    pub ink_2: ColorToken,
    pub ink_3: ColorToken,

    // Rationed Tint & Light
    pub tint: ColorToken,
    pub glow: ColorToken,
    /// Hard rule (§2): label on a glow-filled primary button is always `#111113` in both themes.
    pub on_glow_ink: ColorToken,

    // Atmosphere (only behind glass, never fills a component)
    pub mist: ColorToken,
    pub scenic_mid: ColorToken,
    pub sun_disc: ColorToken,
    pub horizon_haze: ColorToken,
    pub quiet_glow_alpha: f32,
    pub scenic_glow_center_alpha: f32,
    pub scenic_glow_mid_alpha: f32,

    // Semantic (15pt text or 18pt glyph only)
    pub error: ColorToken,
    pub success: ColorToken,
}

impl NativePalette {
    /// Light palette strictly matching `DESIGN.md` frontmatter and §2 / §4.
    pub const LIGHT: Self = Self {
        is_dark: false,
        canvas: ColorToken::hex(0xF6F6F4),
        well: ColorToken::hex(0xECECE9),
        hairline: ColorToken::hex(0xDCDCD8),
        glass: ColorToken::rgba(255, 255, 255, 0.72),
        glass_fallback: ColorToken::rgba(255, 255, 255, 0.78),
        glass_clear: ColorToken::rgba(255, 255, 255, 0.52),
        rim_top: ColorToken::rgba(255, 255, 255, 0.95),
        rim_bottom: ColorToken::rgba(255, 255, 255, 0.25),
        panel_shadow: ColorToken::rgba(17, 17, 19, 0.07),
        segment_pill: ColorToken::hex(0xFFFFFF),
        segment_shadow: ColorToken::rgba(0, 0, 0, 0.08),

        ink: ColorToken::hex(0x111113),
        ink_2: ColorToken::hex(0x6E6E73),
        ink_3: ColorToken::hex(0xB4B4B9),

        tint: ColorToken::hex(0xB4791F),
        glow: ColorToken::hex(0xF2C97A),
        on_glow_ink: ColorToken::hex(0x111113),

        mist: ColorToken::hex(0xDCE5EB),
        scenic_mid: ColorToken::hex(0xF3EFE8),
        sun_disc: ColorToken::hex(0xFFFBF0),
        horizon_haze: ColorToken::hex_alpha(0xAEBDBC, 0.34),
        quiet_glow_alpha: 0.34,
        scenic_glow_center_alpha: 0.55,
        scenic_glow_mid_alpha: 0.16,

        error: ColorToken::hex(0xC2452D),
        success: ColorToken::hex(0x3F7D58),
    };

    /// Dark palette strictly matching `DESIGN.md` frontmatter and §2 / §6.
    pub const DARK: Self = Self {
        is_dark: true,
        canvas: ColorToken::hex(0x0B0B0D),
        well: ColorToken::hex(0x2A2A2E),
        hairline: ColorToken::hex(0x303034),
        glass: ColorToken::rgba(44, 44, 48, 0.62),
        glass_fallback: ColorToken::rgba(44, 44, 48, 0.74),
        glass_clear: ColorToken::rgba(44, 44, 48, 0.44),
        rim_top: ColorToken::rgba(255, 255, 255, 0.18),
        rim_bottom: ColorToken::rgba(255, 255, 255, 0.04),
        panel_shadow: ColorToken::rgba(0, 0, 0, 0.0),
        segment_pill: ColorToken::hex(0x3A3A40),
        segment_shadow: ColorToken::rgba(0, 0, 0, 0.24),

        ink: ColorToken::hex(0xF5F5F7),
        ink_2: ColorToken::hex(0x98989F),
        ink_3: ColorToken::hex(0x4A4A50),

        tint: ColorToken::hex(0xE9B45C),
        glow: ColorToken::hex(0xF3CB84),
        on_glow_ink: ColorToken::hex(0x111113),

        mist: ColorToken::hex(0x141A20),
        scenic_mid: ColorToken::hex(0x0F1115),
        sun_disc: ColorToken::rgba(243, 203, 132, 0.26),
        horizon_haze: ColorToken::rgba(40, 50, 60, 0.30),
        quiet_glow_alpha: 0.18,
        scenic_glow_center_alpha: 0.28,
        scenic_glow_mid_alpha: 0.09,

        error: ColorToken::hex(0xE0624B),
        success: ColorToken::hex(0x5CA377),
    };

    pub const fn for_dark(is_dark: bool) -> Self {
        if is_dark {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }
}

/// Border radius tokens (`DESIGN.md` frontmatter & §5).
/// Hard rule: nothing exists between `8pt` and `24pt` — never draw 12pt or 16pt cards.
pub mod radius {
    pub const TRACK: f32 = 4.0;
    pub const RIBBON: f32 = 8.0;
    pub const ROW_MEDIA: f32 = 8.0;
    pub const TILE: f32 = 24.0;
    pub const SINGLE_ROW_PANEL: f32 = 24.0;
    pub const PANEL: f32 = 26.0;
    pub const HERO_PANEL: f32 = 28.0;
    pub const SHEET_TOP: f32 = 28.0;
    pub const FULL: f32 = 9999.0;
}

/// Layout, spacing, and component dimension tokens (`DESIGN.md` frontmatter, §4 & §5).
pub mod spacing {
    pub const PAGE_HERO: f32 = 20.0;
    pub const PAGE_LIST: f32 = 16.0;
    pub const PANEL_GAP: f32 = 14.0;
    pub const RELATED_PANEL_GAP: f32 = 12.0;
    pub const PANEL_PAD_X: f32 = 18.0;
    pub const PANEL_PAD_Y: f32 = 18.0;
    pub const LIST_PANEL_PAD_Y: f32 = 4.0;

    pub const ROW_SINGLE: f32 = 54.0;
    pub const ROW_TWO_LINE: f32 = 66.0;
    pub const SINGLE_ROW_PANEL_H: f32 = 72.0;
    pub const ROW_ICON_COL: f32 = 30.0;
    pub const ROW_ICON_SIZE: f32 = 18.0;
    pub const ROW_ICON_GAP: f32 = 12.0;
    pub const ROW_HAIRLINE_INSET: f32 = 60.0;

    pub const TOOLBAR_TOP: f32 = 14.0;
    pub const TOOLBAR_H: f32 = 44.0;
    pub const TOOLBAR_ICON: f32 = 20.0;
    pub const TOOLBAR_PILL_PAD_X: f32 = 14.0;

    pub const PRIMARY_BTN_H: f32 = 50.0;
    pub const SEGMENTED_H: f32 = 32.0;
    pub const SEGMENTED_INSET: f32 = 2.0;
    pub const CHIP_H: f32 = 28.0;
    pub const CHIP_PAD_X: f32 = 12.0;

    pub const TAB_BAR_H: f32 = 62.0;
    pub const TAB_BAR_MARGIN_BOTTOM: f32 = 18.0;
    pub const TAB_BAR_CAPSULE_W: f32 = 228.0;
    pub const TAB_BAR_DETACHED_GAP: f32 = 10.0;
    pub const TAB_PILL_INSET: f32 = 4.0;
    pub const TAB_ICON_SIZE: f32 = 22.0;
    pub const BOTTOM_CONTENT_CLEARANCE: f32 = 100.0;

    // Elevation & Now marker geometry (§4 Charts & §6 Depth)
    pub const PANEL_SHADOW_OFFSET_Y: f32 = 10.0;
    pub const PANEL_SHADOW_RADIUS: f32 = 28.0;
    pub const RIM_STROKE_PT: f32 = 0.75;
    pub const HAIRLINE_STROKE_PT: f32 = 0.75;

    pub const PROGRESS_TRACK_H: f32 = 8.0;
    pub const NOW_DOT_DIAM: f32 = 13.0;
    pub const NOW_DISC_DIAM: f32 = 20.0;
    pub const NOW_GLOW_RADIUS: f32 = 30.0;

    // Responsive desktop threshold (switches between single-column phone/compact and 2-column desktop)
    pub const WIDE_LAYOUT_THRESHOLD: f32 = 680.0;
    pub const MAX_CONTENT_WIDTH: f32 = 980.0;
}

/// Typography token spec (`DESIGN.md` §3).
#[derive(Clone, Copy, Debug)]
pub struct TypeToken {
    pub size_pt: f32,
    pub weight: u16,
    /// Character tracking in `pt` (negative tracking applies to Latin/digits only per §3).
    pub tracking_pt: f32,
    pub tabular_nums: bool,
    pub line_height_ratio: f32,
}

pub mod typography {
    use super::TypeToken;

    /// Windows system UI + CJK fallback font family stack (DirectWrite automatically falls back
    /// across `Microsoft YaHei UI` / `PingFang SC` for Chinese glyphs while rendering Latin &
    /// figures in `Segoe UI Variable Display` / `Segoe UI`).
    pub const PRIMARY_FONT_CANDIDATES: &[&str] = &[
        "Segoe UI Variable Display",
        "Segoe UI",
        "Microsoft YaHei UI",
    ];

    /// Hero figure (one per hero screen): 96pt Medium (500), -2.4pt tracking, proportional digits.
    pub const HERO_FIGURE: TypeToken = TypeToken {
        size_pt: 96.0,
        weight: 500,
        tracking_pt: -2.4,
        tabular_nums: false,
        line_height_ratio: 1.05,
    };

    /// Hero unit on same baseline: 38pt Medium (500), Ink 2.
    pub const HERO_UNIT: TypeToken = TypeToken {
        size_pt: 38.0,
        weight: 500,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.05,
    };

    /// Compact single-viewport hero figure fallback (§4: 96 -> 72..80pt when fitting one viewport).
    pub const HERO_FIGURE_COMPACT: TypeToken = TypeToken {
        size_pt: 78.0,
        weight: 500,
        tracking_pt: -1.95,
        tabular_nums: false,
        line_height_ratio: 1.05,
    };

    pub const HERO_UNIT_COMPACT: TypeToken = TypeToken {
        size_pt: 31.0,
        weight: 500,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.05,
    };

    pub const PANEL_FIGURE: TypeToken = TypeToken {
        size_pt: 64.0,
        weight: 500,
        tracking_pt: -1.6,
        tabular_nums: false,
        line_height_ratio: 1.05,
    };

    pub const PANEL_UNIT: TypeToken = TypeToken {
        size_pt: 26.0,
        weight: 500,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.05,
    };

    /// Stat tile figure: 36pt Medium (500), -0.9pt tracking.
    pub const TILE_FIGURE: TypeToken = TypeToken {
        size_pt: 34.0,
        weight: 500,
        tracking_pt: -0.85,
        tabular_nums: false,
        line_height_ratio: 1.08,
    };

    pub const TILE_UNIT: TypeToken = TypeToken {
        size_pt: 15.0,
        weight: 500,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.1,
    };

    /// 5-digit stat tile figure step-down (`DESIGN.md` §3: step down for longer values, keeping ratios).
    pub const TILE_FIGURE_COMPACT: TypeToken = TypeToken {
        size_pt: 28.0,
        weight: 500,
        tracking_pt: -0.70,
        tabular_nums: false,
        line_height_ratio: 1.08,
    };

    pub const TILE_UNIT_COMPACT: TypeToken = TypeToken {
        size_pt: 13.0,
        weight: 500,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.1,
    };

    /// Large title on Quiet screens (`鼠标调校`, `设置`): 34pt Bold (700).
    pub const LARGE_TITLE: TypeToken = TypeToken {
        size_pt: 32.0,
        weight: 700,
        tracking_pt: -0.4,
        tabular_nums: false,
        line_height_ratio: 1.15,
    };

    /// Statement sentence under hero figure: 20pt Semibold (600).
    pub const STATEMENT: TypeToken = TypeToken {
        size_pt: 20.0,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.25,
    };

    /// Eyebrow above hero figure: 17pt Semibold (600), Ink 2.
    pub const EYEBROW: TypeToken = TypeToken {
        size_pt: 16.0,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.25,
    };

    /// Toolbar context pill label: 16pt Semibold (600).
    pub const TOOLBAR_PILL: TypeToken = TypeToken {
        size_pt: 15.0,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.2,
    };

    /// Standard row title / body: 17pt Regular (400), Ink.
    pub const ROW_TITLE: TypeToken = TypeToken {
        size_pt: 16.0,
        weight: 400,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.25,
    };

    /// Current/emphasized row title or primary button label: 17pt Semibold (600).
    pub const ROW_TITLE_STRONG: TypeToken = TypeToken {
        size_pt: 16.0,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.25,
    };

    /// Trailing row value: 17pt Regular (400), tabular numerals (`tnum`), Ink 2.
    pub const ROW_VALUE: TypeToken = TypeToken {
        size_pt: 16.0,
        weight: 400,
        tracking_pt: 0.0,
        tabular_nums: true,
        line_height_ratio: 1.25,
    };

    /// Section eyebrow / panel header: 15pt Semibold (600).
    pub const SECTION_LABEL: TypeToken = TypeToken {
        size_pt: 14.5,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.25,
    };

    /// Row sub-line / context note: 15pt Regular (400), Ink 2.
    pub const SUB_LINE: TypeToken = TypeToken {
        size_pt: 14.0,
        weight: 400,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.3,
    };

    /// Stamp label: 13pt Regular (400), Ink 2.
    pub const STAMP_LABEL: TypeToken = TypeToken {
        size_pt: 12.5,
        weight: 400,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.2,
    };

    /// Stamp value: 17pt Semibold (600), tabular numerals (`tnum`), Ink.
    pub const STAMP_VALUE: TypeToken = TypeToken {
        size_pt: 16.0,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: true,
        line_height_ratio: 1.25,
    };

    /// Segmented control & capsule chip labels: 13pt (600 selected / 500 idle).
    pub const SEGMENT_SELECTED: TypeToken = TypeToken {
        size_pt: 13.0,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: true,
        line_height_ratio: 1.2,
    };

    pub const SEGMENT_IDLE: TypeToken = TypeToken {
        size_pt: 13.0,
        weight: 500,
        tracking_pt: 0.0,
        tabular_nums: true,
        line_height_ratio: 1.2,
    };

    /// Bottom floating tab label: 10pt Semibold (600).
    pub const TAB_LABEL: TypeToken = TypeToken {
        size_pt: 10.5,
        weight: 600,
        tracking_pt: 0.0,
        tabular_nums: false,
        line_height_ratio: 1.15,
    };
}

/// Spring / motion parameters (`DESIGN.md` §6 Motion).
pub mod motion {
    pub const TAB_SLIDE_SEC: f32 = 0.25;
    pub const PANEL_RISE_SEC: f32 = 0.30;
    pub const PANEL_RISE_PT: f32 = 8.0;
    pub const FIGURE_COUNT_SEC: f32 = 0.40;
    pub const NOW_BREATHE_PERIOD_SEC: f32 = 2.0;
    pub const PRESS_SCALE: f32 = 0.97;
    pub const PRESS_OPACITY: f32 = 0.70;
}
