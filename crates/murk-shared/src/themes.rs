//! The colours of the themes, and arithmetic on colours.

use serde::{Serialize, Serializer};
use std::fmt;

/// A colour as 0xRRGGBB. Shown and serialized as `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    /// Reads `#rrggbb`.
    pub fn parse(s: &str) -> Option<Color> {
        let hex = s.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok().map(Color)
    }

    /// Red, green and blue.
    pub fn rgb(self) -> [u8; 3] {
        [(self.0 >> 16) as u8, (self.0 >> 8) as u8, self.0 as u8]
    }

    /// Relative luminance as WCAG 2 defines it, 0 to 1.
    fn luminance(self) -> f64 {
        let [r, g, b] = self.rgb().map(|c| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// Hue in degrees, saturation and lightness 0 to 1.
    pub(crate) fn hsl(self) -> (f64, f64, f64) {
        let [r, g, b] = self.rgb().map(|c| c as f64 / 255.0);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let (l, d) = ((max + min) / 2.0, max - min);
        if d == 0.0 {
            return (0.0, 0.0, l);
        }
        let s = d / (1.0 - (2.0 * l - 1.0).abs());
        let h = if max == r {
            (g - b) / d
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        ((h * 60.0).rem_euclid(360.0), s, l)
    }

    pub(crate) fn from_hsl(h: f64, s: f64, l: f64) -> Color {
        let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
        let a = s * l.min(1.0 - l);
        let part = |n: f64| {
            let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
            let c = l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
            (c * 255.0).round() as u32
        };
        Color(part(0.0) << 16 | part(8.0) << 8 | part(4.0))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:06x}", self.0 & 0xff_ffff)
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// How well one colour can be read on the other: the WCAG 2 contrast ratio, 1 to 21.
pub fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (a.luminance(), b.luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Theme {
    /// What the settings and `/theme` call it.
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    /// The window.
    pub bg: Color,
    /// Areas beside the conversation.
    pub panel: Color,
    /// Cards and the message box.
    pub raised: Color,
    pub hover: Color,
    /// Hairlines.
    pub line: Color,
    pub text: Color,
    /// Secondary text.
    pub sub: Color,
    /// Timestamps and hints.
    pub faint: Color,
    pub accent: Color,
    /// The other end of a gradient that starts with `accent`.
    pub accent2: Color,
    /// Mentions.
    pub hl: Color,
    pub ok: Color,
    pub warn: Color,
    pub bad: Color,
    /// The glow behind everything.
    pub fog: [Color; 3],
    /// All text is monospace.
    pub mono: bool,
}

/// Every theme, in the order to offer them. The first is the default.
pub fn themes() -> &'static [Theme] {
    &THEMES
}

/// The theme called `id`, or the default one when there is none.
pub fn theme(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

static THEMES: [Theme; 7] = [
    Theme {
        id: "murk",
        name: "Murk",
        dark: true,
        bg: Color(0x0b0d14),
        panel: Color(0x10131d),
        raised: Color(0x171b28),
        hover: Color(0x1c2131),
        line: Color(0x232839),
        text: Color(0xe7e9f3),
        sub: Color(0x9aa0b8),
        faint: Color(0x5c6280),
        accent: Color(0x5eead4),
        accent2: Color(0xa78bfa),
        hl: Color(0xfbbf24),
        ok: Color(0x4ade80),
        warn: Color(0xfbbf24),
        bad: Color(0xfb7185),
        fog: [Color(0x5eead4), Color(0xa78bfa), Color(0x38bdf8)],
        mono: false,
    },
    Theme {
        id: "aurora",
        name: "Aurora",
        dark: true,
        bg: Color(0x07120f),
        panel: Color(0x0b1915),
        raised: Color(0x10221d),
        hover: Color(0x152b25),
        line: Color(0x1c352e),
        text: Color(0xe3f5ee),
        sub: Color(0x93b8aa),
        faint: Color(0x557a6c),
        accent: Color(0x34d399),
        accent2: Color(0xf472b6),
        hl: Color(0xfde047),
        ok: Color(0x34d399),
        warn: Color(0xfde047),
        bad: Color(0xfb7185),
        fog: [Color(0x34d399), Color(0xf472b6), Color(0x22d3ee)],
        mono: false,
    },
    Theme {
        id: "ember",
        name: "Ember",
        dark: true,
        bg: Color(0x120d0b),
        panel: Color(0x18110e),
        raised: Color(0x211814),
        hover: Color(0x2a1f1a),
        line: Color(0x33261f),
        text: Color(0xf5ebe4),
        sub: Color(0xbfa597),
        faint: Color(0x7d665a),
        accent: Color(0xfb923c),
        accent2: Color(0xf43f5e),
        hl: Color(0xfacc15),
        ok: Color(0xa3e635),
        warn: Color(0xfacc15),
        bad: Color(0xf43f5e),
        fog: [Color(0xfb923c), Color(0xf43f5e), Color(0xfacc15)],
        mono: false,
    },
    Theme {
        id: "synthwave",
        name: "Synthwave",
        dark: true,
        bg: Color(0x0f0a1f),
        panel: Color(0x150d2b),
        raised: Color(0x1d1238),
        hover: Color(0x241645),
        line: Color(0x2e1d55),
        text: Color(0xf3e8ff),
        sub: Color(0xb9a3d9),
        faint: Color(0x7a64a0),
        accent: Color(0x22d3ee),
        accent2: Color(0xf472b6),
        hl: Color(0xfde047),
        ok: Color(0x4ade80),
        warn: Color(0xfde047),
        bad: Color(0xfb7185),
        fog: [Color(0xf472b6), Color(0x22d3ee), Color(0x8b5cf6)],
        mono: false,
    },
    Theme {
        id: "mocha",
        name: "Mocha",
        dark: true,
        bg: Color(0x1e1e2e),
        panel: Color(0x181825),
        raised: Color(0x252537),
        hover: Color(0x2c2c40),
        line: Color(0x313244),
        text: Color(0xcdd6f4),
        sub: Color(0xa6adc8),
        faint: Color(0x6c7086),
        accent: Color(0xcba6f7),
        accent2: Color(0x89b4fa),
        hl: Color(0xf9e2af),
        ok: Color(0xa6e3a1),
        warn: Color(0xf9e2af),
        bad: Color(0xf38ba8),
        fog: [Color(0xcba6f7), Color(0x89b4fa), Color(0xf5c2e7)],
        mono: false,
    },
    Theme {
        id: "phosphor",
        name: "Phosphor",
        dark: true,
        bg: Color(0x030703),
        panel: Color(0x050b05),
        raised: Color(0x081208),
        hover: Color(0x0b190b),
        line: Color(0x0f240f),
        text: Color(0x7dff9b),
        sub: Color(0x4fbf68),
        faint: Color(0x2d7a3f),
        accent: Color(0x7dff9b),
        accent2: Color(0xc6ff7d),
        hl: Color(0xffd37d),
        ok: Color(0x7dff9b),
        warn: Color(0xffd37d),
        bad: Color(0xff7d7d),
        fog: [Color(0x7dff9b), Color(0x2dff6e), Color(0xc6ff7d)],
        mono: true,
    },
    Theme {
        id: "paper",
        name: "Paper",
        dark: false,
        bg: Color(0xf6f3ec),
        panel: Color(0xefebe2),
        raised: Color(0xfffdf8),
        hover: Color(0xe8e3d7),
        line: Color(0xddd6c8),
        text: Color(0x26231d),
        sub: Color(0x5f584b),
        faint: Color(0x9a917f),
        accent: Color(0x0f766e),
        accent2: Color(0x7c3aed),
        hl: Color(0xb45309),
        ok: Color(0x15803d),
        warn: Color(0xb45309),
        bad: Color(0xbe123c),
        fog: [Color(0x99f6e4), Color(0xddd6fe), Color(0xfde68a)],
        mono: false,
    },
];
