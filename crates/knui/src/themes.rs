//! The themes, with the colours that Herdr gives them.

use std::sync::LazyLock;

use crate::look::{Look, Palette};

pub(crate) struct Theme {
    /// What the settings call it.
    pub(crate) name: &'static str,
    pub(crate) title: &'static str,
    pub(crate) look: Look,
}

/// The dark ones first.
pub(crate) static THEMES: LazyLock<[Theme; 18]> = LazyLock::new(|| {
    SOURCES.map(|source| Theme {
        name: source.name,
        title: source.title,
        look: source.palette.into(),
    })
});

impl Theme {
    /// The one of who has not chosen any.
    pub(crate) fn first() -> &'static Self {
        &THEMES[0]
    }

    pub(crate) fn named(name: &str) -> Option<&'static Self> {
        THEMES.iter().find(|theme| theme.name == name)
    }
}

struct Source {
    name: &'static str,
    title: &'static str,
    palette: Palette,
}

const SOURCES: [Source; 18] = [
    Source {
        name: "catppuccin-macchiato",
        title: "Catppuccin Macchiato",
        palette: Palette {
            light: false,
            window: [
                0x1e2030, 0x24273a, 0x363a4f, 0xcad3f5, 0xa5adcb, 0x8087a2, 0x8aadf4, 0x3a3e53,
                0xf4dbd6, 0xeed49f, 0xa6da95,
            ],
            ansi: [
                0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xa5adcb,
                0x5b6078, 0xec7486, 0x8ccf7f, 0xe1c682, 0x78a1f6, 0xf2a9dd, 0x63cbc0, 0xb8c0e0,
            ],
        },
    },
    Source {
        name: "catppuccin-mocha",
        title: "Catppuccin Mocha",
        palette: Palette {
            light: false,
            window: [
                0x181825, 0x1e1e2e, 0x313244, 0xcdd6f4, 0xa6adc8, 0x7f849c, 0x89b4fa, 0x353749,
                0xf5e0dc, 0xf9e2af, 0xa6e3a1,
            ],
            ansi: [
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
                0x585b70, 0xf37799, 0x89d88b, 0xebd391, 0x74a8fc, 0xf2aede, 0x6bd7ca, 0xbac2de,
            ],
        },
    },
    Source {
        name: "catppuccin-frappe",
        title: "Catppuccin Frappé",
        palette: Palette {
            light: false,
            window: [
                0x292c3c, 0x303446, 0x414559, 0xc6d0f5, 0xa5adce, 0x838ba7, 0x8caaee, 0x44495d,
                0xf2d5cf, 0xe5c890, 0xa6d189,
            ],
            ansi: [
                0x51576d, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xa5adce,
                0x626880, 0xe67172, 0x8ec772, 0xd9ba73, 0x7b9ef0, 0xf2a4db, 0x5abfb5, 0xb5bfe2,
            ],
        },
    },
    Source {
        name: "dracula",
        title: "Dracula",
        palette: Palette {
            light: false,
            window: [
                0x21222c, 0x282a36, 0x343746, 0xf8f8f2, 0xadb5cb, 0x6272a4, 0xbd93f9, 0x44475a,
                0xf8f8f2, 0xf1fa8c, 0x50fa7b,
            ],
            ansi: [
                0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
                0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
            ],
        },
    },
    Source {
        name: "everforest-dark",
        title: "Everforest Dark",
        palette: Palette {
            light: false,
            window: [
                0x232a2e, 0x2d353b, 0x343f44, 0xd3c6aa, 0x9da9a0, 0x859289, 0x7fbbb3, 0x543a48,
                0xd3c6aa, 0xdbbc7f, 0xa7c080,
            ],
            ansi: [
                0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
                0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
            ],
        },
    },
    Source {
        name: "github-dark",
        title: "GitHub Dark",
        palette: Palette {
            light: false,
            window: [
                0x010409, 0x0d1117, 0x21262d, 0xe6edf3, 0x7d8590, 0x6e7681, 0x2f81f7, 0x142744,
                0x2f81f7, 0xd29922, 0x3fb950,
            ],
            ansi: [
                0x484f58, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbc8cff, 0x39c5cf, 0xb1bac4,
                0x6e7681, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xffffff,
            ],
        },
    },
    Source {
        name: "gruvbox-dark",
        title: "Gruvbox Dark",
        palette: Palette {
            light: false,
            window: [
                0x1d2021, 0x282828, 0x3c3836, 0xebdbb2, 0xa89984, 0x928374, 0x83a598, 0x665c54,
                0xebdbb2, 0xfabd2f, 0xb8bb26,
            ],
            ansi: [
                0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
                0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
            ],
        },
    },
    Source {
        name: "kanagawa",
        title: "Kanagawa",
        palette: Palette {
            light: false,
            window: [
                0x16161d, 0x1f1f28, 0x2a2a37, 0xdcd7ba, 0xc8c093, 0x727169, 0x7e9cd8, 0x2d4f67,
                0xc8c093, 0xe6c384, 0x98bb6c,
            ],
            ansi: [
                0x090618, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
                0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
            ],
        },
    },
    Source {
        name: "nord",
        title: "Nord",
        palette: Palette {
            light: false,
            window: [
                0x2e3440, 0x2e3440, 0x3b4252, 0xd8dee9, 0xa5abb6, 0x616e88, 0x88c0d0, 0x4c566a,
                0xd8dee9, 0xebcb8b, 0xa3be8c,
            ],
            ansi: [
                0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
                0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
            ],
        },
    },
    Source {
        name: "rose-pine",
        title: "Rosé Pine",
        palette: Palette {
            light: false,
            window: [
                0x191724, 0x1f1d2e, 0x26233a, 0xe0def4, 0x908caa, 0x6e6a86, 0x9ccfd8, 0x403d52,
                0xe0def4, 0xf6c177, 0x31748f,
            ],
            ansi: [
                0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
                0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            ],
        },
    },
    Source {
        name: "solarized-dark",
        title: "Solarized Dark",
        palette: Palette {
            light: false,
            window: [
                0x002b36, 0x002b36, 0x073642, 0x839496, 0x657b83, 0x586e75, 0x268bd2, 0x073642,
                0x93a1a1, 0xb58900, 0x859900,
            ],
            ansi: [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
            ],
        },
    },
    Source {
        name: "tokyo-night",
        title: "Tokyo Night",
        palette: Palette {
            light: false,
            window: [
                0x16161e, 0x1a1b26, 0x292e42, 0xc0caf5, 0xa9b1d6, 0x565f89, 0x7aa2f7, 0x283457,
                0xc0caf5, 0xe0af68, 0x9ece6a,
            ],
            ansi: [
                0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
            ],
        },
    },
    Source {
        name: "tokyo-night-storm",
        title: "Tokyo Night Storm",
        palette: Palette {
            light: false,
            window: [
                0x1f2335, 0x24283b, 0x292e42, 0xc0caf5, 0xa9b1d6, 0x565f89, 0x7aa2f7, 0x2e3c64,
                0xc0caf5, 0xe0af68, 0x9ece6a,
            ],
            ansi: [
                0x1d202f, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
            ],
        },
    },
    Source {
        name: "catppuccin-latte",
        title: "Catppuccin Latte",
        palette: Palette {
            light: true,
            window: [
                0xe6e9ef, 0xeff1f5, 0xccd0da, 0x4c4f69, 0x6c6f85, 0x8c8fa1, 0x1e66f5, 0xd8dae1,
                0xdc8a78, 0xdf8e1d, 0x40a02b,
            ],
            ansi: [
                0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
                0x6c6f85, 0xde293e, 0x49af3d, 0xeea02d, 0x456eff, 0xfe85d8, 0x2d9fa8, 0xbcc0cc,
            ],
        },
    },
    Source {
        name: "github-light",
        title: "GitHub Light",
        palette: Palette {
            light: true,
            window: [
                0xf6f8fa, 0xffffff, 0xd8dee4, 0x1f2328, 0x656d76, 0x6e7781, 0x0969da, 0xcee1f8,
                0x0969da, 0x9a6700, 0x1a7f37,
            ],
            ansi: [
                0x24292f, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
                0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f,
            ],
        },
    },
    Source {
        name: "gruvbox-light",
        title: "Gruvbox Light",
        palette: Palette {
            light: true,
            window: [
                0xf2e5bc, 0xfbf1c7, 0xebdbb2, 0x3c3836, 0x7c6f64, 0x928374, 0x076678, 0xbdae93,
                0x3c3836, 0xb57614, 0x79740e,
            ],
            ansi: [
                0xfdf4c1, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
                0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836,
            ],
        },
    },
    Source {
        name: "rose-pine-dawn",
        title: "Rosé Pine Dawn",
        palette: Palette {
            light: true,
            window: [
                0xfaf4ed, 0xfffaf3, 0xf2e9e1, 0x575279, 0x797593, 0x9893a5, 0x56949f, 0xdfdad9,
                0x575279, 0xea9d34, 0x286983,
            ],
            ansi: [
                0xf2e9e1, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
                0x9893a5, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
            ],
        },
    },
    Source {
        name: "solarized-light",
        title: "Solarized Light",
        palette: Palette {
            light: true,
            window: [
                0xeee8d5, 0xfdf6e3, 0xeee8d5, 0x657b83, 0x839496, 0x93a1a1, 0x268bd2, 0xeee8d5,
                0x586e75, 0xb58900, 0x859900,
            ],
            ansi: [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
            ],
        },
    },
];

