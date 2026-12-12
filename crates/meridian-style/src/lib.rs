//! Meridian's look as typed values, one set for each style: the cards,
//! controls, shadows and glass, and the named colors that parts
//! are drawn in, in the session's accent. The compositor and every
//! component take theirs from here.
//!
//! By default, [`Choices::default`] matches a Meridian session: light style,
//! teal accent, `1.5` (`Large`) continuous corners, accent-tinted glass and
//! surfaces at `0.5` strength, and surface shadows off. Under another
//! compositor where the Settings portal does not serve
//! `org.meridian.appearance`, `Session::portal` and
//! `Session::portal_session` (with the `settings` feature) default to `1.0`
//! (`Default`) circular corners and read optional
//! `$XDG_CONFIG_HOME/meridian/standalone-appearance.toml` (falling back to
//! `~/.config/meridian/standalone-appearance.toml`).
//!
//! Colors are sRGB with straight alpha, each channel from 0 to 1, as the
//! canvas takes them.

#[cfg(feature = "settings")]
mod settings;

#[cfg(feature = "settings")]
pub use settings::{Rendering, Session, choices};

pub type Color = [f32; 4];

/// WCAG relative-luminance contrast ratio between two sRGB colors.
#[must_use]
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    meridian_accent::contrast_ratio([a[0], a[1], a[2]], [b[0], b[1], b[2]])
}

const fn rgb(color: u32, alpha: f32) -> Color {
    [
        channel(color >> 16),
        channel(color >> 8),
        channel(color),
        alpha,
    ]
}

const fn channel(color: u32) -> f32 {
    (color & 0xff) as f32 / 255.0
}

/// What an avatar with no picture is painted in: shading straight down
/// from `top` to `bottom`, its initials or figure in `ink`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Avatar {
    pub top: Color,
    pub bottom: Color,
    pub ink: Color,
}

const fn avatar(top: u32, bottom: u32, ink: u32) -> Avatar {
    Avatar {
        top: rgb(top, 1.0),
        bottom: rgb(bottom, 1.0),
        ink: rgb(ink, 1.0),
    }
}

/// The avatars' colors, in either scheme; a name picks one of them.
pub const AVATARS: [Avatar; 14] = [
    avatar(0x83b6ec, 0x337fdc, 0xcfe1f5),
    avatar(0x7ad9f1, 0x0f9ac8, 0xcaeaf2),
    avatar(0x8de6b1, 0x29ae74, 0xcef8d8),
    avatar(0xb5e98a, 0x6ab85b, 0xe6f9d7),
    avatar(0xf8e359, 0xd29d09, 0xf9f4e1),
    avatar(0xffcb62, 0xd68400, 0xffead1),
    avatar(0xffa95a, 0xed5b00, 0xffe5c5),
    avatar(0xf78773, 0xe62d42, 0xf8d2ce),
    avatar(0xe973ab, 0xe33b6a, 0xfac7de),
    avatar(0xcb78d4, 0x9945b5, 0xe7c2e8),
    avatar(0x9e91e8, 0x7a59ca, 0xd5d2f5),
    avatar(0xe3cf9c, 0xb08952, 0xf2eade),
    avatar(0xbe916d, 0x785336, 0xe5d6ca),
    avatar(0xc0bfbc, 0x6e6d71, 0xd8d7d3),
];

const WHITE: Color = [1.0; 4];

/// The flat color behind the login screen and the lock, and behind the
/// overview's cards without glass.
pub const LOGIN_BACKDROP: Color = rgb(0x1e1e24, 1.0);

/// How much of its color text that matters less is drawn in.
pub const DIM: f32 = 0.62;
/// How much of the text's color a hairline is, between groups and round
/// a card or an overlay.
pub const LINE: f32 = 0.1;
/// How faint what cannot be used is.
pub const DISABLED: f32 = 0.5;

const fn black(alpha: f32) -> Color {
    [0.0, 0.0, 0.0, alpha]
}

const fn white(alpha: f32) -> Color {
    [1.0, 1.0, 1.0, alpha]
}

