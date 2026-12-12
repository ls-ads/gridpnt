//! Colours and themes. (LOOK-001..LOOK-005, D-006)
//!
//! Catppuccin Mocha is the built-in default. No background colour is ever
//! painted except for highlights and badges, so a transparent terminal stays
//! transparent.
//!
//! Appearance is configured in one small file (`colors.ini` in gridpnt's
//! config directory): a built-in `theme = ...` name and/or `#RRGGBB` overrides
//! for individual slots. Degrades automatically to 256-colour terminals and
//! respects `NO_COLOR`.

use ratatui::style::{Color, Modifier, Style};

use crate::config;

/// How much colour the terminal supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDepth {
    TrueColor,
    Indexed256,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub text: Color,
    pub subtext: Color,
    pub overlay: Color,
    pub surface2: Color,
    pub surface0: Color,
    pub crust: Color,
    pub mauve: Color,
    pub red: Color,
    pub peach: Color,
    pub green: Color,
    pub teal: Color,
    pub blue: Color,
    /// True when `NO_COLOR` or `TERM=dumb` disables colours; highlights and
    /// badges fall back to reverse video / underline so they stay legible.
    pub no_color: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self::catppuccin_mocha()
    }
}

pub const BUILTIN_NAMES: &[&str] = &[
    "catppuccin-mocha",
    "catppuccin-macchiato",
    "catppuccin-frappe",
    "catppuccin-latte",
    "tokyo-night",
    "gruvbox-dark",
    "nord",
    "rose-pine",
];

impl Theme {
    pub const fn catppuccin_mocha() -> Self {
        Theme {
            text: Color::Rgb(0xcd, 0xd6, 0xf4),
            subtext: Color::Rgb(0xa6, 0xad, 0xc8),
            overlay: Color::Rgb(0x6c, 0x70, 0x86),
            surface2: Color::Rgb(0x58, 0x5b, 0x70),
            surface0: Color::Rgb(0x31, 0x32, 0x44),
            crust: Color::Rgb(0x11, 0x11, 0x1b),
            mauve: Color::Rgb(0xcb, 0xa6, 0xf7),
            red: Color::Rgb(0xf3, 0x8b, 0xa8),
            peach: Color::Rgb(0xfa, 0xb3, 0x87),
            green: Color::Rgb(0xa6, 0xe3, 0xa1),
            teal: Color::Rgb(0x94, 0xe2, 0xd5),
            blue: Color::Rgb(0x89, 0xb4, 0xfa),
            no_color: false,
        }
    }

    pub const fn catppuccin_macchiato() -> Self {
        Theme {
            text: Color::Rgb(0xca, 0xd3, 0xf5),
            subtext: Color::Rgb(0xa5, 0xad, 0xcb),
            overlay: Color::Rgb(0x6e, 0x73, 0x8d),
            surface2: Color::Rgb(0x5b, 0x60, 0x78),
            surface0: Color::Rgb(0x36, 0x3a, 0x4f),
            crust: Color::Rgb(0x18, 0x19, 0x26),
            mauve: Color::Rgb(0xc6, 0xa0, 0xf6),
            red: Color::Rgb(0xed, 0x87, 0x96),
            peach: Color::Rgb(0xf5, 0xa9, 0x7f),
            green: Color::Rgb(0xa6, 0xda, 0x95),
            teal: Color::Rgb(0x8b, 0xd5, 0xca),
            blue: Color::Rgb(0x8a, 0xad, 0xf4),
            no_color: false,
        }
    }

    pub const fn catppuccin_frappe() -> Self {
        Theme {
            text: Color::Rgb(0xc6, 0xd0, 0xf5),
            subtext: Color::Rgb(0xa5, 0xad, 0xce),
            overlay: Color::Rgb(0x73, 0x79, 0x94),
            surface2: Color::Rgb(0x62, 0x68, 0x80),
            surface0: Color::Rgb(0x41, 0x45, 0x59),
            crust: Color::Rgb(0x23, 0x26, 0x34),
            mauve: Color::Rgb(0xca, 0x9e, 0xe6),
            red: Color::Rgb(0xe7, 0x82, 0x84),
            peach: Color::Rgb(0xef, 0x9f, 0x76),
            green: Color::Rgb(0xa6, 0xd1, 0x89),
            teal: Color::Rgb(0x81, 0xc8, 0xbe),
            blue: Color::Rgb(0x8c, 0xaa, 0xee),
            no_color: false,
        }
    }

