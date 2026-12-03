use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use gpui::{Hsla, Rgba};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccentColor {
    pub foreground: Hsla,
    pub background: Hsla,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MermaidTheme {
    pub dark_mode: bool,
    pub font_family: String,
    pub background: Hsla,
    pub primary_color: Hsla,
    pub primary_text_color: Hsla,
    pub primary_border_color: Hsla,
    pub secondary_color: Hsla,
    pub tertiary_color: Hsla,
    pub line_color: Hsla,
    pub text_color: Hsla,
    pub edge_label_background: Hsla,
    pub cluster_background: Hsla,
    pub cluster_border: Hsla,
    pub note_background: Hsla,
    pub note_border: Hsla,
    pub actor_background: Hsla,
    pub actor_border: Hsla,
    pub activation_background: Hsla,
    pub activation_border: Hsla,
    pub git_branch_colors: [Hsla; 8],
    pub git_branch_label_colors: [Hsla; 8],
    pub er_attr_bg_odd: Hsla,
    pub er_attr_bg_even: Hsla,
    pub error_color: Hsla,
    pub warning_color: Hsla,
    pub accent_colors: Vec<AccentColor>,
}

impl MermaidTheme {
    /// Computes a fast deterministic fingerprint of the theme for cache keys.
    pub fn fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.dark_mode.hash(&mut h);
        self.font_family.hash(&mut h);
        hash_hsla(self.background, &mut h);
        hash_hsla(self.primary_color, &mut h);
        hash_hsla(self.primary_text_color, &mut h);
        hash_hsla(self.primary_border_color, &mut h);
        hash_hsla(self.secondary_color, &mut h);
        hash_hsla(self.tertiary_color, &mut h);
        hash_hsla(self.line_color, &mut h);
        hash_hsla(self.text_color, &mut h);
        hash_hsla(self.edge_label_background, &mut h);
        hash_hsla(self.cluster_background, &mut h);
        hash_hsla(self.cluster_border, &mut h);
        hash_hsla(self.note_background, &mut h);
        hash_hsla(self.note_border, &mut h);
        hash_hsla(self.actor_background, &mut h);
        hash_hsla(self.actor_border, &mut h);
        hash_hsla(self.activation_background, &mut h);
        hash_hsla(self.activation_border, &mut h);
        for c in self.git_branch_colors {
            hash_hsla(c, &mut h);
        }
        for c in self.git_branch_label_colors {
            hash_hsla(c, &mut h);
        }
        hash_hsla(self.er_attr_bg_odd, &mut h);
        hash_hsla(self.er_attr_bg_even, &mut h);
        hash_hsla(self.error_color, &mut h);
        hash_hsla(self.warning_color, &mut h);
        self.accent_colors.len().hash(&mut h);
        for a in &self.accent_colors {
            hash_hsla(a.foreground, &mut h);
            hash_hsla(a.background, &mut h);
        }
        h.finish()
    }
}

fn hash_hsla(c: Hsla, h: &mut impl Hasher) {
    c.h.to_bits().hash(h);
    c.s.to_bits().hash(h);
    c.l.to_bits().hash(h);
    c.a.to_bits().hash(h);
}

impl Default for MermaidTheme {
    fn default() -> Self {
        use gpui::{hsla, rgb};
        let git_branch_colors: [Hsla; 8] = [
            hsla(240.0 / 360.0, 1.0, 0.462_745_1, 1.0),
            hsla(60.0 / 360.0, 1.0, 0.435_294_12, 1.0),
            hsla(80.0 / 360.0, 1.0, 0.462_745_1, 1.0),
            hsla(210.0 / 360.0, 1.0, 0.462_745_1, 1.0),
            hsla(180.0 / 360.0, 1.0, 0.462_745_1, 1.0),
            hsla(150.0 / 360.0, 1.0, 0.462_745_1, 1.0),
            hsla(300.0 / 360.0, 1.0, 0.462_745_1, 1.0),
            hsla(0.0, 1.0, 0.462_745_1, 1.0),
        ];
        let git_branch_label_colors: [Hsla; 8] = git_branch_colors.map(text_color_for_background);

        Self {
            dark_mode: false,
            font_family: "Inter, ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", \"DejaVu Sans\", \"Liberation Sans\", sans-serif, \"Noto Color Emoji\", \"Apple Color Emoji\", \"Segoe UI Emoji\"".to_string(),
            background: rgb(0xFFFFFF).into(),
            primary_color: rgb(0xF8FAFC).into(),
            primary_text_color: rgb(0x0F172A).into(),
            primary_border_color: rgb(0x94A3B8).into(),
            secondary_color: rgb(0xE2E8F0).into(),
            tertiary_color: rgb(0xFFFFFF).into(),
            line_color: rgb(0x64748B).into(),
            text_color: rgb(0x0F172A).into(),
            edge_label_background: rgb(0xFFFFFF).into(),
            cluster_background: rgb(0xF1F5F9).into(),
            cluster_border: rgb(0xCBD5E1).into(),
            note_background: rgb(0xFFF7ED).into(),
            note_border: rgb(0xFDBA74).into(),
            actor_background: rgb(0xF8FAFC).into(),
            actor_border: rgb(0x94A3B8).into(),
            activation_background: rgb(0xE2E8F0).into(),
            activation_border: rgb(0x94A3B8).into(),
            git_branch_colors,
            git_branch_label_colors,
            er_attr_bg_odd: rgb(0x94A3B8).into(),
            er_attr_bg_even: rgb(0x0F172A).into(),
            error_color: rgb(0xDC2626).into(),
            warning_color: rgb(0xD97706).into(),
            accent_colors: Vec::new(),
        }
    }
}

