//! Keyboard shortcuts: what they do, and the accelerators the session names
//! them by, `<Shift><Super>Tab` and the like.

use crate::seat::keyboard::{
    Keysym,
    xkb::{self, KEYSYM_CASE_INSENSITIVE},
};

/// The key above Tab, as accelerators name it.
pub const ABOVE_TAB: &str = "Above_Tab";

/// The modifiers a shortcut is held with, all of them and no others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Close,
    /// Opens the switcher on the window used before, or moves along it; a
    /// minimized window chosen comes back.
    SwitchWindows,
    /// The same, from the window used longest ago, or back along it.
    SwitchWindowsBackward,
    /// The switcher with the windows of the app in use only.
    SwitchGroup,
    SwitchGroupBackward,
    Minimize,
    /// Maximizes the focused window, or tiles it over all the screen while
    /// tiles keep room around them.
    Maximize,
    /// Puts a maximized or tiled window back as it was.
    Unmaximize,
    /// Tiles the focused window on a half of its output, or puts it back
    /// from the other half.
    Tile(Side),
    ToggleMaximized,
    ToggleFullscreen,
    SwitchLayout,
    SwitchLayoutBackward,
    Terminal,
    HomeFolder,
    LockScreen,
    /// Takes the shortcuts back from a window that has every key to itself.
    RestoreShortcuts,
    /// Shows how fast frames come, or hides it.
    PerformanceOverlay,
    /// Goes from the light style to the dark one, or back.
    ToggleStyle,
    Overview,
    /// Moves the windows aside to show the desktop, or brings them back.
    ShowDesktop,
    /// Moves the windows aside to show the desktop, telling subscribers
    /// home was gone to.
    Home,
    /// Calls the scratchpad up, or sends it away.
    Scratchpad,
    /// Sends the focused window into the scratchpad, or back out of it.
    MoveToScratchpad,
    SwitchWorkspace(WorkspaceTarget),
    /// Takes the focused window, and the workspace shown, to another.
    MoveToWorkspace(WorkspaceTarget),
    /// Runs a command through the shell.
    Command(String),
    /// The sound, the brightness and the media, which the shell looks after
    /// and which work on the lock screen too.
    Shell(ShellAction),
}

impl Action {
    /// Whether it works while a menu or a card holds the desktop, the card
    /// on the layer surface named `holder` if one does: the sound, the
    /// brightness, the media, screenshots, the layout typed in, locking the
    /// screen, and the card's own shortcut, which closes it.
    pub fn works_held(&self, holder: Option<&str>) -> bool {
        match self {
            Self::LockScreen | Self::SwitchLayout | Self::SwitchLayoutBackward => true,
            Self::Shell(action) => {
                action.works_held() || holder.is_some_and(|namespace| action.shows(namespace))
            }
            _ => false,
        }
    }

    /// Whether it works while the scratchpad is called up, which keeps the
    /// rest of the desktop out of reach: what works with the desktop held,
    /// sending the scratchpad away, and what acts on its windows or types
    /// into them.
    pub fn works_over_scratchpad(&self) -> bool {
        self.works_held(None)
            || matches!(
                self,
                Self::Scratchpad
                    | Self::MoveToScratchpad
                    | Self::Close
                    | Self::Minimize
                    | Self::Maximize
                    | Self::Unmaximize
                    | Self::Tile(_)
                    | Self::ToggleMaximized
                    | Self::ToggleFullscreen
                    | Self::RestoreShortcuts
                    | Self::PerformanceOverlay
                    | Self::Shell(ShellAction::ClipboardHistory | ShellAction::EmojiPicker)
            )
    }
}

/// What `meridian action` runs, each with the word it takes, if any.
pub const ACTION_NAMES: [&str; 40] = [
    "close",
    "minimize",
    "maximize",
    "unmaximize",
    "toggle-maximized",
    "toggle-fullscreen",
    "tile left|right",
    "switch-layout",
    "switch-layout-backward",
    "terminal",
    "home-folder",
    "lock-screen",
    "performance-overlay",
    "toggle-style",
    "overview",
    "show-desktop",
    "home",
    "scratchpad",
    "move-to-scratchpad",
    "switch-workspace WORKSPACE",
    "move-to-workspace WORKSPACE",
    "volume-up",
    "volume-down",
    "volume-mute",
    "mic-mute",
    "brightness-up",
    "brightness-down",
    "play-pause",
    "next-track",
    "previous-track",
    "show-apps",
    "search",
    "screenshot",
    "screenshot-screen",
    "screenshot-window",
    "record-screen",
    "clipboard-history",
    "emoji-picker",
    "pick-color",
    "power-button",
];