    pub const fn catppuccin_latte() -> Self {
        Theme {
            text: Color::Rgb(0x4c, 0x4f, 0x69),
            subtext: Color::Rgb(0x6c, 0x6f, 0x85),
            overlay: Color::Rgb(0x9c, 0xa0, 0xb0),
            surface2: Color::Rgb(0xac, 0xb0, 0xbe),
            surface0: Color::Rgb(0xcc, 0xd0, 0xda),
            crust: Color::Rgb(0xdc, 0xe0, 0xe8),
            mauve: Color::Rgb(0x88, 0x39, 0xef),
            red: Color::Rgb(0xd2, 0x0f, 0x39),
            peach: Color::Rgb(0xfe, 0x64, 0x0b),
            green: Color::Rgb(0x40, 0xa0, 0x2b),
            teal: Color::Rgb(0x17, 0x92, 0x99),
            blue: Color::Rgb(0x1e, 0x66, 0xf5),
            no_color: false,
        }
    }

    pub const fn tokyo_night() -> Self {
        Theme {
            text: Color::Rgb(0xc0, 0xca, 0xf5),
            subtext: Color::Rgb(0xa9, 0xb1, 0xd6),
            overlay: Color::Rgb(0x56, 0x5f, 0x89),
            surface2: Color::Rgb(0x41, 0x48, 0x68),
            surface0: Color::Rgb(0x29, 0x2e, 0x42),
            crust: Color::Rgb(0x15, 0x16, 0x1e),
            mauve: Color::Rgb(0xbb, 0x9a, 0xf7),
            red: Color::Rgb(0xf7, 0x76, 0x8e),
            peach: Color::Rgb(0xff, 0x9e, 0x64),
            green: Color::Rgb(0x9e, 0xce, 0x6a),
            teal: Color::Rgb(0x73, 0xda, 0xca),
            blue: Color::Rgb(0x7a, 0xa2, 0xf7),
            no_color: false,
        }
    }

    pub const fn gruvbox_dark() -> Self {
        Theme {
            text: Color::Rgb(0xeb, 0xdb, 0xb2),
            subtext: Color::Rgb(0xbd, 0xae, 0x93),
            overlay: Color::Rgb(0x92, 0x83, 0x74),
            surface2: Color::Rgb(0x66, 0x5c, 0x54),
            surface0: Color::Rgb(0x3c, 0x38, 0x36),
            crust: Color::Rgb(0x1d, 0x20, 0x21),
            mauve: Color::Rgb(0xd3, 0x86, 0x9b),
            red: Color::Rgb(0xfb, 0x49, 0x34),
            peach: Color::Rgb(0xfe, 0x80, 0x19),
            green: Color::Rgb(0xb8, 0xbb, 0x26),
            teal: Color::Rgb(0x8e, 0xc0, 0x7c),
            blue: Color::Rgb(0x83, 0xa5, 0x98),
            no_color: false,
        }
    }

    pub const fn nord() -> Self {
        Theme {
            text: Color::Rgb(0xec, 0xef, 0xf4),
            subtext: Color::Rgb(0xd8, 0xde, 0xe9),
            overlay: Color::Rgb(0x61, 0x6e, 0x88),
            surface2: Color::Rgb(0x4c, 0x56, 0x6a),
            surface0: Color::Rgb(0x3b, 0x42, 0x52),
            crust: Color::Rgb(0x2e, 0x34, 0x40),
            mauve: Color::Rgb(0xb4, 0x8e, 0xad),
            red: Color::Rgb(0xbf, 0x61, 0x6a),
            peach: Color::Rgb(0xd0, 0x87, 0x70),
            green: Color::Rgb(0xa3, 0xbe, 0x8c),
            teal: Color::Rgb(0x8f, 0xbc, 0xbb),
            blue: Color::Rgb(0x81, 0xa1, 0xc1),
            no_color: false,
        }
    }

