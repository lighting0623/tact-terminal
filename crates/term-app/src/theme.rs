use gpui::{BoxShadow, Hsla, point, px, rgb, rgba};
use serde::{Deserialize, Serialize};
use term_completer::CompletionKind;
use term_core::TermColor;
use term_editor::{TokenKind, VimMode};

/// Optional fine-tuned UI surface overrides so each flagship built-in theme uses
/// its author's authentic Crust / Mantle / Base / Surface / Overlay elevation steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSurfaceOverride {
    pub overview_bg: u32,
    pub tabbar_bg: u32,
    pub active_tab_bg: u32,
    pub sidebar_bg: u32,
    pub surface_elevated: u32,
    pub popup_bg: u32,
    pub border_subtle: u32,
    pub border_strong: u32,
    pub text_command: u32,
}

/// A theme, built in or imported from an `.itermcolors`, `.json`, `.yaml` or `.toml` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub family: String,
    pub is_light: bool,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub source: String,
    pub bg: u32,
    pub fg: u32,
    pub cursor: u32,
    pub selection: u32,
    pub accent: u32,
    pub ansi_16: [u32; 16],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surfaces: Option<ThemeSurfaceOverride>,
}

/// The themes that come with the app: ten families, each with a dark and a light one.
pub fn builtin_theme_specs() -> Vec<ThemeSpec> {
    vec![
        // 1. Solarized
        ThemeSpec {
            id: "solarized_dark".into(),
            name: "Solarized Dark".into(),
            family: "Solarized".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x002b36,
            fg: 0xa6b7b7,
            cursor: 0xa6b7b7,
            selection: 0x073642,
            accent: 0x268bd2,
            ansi_16: [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x586e75, 0xcb4b16, 0x859900, 0xb58900, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x001b22,
                tabbar_bg: 0x00212a,
                active_tab_bg: 0x0a3d4a,
                sidebar_bg: 0x00232d,
                surface_elevated: 0x073642,
                popup_bg: 0x083845,
                border_subtle: 0x0f3f4c,
                border_strong: 0x205463,
                text_command: 0xdee8e7,
            }),
        },
        ThemeSpec {
            id: "solarized_light".into(),
            name: "Solarized Light".into(),
            family: "Solarized".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xfdf6e3,
            fg: 0x586e75,
            cursor: 0x657b83,
            selection: 0xdce7e3,
            accent: 0x268bd2,
            ansi_16: [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0x657b83,
                0x586e75, 0xcb4b16, 0x586e75, 0x657b83, 0x268bd2, 0x6c71c4, 0x2aa198, 0x073642,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xebe4d0,
                tabbar_bg: 0xf1ead6,
                active_tab_bg: 0xfffdf8,
                sidebar_bg: 0xf5eedb,
                surface_elevated: 0xf0e8d3,
                popup_bg: 0xfffef9,
                border_subtle: 0xe6dec9,
                border_strong: 0xd1c8b0,
                text_command: 0x1e353d,
            }),
        },
        // 2. Catppuccin
        ThemeSpec {
            id: "catppuccin_mocha".into(),
            name: "Catppuccin Mocha".into(),
            family: "Catppuccin".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x1e1e2e,
            fg: 0xcdd6f4,
            cursor: 0xf5e0dc,
            selection: 0x3b3d59,
            accent: 0x89b4fa,
            ansi_16: [
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x11111b,
                tabbar_bg: 0x14141f,
                active_tab_bg: 0x2c2d42,
                sidebar_bg: 0x181825,
                surface_elevated: 0x26273a,
                popup_bg: 0x242538,
                border_subtle: 0x313244,
                border_strong: 0x45475a,
                text_command: 0xe8eeff,
            }),
        },
        ThemeSpec {
            id: "catppuccin_latte".into(),
            name: "Catppuccin Latte".into(),
            family: "Catppuccin".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xeff1f5,
            fg: 0x4c4f69,
            cursor: 0xdc8a78,
            selection: 0xcbd9f7,
            accent: 0x1e66f5,
            ansi_16: [
                0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0x8c8fa1,
                0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0x8839ef, 0x179299, 0x4c4f69,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xe6e9f0,
                tabbar_bg: 0xe1e5ee,
                active_tab_bg: 0xffffff,
                sidebar_bg: 0xe6e9ef,
                surface_elevated: 0xe0e4ed,
                popup_bg: 0xffffff,
                border_subtle: 0xd4d9e4,
                border_strong: 0xbcc2d1,
                text_command: 0x2b2e42,
            }),
        },
        // 3. Gruvbox
        ThemeSpec {
            id: "gruvbox_dark".into(),
            name: "Gruvbox Dark".into(),
            family: "Gruvbox".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x282828,
            fg: 0xebdbb2,
            cursor: 0xebdbb2,
            selection: 0x504945,
            accent: 0xd79921,
            ansi_16: [
                0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
                0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x181a1b,
                tabbar_bg: 0x1d2021,
                active_tab_bg: 0x3c3836,
                sidebar_bg: 0x222222,
                surface_elevated: 0x32302f,
                popup_bg: 0x32302f,
                border_subtle: 0x3c3836,
                border_strong: 0x504945,
                text_command: 0xfbf1c7,
            }),
        },
        ThemeSpec {
            id: "gruvbox_light".into(),
            name: "Gruvbox Light".into(),
            family: "Gruvbox".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xfbf1c7,
            fg: 0x3c3836,
            cursor: 0x3c3836,
            selection: 0xd5c4a1,
            accent: 0x076678,
            ansi_16: [
                0x3c3836, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
                0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x282828,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xe6dab0,
                tabbar_bg: 0xefe3ba,
                active_tab_bg: 0xfffbe8,
                sidebar_bg: 0xf2e5bc,
                surface_elevated: 0xebdbb2,
                popup_bg: 0xfffcef,
                border_subtle: 0xe2d2a8,
                border_strong: 0xcab88e,
                text_command: 0x282828,
            }),
        },
        // 4. Tokyo Night
        ThemeSpec {
            id: "tokyo_night".into(),
            name: "Tokyo Night".into(),
            family: "Tokyo Night".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x1a1b26,
            fg: 0xc0caf5,
            cursor: 0xc0caf5,
            selection: 0x2e3c64,
            accent: 0x7aa2f7,
            ansi_16: [
                0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x565f89, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x101119,
                tabbar_bg: 0x13141c,
                active_tab_bg: 0x262b42,
                sidebar_bg: 0x16161e,
                surface_elevated: 0x202437,
                popup_bg: 0x22263b,
                border_subtle: 0x292e42,
                border_strong: 0x3b4261,
                text_command: 0xe1e8ff,
            }),
        },
        ThemeSpec {
            id: "tokyo_night_day".into(),
            name: "Tokyo Night Day".into(),
            family: "Tokyo Night".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xe1e2e7,
            fg: 0x343b58,
            cursor: 0x3760bf,
            selection: 0xb7c1e3,
            accent: 0x2e7de9,
            ansi_16: [
                0x343b58, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x6172b0,
                0x848cb5, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x3760bf,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xd8dbe3,
                tabbar_bg: 0xd2d4dc,
                active_tab_bg: 0xf7f8fb,
                sidebar_bg: 0xd8d9e0,
                surface_elevated: 0xd1d3dc,
                popup_bg: 0xf8f9fc,
                border_subtle: 0xc6c8d3,
                border_strong: 0xadb1c2,
                text_command: 0x1f2540,
            }),
        },
        // 5. Rosé Pine
        ThemeSpec {
            id: "rose_pine".into(),
            name: "Rosé Pine".into(),
            family: "Rosé Pine".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x191724,
            fg: 0xe0def4,
            cursor: 0xebbcba,
            selection: 0x403d52,
            accent: 0xc4a7e7,
            ansi_16: [
                0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
                0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x110f19,
                tabbar_bg: 0x14121e,
                active_tab_bg: 0x29263e,
                sidebar_bg: 0x161420,
                surface_elevated: 0x211f31,
                popup_bg: 0x221f33,
                border_subtle: 0x2c2940,
                border_strong: 0x403d52,
                text_command: 0xf2f0ff,
            }),
        },
        ThemeSpec {
            id: "rose_pine_dawn".into(),
            name: "Rosé Pine Dawn".into(),
            family: "Rosé Pine".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xfaf4ed,
            fg: 0x575279,
            cursor: 0xd7827e,
            selection: 0xdfdad9,
            accent: 0x286983,
            ansi_16: [
                0x575279, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x797593,
                0x9893a5, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xeae0d5,
                tabbar_bg: 0xefe6dc,
                active_tab_bg: 0xfffcf8,
                sidebar_bg: 0xf4ece3,
                surface_elevated: 0xf2e9e1,
                popup_bg: 0xfffcf9,
                border_subtle: 0xe6dcd2,
                border_strong: 0xd3c6ba,
                text_command: 0x3b3759,
            }),
        },
        // 6. Kanagawa
        ThemeSpec {
            id: "kanagawa_wave".into(),
            name: "Kanagawa Wave".into(),
            family: "Kanagawa".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x1f1f28,
            fg: 0xdcd7ba,
            cursor: 0xc8c093,
            selection: 0x2d4f67,
            accent: 0x7e9cd8,
            ansi_16: [
                0x090618, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
                0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x13131a,
                tabbar_bg: 0x16161d,
                active_tab_bg: 0x2d2d3d,
                sidebar_bg: 0x191921,
                surface_elevated: 0x272734,
                popup_bg: 0x272736,
                border_subtle: 0x313140,
                border_strong: 0x454559,
                text_command: 0xeee9cd,
            }),
        },
        ThemeSpec {
            id: "kanagawa_lotus".into(),
            name: "Kanagawa Lotus".into(),
            family: "Kanagawa".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xf2ecbc,
            fg: 0x545464,
            cursor: 0x43436c,
            selection: 0xc9cbd1,
            accent: 0x4d699b,
            ansi_16: [
                0x1f1f28, 0xc84053, 0x6f894e, 0x77713f, 0x4d699b, 0xb35b79, 0x597b75, 0x545464,
                0x8a8980, 0xd7474b, 0x6e915f, 0x836f4a, 0x6693bf, 0x624c83, 0x5e857a, 0x43436c,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xded69f,
                tabbar_bg: 0xe6dfab,
                active_tab_bg: 0xfbf7dc,
                sidebar_bg: 0xebe4b1,
                surface_elevated: 0xe4dda8,
                popup_bg: 0xfcf9e3,
                border_subtle: 0xd9d19d,
                border_strong: 0xc2b982,
                text_command: 0x333348,
            }),
        },
        // 7. Everforest
        ThemeSpec {
            id: "everforest_dark".into(),
            name: "Everforest Dark".into(),
            family: "Everforest".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x2d353b,
            fg: 0xd3c6aa,
            cursor: 0xd3c6aa,
            selection: 0x475258,
            accent: 0xa7c080,
            ansi_16: [
                0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
                0x7a8478, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x1e2428,
                tabbar_bg: 0x232a2e,
                active_tab_bg: 0x3a464c,
                sidebar_bg: 0x272e33,
                surface_elevated: 0x343f44,
                popup_bg: 0x354046,
                border_subtle: 0x3d484d,
                border_strong: 0x4f585e,
                text_command: 0xebe0c7,
            }),
        },
        ThemeSpec {
            id: "everforest_light".into(),
            name: "Everforest Light".into(),
            family: "Everforest".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xfdf6e3,
            fg: 0x5c6a72,
            cursor: 0x5c6a72,
            selection: 0xdfe8cf,
            accent: 0x4c701b,
            ansi_16: [
                0x5c6a72, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0x829181,
                0x708089, 0xe66868, 0x768c00, 0xc78d00, 0x3a94c5, 0xc95aa6, 0x2d946c, 0x424e54,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xe9e4cf,
                tabbar_bg: 0xefebd4,
                active_tab_bg: 0xfffef8,
                sidebar_bg: 0xf4f0d9,
                surface_elevated: 0xeee9d2,
                popup_bg: 0xfffef8,
                border_subtle: 0xe2ddc5,
                border_strong: 0xcbc6ad,
                text_command: 0x36434a,
            }),
        },
        // 8. Flexoki
        ThemeSpec {
            id: "flexoki_dark".into(),
            name: "Flexoki Dark".into(),
            family: "Flexoki".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x100f0f,
            fg: 0xcecdc3,
            cursor: 0xcecdc3,
            selection: 0x282726,
            accent: 0x4385be,
            ansi_16: [
                0x1c1b1a, 0xaf3029, 0x66800b, 0xad8301, 0x205ea6, 0xa02f6f, 0x24837b, 0x878580,
                0x575653, 0xd14d41, 0x879a39, 0xd0a215, 0x4385be, 0xce5d97, 0x3aa99f, 0xcecdc3,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x080808,
                tabbar_bg: 0x0b0a0a,
                active_tab_bg: 0x222120,
                sidebar_bg: 0x141313,
                surface_elevated: 0x1c1b1a,
                popup_bg: 0x1c1b1a,
                border_subtle: 0x282726,
                border_strong: 0x3d3c3a,
                text_command: 0xedece4,
            }),
        },
        ThemeSpec {
            id: "flexoki_light".into(),
            name: "Flexoki Light".into(),
            family: "Flexoki".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xfffcf0,
            fg: 0x100f0f,
            cursor: 0x100f0f,
            selection: 0xd6e4f2,
            accent: 0x205ea6,
            ansi_16: [
                0x100f0f, 0xaf3029, 0x66800b, 0xad8301, 0x205ea6, 0xa02f6f, 0x24837b, 0x6f6e69,
                0x575653, 0xd14d41, 0x879a39, 0xd0a215, 0x4385be, 0xce5d97, 0x3aa99f, 0x100f0f,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xebe8db,
                tabbar_bg: 0xf2f0e5,
                active_tab_bg: 0xffffff,
                sidebar_bg: 0xf6f4ea,
                surface_elevated: 0xf0ede2,
                popup_bg: 0xffffff,
                border_subtle: 0xe6e4d9,
                border_strong: 0xcecdc3,
                text_command: 0x100f0f,
            }),
        },
        // 9. GitHub
        ThemeSpec {
            id: "github_dark".into(),
            name: "GitHub Dark".into(),
            family: "GitHub".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x0d1117,
            fg: 0xe6edf3,
            cursor: 0x58a6ff,
            selection: 0x1f3a5f,
            accent: 0x58a6ff,
            ansi_16: [
                0x484f58, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbc8cff, 0x39c5cf, 0xb1bac4,
                0x6e7681, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f6fc,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x04070b,
                tabbar_bg: 0x080b10,
                active_tab_bg: 0x1c2128,
                sidebar_bg: 0x0a0d12,
                surface_elevated: 0x161b22,
                popup_bg: 0x161b22,
                border_subtle: 0x21262d,
                border_strong: 0x30363d,
                text_command: 0xf0f6fc,
            }),
        },
        ThemeSpec {
            id: "github_light".into(),
            name: "GitHub Light".into(),
            family: "GitHub".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xffffff,
            fg: 0x1f2328,
            cursor: 0x0969da,
            selection: 0xc6e2ff,
            accent: 0x0969da,
            ansi_16: [
                0x24292f, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
                0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x24292f,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xf4f6f9,
                tabbar_bg: 0xf0f3f6,
                active_tab_bg: 0xffffff,
                sidebar_bg: 0xf6f8fa,
                surface_elevated: 0xf2f4f8,
                popup_bg: 0xffffff,
                border_subtle: 0xe1e6ec,
                border_strong: 0xd0d7de,
                text_command: 0x0d1117,
            }),
        },
        // 10. One (Atom)
        ThemeSpec {
            id: "one_dark".into(),
            name: "One Dark".into(),
            family: "One (Atom)".into(),
            is_light: false,
            builtin: true,
            source: "内置".into(),
            bg: 0x282c34,
            fg: 0xabb2bf,
            cursor: 0x528bff,
            selection: 0x3e4451,
            accent: 0x61afef,
            ansi_16: [
                0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0x1a1d23,
                tabbar_bg: 0x1e2228,
                active_tab_bg: 0x343a46,
                sidebar_bg: 0x21252b,
                surface_elevated: 0x2e333d,
                popup_bg: 0x2c313c,
                border_subtle: 0x353b47,
                border_strong: 0x485060,
                text_command: 0xd7dce5,
            }),
        },
        ThemeSpec {
            id: "one_light".into(),
            name: "One Light".into(),
            family: "One (Atom)".into(),
            is_light: true,
            builtin: true,
            source: "内置".into(),
            bg: 0xfafafa,
            fg: 0x383a42,
            cursor: 0x526fff,
            selection: 0xd6e4ff,
            accent: 0x4078f2,
            ansi_16: [
                0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0x696c77,
                0x4f525e, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0x202127,
            ],
            surfaces: Some(ThemeSurfaceOverride {
                overview_bg: 0xf4f5f7,
                tabbar_bg: 0xededef,
                active_tab_bg: 0xffffff,
                sidebar_bg: 0xf2f2f4,
                surface_elevated: 0xebedf0,
                popup_bg: 0xffffff,
                border_subtle: 0xdce0e6,
                border_strong: 0xc4cad4,
                text_command: 0x181a20,
            }),
        },
    ]
}