impl Action {
    /// The action `meridian action` names by `words`: those a shortcut runs,
    /// but for the switcher, which lasts only while keys are held.
    pub fn from_words(words: &[&str]) -> Option<Self> {
        Some(match words {
            ["close"] => Self::Close,
            ["minimize"] => Self::Minimize,
            ["maximize"] => Self::Maximize,
            ["unmaximize"] => Self::Unmaximize,
            ["toggle-maximized"] => Self::ToggleMaximized,
            ["toggle-fullscreen"] => Self::ToggleFullscreen,
            ["tile", "left"] => Self::Tile(Side::Left),
            ["tile", "right"] => Self::Tile(Side::Right),
            ["switch-layout"] => Self::SwitchLayout,
            ["switch-layout-backward"] => Self::SwitchLayoutBackward,
            ["terminal"] => Self::Terminal,
            ["home-folder"] => Self::HomeFolder,
            ["lock-screen"] => Self::LockScreen,
            ["performance-overlay"] => Self::PerformanceOverlay,
            ["toggle-style"] => Self::ToggleStyle,
            ["overview"] => Self::Overview,
            ["show-desktop"] => Self::ShowDesktop,
            ["home"] => Self::Home,
            ["scratchpad"] => Self::Scratchpad,
            ["move-to-scratchpad"] => Self::MoveToScratchpad,
            ["switch-workspace", target] => {
                Self::SwitchWorkspace(WorkspaceTarget::from_word(target)?)
            }
            ["move-to-workspace", target] => {
                Self::MoveToWorkspace(WorkspaceTarget::from_word(target)?)
            }
            [name] => Self::Shell(
                ShellAction::ALL
                    .into_iter()
                    .find(|action| action.name() == *name)?,
            ),
            _ => return None,
        })
    }

    /// What it is called, with what it takes.
    pub fn name(&self) -> String {
        let named = match self {
            Self::Close => "close",
            Self::SwitchWindows => "switch-windows",
            Self::SwitchWindowsBackward => "switch-windows-backward",
            Self::SwitchGroup => "switch-group",
            Self::SwitchGroupBackward => "switch-group-backward",
            Self::Minimize => "minimize",
            Self::Maximize => "maximize",
            Self::Unmaximize => "unmaximize",
            Self::Tile(Side::Left) => "tile left",
            Self::Tile(Side::Right) => "tile right",
            Self::ToggleMaximized => "toggle-maximized",
            Self::ToggleFullscreen => "toggle-fullscreen",
            Self::SwitchLayout => "switch-layout",
            Self::SwitchLayoutBackward => "switch-layout-backward",
            Self::Terminal => "terminal",
            Self::HomeFolder => "home-folder",
            Self::LockScreen => "lock-screen",
            Self::RestoreShortcuts => "restore-shortcuts",
            Self::PerformanceOverlay => "performance-overlay",
            Self::ToggleStyle => "toggle-style",
            Self::Overview => "overview",
            Self::ShowDesktop => "show-desktop",
            Self::Home => "home",
            Self::Scratchpad => "scratchpad",
            Self::MoveToScratchpad => "move-to-scratchpad",
            Self::SwitchWorkspace(target) => return format!("switch-workspace {}", target.name()),
            Self::MoveToWorkspace(target) => return format!("move-to-workspace {}", target.name()),
            Self::Command(command) => return format!("command {command}"),
            Self::Shell(action) => action.name(),
        };
        named.to_owned()
    }
}

/// A half of an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// What the shell is told to do, by the name of its action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellAction {
    VolumeUp,
    VolumeDown,
    VolumeMute,
    MicMute,
    BrightnessUp,
    BrightnessDown,
    PlayPause,
    NextTrack,
    PreviousTrack,
    ShowApps,
    Search,
    Screenshot,
    ScreenshotScreen,
    ScreenshotWindow,
    RecordScreen,
    ClipboardHistory,
    EmojiPicker,
    PickColor,
    /// Suspends, hibernates or powers off, as the settings ask.
    PowerButton,
    /// Opens the power menu of a phone or a tablet.
    PowerMenu,
}