    pub const fn rose_pine() -> Self {
        Theme {
            text: Color::Rgb(0xe0, 0xde, 0xf4),
            subtext: Color::Rgb(0x90, 0x8c, 0xaa),
            overlay: Color::Rgb(0x6e, 0x6a, 0x86),
            surface2: Color::Rgb(0x52, 0x4f, 0x67),
            surface0: Color::Rgb(0x26, 0x23, 0x3a),
            crust: Color::Rgb(0x19, 0x17, 0x24),
            mauve: Color::Rgb(0xc4, 0xa7, 0xe7),
            red: Color::Rgb(0xeb, 0x6f, 0x92),
            peach: Color::Rgb(0xf6, 0xc1, 0x77),
            green: Color::Rgb(0x9c, 0xcf, 0xd8),
            teal: Color::Rgb(0x31, 0x74, 0x8f),
            blue: Color::Rgb(0xeb, 0xbc, 0xba),
            no_color: false,
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "catppuccin-mocha" | "mocha" => Some(Self::catppuccin_mocha()),
            "catppuccin-macchiato" | "macchiato" => Some(Self::catppuccin_macchiato()),
            "catppuccin-frappe" | "frappe" => Some(Self::catppuccin_frappe()),
            "catppuccin-latte" | "latte" => Some(Self::catppuccin_latte()),
            "tokyo-night" | "tokyonight" => Some(Self::tokyo_night()),
            "gruvbox-dark" | "gruvbox" => Some(Self::gruvbox_dark()),
            "nord" => Some(Self::nord()),
            "rose-pine" | "rosepine" => Some(Self::rose_pine()),
            _ => None,
        }
    }

    /// Adapt every colour in this theme to `depth`.
    pub fn for_depth(self, depth: ColorDepth) -> Self {
        match depth {
            ColorDepth::TrueColor => self,
            ColorDepth::Indexed256 => Theme {
                text: to_256(self.text),
                subtext: to_256(self.subtext),
                overlay: to_256(self.overlay),
                surface2: to_256(self.surface2),
                surface0: to_256(self.surface0),
                crust: to_256(self.crust),
                mauve: to_256(self.mauve),
                red: to_256(self.red),
                peach: to_256(self.peach),
                green: to_256(self.green),
                teal: to_256(self.teal),
                blue: to_256(self.blue),
                no_color: false,
            },
            ColorDepth::None => Theme {
                text: Color::Reset,
                subtext: Color::Reset,
                overlay: Color::Reset,
                surface2: Color::Reset,
                surface0: Color::Reset,
                crust: Color::Reset,
                mauve: Color::Reset,
                red: Color::Reset,
                peach: Color::Reset,
                green: Color::Reset,
                teal: Color::Reset,
                blue: Color::Reset,
                no_color: true,
            },
        }
    }

    /// Style for a solid status-line badge (`READ-ONLY`, `PROD`, `TRUNCATED`).
    pub fn badge(&self, bg: Color) -> Style {
        if self.no_color {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new().fg(self.crust).bg(bg).add_modifier(Modifier::BOLD)
        }
    }

    /// Style for the focused/unfocused cursor highlight (catalog row or grid cell).
    pub fn cursor_style(&self, focused: bool) -> Style {
        if self.no_color {
            if focused {
                Style::new().add_modifier(Modifier::REVERSED)
            } else {
                Style::new().add_modifier(Modifier::UNDERLINED)
            }
        } else {
            Style::new().bg(if focused { self.surface2 } else { self.surface0 })
        }
    }

    /// Subtle highlight for the active grid row behind the cursor cell.
    pub fn row_style(&self) -> Style {
        if self.no_color {
            Style::new()
        } else {
            Style::new().bg(self.surface0)
        }
    }
}

/// Load `colors.ini` from gridpnt's config directory (if present) and adapt
/// colours to the current terminal's capabilities (`NO_COLOR`, 256-colour, or
/// 24-bit truecolour). A file gridpnt cannot use gives the default theme and
/// says what is wrong, for the footer: the person is told, not kept from
/// their work (IFACE-036).
pub fn load() -> (Theme, Option<String>) {
    let var = |name: &str| std::env::var(name).ok();
    load_from(config::config_dir().as_deref(), &var)
}

/// `load`, with the config directory and the environment passed in, so a
/// test can start from an empty directory without touching the process's
/// own environment.
fn load_from(dir: Option<&std::path::Path>, var: &dyn Fn(&str) -> Option<String>) -> (Theme, Option<String>) {
    let path = dir.map(|dir| dir.join("colors.ini"));
    let (base, problem) = match path.as_deref().map(read_colors) {
        Some(Ok(theme)) => (theme, None),
        Some(Err((theme, problem))) => (theme, Some(problem)),
        None => (Theme::default(), None),
    };
    (base.for_depth(detect_depth(var)), problem)
}