/// `color` at `alpha` of its own, as CSS's `alpha()`.
pub const fn alpha(color: Color, alpha: f32) -> Color {
    [color[0], color[1], color[2], color[3] * alpha]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scheme {
    #[default]
    Light,
    Dark,
}

/// What the session's settings choose the look by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choices {
    pub scheme: Scheme,
    /// `0xRRGGBB`.
    pub accent: u32,
    /// Whether parts are glass, where the compositor draws it.
    pub glass: bool,
    /// Whether it is an app's: flat whatever `glass` says, as glass is the
    /// shell's alone, with what floats over its pages in its sidebar's
    /// shade.
    pub app: bool,
    /// How far glass' tints are mixed with the accent, 0 for not at all.
    pub glass_tint: f32,
    /// How far plain surfaces are mixed with the accent, 0 for not at
    /// all: windows, sidebars, cards and menus, whether or not there is
    /// glass.
    pub surface_tint: f32,
    /// How clear glass is, from 0, frosted, to 1, as clear as keeps what is
    /// over it readable.
    pub glass_clarity: f32,
    /// How far the edges of glass bend what is behind, from 0 for not at
    /// all to 1.
    pub glass_refraction: f32,
    /// The edges of glass show what lies just outside them, not what lies
    /// further in.
    pub glass_refraction_outward: bool,
    /// Whether the shell stays in the dark style whichever the session's
    /// is.
    pub shell_dark: bool,
    /// What every radius is multiplied by, 1 for the radii parts are made
    /// with.
    pub corner_scale: f32,
    /// Corners are circular arcs, not continuous curves.
    pub simple_corners: bool,
    /// Whether floating elements and boxed cards cast a soft shadow.
    pub shadows: bool,
}

impl Choices {
    /// The choices the shell's parts are drawn in: these, dark while the
    /// shell is kept dark.
    #[must_use]
    pub fn for_shell(self) -> Self {
        Self {
            scheme: if self.shell_dark {
                Scheme::Dark
            } else {
                self.scheme
            },
            ..self
        }
    }

    /// The login screen's choices, and its on-screen keys': dark, in its
    /// accent, slate, for everyone, whatever the user it runs as asks for.
    #[must_use]
    pub fn for_login_screen(self) -> Self {
        Self {
            scheme: Scheme::Dark,
            accent: meridian_accent::named("slate"),
            corner_scale: 1.0,
            simple_corners: false,
            ..self
        }
    }
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            scheme: Scheme::Light,
            accent: meridian_accent::NAMED[0].color,
            glass: true,
            app: false,
            glass_tint: meridian_accent::glass_tint(0.5),
            surface_tint: meridian_accent::surface_tint(0.5),
            glass_clarity: 0.5,
            glass_refraction: 0.5,
            glass_refraction_outward: false,
            shell_dark: false,
            corner_scale: 1.5,
            simple_corners: false,
            shadows: false,
        }
    }
}

/// A shadow of a rounded rectangle, as CSS's `box-shadow` has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
}

const fn shadow(y: f32, blur: f32, color: Color) -> Shadow {
    Shadow {
        x: 0.0,
        y,
        blur,
        spread: 0.0,
        color,
    }
}

/// A card without glass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    pub background: Color,
    pub foreground: Color,
    /// Drawn inside it all round, 1 pixel wide.
    pub rim: Color,
}

/// Rows boxed together as one card without glass, a line between each.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct List {
    pub background: Color,
    pub foreground: Color,
    pub separator: Color,
    pub shadow: Shadow,
}

/// What covers all of the screen without glass: the app grid, the overview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backdrop {
    pub background: Color,
    /// Under text right on it, in the dark style.
    pub text_shadow: Option<Shadow>,
}

/// What each tier casts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadows {
    /// Under a bar, and under what floats as one does: a pill, a menu, a
    /// popover, a tooltip, a toast.
    pub bar: Shadow,
    pub card: Shadow,
    pub dialog: Shadow,
}

impl Shadows {
    /// What a bar casts in every style.
    pub const BAR: Shadow = shadow(2.0, 8.0, black(0.11));
}

/// How far along each side a continuous corner bends, as a share of the
/// radius of the circular corner it stands for, as the renderer draws it.
pub const CONTINUOUS: f32 = 1.4;

/// How round a window's corners are, in logical pixels.
pub const WINDOW_RADIUS: f32 = 15.0;

/// Default corner radius of a control `side` logical pixels across its
/// shorter side: a continuous squircle at Default that reaches full squircle
/// span at Large and Largest (or half the shorter side under Simple Corners).
pub const fn control_radius(side: f32) -> f32 {
    side * 0.265
}