impl ShellAction {
    pub const ALL: [Self; 20] = [
        Self::VolumeUp,
        Self::VolumeDown,
        Self::VolumeMute,
        Self::MicMute,
        Self::BrightnessUp,
        Self::BrightnessDown,
        Self::PlayPause,
        Self::NextTrack,
        Self::PreviousTrack,
        Self::ShowApps,
        Self::Search,
        Self::Screenshot,
        Self::ScreenshotScreen,
        Self::ScreenshotWindow,
        Self::RecordScreen,
        Self::ClipboardHistory,
        Self::EmojiPicker,
        Self::PickColor,
        Self::PowerButton,
        Self::PowerMenu,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::VolumeUp => "volume-up",
            Self::VolumeDown => "volume-down",
            Self::VolumeMute => "volume-mute",
            Self::MicMute => "mic-mute",
            Self::BrightnessUp => "brightness-up",
            Self::BrightnessDown => "brightness-down",
            Self::PlayPause => "play-pause",
            Self::NextTrack => "next-track",
            Self::PreviousTrack => "previous-track",
            Self::ShowApps => "show-apps",
            Self::Search => "search",
            Self::Screenshot => "screenshot",
            Self::ScreenshotScreen => "screenshot-screen",
            Self::ScreenshotWindow => "screenshot-window",
            Self::RecordScreen => "record-screen",
            Self::ClipboardHistory => "clipboard-history",
            Self::EmojiPicker => "emoji-picker",
            Self::PickColor => "pick-color",
            Self::PowerButton => "power-button",
            Self::PowerMenu => "power-menu",
        }
    }

    /// Whether it goes on again and again while its key is held.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::VolumeUp | Self::VolumeDown | Self::BrightnessUp | Self::BrightnessDown
        )
    }

    /// Whether it works while the session is locked: the media keys and the
    /// power button, which open nothing under the lock.
    pub fn works_locked(self) -> bool {
        matches!(
            self,
            Self::VolumeUp
                | Self::VolumeDown
                | Self::VolumeMute
                | Self::MicMute
                | Self::BrightnessUp
                | Self::BrightnessDown
                | Self::PlayPause
                | Self::NextTrack
                | Self::PreviousTrack
                | Self::PowerButton
        )
    }

    fn works_held(self) -> bool {
        !matches!(
            self,
            Self::ShowApps
                | Self::Search
                | Self::ClipboardHistory
                | Self::EmojiPicker
                | Self::PickColor
        )
    }

    fn shows(self, namespace: &str) -> bool {
        match self {
            Self::ShowApps => namespace.starts_with("app-grid"),
            _ => namespace == self.name(),
        }
    }
}

/// A workspace a shortcut goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceTarget {
    Left,
    Right,
    Last,
    /// Counted from 1.
    Number(usize),
    /// The one shown before.
    Back,
    /// The first with no windows.
    Empty,
}

impl WorkspaceTarget {
    /// A workspace as the `meridian` command names it: its number from 1,
    /// next, prev, back, last or empty.
    pub fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "next" => Self::Right,
            "prev" => Self::Left,
            "back" => Self::Back,
            "last" => Self::Last,
            "empty" => Self::Empty,
            number => Self::Number(number.parse().ok().filter(|&number| number > 0)?),
        })
    }

    pub fn name(self) -> String {
        match self {
            Self::Left => "prev".to_owned(),
            Self::Right => "next".to_owned(),
            Self::Last => "last".to_owned(),
            Self::Back => "back".to_owned(),
            Self::Empty => "empty".to_owned(),
            Self::Number(number) => number.to_string(),
        }
    }

    /// The index it names, from the active one of `count`; none past the
    /// last, and none for those that need more of the row to tell.
    pub fn index(self, active: usize, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let index = match self {
            Self::Left => active.saturating_sub(1),
            Self::Right => (active + 1).min(last),
            Self::Last => last,
            Self::Number(number) => number.checked_sub(1)?,
            Self::Back | Self::Empty => return None,
        };
        (index <= last).then_some(index)
    }
}

const SWITCH_TO: [&str; 12] = [
    "switch-to-workspace-1",
    "switch-to-workspace-2",
    "switch-to-workspace-3",
    "switch-to-workspace-4",
    "switch-to-workspace-5",
    "switch-to-workspace-6",
    "switch-to-workspace-7",
    "switch-to-workspace-8",
    "switch-to-workspace-9",
    "switch-to-workspace-10",
    "switch-to-workspace-11",
    "switch-to-workspace-12",
];