/// The theme the file at `path` sets; the default when there is none. On a
/// problem, the default and what the problem is.
fn read_colors(path: &std::path::Path) -> Result<Theme, (Theme, String)> {
    let fallback = |problem: String| (Theme::default(), format!("{problem}; using the default colours"));
    match std::fs::read_to_string(path) {
        Ok(text) => parse_colors(&text).map_err(|e| fallback(format!("{}: {e}", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Theme::default()),
        Err(err) => Err(fallback(format!("cannot read {}: {err}", path.display()))),
    }
}

/// Parse `colors.ini` content. Accepts both bare `key = value` lines and lines
/// under a `[colors]` section header. Only `;` starts an inline comment, so
/// `#RRGGBB` values are never clipped.
pub fn parse_colors(text: &str) -> Result<Theme, String> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.split(" ;").next().unwrap_or(value).trim();
            entries.push((key.trim().to_ascii_lowercase(), value.to_string()));
        }
    }

    let mut theme = Theme::default();

    // First pass: apply `theme = <name>` if present, so per-slot overrides layer on top.
    for (key, value) in &entries {
        if key == "theme" && !value.is_empty() {
            theme = Theme::by_name(value).ok_or_else(|| {
                format!(
                    "unknown theme `{value}` (built-in themes: {})",
                    BUILTIN_NAMES.join(", ")
                )
            })?;
        }
    }

    // Second pass: apply `#RRGGBB` slot overrides.
    for (key, value) in &entries {
        if key == "theme" || value.is_empty() {
            continue;
        }
        let colour = parse_hex(value).ok_or_else(|| format!("invalid colour `{value}` for `{key}` (use #RRGGBB)"))?;
        match key.as_str() {
            "text" => theme.text = colour,
            "subtext" => theme.subtext = colour,
            "overlay" => theme.overlay = colour,
            "surface2" => theme.surface2 = colour,
            "surface0" => theme.surface0 = colour,
            "crust" => theme.crust = colour,
            "mauve" | "accent" => theme.mauve = colour,
            "red" => theme.red = colour,
            "peach" => theme.peach = colour,
            "green" => theme.green = colour,
            "teal" => theme.teal = colour,
            "blue" => theme.blue = colour,
            _ => return Err(format!("unknown colour key `{key}`")),
        }
    }
    Ok(theme)
}

pub fn parse_hex(text: &str) -> Option<Color> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

/// Detect terminal colour capability from environment variables.
pub fn detect_depth(var: &dyn Fn(&str) -> Option<String>) -> ColorDepth {
    // Per https://no-color.org: any non-empty NO_COLOR disables colour.
    if var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return ColorDepth::None;
    }
    let term = var("TERM").unwrap_or_default().to_ascii_lowercase();
    if term == "dumb" {
        return ColorDepth::None;
    }
    let colorterm = var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        return ColorDepth::TrueColor;
    }
    if var("WT_SESSION").is_some_and(|v| !v.is_empty()) || term.ends_with("-direct") {
        return ColorDepth::TrueColor;
    }
    if term.contains("256color") {
        return ColorDepth::Indexed256;
    }
    if cfg!(windows) {
        ColorDepth::TrueColor
    } else {
        ColorDepth::Indexed256
    }
}

/// Map an RGB colour to the nearest entry in the standard xterm 256-colour
/// palette (the 6x6x6 colour cube 16..=231 and the 24-step grayscale ramp 232..=255).
pub fn to_256(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

    let mut best_index = 16u8;
    let mut best_dist = u32::MAX;

    for ri in 0..6u8 {
        for gi in 0..6u8 {
            for bi in 0..6u8 {
                let d = dist_sq(r, g, b, LEVELS[ri as usize], LEVELS[gi as usize], LEVELS[bi as usize]);
                if d < best_dist {
                    best_dist = d;
                    best_index = 16 + 36 * ri + 6 * gi + bi;
                }
            }
        }
    }
    for step in 0..24u8 {
        let gray = 8 + 10 * step;
        let d = dist_sq(r, g, b, gray, gray, gray);
        if d < best_dist {
            best_dist = d;
            best_index = 232 + step;
        }
    }
    Color::Indexed(best_index)
}

fn dist_sq(r1: u8, g1: u8, b1: u8, r2: u8, g2: u8, b2: u8) -> u32 {
    let dr = i32::from(r1) - i32::from(r2);
    let dg = i32::from(g1) - i32::from(g2);
    let db = i32::from(b1) - i32::from(b2);
    (dr * dr + dg * dg + db * db) as u32
}

#[cfg(test)]
mod tests {