/// A window's shadow: two blurred copies of its rounded shape, and a sharp
/// line one pixel wide round it that keeps its edge clear on a light
/// background. Meridian casts it round the windows it frames, and an app
/// that frames its own window casts the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowShadow {
    pub layers: [ShadowLayer; 2],
    /// The line's black, from 0 to 1.
    pub outline: f32,
}

/// One blurred copy of a window's shape: grown by `spread` on every side,
/// its radius with it, then blurred by a Gaussian of `deviation`, in black
/// at `alpha`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayer {
    pub spread: f32,
    pub deviation: f32,
    pub alpha: f32,
}

impl WindowShadow {
    /// The focused window's: the shadow clients drawing their own frames
    /// draw, measured and fitted, so that frames drawn by Meridian and by
    /// clients look alike
    /// side by side.
    pub const ACTIVE: Self = Self {
        layers: [
            ShadowLayer {
                spread: 2.0,
                deviation: 2.2,
                alpha: 0.094,
            },
            ShadowLayer {
                spread: 7.0,
                deviation: 5.6,
                alpha: 0.12,
            },
        ],
        outline: 0.05,
    };
    /// Every other window's, fitted alike.
    pub const INACTIVE: Self = Self {
        layers: [
            ShadowLayer {
                spread: 7.6,
                deviation: 3.2,
                alpha: 0.039,
            },
            ShadowLayer {
                spread: -4.7,
                deviation: 6.6,
                alpha: 0.129,
            },
        ],
        outline: 0.048,
    };

    pub const fn of(active: bool) -> Self {
        if active { Self::ACTIVE } else { Self::INACTIVE }
    }
}

/// The window's own buttons, alike in apps' toolbars and on the frames
/// Meridian draws: small circles in a row, each showing its symbol dimly
/// until the pointer is over it.
pub mod window_buttons {
    /// A button: this wide, its symbol this large, and this far from the
    /// next.
    pub const CIRCLE: f32 = 14.0;
    pub const SYMBOL: f32 = 8.0;
    pub const SPACING: f32 = 9.0;
    /// How far past a button's edge it takes the pointer and presses:
    /// half the room to the next across, and enough down for a row this
    /// tall.
    pub const REACH_ACROSS: f32 = SPACING / 2.0;
    pub const ROW: f32 = 28.0;
    /// The symbol, as shares of the window's own color: at rest, and at
    /// rest in a window without the focus; whole under the pointer. The
    /// circle and the line round it, as shares of the symbol's.
    pub const AT_REST: f32 = 0.55;
    pub const UNFOCUSED: f32 = 0.3;
    pub const FILL: f32 = 0.2;
    pub const RIM: f32 = 0.15;
}

/// One of the named colors: a fill, what goes on it, the color as it
/// stands on its own for text and symbols, the fill of a button white
/// text reads on, and a soft tint behind what is picked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Signal {
    pub background: Color,
    pub foreground: Color,
    pub color: Color,
    pub button: Color,
    pub soft: Color,
}

impl Signal {
    fn new(fill: u32, foreground: Color, scheme: Scheme, (light, dark): (f32, f32)) -> Self {
        let lightness = meridian_accent::lightness(fill);
        let (standing, soft) = match scheme {
            Scheme::Light => (lightness.min(light), 0.14),
            Scheme::Dark => (dark, 0.24),
        };
        Self {
            background: rgb(fill, 1.0),
            foreground,
            color: rgb(meridian_accent::at_lightness(fill, standing), 1.0),
            button: rgb(meridian_accent::under_white(fill, 4.5), 1.0),
            soft: rgb(fill, soft),
        }
    }
}

/// The System Monitor's readings, each in a color of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Readings {
    pub cpu: Color,
    pub memory: Color,
    pub gpu: Color,
    pub vram: Color,
    pub temperature: Color,
    pub network: Color,
}

impl Readings {
    const LIGHT: Self = Self {
        cpu: rgb(0x1c71d8, 1.0),
        memory: rgb(0x9141ac, 1.0),
        gpu: rgb(0x26a269, 1.0),
        vram: rgb(0x2190a4, 1.0),
        temperature: rgb(0xe66100, 1.0),
        network: rgb(0xc88800, 1.0),
    };
    /// The dark style's, which the dock's always dark tile takes too.
    pub const DARK: Self = Self {
        cpu: rgb(0x62a0ea, 1.0),
        memory: rgb(0xdc8add, 1.0),
        gpu: rgb(0x57e389, 1.0),
        vram: rgb(0x5bc8af, 1.0),
        temperature: rgb(0xffa348, 1.0),
        network: rgb(0xf9f06b, 1.0),
    };
}