const MOVE_TO: [&str; 12] = [
    "move-to-workspace-1",
    "move-to-workspace-2",
    "move-to-workspace-3",
    "move-to-workspace-4",
    "move-to-workspace-5",
    "move-to-workspace-6",
    "move-to-workspace-7",
    "move-to-workspace-8",
    "move-to-workspace-9",
    "move-to-workspace-10",
    "move-to-workspace-11",
    "move-to-workspace-12",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: Modifiers,
    /// Lower case.
    pub keysym: Keysym,
    pub action: Action,
}

/// Reads an accelerator such as `<Shift><Super>Tab`. `disabled`, an empty
/// one and one that names no key are none.
pub fn parse_accelerator(text: &str) -> Option<(Modifiers, Keysym)> {
    let mut modifiers = Modifiers::default();
    let mut rest = text.trim();
    while let Some(tail) = rest.strip_prefix('<') {
        let (name, after) = tail.split_once('>')?;
        match name.to_ascii_lowercase().as_str() {
            "shift" => modifiers.shift = true,
            "control" | "ctrl" | "primary" => modifiers.ctrl = true,
            "alt" | "mod1" => modifiers.alt = true,
            "super" | "mod4" => modifiers.logo = true,
            _ => return None,
        }
        rest = after;
    }
    if rest.is_empty() {
        return None;
    }
    // Whatever the key above Tab types, it is looked for as the grave it
    // types in a US layout.
    if rest == ABOVE_TAB {
        return Some((modifiers, Keysym::grave));
    }
    let keysym = xkb::keysym_from_name(rest, KEYSYM_CASE_INSENSITIVE);
    (keysym != Keysym::NoSymbol).then(|| (modifiers, lower(keysym)))
}

/// The lower case keysym of a letter, and any other as it is.
pub fn lower(keysym: Keysym) -> Keysym {
    match keysym.key_char() {
        Some(character) if character.is_uppercase() => character
            .to_lowercase()
            .next()
            .map_or(keysym, |lower| xkb::utf32_to_keysym(u32::from(lower))),
        _ => keysym,
    }
}

/// A setting naming the accelerators for an action, and those it has by
/// default.
pub struct Binding {
    pub key: &'static str,
    pub action: Action,
    pub defaults: &'static [&'static str],
}

/// The window manager's shortcuts, as `org.gnome.desktop.wm.keybindings`
/// names them. Windows are not grouped by application, so switching
/// applications switches windows.
pub fn window_bindings() -> Vec<Binding> {
    let mut bindings = vec![
        binding("close", Action::Close, &["<Alt>F4"]),
        binding(
            "switch-applications",
            Action::SwitchWindows,
            &["<Super>Tab", "<Alt>Tab"],
        ),
        binding(
            "switch-applications-backward",
            Action::SwitchWindowsBackward,
            &["<Shift><Super>Tab", "<Shift><Alt>Tab"],
        ),
        binding("switch-windows", Action::SwitchWindows, &[]),
        binding(
            "switch-windows-backward",
            Action::SwitchWindowsBackward,
            &[],
        ),
        binding("switch-group", Action::SwitchGroup, &["<Alt>Above_Tab"]),
        binding(
            "switch-group-backward",
            Action::SwitchGroupBackward,
            &["<Shift><Alt>Above_Tab"],
        ),
        binding("minimize", Action::Minimize, &["<Super>h"]),
        binding("maximize", Action::Maximize, &["<Super>Up"]),
        binding(
            "unmaximize",
            Action::Unmaximize,
            &["<Super>Down", "<Alt>F5"],
        ),
        binding("toggle-maximized", Action::ToggleMaximized, &["<Alt>F10"]),
        binding(
            "switch-input-source",
            Action::SwitchLayout,
            &["<Super>space", "XF86Keyboard"],
        ),
        binding(
            "switch-input-source-backward",
            Action::SwitchLayoutBackward,
            &["<Shift><Super>space", "<Shift>XF86Keyboard"],
        ),
        binding(
            "switch-to-workspace-left",
            Action::SwitchWorkspace(WorkspaceTarget::Left),
            &["<Super>Page_Up", "<Super><Alt>Left"],
        ),
        binding(
            "switch-to-workspace-right",
            Action::SwitchWorkspace(WorkspaceTarget::Right),
            &["<Super>Page_Down", "<Super><Alt>Right"],
        ),
        binding(
            "switch-to-workspace-last",
            Action::SwitchWorkspace(WorkspaceTarget::Last),
            &["<Super>End"],
        ),
        binding(
            "move-to-workspace-left",
            Action::MoveToWorkspace(WorkspaceTarget::Left),
            &["<Shift><Super>Page_Up", "<Shift><Super><Alt>Left"],
        ),
        binding(
            "move-to-workspace-right",
            Action::MoveToWorkspace(WorkspaceTarget::Right),
            &["<Shift><Super>Page_Down", "<Shift><Super><Alt>Right"],
        ),
        binding(
            "move-to-workspace-last",
            Action::MoveToWorkspace(WorkspaceTarget::Last),
            &["<Shift><Super>End"],
        ),
    ];
    for (number, (switch, moving)) in SWITCH_TO.into_iter().zip(MOVE_TO).enumerate() {
        let first = number == 0;
        let target = WorkspaceTarget::Number(number + 1);
        bindings.push(binding(
            switch,
            Action::SwitchWorkspace(target),
            if first { &["<Super>Home"] } else { &[] },
        ));
        bindings.push(binding(
            moving,
            Action::MoveToWorkspace(target),
            if first { &["<Shift><Super>Home"] } else { &[] },
        ));
    }
    bindings
}