#[cfg(test)]
mod tests {
    use rune::Color;

    use super::*;
    use crate::look::contrast;
    use crate::terminal::to_rgb;

    #[test]
    fn every_theme_can_be_read_and_has_a_name_of_its_own() {
        for (at, theme) in THEMES.iter().enumerate() {
            let (name, look) = (theme.name, &theme.look);
            assert!(contrast(look.raised, look.chrome) > 1.11, "{name}");
            let spaces = ["knui", "works", "overview-me", "a", "b", "c", "d", "e", "f"];
            let spaces = spaces.map(|space| look.of_name(space));
            let marks = [
                look.text,
                look.muted,
                look.dim,
                look.accent,
                look.blocked,
                look.error,
                look.done,
                look.merged,
                look.claude,
            ];
            let kinds = [
                "string", "keyword", "number", "function", "type", "constant", "comment",
            ];
            let code = kinds.map(|kind| look.of_code(kind).expect(kind));
            let all = marks.into_iter().chain(spaces).chain(code);
            for (colour, fill) in all.flat_map(|colour| {
                [look.chrome, look.surface, look.raised].map(|fill| (colour, fill))
            }) {
                let contrast = contrast(colour, fill);
                assert!(contrast > 2.99, "{name}: {contrast}");
            }
            // Of the lines that are new or old.
            for tint in [look.done, look.error] {
                let [fill, tint] = [look.chrome, tint].map(to_rgb);
                let [r, g, b] = std::array::from_fn(|at| {
                    let [fill, tint] = [fill[at], tint[at]].map(f32::from);
                    (fill + (tint - fill) * 0.1) as u8
                });
                let fill = Color::srgb_u8(r, g, b);
                for (colour, kind) in code.into_iter().zip(kinds) {
                    let contrast = contrast(colour, fill);
                    assert!(contrast > 2.6, "{name}, {kind}: {contrast}");
                }
            }
            let same = THEMES.iter().position(|other| other.name == name);
            assert_eq!(same, Some(at));
        }
    }
}