/// How much of the color drawn on a control its fill is, at rest, under
/// the pointer and pressed, as CSS's `alpha(currentColor, …)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shades {
    pub fill: f32,
    pub hover: f32,
    pub pressed: f32,
}

/// What a part of glass is, which sets how far what is behind is blurred
/// and how the part is tinted and lifted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// A bar, a dock, a pill.
    Bar,
    /// A card of its own.
    Card,
    /// A menu's or a tooltip's card, around which the menu casts its
    /// shadow.
    Menu,
    /// A card body text goes over, tinted enough to read it over anything.
    Dialog,
    /// All of the screen.
    Backdrop,
}

/// How a part of glass is drawn: the compositor blurs what is behind as
/// far as `frost` says, keeps it apart from what goes over it and draws its
/// optical rim along free edges; the part lays its fill over that and casts
/// its depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glass {
    /// How many times what is behind is halved, from 1 to 6: each time
    /// about doubles how far the blur reaches.
    pub frost: u8,
    /// Whether what goes over it is dark, which what shows through is kept
    /// light enough for; light otherwise, kept dark enough.
    pub dark_content: bool,
    pub fill: Color,
    pub foreground: Color,
    pub depth: Option<Shadow>,
    /// Translucent accent overlay for selected controls so underlying glass shows through.
    pub accent: Color,
    pub destructive: Color,
}

/// A control set into another part's glass, as a tile into a card, which
/// keeps its own colors, with a rim of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inset {
    pub rim: Color,
}

/// How a tile that is on or a part of it looks: its fill at rest, under the
/// pointer and pressed, and its rim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileOn {
    pub fill: Color,
    pub hover: Color,
    pub pressed: Color,
    pub rim: Color,
}

/// Meridian's look in one style and accent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub scheme: Scheme,
    /// Whether parts are glass, where the compositor draws it.
    pub glass: bool,
    /// A part raised from the window's ground.
    pub card: Card,
    /// A window's ground, which a dialog's body shares.
    pub dialog: Card,
    /// A window's sidebar, a shade apart from its ground, its rim the line
    /// along its side.
    pub sidebar: Card,
    /// What opens over the rest, opaque: dialogs, and in the shell what
    /// floats as well.
    pub overlay: Card,
    /// What floats over the rest without glass: menus, popovers, tooltips
    /// and toasts; in an app as its toolbar's pills, in the sidebar's
    /// shade, in the shell as an overlay.
    pub floating: Card,
    /// The raised thumb marking where one is among a segmented control's
    /// choices.
    pub thumb: Color,
    pub list: List,
    pub backdrop: Backdrop,
    pub shadows: Shadows,
    pub accent: Signal,
    pub destructive: Signal,
    pub success: Signal,
    pub warning: Signal,
    pub error: Signal,
    pub readings: Readings,
    /// What every radius is multiplied by.
    pub corner_scale: f32,
    /// Corners are circular arcs, not continuous curves.
    pub simple_corners: bool,
    /// Whether floating elements and boxed cards cast a soft shadow.
    pub shadows_enabled: bool,
    glass_clarity: f32,
    glass_tint: f32,
}