/// Runtime GPU color palette copied freely into GPUI render closures.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub is_light: bool,
    pub app_bg: Hsla,
    /// Opaque base theme background preserved even when `app_bg` becomes transparent over a wallpaper.
    pub app_bg_solid: Hsla,
    pub overview_bg: Hsla,
    pub tabbar_bg: Hsla,
    pub active_tab_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub surface_elevated: Hsla,
    pub block_hover_bg: Hsla,
    pub block_error_bg: Hsla,
    pub popup_bg: Hsla,
    pub popup_footer_bg: Hsla,
    pub popup_selected_bg: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub hover_bg: Hsla,
    pub text_primary: Hsla,
    pub text_command: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub ghost_text: Hsla,
    pub accent_warp: Hsla,
    /// Solid fill for primary buttons & count badges; always paired with `accent_fg`.
    pub accent_fill: Hsla,
    pub accent_fg: Hsla,
    /// Solid fill for destructive buttons; always paired with `danger_fg`.
    pub danger_fill: Hsla,
    pub danger_fg: Hsla,
    pub accent_cyan: Hsla,
    pub accent_blue: Hsla,
    pub accent_green: Hsla,
    pub accent_yellow: Hsla,
    pub accent_red: Hsla,
    pub accent_purple: Hsla,
    /// Of the cards that pages are made of. What can be chosen in them stands on `app_bg`.
    pub card_bg: Hsla,
    pub prompt_chip_bg: Hsla,
    pub prompt_chip_text: Hsla,
    pub chip_border: Hsla,
    /// The accent colour as a tint: what is chosen or current, and the name of a server.
    pub chosen_bg: Hsla,
    pub chosen_text: Hsla,
    pub err_chip_bg: Hsla,
    pub selection_bg: Hsla,
    pub drop_overlay_bg: Hsla,
    pub modal_backdrop: Hsla,
    /// Per-theme authentic ANSI 16-color terminal palette (0..=15).
    pub ansi_16: [u32; 16],
}