/// Formats a color as `#rrggbb` (opaque) or `#rrggbbaa` (translucent).
pub(crate) fn css_color(color: Hsla) -> String {
    let mut out = String::with_capacity(9);
    write_css_color(&mut out, color);
    out
}

pub(crate) fn write_css_color(out: &mut String, color: Hsla) {
    let rgba = Rgba::from(color);
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a == 0xff {
        let _ = write!(out, "#{r:02x}{g:02x}{b:02x}");
    } else {
        let _ = write!(out, "#{r:02x}{g:02x}{b:02x}{a:02x}");
    }
}

/// Produces a readable text color for a given background using OKLCH with WCAG AA contrast (>= 4.5:1).
pub fn text_color_for_background(background: Hsla) -> Hsla {
    let rgba = Rgba::from(background);
    let r_lin = srgb_to_linear(rgba.r);
    let g_lin = srgb_to_linear(rgba.g);
    let b_lin = srgb_to_linear(rgba.b);

    let (_, ok_a, ok_b) = linear_rgb_to_oklab(f64::from(r_lin), f64::from(g_lin), f64::from(b_lin));
    let chroma = ok_a.hypot(ok_b);
    let hue = ok_b.atan2(ok_a);

    let bg_luminance = relative_luminance(rgba);
    let text_l = if bg_luminance > 0.18 {
        0.18_f64
    } else {
        0.96_f64
    };
    let text_c = chroma * 0.15;

    let build = |c: f64| -> Rgba {
        let (tr, tg, tb) = oklab_to_linear_rgb(text_l, c * hue.cos(), c * hue.sin());
        Rgba {
            r: linear_to_srgb(tr.clamp(0.0, 1.0) as f32),
            g: linear_to_srgb(tg.clamp(0.0, 1.0) as f32),
            b: linear_to_srgb(tb.clamp(0.0, 1.0) as f32),
            a: 1.0,
        }
    };

    let meets_contrast =
        |fg: Rgba| contrast_ratio_between(bg_luminance, relative_luminance(fg)) >= 4.5;

    let candidate = build(text_c);
    let result = if meets_contrast(candidate) {
        candidate
    } else {
        let mut lo = 0.0_f64;
        let mut hi = text_c;
        for _ in 0..16 {
            let mid = f64::midpoint(lo, hi);
            if meets_contrast(build(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let best = build(lo);
        if meets_contrast(best) {
            best
        } else if bg_luminance > 0.18 {
            Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            }
        } else {
            Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            }
        }
    };
    Hsla::from(result)
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(channel: f32) -> f32 {
    if channel <= 0.0031308 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

fn linear_rgb_to_oklab(red: f64, green: f64, blue: f64) -> (f64, f64, f64) {
    let cone_l = (0.4122214708 * red + 0.5363325363 * green + 0.0514459929 * blue).cbrt();
    let cone_m = (0.2119034982 * red + 0.6806995451 * green + 0.1073969566 * blue).cbrt();
    let cone_s = (0.0883024619 * red + 0.2817188376 * green + 0.6299787005 * blue).cbrt();
    (
        0.2104542553 * cone_l + 0.7936177850 * cone_m - 0.0040720468 * cone_s,
        1.9779984951 * cone_l - 2.4285922050 * cone_m + 0.4505937099 * cone_s,
        0.0259040371 * cone_l + 0.7827717662 * cone_m - 0.8086757660 * cone_s,
    )
}

fn oklab_to_linear_rgb(lightness: f64, axis_a: f64, axis_b: f64) -> (f64, f64, f64) {
    let cone_l = lightness + 0.3963377774 * axis_a + 0.2158037573 * axis_b;
    let cone_m = lightness - 0.1055613458 * axis_a - 0.0638541728 * axis_b;
    let cone_s = lightness - 0.0894841775 * axis_a - 1.2914855480 * axis_b;
    let l3 = cone_l * cone_l * cone_l;
    let m3 = cone_m * cone_m * cone_m;
    let s3 = cone_s * cone_s * cone_s;
    (
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    )
}

fn relative_luminance(color: Rgba) -> f32 {
    0.2126 * srgb_to_linear(color.r)
        + 0.7152 * srgb_to_linear(color.g)
        + 0.0722 * srgb_to_linear(color.b)
}

fn contrast_ratio_between(luminance_a: f32, luminance_b: f32) -> f32 {
    let (lighter, darker) = if luminance_a > luminance_b {
        (luminance_a, luminance_b)
    } else {
        (luminance_b, luminance_a)
    };
    (lighter + 0.05) / (darker + 0.05)
}