impl Style {
    pub fn new(choices: Choices) -> Self {
        let (scheme, accent) = (choices.scheme, choices.accent);
        let dark = scheme == Scheme::Dark;
        // Grays by their Oklab lightness and chroma, in the accent's hue.
        let grey = |lightness: f32, chroma: f32| {
            rgb(meridian_accent::grey(accent, lightness, chroma), 1.0)
        };
        let ink = if dark {
            grey(0.966, 0.0064)
        } else {
            grey(0.199, 0.0146)
        };
        let surface = |background: Color| Card {
            background,
            foreground: ink,
            rim: alpha(ink, LINE),
        };
        let (ground, sidebar, list_bg, raised, overlay, thumb) = if dark {
            (
                grey(0.204, 0.0076),
                grey(0.233, 0.0088),
                grey(0.233, 0.0088),
                grey(0.27, 0.0099),
                grey(0.306, 0.011),
                grey(0.352, 0.012),
            )
        } else {
            (
                grey(0.976, 0.0042),
                grey(0.95, 0.0075),
                grey(0.963, 0.0058),
                WHITE,
                WHITE,
                WHITE,
            )
        };
        let tinted = |surface: Color| mixed(surface, rgb(accent, 1.0), choices.surface_tint);
        let (ground, sidebar, list_bg, raised, overlay, thumb) = (
            tinted(ground),
            tinted(sidebar),
            tinted(list_bg),
            tinted(raised),
            tinted(overlay),
            tinted(thumb),
        );
        let (danger, green, yellow) = if dark {
            (0xd73431, 0x26a269, 0xcd9309)
        } else {
            (0xd6362f, 0x2ec27e, 0xe5a50a)
        };
        // How light a color standing alone is at most in the light style,
        // and how light in the dark one: the accent's a little darker, to
        // read on its own soft tint and on the sidebar.
        let (accent_ink, signal_ink) = ((0.45, 0.85), (0.5, 0.78));
        let destructive = Signal::new(danger, WHITE, scheme, signal_ink);
        Self {
            scheme,
            glass: choices.glass && !choices.app,
            floating: surface(if choices.app { sidebar } else { overlay }),
            card: surface(raised),
            dialog: surface(ground),
            sidebar: surface(sidebar),
            overlay: surface(overlay),
            thumb,
            list: List {
                background: list_bg,
                foreground: ink,
                separator: alpha(ink, LINE),
                shadow: shadow(2.0, 8.0, black(if dark { 0.2 } else { 0.12 })),
            },
            backdrop: if dark {
                Backdrop {
                    background: rgb(0x101014, 1.0),
                    text_shadow: Some(shadow(1.0, 3.0, black(0.5))),
                }
            } else {
                Backdrop {
                    background: rgb(0xfbfbfd, 1.0),
                    text_shadow: None,
                }
            },
            shadows: Shadows {
                bar: Shadows::BAR,
                card: shadow(4.0, 16.0, black(0.2)),
                dialog: shadow(16.0, 48.0, black(0.3)),
            },
            accent: Signal {
                foreground: meridian_accent::foreground_rgba(accent),
                ..Signal::new(accent, WHITE, scheme, accent_ink)
            },
            destructive,
            success: Signal::new(green, WHITE, scheme, signal_ink),
            warning: Signal::new(yellow, black(0.8), scheme, signal_ink),
            error: destructive,
            readings: if dark {
                Readings::DARK
            } else {
                Readings::LIGHT
            },
            glass_clarity: choices.glass_clarity.clamp(0.0, 1.0),
            glass_tint: choices.glass_tint,
            corner_scale: choices.corner_scale,
            simple_corners: choices.simple_corners,
            shadows_enabled: choices.shadows,
        }
    }

    /// A control's shades; one `on_glass`, set into glass and filled at
    /// rest, is filled lightly enough for the glass to show through.
    pub fn controls(&self, on_glass: bool) -> Shades {
        if on_glass {
            Shades {
                fill: 0.04,
                hover: 0.1,
                pressed: 0.16,
            }
        } else {
            match self.scheme {
                Scheme::Light => Shades {
                    fill: 0.06,
                    hover: 0.12,
                    pressed: 0.18,
                },
                Scheme::Dark => Shades {
                    fill: 0.09,
                    hover: 0.15,
                    pressed: 0.21,
                },
            }
        }
    }

    /// How much of its text's color a row under the pointer is filled
    /// with.
    pub fn row_hover(&self) -> f32 {
        0.06
    }

    /// The shades of a row in a card list that does something pressed.
    pub fn list_row(&self) -> Shades {
        Shades {
            fill: 0.0,
            hover: 0.04,
            pressed: 0.08,
        }
    }

    /// A switch's knob, a little darker than white in the dark style.
    pub fn knob(&self) -> Color {
        match self.scheme {
            Scheme::Light => WHITE,
            Scheme::Dark => [0.823, 0.823, 0.825, 1.0],
        }
    }

    /// How a tile that is on is tinted, in the accent as it reads alone: an
    /// accent's own color can be as dark as the glass, which is tinted with
    /// it too.
    pub fn tile_on(&self) -> TileOn {
        let (rest, rim) = match self.scheme {
            Scheme::Light => (0.32, black(0.1)),
            Scheme::Dark => (0.42, white(0.3)),
        };
        let shade = |more: f32| alpha(self.accent.color, rest + more);
        TileOn {
            fill: shade(0.0),
            hover: shade(0.08),
            pressed: shade(0.16),
            rim,
        }
    }