impl Theme {
    /// Synthesize a complete, studio-harmonized UI & terminal `Theme` from any [`ThemeSpec`],
    /// guaranteeing crisp surface elevation, subtle borders, tinted semantic chips, and WCAG-verified
    /// contrast on primary buttons for both built-in and imported iTerm2 themes.
    pub fn from_spec(spec: &ThemeSpec) -> Self {
        let light = spec.is_light;
        let bg = spec.bg;
        let fg = spec.fg;
        let a = spec.ansi_16;

        // Derive semantic ANSI accents (prefer vivid readable shades)
        let red = a[1];
        let green = a[2];
        let yellow = a[3];
        let blue = a[4];
        let purple = if a[13] != a[5] && contrast_ratio(a[13], bg) > contrast_ratio(a[5], bg) {
            a[13]
        } else {
            a[5]
        };
        let cyan = a[6];

        // Ensure primary accent has crisp contrast on app_bg
        let accent = if contrast_ratio(spec.accent, bg) >= 3.0 {
            spec.accent
        } else if contrast_ratio(blue, bg) >= 3.0 {
            blue
        } else {
            fg
        };
        let (accent_fill, accent_fg) = solid_fill_pair(accent);
        let (danger_fill, danger_fg) = solid_fill_pair(red);

        let (
            overview_bg,
            tabbar_bg,
            active_tab_bg,
            sidebar_bg,
            surface_elevated,
            popup_bg,
            border_subtle,
            border_strong,
            text_command,
        ) = if let Some(ov) = spec.surfaces {
            (
                ov.overview_bg,
                ov.tabbar_bg,
                ov.active_tab_bg,
                ov.sidebar_bg,
                ov.surface_elevated,
                ov.popup_bg,
                ov.border_subtle,
                ov.border_strong,
                ov.text_command,
            )
        } else if light {
            let overview = mix_rgb(bg, 0x000000, 0.08);
            let tabbar = mix_rgb(bg, fg, 0.06);
            let sidebar = mix_rgb(bg, fg, 0.04);
            let active_tab = mix_rgb(bg, 0xffffff, 0.85);
            let elevated = mix_rgb(bg, fg, 0.055);
            let popup = mix_rgb(bg, 0xffffff, 0.88);
            let b_sub = mix_rgb(bg, fg, 0.12);
            let b_str = mix_rgb(bg, fg, 0.24);
            let t_cmd = mix_rgb(fg, 0x000000, 0.25);
            (
                overview, tabbar, active_tab, sidebar, elevated, popup, b_sub, b_str, t_cmd,
            )
        } else {
            let overview = mix_rgb(bg, 0x000000, 0.36);
            let tabbar = mix_rgb(bg, 0x000000, 0.22);
            let sidebar = mix_rgb(bg, 0x000000, 0.14);
            let active_tab = mix_rgb(bg, fg, 0.11);
            let elevated = mix_rgb(bg, fg, 0.07);
            let popup = mix_rgb(bg, fg, 0.08);
            let b_sub = mix_rgb(bg, fg, 0.11);
            let b_str = mix_rgb(bg, fg, 0.22);
            let t_cmd = mix_rgb(fg, 0xffffff, 0.30);
            (
                overview, tabbar, active_tab, sidebar, elevated, popup, b_sub, b_str, t_cmd,
            )
        };

        let block_hover_bg = if light {
            mix_rgb(bg, fg, 0.025)
        } else {
            mix_rgb(bg, fg, 0.035)
        };
        let block_error_bg = mix_rgb(bg, red, if light { 0.07 } else { 0.13 });
        let popup_footer_bg = if light {
            mix_rgb(popup_bg, fg, 0.04)
        } else {
            mix_rgb(popup_bg, 0x000000, 0.16)
        };
        let popup_selected_bg = if light {
            mix_rgb(popup_bg, accent, 0.12)
        } else {
            mix_rgb(popup_bg, fg, 0.11)
        };
        let hover_bg = if light {
            mix_rgb(bg, fg, 0.075)
        } else {
            mix_rgb(bg, fg, 0.085)
        };

        let text_secondary = mix_rgb(fg, bg, if light { 0.26 } else { 0.30 });
        let text_muted = legible_fade(fg, bg, if light { 0.46 } else { 0.50 }, 0.36, 3.4);
        let ghost_text = mix_rgb(fg, bg, if light { 0.58 } else { 0.60 });

        let prompt_chip_bg = if light {
            mix_rgb(bg, fg, 0.035)
        } else {
            mix_rgb(bg, fg, 0.06)
        };
        let prompt_chip_text = if contrast_ratio(cyan, bg) >= 3.2 {
            cyan
        } else {
            accent
        };

        let chip_border = mix_rgb(bg, fg, 0.14);
        let card_bg = if light { popup_bg } else { sidebar_bg };
        let chosen_bg = mix_rgb(bg, accent, if light { 0.12 } else { 0.18 });
        let chosen_text = readable_on(accent, chosen_bg, light);
        let err_chip_bg = mix_rgb(bg, red, if light { 0.12 } else { 0.20 });

        let selection_bg = if spec.selection != bg && contrast_ratio(spec.selection, bg) >= 1.15 {
            spec.selection
        } else {
            mix_rgb(bg, accent, if light { 0.22 } else { 0.30 })
        };
        let drop_overlay_bg = mix_rgb(bg, accent, if light { 0.10 } else { 0.16 });
        let modal_backdrop: Hsla = if light {
            rgba(0x16181e3b).into()
        } else {
            rgba(0x040508aa).into()
        };

        Self {
            is_light: light,
            app_bg: rgb(bg).into(),
            app_bg_solid: rgb(bg).into(),
            overview_bg: rgb(overview_bg).into(),
            tabbar_bg: rgb(tabbar_bg).into(),
            active_tab_bg: rgb(active_tab_bg).into(),
            sidebar_bg: rgb(sidebar_bg).into(),
            surface_elevated: rgb(surface_elevated).into(),
            block_hover_bg: rgb(block_hover_bg).into(),
            block_error_bg: rgb(block_error_bg).into(),
            popup_bg: rgb(popup_bg).into(),
            popup_footer_bg: rgb(popup_footer_bg).into(),
            popup_selected_bg: rgb(popup_selected_bg).into(),
            border_subtle: rgb(border_subtle).into(),
            border_strong: rgb(border_strong).into(),
            hover_bg: rgb(hover_bg).into(),
            text_primary: rgb(fg).into(),
            text_command: rgb(text_command).into(),
            text_secondary: rgb(text_secondary).into(),
            text_muted: rgb(text_muted).into(),
            ghost_text: rgb(ghost_text).into(),
            accent_warp: rgb(accent).into(),
            accent_fill: rgb(accent_fill).into(),
            accent_fg: rgb(accent_fg).into(),
            danger_fill: rgb(danger_fill).into(),
            danger_fg: rgb(danger_fg).into(),
            accent_cyan: rgb(cyan).into(),
            accent_blue: rgb(blue).into(),
            accent_green: rgb(green).into(),
            accent_yellow: rgb(yellow).into(),
            accent_red: rgb(red).into(),
            accent_purple: rgb(purple).into(),
            card_bg: rgb(card_bg).into(),
            prompt_chip_bg: rgb(prompt_chip_bg).into(),
            prompt_chip_text: rgb(prompt_chip_text).into(),
            chip_border: rgb(chip_border).into(),
            chosen_bg: rgb(chosen_bg).into(),
            chosen_text: rgb(chosen_text).into(),
            err_chip_bg: rgb(err_chip_bg).into(),
            selection_bg: rgb(selection_bg).into(),
            drop_overlay_bg: rgb(drop_overlay_bg).into(),
            modal_backdrop,
            ansi_16: a,
        }
    }