/// Meridian's own, as `org.meridian.keybindings` names them.
pub fn meridian_bindings() -> Vec<Binding> {
    vec![
        binding("terminal", Action::Terminal, &["<Super>Return"]),
        binding("home-folder", Action::HomeFolder, &["<Super>e"]),
        binding("lock-screen", Action::LockScreen, &["<Super>l"]),
        binding("overview", Action::Overview, &["<Super>s"]),
        binding("show-desktop", Action::ShowDesktop, &["<Super>d"]),
        binding("scratchpad", Action::Scratchpad, &["<Super>Above_Tab"]),
        binding(
            "move-to-scratchpad",
            Action::MoveToScratchpad,
            &["<Shift><Super>Above_Tab"],
        ),
        binding("tile-left", Action::Tile(Side::Left), &["<Super>Left"]),
        binding("tile-right", Action::Tile(Side::Right), &["<Super>Right"]),
        binding("toggle-fullscreen", Action::ToggleFullscreen, &["<Super>f"]),
        shell_binding(ShellAction::ShowApps, &["<Super>a"]),
        shell_binding(ShellAction::Search, &["<Super>x"]),
        shell_binding(ShellAction::Screenshot, &["Print"]),
        shell_binding(ShellAction::ScreenshotScreen, &["<Control>Print"]),
        shell_binding(ShellAction::ScreenshotWindow, &["<Shift>Print"]),
        shell_binding(ShellAction::RecordScreen, &["<Control><Shift>Print"]),
        shell_binding(ShellAction::ClipboardHistory, &["<Super>v"]),
        shell_binding(ShellAction::EmojiPicker, &["<Super>period"]),
        shell_binding(ShellAction::PickColor, &["<Shift><Super>c"]),
        binding(
            "restore-shortcuts",
            Action::RestoreShortcuts,
            &["<Super>Escape", "<Super>Insert"],
        ),
        binding(
            "performance-overlay",
            Action::PerformanceOverlay,
            &["<Shift><Super>F12"],
        ),
        binding("toggle-style", Action::ToggleStyle, &["<Control><Super>t"]),
        shell_binding(ShellAction::VolumeUp, &["XF86AudioRaiseVolume"]),
        shell_binding(ShellAction::VolumeDown, &["XF86AudioLowerVolume"]),
        shell_binding(ShellAction::VolumeMute, &["XF86AudioMute"]),
        shell_binding(ShellAction::MicMute, &["XF86AudioMicMute"]),
        shell_binding(ShellAction::BrightnessUp, &["XF86MonBrightnessUp"]),
        shell_binding(ShellAction::BrightnessDown, &["XF86MonBrightnessDown"]),
        shell_binding(ShellAction::PlayPause, &["XF86AudioPlay", "XF86AudioPause"]),
        shell_binding(ShellAction::NextTrack, &["XF86AudioNext"]),
        shell_binding(ShellAction::PreviousTrack, &["XF86AudioPrev"]),
    ]
}

fn shell_binding(action: ShellAction, defaults: &'static [&'static str]) -> Binding {
    binding(action.name(), Action::Shell(action), defaults)
}