    /// What is on, lit on glass: how, and the color on it. A little of the
    /// glass shows through, little enough for what is on it to read over
    /// any backdrop.
    pub fn lit(&self) -> (TileOn, Color) {
        let on = match self.scheme {
            Scheme::Light => WHITE,
            Scheme::Dark => rgb(0x1c1c20, 1.0),
        };
        let shade = |shown: f32| alpha(self.accent.color, shown);
        (
            TileOn {
                fill: shade(0.85),
                hover: shade(0.92),
                pressed: shade(1.0),
                rim: self.tile_on().rim,
            },
            on,
        )
    }

    /// What selected text is drawn over.
    pub fn selection(&self) -> Color {
        alpha(self.accent.color, 0.3)
    }

    /// The ring inside the edge of the view with the keyboard's focus: its
    /// color and width.
    pub fn focus_ring(&self) -> (Color, f32) {
        (self.accent.background, 2.0)
    }

    pub fn glass(&self, tier: Tier) -> Glass {
        let light = self.scheme == Scheme::Light;
        let clarity = self.glass_clarity;
        let background = match (tier, light) {
            (Tier::Dialog, false) => rgb(0x24242a, 0.52),
            (Tier::Dialog, true) => rgb(0xfbfbfd, 0.7),
            (Tier::Backdrop, false) => rgb(0x18181e, 0.22),
            (Tier::Backdrop, true) => rgb(0xfbfbfd, 0.08),
            (_, false) => rgb(0x0a0a10, 0.18 - 0.11 * clarity),
            (_, true) => rgb(0xf8f9fc, 0.05 - 0.04 * clarity),
        };
        Glass {
            frost: match tier {
                Tier::Bar => 3,
                Tier::Card | Tier::Menu | Tier::Dialog => 4,
                Tier::Backdrop => 6,
            },
            dark_content: light,
            fill: mixed(
                background,
                within_glass(self.accent.background, light),
                self.glass_tint,
            ),
            foreground: if light { rgb(0x1c1c20, 1.0) } else { WHITE },
            depth: if self.shadows_enabled {
                match tier {
                    Tier::Bar | Tier::Menu => Some(self.shadows.bar),
                    Tier::Card => Some(self.shadows.card),
                    Tier::Dialog => Some(self.shadows.dialog),
                    Tier::Backdrop => None,
                }
            } else {
                None
            },
            accent: alpha(self.accent.background, 0.75),
            destructive: alpha(self.destructive.background, 0.75),
        }
    }

    pub fn inset(&self) -> Inset {
        Inset {
            rim: match self.scheme {
                Scheme::Light => black(0.08),
                Scheme::Dark => white(0.12),
            },
        }
    }
}

/// `accent` as it is laid over glass: kept within the encoded luminance bounds
/// dark and light glass allow so that text reads on tinted glass as it does on
/// plain glass. Darkened, it keeps its hue; lightened, it takes in white.
fn within_glass(accent: Color, light: bool) -> Color {
    const BRIGHTEST_UNDER_DARK: f32 = 0.46;
    const DARKEST_UNDER_LIGHT: f32 = 0.6;
    let [red, green, blue, opacity] = accent;
    let linear = [red, green, blue].map(|channel| channel.max(0.0).powf(2.2));
    let luminance = 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
    let linear = if light {
        let least = DARKEST_UNDER_LIGHT.powf(2.2);
        if luminance >= least {
            return accent;
        }
        let white = (least - luminance) / (1.0 - luminance);
        linear.map(|channel| channel + (1.0 - channel) * white)
    } else {
        let most = BRIGHTEST_UNDER_DARK.powf(2.2);
        if luminance <= most {
            return accent;
        }
        linear.map(|channel| channel * most / luminance)
    };
    let [red, green, blue] = linear.map(|channel| channel.powf(1.0 / 2.2));
    [red, green, blue, opacity]
}

fn mixed(base: Color, over: Color, amount: f32) -> Color {
    let alpha = base[3] * (1.0 - amount) + over[3] * amount;
    if alpha <= 0.0 {
        return [0.0; 4];
    }
    let channel =
        |at: usize| (base[at] * base[3] * (1.0 - amount) + over[at] * over[3] * amount) / alpha;
    [channel(0), channel(1), channel(2), alpha]
}