    pub fn is_light(&self) -> bool {
        self.is_light
    }

    /// Adapt surface opacities when a custom wallpaper or ambient gradient is active behind the UI.
    pub fn with_wallpaper_surface(mut self, panel_alpha: f32, full_window: bool) -> Self {
        let pa = panel_alpha.clamp(0.45, 0.96);
        self.app_bg = gpui::transparent_black();
        self.block_hover_bg.a = (pa * 0.56).clamp(0.18, 0.68);
        self.block_error_bg.a = 0.72;
        self.hover_bg.a = 0.58;
        if full_window {
            self.tabbar_bg.a = (pa * 0.90).clamp(0.35, 0.96);
            self.sidebar_bg.a = pa;
            self.active_tab_bg.a = (pa + 0.14).clamp(0.55, 0.98);
            self.surface_elevated.a = (pa + 0.06).clamp(0.45, 0.96);
            self.prompt_chip_bg.a = (pa * 0.85).clamp(0.42, 0.92);
            self.popup_bg.a = (pa + 0.12).clamp(0.76, 0.96);
            self.card_bg.a = self.popup_bg.a;
            self.border_subtle.a = if self.is_light { 0.48 } else { 0.52 };
        }
        self
    }

    /// Resolve a terminal cell color using this theme's exact ANSI 16 palette, 256-color cube, or 24-bit RGB.
    pub fn term_color(&self, color: TermColor, is_fg: bool) -> Hsla {
        match color {
            TermColor::Default => {
                if is_fg {
                    self.text_primary
                } else {
                    self.app_bg_solid
                }
            }
            TermColor::Indexed(idx) if idx < 16 => rgb(self.ansi_16[idx as usize]).into(),
            other => rgb(other.to_rgb_for_theme(is_fg, self.is_light())).into(),
        }
    }