fn binding(key: &'static str, action: Action, defaults: &'static [&'static str]) -> Binding {
    Binding {
        key,
        action,
        defaults,
    }
}

/// The shortcuts of each binding's accelerators.
pub fn shortcuts_of(bindings: impl IntoIterator<Item = (Binding, Vec<String>)>) -> Vec<Shortcut> {
    bindings
        .into_iter()
        .flat_map(|(binding, accelerators)| {
            accelerators
                .iter()
                .filter_map(|accelerator| parse_accelerator(accelerator))
                .map(|(modifiers, keysym)| Shortcut {
                    modifiers,
                    keysym,
                    action: binding.action.clone(),
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Shortcuts that run a command, from `(command, accelerator)`; one
/// without a command or an accelerator is off.
pub fn command_shortcuts(entries: impl IntoIterator<Item = (String, String)>) -> Vec<Shortcut> {
    entries
        .into_iter()
        .filter(|(command, _)| !command.is_empty())
        .filter_map(|(command, accelerator)| {
            parse_accelerator(&accelerator).map(|(modifiers, keysym)| Shortcut {
                modifiers,
                keysym,
                action: Action::Command(command),
            })
        })
        .collect()
}

/// The shortcuts every binding has by default, Meridian's own first: the
/// first that matches the keys held is the one they run.
pub fn default_shortcuts() -> Vec<Shortcut> {
    shortcuts_of(
        meridian_bindings()
            .into_iter()
            .chain(window_bindings())
            .map(|binding| {
                let defaults = binding
                    .defaults
                    .iter()
                    .map(|&text| text.to_owned())
                    .collect();
                (binding, defaults)
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_and_the_key_are_read() {
        let (modifiers, keysym) = parse_accelerator("<Shift><Super>Tab").unwrap();
        assert_eq!(
            modifiers,
            Modifiers {
                shift: true,
                logo: true,
                ..Modifiers::default()
            }
        );
        assert_eq!(keysym, Keysym::Tab);
    }

    #[test]
    fn letters_are_kept_lower_case() {
        assert_eq!(parse_accelerator("<Super>Q").unwrap().1, Keysym::q);
        assert!(parse_accelerator("<Primary>h").unwrap().0.ctrl);
    }

    #[test]
    fn the_key_above_tab_is_the_grave_key() {
        let (modifiers, keysym) = parse_accelerator("<Alt>Above_Tab").unwrap();
        assert!(modifiers.alt);
        assert_eq!(keysym, Keysym::grave);
    }

    #[test]
    fn nothing_is_read_from_what_names_no_key() {
        assert_eq!(parse_accelerator("disabled"), None);
        assert_eq!(parse_accelerator(""), None);
        assert_eq!(parse_accelerator("<Super>"), None);
        assert_eq!(parse_accelerator("<Hyper>a"), None);
    }

    #[test]
    fn a_command_needs_both_its_command_and_its_shortcut() {
        let shortcuts = command_shortcuts([
            ("true".to_owned(), "<Super>b".to_owned()),
            (String::new(), "<Super>c".to_owned()),
            ("false".to_owned(), String::new()),
        ]);
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts[0].action, Action::Command("true".to_owned()));
    }

    #[test]
    fn workspace_targets_stay_within_those_there_are() {
        assert_eq!(WorkspaceTarget::Left.index(0, 3), Some(0));
        assert_eq!(WorkspaceTarget::Right.index(2, 3), Some(2));
        assert_eq!(WorkspaceTarget::Last.index(0, 3), Some(2));
        assert_eq!(WorkspaceTarget::Number(3).index(0, 3), Some(2));
        assert_eq!(WorkspaceTarget::Number(4).index(0, 3), None);
        assert_eq!(WorkspaceTarget::Number(0).index(0, 3), None);
    }

    #[test]
    fn alt_f4_closes_by_default() {
        let close = default_shortcuts()
            .into_iter()
            .find(|shortcut| shortcut.action == Action::Close)
            .unwrap();
        assert!(close.modifiers.alt);
        assert_eq!(close.keysym, Keysym::F4);
    }

    #[test]
    fn a_card_open_closes_on_its_own_shortcut_alone() {
        let shell = Action::Shell;
        assert!(shell(ShellAction::ShowApps).works_held(Some("app-grid-folder")));
        assert!(shell(ShellAction::Search).works_held(Some("search")));
        assert!(!shell(ShellAction::Search).works_held(Some("app-grid")));
        assert!(!shell(ShellAction::ClipboardHistory).works_held(None));
        assert!(shell(ShellAction::VolumeUp).works_held(Some("search")));
        assert!(shell(ShellAction::ScreenshotWindow).works_held(None));
        assert!(Action::LockScreen.works_held(None));
        assert!(!Action::Overview.works_held(Some("search")));
        assert!(!Action::SwitchWorkspace(WorkspaceTarget::Right).works_held(None));
    }
}