#[cfg(test)]
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "colours are compared as they were given")]
mod tests {
    use super::*;

    fn near(first: Color, second: Color) -> bool {
        first
            .iter()
            .zip(second)
            .all(|(first, second)| (first - second).abs() < 0.003)
    }

    fn hex(color: Color) -> u32 {
        color[..3].iter().fold(0, |hex, channel| {
            hex << 8 | (channel * 255.0).round() as u32
        })
    }

    fn near_hex(color: Color, wanted: u32) -> bool {
        hex(color)
            .to_be_bytes()
            .iter()
            .zip(wanted.to_be_bytes())
            .all(|(got, wanted)| got.abs_diff(wanted) <= 2)
    }

    fn untinted(scheme: Scheme) -> Choices {
        Choices {
            scheme,
            glass_tint: 0.0,
            surface_tint: 0.0,
            shadows: true,
            ..Choices::default()
        }
    }

    fn dark() -> Style {
        Style::new(untinted(Scheme::Dark))
    }

    #[test]
    fn surfaces_are_greys_leaning_towards_the_accent() {
        let light = Style::new(untinted(Scheme::Light));
        for (color, wanted) in [
            (light.dialog.background, 0xf4f8f8),
            (light.sidebar.background, 0xe9f0f0),
            (light.card.background, 0xffffff),
            (light.overlay.background, 0xffffff),
            (light.dialog.foreground, 0x0e1818),
        ] {
            assert!(
                near_hex(color, wanted),
                "{:06x} for {wanted:06x}",
                hex(color)
            );
        }
        let dark = dark();
        for (color, wanted) in [
            (dark.dialog.background, 0x131818),
            (dark.sidebar.background, 0x191f1f),
            (dark.card.background, 0x212828),
            (dark.overlay.background, 0x293131),
            (dark.thumb, 0x343d3d),
            (dark.dialog.foreground, 0xeff5f5),
        ] {
            assert!(
                near_hex(color, wanted),
                "{:06x} for {wanted:06x}",
                hex(color)
            );
        }
        assert_eq!(light.overlay.rim, alpha(light.overlay.foreground, LINE));
    }

    #[test]
    fn the_accent_comes_as_a_fill_a_button_a_soft_tint_and_an_ink() {
        let light = Style::new(Choices::default());
        assert_eq!(light.accent.background, rgb(0x0f8b8d, 1.0));
        assert_eq!(light.accent.foreground, WHITE);
        assert!(near_hex(light.accent.button, 0x008486));
        assert_eq!(light.accent.soft, rgb(0x0f8b8d, 0.14));
        assert!(near_hex(light.accent.color, 0x006567));
        let dark = dark();
        assert!(near_hex(dark.accent.color, 0x7be1e3));
        assert_eq!(dark.accent.soft, rgb(0x0f8b8d, 0.24));
        assert_eq!(dark.destructive.background, rgb(0xd73431, 1.0));
        let red = meridian_accent::lightness(hex(dark.destructive.color));
        assert!((red - 0.78).abs() < 0.01, "{red}");
        assert_eq!(light.warning.foreground, black(0.8));
        assert_eq!(dark.readings, Readings::DARK);
    }

    #[test]
    fn glass_is_tinted_with_the_accent_as_far_as_chosen() {
        let plain = Style::new(untinted(Scheme::Light)).glass(Tier::Card);
        assert!(near(plain.fill, rgb(0xf8f9fc, 0.03)));
        assert!(plain.dark_content);
        assert_eq!(plain.depth, Some(shadow(4.0, 16.0, black(0.2))));
        let default_card = Style::new(Choices::default()).glass(Tier::Card);
        assert_eq!(default_card.depth, None);
        let tinted = Style::new(Choices {
            scheme: Scheme::Dark,
            accent: 0xff0000,
            glass_tint: 0.5,
            glass_clarity: 0.0,
            ..Choices::default()
        })
        .glass(Tier::Bar);
        // Half of #0a0a10 at 0.18 and half of red, premultiplied, the red
        // darkened as far as dark glass darkens what is behind it.
        let alpha = 0.59;
        let dim = 0x0a as f32 / 255.0 * 0.18 * 0.5;
        let red = (0.46_f32.powf(2.2) / 0.2126).powf(1.0 / 2.2);
        assert!(near(
            tinted.fill,
            [
                (dim + 0.5 * red) / alpha,
                dim / alpha,
                0x10 as f32 / 255.0 * 0.09 / alpha,
                alpha
            ]
        ));
        assert_eq!(tinted.frost, 3);
        assert!(!tinted.dark_content);
    }

