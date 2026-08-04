use std::path::PathBuf;

use smithay::utils::{Physical, Size};

/// How Meridian is started: where it draws, and what it runs.
#[derive(Debug, Clone)]
pub struct Config {
    pub backend: BackendKind,
    /// Mode of every output the backend creates; each output's preferred
    /// mode when unset.
    pub output_size: Option<Size<i32, Physical>>,
    /// The control socket. `None` puts it in `$XDG_RUNTIME_DIR`, named after
    /// the Wayland socket.
    pub control_socket: Option<PathBuf>,
    /// A shell command run once the compositor is up.
    pub startup: Option<String>,
    pub look: Look,
    pub animations: Animations,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: None,
            control_socket: None,
            startup: None,
            look: Look::default(),
            animations: Animations::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Outputs of nothing but memory, drawn on the first GPU's render node.
    Headless { outputs: usize },
}

/// What the desktop looks like.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// Shown where no window or wallpaper is, as linear 0..1 RGBA.
    pub background: [f32; 4],
    pub dark: bool,
    pub buttons: ButtonLayout,
    /// A Pango font description.
    pub title_font: String,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            background: [0.0, 0.0, 0.0, 1.0],
            dark: false,
            buttons: ButtonLayout::default(),
            title_font: "Adwaita Sans Bold 11".to_owned(),
        }
    }
}

/// How windows go between states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animations {
    pub enabled: bool,
    /// How many times faster than usual they play.
    pub speed: f64,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enabled: true,
            speed: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowButton {
    Close,
    Maximize,
    Minimize,
}

/// The titlebar buttons on each side, from the outer edge in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonLayout {
    pub left: Vec<WindowButton>,
    pub right: Vec<WindowButton>,
}

impl Default for ButtonLayout {
    fn default() -> Self {
        Self {
            left: Vec::new(),
            right: vec![WindowButton::Close],
        }
    }
}

impl ButtonLayout {
    /// Reads the `button-layout` notation, `"minimize:maximize,close"`.
    /// Unknown names, the app menu among them, are left out.
    pub fn parse(value: &str) -> Self {
        let side = |part: &str| {
            part.split(',')
                .filter_map(|name| match name.trim() {
                    "close" => Some(WindowButton::Close),
                    "maximize" => Some(WindowButton::Maximize),
                    "minimize" => Some(WindowButton::Minimize),
                    _ => None,
                })
                .collect()
        };
        let (left, right) = value.split_once(':').unwrap_or((value, ""));
        Self {
            left: side(left),
            right: side(right).into_iter().rev().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_layout_lists_each_side_from_its_edge() {
        let layout = ButtonLayout::parse("appmenu,minimize:maximize,close");
        assert_eq!(layout.left, [WindowButton::Minimize]);
        assert_eq!(layout.right, [WindowButton::Close, WindowButton::Maximize]);
    }

    #[test]
    fn button_layout_without_a_colon_is_all_left() {
        let layout = ButtonLayout::parse("close");
        assert_eq!(layout.left, [WindowButton::Close]);
        assert!(layout.right.is_empty());
    }
}