    /// A colors.ini gridpnt cannot use gives the default theme and says
    /// what is wrong and that the default is used (IFACE-036).
    #[test]
    fn a_bad_colors_file_falls_back_to_the_default_and_says_so() {
        let dir = std::env::temp_dir().join(format!("gridpnt-colors-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("colors.ini");
        std::fs::write(&file, "sparkle = #ffffff\n").unwrap();
        let (theme, problem) = read_colors(&file).unwrap_err();
        assert_eq!(theme, Theme::default());
        assert!(
            problem.contains("sparkle") && problem.ends_with("using the default colours"),
            "{problem}"
        );
        assert_eq!(read_colors(&dir.join("absent.ini")).unwrap(), Theme::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    /// The default theme is Catppuccin Mocha, checked against the palette's
    /// published hex values rather than against our own constructor (LOOK-001).
    #[test]
    fn the_default_theme_is_catppuccin_mocha() {
        let mocha = |hex: &str| parse_hex(hex).unwrap();
        let theme = Theme::default();
        assert_eq!(theme.text, mocha("#cdd6f4"));
        assert_eq!(theme.subtext, mocha("#a6adc8")); // Subtext 0
        assert_eq!(theme.overlay, mocha("#6c7086")); // Overlay 0
        assert_eq!(theme.surface2, mocha("#585b70"));
        assert_eq!(theme.surface0, mocha("#313244"));
        assert_eq!(theme.crust, mocha("#11111b"));
        assert_eq!(theme.mauve, mocha("#cba6f7"));
        assert_eq!(theme.red, mocha("#f38ba8"));
        assert_eq!(theme.peach, mocha("#fab387"));
        assert_eq!(theme.green, mocha("#a6e3a1"));
        assert_eq!(theme.teal, mocha("#94e2d5"));
        assert_eq!(theme.blue, mocha("#89b4fa"));
        assert!(!theme.no_color);
        // No slot holds Mocha's base (#1e1e2e): the background is the
        // terminal's own (LOOK-003).
        let base = mocha("#1e1e2e");
        let slots = [
            theme.text,
            theme.subtext,
            theme.overlay,
            theme.surface2,
            theme.surface0,
            theme.crust,
            theme.mauve,
            theme.red,
            theme.peach,
            theme.green,
            theme.teal,
            theme.blue,
        ];
        assert!(!slots.contains(&base));
        assert_eq!(Theme::by_name("catppuccin-mocha"), Some(theme));
    }

    /// A fresh start, with no colors.ini in the config directory, gets the
    /// Mocha theme, unchanged on a truecolour terminal (LOOK-001).
    #[test]
    fn a_fresh_start_without_a_colors_file_uses_mocha() {
        let dir = std::env::temp_dir().join(format!("gridpnt-fresh-colors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let truecolor = |name: &str| (name == "COLORTERM").then(|| "truecolor".to_string());
        let (theme, problem) = load_from(Some(&dir), &truecolor);
        assert_eq!(theme, Theme::catppuccin_mocha());
        assert_eq!(problem, None);
        // With no config directory at all, the same.
        assert_eq!(load_from(None, &truecolor), (Theme::catppuccin_mocha(), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn built_in_themes_and_overrides_parse() {
        for name in BUILTIN_NAMES {
            assert!(Theme::by_name(name).is_some(), "missing {name}");
        }
        let custom = parse_colors("theme = nord\naccent = #112233\nred = #ff0000").unwrap();
        assert_eq!(custom.mauve, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(custom.red, Color::Rgb(0xff, 0x00, 0x00));
        assert_eq!(custom.text, Theme::nord().text);

        assert!(parse_colors("theme = nope").is_err());
        assert!(parse_colors("red = not-hex").is_err());
        assert!(parse_colors("bogus = #112233").is_err());
    }

    #[test]
    fn color_depth_respects_no_color_truecolor_and_256() {
        let env = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            move |name: &str| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
        };
        assert_eq!(
            detect_depth(&env(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])),
            ColorDepth::None
        );
        assert_eq!(detect_depth(&env(&[("TERM", "dumb")])), ColorDepth::None);
        assert_eq!(
            detect_depth(&env(&[("COLORTERM", "truecolor"), ("TERM", "xterm-256color")])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            detect_depth(&env(&[("TERM", "xterm-256color")])),
            ColorDepth::Indexed256
        );
        assert_eq!(detect_depth(&env(&[("WT_SESSION", "abc")])), ColorDepth::TrueColor);
    }

    #[test]
    fn degradation_converts_to_indexed_or_reset() {
        let indexed = Theme::default().for_depth(ColorDepth::Indexed256);
        assert!(matches!(indexed.mauve, Color::Indexed(_)));
        assert!(!indexed.no_color);

        let plain = Theme::default().for_depth(ColorDepth::None);
        assert_eq!(plain.mauve, Color::Reset);
        assert!(plain.no_color);
        assert!(plain.badge(plain.green).add_modifier.contains(Modifier::REVERSED));
    }
}