    pub fn syntax_color(&self, kind: TokenKind) -> Hsla {
        match kind {
            TokenKind::Command => self.prompt_chip_text,
            TokenKind::Subcommand => self.accent_blue,
            TokenKind::Flag => self.accent_yellow,
            TokenKind::StringLit => self.accent_cyan,
            TokenKind::Variable => self.accent_purple,
            TokenKind::Operator => self.accent_red,
            TokenKind::Comment => self.text_muted,
            TokenKind::Path => self.accent_blue,
            TokenKind::Plain => self.text_primary,
        }
    }

    pub fn vim_mode_color(&self, mode: VimMode) -> Hsla {
        match mode {
            VimMode::Insert => self.accent_green,
            VimMode::Normal => self.accent_yellow,
            VimMode::Visual | VimMode::VisualLine => self.accent_purple,
        }
    }

    /// Of the icon in front of a completion.
    pub fn completion_color(&self, kind: CompletionKind) -> Hsla {
        match kind {
            CompletionKind::Command => self.accent_green,
            CompletionKind::Subcommand | CompletionKind::Directory => self.accent_blue,
            CompletionKind::Option | CompletionKind::Service => self.accent_yellow,
            CompletionKind::Container | CompletionKind::Host => self.accent_cyan,
            CompletionKind::Branch | CompletionKind::Dynamic => self.accent_purple,
            CompletionKind::File | CompletionKind::History => self.text_secondary,
        }
    }