    #[test]
    fn an_accent_over_glass_is_kept_as_light_or_dark_as_the_glass_keeps_what_is_behind() {
        let luminance = |[red, green, blue, _]: Color| {
            0.2126 * red.powf(2.2) + 0.7152 * green.powf(2.2) + 0.0722 * blue.powf(2.2)
        };
        let yellow = rgb(0xffd60a, 1.0);
        let navy = rgb(0x1a2a6c, 1.0);
        let darkened = within_glass(yellow, false);
        assert!((luminance(darkened) - 0.46_f32.powf(2.2)).abs() < 1e-4);
        // Its hue kept: red and green in the same proportion.
        assert!((darkened[0] / darkened[1] - yellow[0] / yellow[1]).abs() < 1e-3);
        assert!((luminance(within_glass(navy, true)) - 0.6_f32.powf(2.2)).abs() < 1e-4);
        // What already reads as the glass would have it is left as it is.
        assert_eq!(within_glass(navy, false), navy);
        assert_eq!(within_glass(yellow, true), yellow);
    }

    #[test]
    fn plain_surfaces_are_tinted_with_the_accent_as_far_as_chosen() {
        let plain = Style::new(Choices {
            accent: 0xff0000,
            surface_tint: 0.0,
            ..Choices::default()
        });
        assert_eq!(plain.card.background, WHITE);
        let tinted = Style::new(Choices {
            surface_tint: 0.5,
            accent: 0xff0000,
            ..Choices::default()
        });
        assert!(near(tinted.card.background, [1.0, 0.5, 0.5, 1.0]));
        assert_ne!(tinted.list.background, plain.list.background);
        assert_ne!(plain.list.background, WHITE);
        assert_ne!(tinted.dialog.background, plain.dialog.background);
        assert_eq!(tinted.card.foreground, plain.card.foreground);
        assert_eq!(tinted.glass(Tier::Card).fill, plain.glass(Tier::Card).fill);
    }

    #[test]
    fn thumb_is_tinted_with_surface_tint_in_light_and_dark_schemes() {
        let light_plain = Style::new(Choices {
            accent: 0xff0000,
            surface_tint: 0.0,
            ..Choices::default()
        });
        let light_tinted = Style::new(Choices {
            surface_tint: 0.5,
            accent: 0xff0000,
            ..Choices::default()
        });
        assert_eq!(light_plain.thumb, WHITE);
        assert!(
            near(light_tinted.thumb, [1.0, 0.5, 0.5, 1.0]),
            "light thumb must follow surface_tint: {:?}",
            light_tinted.thumb
        );

        let dark_plain = Style::new(Choices {
            scheme: Scheme::Dark,
            accent: 0xff0000,
            surface_tint: 0.0,
            ..Choices::default()
        });
        let dark_tinted = Style::new(Choices {
            scheme: Scheme::Dark,
            surface_tint: 0.5,
            accent: 0xff0000,
            ..Choices::default()
        });
        assert_ne!(
            dark_tinted.thumb, dark_plain.thumb,
            "dark thumb must follow surface_tint"
        );
        assert!(dark_tinted.thumb[0] > dark_plain.thumb[0]);
    }

    #[test]
    fn controls_set_into_glass_let_it_show() {
        let style = Style::new(Choices::default());
        assert_eq!(style.controls(true).fill, 0.04);
        assert_eq!(style.controls(false).pressed, 0.18);
        assert_eq!(dark().controls(false).fill, 0.09);
    }

    #[test]
    fn the_shell_kept_dark_is_dark_in_either_style() {
        let kept = Choices {
            shell_dark: true,
            ..Choices::default()
        };
        assert_eq!(kept.for_shell().scheme, Scheme::Dark);
        assert_eq!(Choices::default().for_shell().scheme, Scheme::Light);
        let dark = Choices {
            scheme: Scheme::Dark,
            ..Choices::default()
        };
        assert_eq!(dark.for_shell().scheme, Scheme::Dark);
    }
}