    /// Under a card, a button, and whatever else lies on a page.
    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        let color = if self.is_light() {
            0x0f172a12
        } else {
            0x00000048
        };
        vec![BoxShadow {
            color: rgba(color).into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(3.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Under what slides on a track: the thumb of a switch.
    pub fn thumb_shadow(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: rgba(0x00000026).into(),
            offset: point(px(0.0), px(0.5)),
            blur_radius: px(1.5),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Razor-clean contact + tight ambient shadow for Spaces Overview cards (zero muddy halo).
    pub fn overview_card_shadows(&self) -> Vec<BoxShadow> {
        let (tight, soft): (Hsla, Hsla) = if self.is_light() {
            (rgba(0x0f172a12).into(), rgba(0x0f172a0e).into())
        } else {
            (rgba(0x00000048).into(), rgba(0x0000003a).into())
        };
        vec![
            BoxShadow {
                color: tight,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: soft,
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(10.0),
                spread_radius: px(-2.0),
                inset: false,
            },
        ]
    }

    /// Dual-layer macOS ambient + contact shadows for floating menus & popovers.
    pub fn popover_shadows(&self) -> Vec<BoxShadow> {
        let (tight, wide): (Hsla, Hsla) = if self.is_light() {
            (rgba(0x0f172a14).into(), rgba(0x0f172a1c).into())
        } else {
            (rgba(0x00000050).into(), rgba(0x0000007a).into())
        };
        vec![
            BoxShadow {
                color: tight,
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(5.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: wide,
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(-4.0),
                inset: false,
            },
        ]
    }

    /// Dual-layer Raycast/macOS sheet shadows for modals and Space Overview cards.
    pub fn modal_shadows(&self) -> Vec<BoxShadow> {
        let (tight, wide): (Hsla, Hsla) = if self.is_light() {
            (rgba(0x14161c1a).into(), rgba(0x14161c30).into())
        } else {
            (rgba(0x00000066).into(), rgba(0x000000aa).into())
        };
        vec![
            BoxShadow {
                color: tight,
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(12.0),
                spread_radius: px(-1.0),
                inset: false,
            },
            BoxShadow {
                color: wide,
                offset: point(px(0.0), px(20.0)),
                blur_radius: px(52.0),
                spread_radius: px(-8.0),
                inset: false,
            },
        ]
    }
}

/// Blend two 24-bit RGB colors (`t = 0.0` returns `a`, `t = 1.0` returns `b`).
pub fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ar = ((a >> 16) & 0xff) as f32;
    let ag = ((a >> 8) & 0xff) as f32;
    let ab = (a & 0xff) as f32;
    let br = ((b >> 16) & 0xff) as f32;
    let bg = ((b >> 8) & 0xff) as f32;
    let bb = (b & 0xff) as f32;
    let r = (ar + (br - ar) * t).round().clamp(0.0, 255.0) as u32;
    let g = (ag + (bg - ag) * t).round().clamp(0.0, 255.0) as u32;
    let bl = (ab + (bb - ab) * t).round().clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | bl
}

/// WCAG 2.1 relative luminance in `[0.0, 1.0]`.
pub fn relative_luminance(c: u32) -> f32 {
    fn lin(ch: u32) -> f32 {
        let s = (ch as f32) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    let r = lin((c >> 16) & 0xff);
    let g = lin((c >> 8) & 0xff);
    let b = lin(c & 0xff);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG 2.1 contrast ratio in `[1.0, 21.0]`.
pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Choose crisp `#ffffff` or `#111318` foreground text for maximum WCAG readability on `bg`.
pub fn best_fg_on(bg: u32) -> u32 {
    let white_cr = contrast_ratio(0xffffff, bg);
    let dark_cr = contrast_ratio(0x111318, bg);
    if white_cr >= dark_cr {
        0xffffff
    } else {
        0x111318
    }
}

/// Background + text pair for solid accent controls (primary buttons, count badges).
///
/// Mid-tone accents such as One Light's `#4078f2` score marginally better with near-black text, but
/// that reads muddy on a saturated fill. Keep white text there and deepen the fill just enough to
/// hold WCAG AA (4.5:1); pale pastel accents (most dark themes) keep near-black text untouched.
pub fn solid_fill_pair(color: u32) -> (u32, u32) {
    if contrast_ratio(0xffffff, color) < 3.0 {
        return (color, best_fg_on(color));
    }
    let mut fill = color;
    let mut t = 0.0;
    while contrast_ratio(0xffffff, fill) < 4.5 && t < 0.5 {
        t += 0.02;
        fill = mix_rgb(color, 0x000000, t);
    }
    (fill, 0xffffff)
}

/// `color` as text on a tint of itself, deepened (or lightened in a dark theme) until it can be read.
fn readable_on(color: u32, tint: u32, light: bool) -> u32 {
    let toward = if light { 0x000000 } else { 0xffffff };
    let mut t = 0.0;
    while contrast_ratio(mix_rgb(color, toward, t), tint) < 4.5 && t < 0.5 {
        t += 0.05;
    }
    mix_rgb(color, toward, t)
}

/// Fade `fg` toward `bg` by `t`, backing off (never below `min_t`) until the result still holds
/// `min_contrast`, so small captions stay readable on low-contrast palettes like Solarized Light.
fn legible_fade(fg: u32, bg: u32, t: f32, min_t: f32, min_contrast: f32) -> u32 {
    let mut t = t;
    while t > min_t && contrast_ratio(mix_rgb(fg, bg, t), bg) < min_contrast {
        t = (t - 0.02).max(min_t);
    }
    mix_rgb(fg, bg, t)
}

/// Classify a terminal background color as Light (`true`) or Dark (`false`).
pub fn is_light_bg(bg: u32) -> bool {
    relative_luminance(bg) > 0.36
}
