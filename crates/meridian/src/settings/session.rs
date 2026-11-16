//! The session's settings, read from `GSettings` and Meridian's settings
//! files on a thread of their own: `GSettings` only tells of changes
//! through a `GLib` main loop. Every change reads them all again and hands
//! them to the compositor.

use std::{
    cell::RefCell,
    io,
    os::fd::{AsFd, AsRawFd},
    path::Path,
    rc::Rc,
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

use calloop::channel::Sender;
use gio::prelude::*;
use meridian_text::Font;
use tracing::warn;

use super::{
    AccelProfile, BorderGradient, ButtonLayout, ClickMethod, Desktop, Hinting, Input, KeyRepeat,
    KeyboardLayout, MinimizeEffect, Placement, SendEvents, Shading, WindowBorder, WorkspaceCount,
    parse_color,
    shortcuts::{Binding, command_shortcuts, meridian_bindings, shortcuts_of, window_bindings},
    style,
};
use crate::{
    config::SettingsSource,
    control::{Response, StyleAsk},
};

const WM: &str = "org.gnome.desktop.wm.preferences";
const INTERFACE: &str = "org.gnome.desktop.interface";
const BACKGROUND: &str = "org.gnome.desktop.background";
const INPUT_SOURCES: &str = "org.gnome.desktop.input-sources";
const KEYBOARD: &str = "org.gnome.desktop.peripherals.keyboard";
const MOUSE: &str = "org.gnome.desktop.peripherals.mouse";
const TOUCHPAD: &str = "org.gnome.desktop.peripherals.touchpad";
const KEYBINDINGS: &str = "org.gnome.desktop.wm.keybindings";
const A11Y: &str = "org.gnome.desktop.a11y.interface";
const APPEARANCE: &str = "org.meridian.appearance";
const MERIDIAN_KEYBINDINGS: &str = "org.meridian.keybindings";
const BEHAVIOUR: &str = "org.meridian.behaviour";
const CUSTOM_SHORTCUTS: &str = "custom-shortcuts";

thread_local! {
    static CONFIG: RefCell<Option<meridian_config::Store>> = const { RefCell::new(None) };
    static STYLE_KEYS: RefCell<Option<style::Keys>> = const { RefCell::new(None) };
}

pub(crate) enum SettingsTold {
    Desktop(Box<Desktop>),
    Style(Box<Response>),
}

/// Reads the session's settings until dropped.
pub struct Watcher {
    main_loop: glib::MainLoop,
    thread: Option<JoinHandle<()>>,
    told: Sender<SettingsTold>,
}

impl Watcher {
    /// Returns the settings as they are, and hands them over again whenever
    /// they change.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(
        source: SettingsSource,
        told: Sender<SettingsTold>,
    ) -> io::Result<(Self, Desktop)> {
        let (started, starting) = mpsc::channel();
        let changed = told.clone();
        let thread = thread::Builder::new()
            .name("settings".to_owned())
            .spawn(move || {
                let context = glib::MainContext::new();
                let main_loop = glib::MainLoop::new(Some(&context), false);
                // Settings emit their signals in the context that was the
                // thread's default when they were made.
                let pushed = context.with_thread_default(|| {
                    let store = Rc::new(Store::open(&source));
                    CONFIG.set(store.config.clone());
                    STYLE_KEYS.set(Some(store.style_keys()));
                    let read = store.read();
                    let watched = Rc::downgrade(&store);
                    let files = store.connect_changed(move || {
                        if let Some(store) = watched.upgrade() {
                            let read = Box::new(store.read());
                            let _ = changed.send(SettingsTold::Desktop(read));
                        }
                    });
                    // Handed out once it runs: a quit before then is lost.
                    let mut started = Some((started, (main_loop.clone(), read)));
                    glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
                        if let Some((started, watcher)) = started.take() {
                            let _ = started.send(watcher);
                        }
                        glib::ControlFlow::Break
                    })
                    .attach(Some(&context));
                    main_loop.run();
                    // Its closure is this thread's alone, so it goes here,
                    // not with the last of the context wherever that is.
                    if let Some(files) = files {
                        files.destroy();
                    }
                });
                if pushed.is_err() {
                    warn!("the settings thread could not take its main context");
                }
            })?;
        let (main_loop, read) = starting
            .recv()
            .map_err(|_| io::Error::other("the settings thread stopped starting"))?;
        Ok((
            Self {
                main_loop,
                thread: Some(thread),
                told,
            },
            read,
        ))
    }
}

impl Watcher {
    /// Keeps how much brighter or dimmer than the light calls for the
    /// brightness was set by hand.
    pub fn keep_brightness_offset(&self, offset: f64) {
        self.main_loop.context().invoke(move || {
            CONFIG.with_borrow(|config| {
                let kept = config.as_ref().map(|config| {
                    config.update::<meridian_config::groups::Displays>(|displays| {
                        displays.auto_brightness_offset = offset.clamp(-1.0, 1.0);
                    })
                });
                if let Some(Err(error)) = kept {
                    warn!("the brightness offset {offset} was not kept: {error}");
                }
            });
        });
    }
}

impl Watcher {
    pub(crate) fn ask_style(&self, ask: StyleAsk, answered: bool) {
        let told = self.told.clone();
        self.main_loop.context().invoke(move || {
            let response = STYLE_KEYS.with_borrow(|keys| match keys {
                Some(keys) => keys.answer(ask),
                None => Err("no settings here".to_owned()),
            });
            let response = response.unwrap_or_else(|error| {
                if !answered {
                    warn!("the style was not changed: {error}");
                }
                Response::error(error)
            });
            if answered {
                let _ = told.send(SettingsTold::Style(Box::new(response)));
            }
        });
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.main_loop.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Store {
    style_keys: (
        Option<gio::SettingsSchemaSource>,
        Option<gio::SettingsBackend>,
    ),
    wm: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    a11y: Option<gio::Settings>,
    background: Option<gio::Settings>,
    input_sources: Option<gio::Settings>,
    keyboard: Option<gio::Settings>,
    mouse: Option<gio::Settings>,
    touchpad: Option<gio::Settings>,
    keybindings: Option<gio::Settings>,
    appearance: Option<gio::Settings>,
    meridian_keybindings: Option<gio::Settings>,
    config: Option<meridian_config::Store>,
    behaviour: Option<gio::Settings>,
}

const BEHAVIOUR_KEYS: [&str; 2] = ["pointer-hides-while-typing", "pointer-hides-when-still"];

impl Store {
    #[expect(
        clippy::too_many_lines,
        reason = "one schema after another, in the order they are read"
    )]
    fn open(source: &SettingsSource) -> Self {
        let (schemas, backend) = match source {
            SettingsSource::Keyfile { file, schemas, .. } => (
                gio::SettingsSchemaSource::from_directory(
                    schemas,
                    gio::SettingsSchemaSource::default().as_ref(),
                    false,
                )
                .inspect_err(|error| warn!("no schemas in {}: {error}", schemas.display()))
                .ok(),
                Some(gio::keyfile_settings_backend_new(
                    &path_text(file),
                    "/",
                    None,
                )),
            ),
            SettingsSource::Session | SettingsSource::Fixed => {
                (gio::SettingsSchemaSource::default(), None)
            }
        };
        let style_keys = (schemas.clone(), backend.clone());
        let open = |id: &str, keys: &[&str]| {
            let schema = schemas.as_ref()?.lookup(id, true);
            let Some(schema) = schema.filter(|schema| keys.iter().all(|key| schema.has_key(key)))
            else {
                warn!("settings schema {id} is not installed or lacks keys, using defaults");
                return None;
            };
            Some(gio::Settings::new_full(&schema, backend.as_ref(), None))
        };
        let binding_keys = |bindings: &[Binding]| {
            bindings
                .iter()
                .map(|binding| binding.key)
                .collect::<Vec<_>>()
        };
        let mut meridian_keys = binding_keys(&meridian_bindings());
        meridian_keys.push(CUSTOM_SHORTCUTS);
        Self {
            style_keys,
            wm: open(WM, &["button-layout", "titlebar-font"]),
            interface: open(
                INTERFACE,
                &[
                    "color-scheme",
                    "enable-animations",
                    "icon-theme",
                    "cursor-theme",
                    "cursor-size",
                    "font-hinting",
                    "font-name",
                ],
            ),
            a11y: open(A11Y, &["reduced-motion"]),
            background: open(
                BACKGROUND,
                &[
                    "primary-color",
                    "secondary-color",
                    "color-shading-type",
                    "picture-uri",
                    "picture-uri-dark",
                    "picture-options",
                ],
            ),
            input_sources: open(INPUT_SOURCES, &["sources", "xkb-options"]),
            keyboard: open(KEYBOARD, &["repeat", "repeat-interval", "delay"]),
            mouse: open(
                MOUSE,
                &["speed", "natural-scroll", "left-handed", "accel-profile"],
            ),
            touchpad: open(
                TOUCHPAD,
                &[
                    "speed",
                    "natural-scroll",
                    "tap-to-click",
                    "two-finger-scrolling-enabled",
                    "edge-scrolling-enabled",
                    "disable-while-typing",
                    "left-handed",
                    "accel-profile",
                    "click-method",
                    "send-events",
                ],
            ),
            keybindings: open(KEYBINDINGS, &binding_keys(&window_bindings())),
            appearance: open(
                APPEARANCE,
                &[
                    "animation-speed",
                    "minimize-effect",
                    "glass",
                    "glass-clarity",
                ],
            ),
            meridian_keybindings: open(MERIDIAN_KEYBINDINGS, &meridian_keys),
            config: match source {
                SettingsSource::Keyfile { config, .. } => Some(config.clone()),
                SettingsSource::Session => Some(meridian_config::Store::desktop()),
                SettingsSource::Fixed => None,
            },
            behaviour: open(BEHAVIOUR, &BEHAVIOUR_KEYS),
        }
    }

    fn style_keys(&self) -> style::Keys {
        let (schemas, backend) = self.style_keys.clone();
        style::Keys::new(schemas, backend)
    }

    fn connect_changed(&self, changed: impl Fn() + Clone + 'static) -> Option<glib::Source> {
        for settings in [
            &self.wm,
            &self.interface,
            &self.a11y,
            &self.background,
            &self.input_sources,
            &self.keyboard,
            &self.mouse,
            &self.touchpad,
            &self.keybindings,
            &self.appearance,
            &self.meridian_keybindings,
            &self.behaviour,
        ]
        .into_iter()
        .flatten()
        {
            let changed = changed.clone();
            settings.connect_changed(None, move |_, _| changed());
        }
        let watcher = self.config.as_ref().map(meridian_config::Store::watch);
        match watcher {
            Some(Ok(watcher)) => {
                let fd = watcher.as_fd().as_raw_fd();
                // Called on this thread only, by the context it is attached
                // to, which the settings were made in.
                let mut followed = glib::thread_guard::ThreadGuard::new((watcher, changed));
                let source = glib_unix::fd_source_new(
                    fd,
                    glib::IOCondition::IN,
                    Some("settings files"),
                    glib::Priority::DEFAULT,
                    move |_, _| {
                        let (watcher, changed) = followed.get_mut();
                        if !watcher.changed().is_empty() {
                            changed();
                        }
                        glib::ControlFlow::Continue
                    },
                );
                source.attach(Some(&glib::MainContext::ref_thread_default()));
                Some(source)
            }
            Some(Err(error)) => {
                warn!("the settings files are not followed: {error}");
                None
            }
            None => None,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one key after another, in the order of the settings"
    )]
    fn read(&self) -> Desktop {
        let mut desktop = Desktop::default();
        let look = &mut desktop.look;
        if let Some(wm) = &self.wm {
            look.buttons = ButtonLayout::parse(&wm.string("button-layout"));
        }
        // Titles are in the font the session names for them, else in its
        // interface font in bold.
        let named = |settings: &Option<gio::Settings>, key: &str| {
            settings
                .as_ref()
                .map(|settings| settings.string(key))
                .filter(|font| !font.is_empty())
        };
        look.title_font = match (
            named(&self.wm, "titlebar-font"),
            named(&self.interface, "font-name"),
        ) {
            (Some(title), _) => Font::from_description(&title),
            (None, Some(interface)) => Font::from_description(&interface).bold(),
            (None, None) => Font::HEADING,
        };
        if let Some(interface) = &self.interface {
            look.dark = interface.string("color-scheme") == "prefer-dark";
            look.icon_theme = interface.string("icon-theme").into();
            look.cursor_theme = interface.string("cursor-theme").into();
            look.cursor_size = u32::try_from(interface.int("cursor-size")).unwrap_or_default();
            look.hinting = Hinting::parse(&interface.string("font-hinting"));
            desktop.animations.enabled = interface.boolean("enable-animations");
        }
        if let Some(a11y) = &self.a11y {
            desktop.animations.reduced = reduces_motion(&a11y.value("reduced-motion"));
        }
        if let Some(background) = &self.background {
            let wallpaper = &mut look.wallpaper;
            let color = |key: &str| parse_color(&background.string(key));
            wallpaper.primary = color("primary-color").unwrap_or(wallpaper.primary);
            wallpaper.secondary = color("secondary-color").unwrap_or(wallpaper.secondary);
            wallpaper.shading = Shading::parse(&background.string("color-shading-type"));
            wallpaper.picture = background.string("picture-uri").into();
            wallpaper.dark_picture = background.string("picture-uri-dark").into();
            wallpaper.placement = Placement::parse(&background.string("picture-options"));
        }
        if let Some(appearance) = &self.appearance {
            desktop.animations.speed = appearance.double("animation-speed");
            desktop.glass = appearance.boolean("glass");
            desktop.glass_clarity = appearance.double("glass-clarity");
            if appearance
                .settings_schema()
                .is_some_and(|schema| schema.has_key("glass-tint"))
                && appearance.boolean("glass-tint")
            {
                look.glass_tint =
                    meridian_accent::glass_tint(appearance.double("glass-tint-strength"));
            }
            if appearance.string("minimize-effect") == "magic-lamp" {
                desktop.animations.minimize = MinimizeEffect::MagicLamp;
            }
            look.border = window_border(appearance);
        }
        look.accent =
            meridian_accent::from_settings(self.interface.as_ref(), self.appearance.as_ref());
        let input = &mut desktop.input;
        if let Some(sources) = &self.input_sources {
            let listed: Vec<(String, String)> = sources.value("sources").get().unwrap_or_default();
            let options: Vec<String> = sources
                .strv("xkb-options")
                .iter()
                .map(ToString::to_string)
                .collect();
            input.layout = KeyboardLayout::from_sources(
                listed.iter().map(|(kind, id)| (kind.as_str(), id.as_str())),
                &options,
            );
        }
        if let Some(keyboard) = &self.keyboard {
            input.repeat = KeyRepeat::from_session(
                keyboard.boolean("repeat"),
                keyboard.uint("repeat-interval"),
                keyboard.uint("delay"),
            );
        }
        self.read_pointers(input);
        self.read_shortcuts(input);
        if let Some(config) = &self.config {
            read_displays(&mut desktop, config.get());
            desktop.live_previews = config.get::<meridian_config::groups::Dock>().live_previews;
        }
        if let Some(behaviour) = &self.behaviour {
            desktop.behaviour.pointer_hides_while_typing =
                behaviour.boolean("pointer-hides-while-typing");
            let still = behaviour.uint("pointer-hides-when-still");
            desktop.behaviour.pointer_hides_when_still =
                (still > 0).then(|| Duration::from_secs(still.into()));
        }
        if let Some(config) = &self.config {
            read_device(&mut desktop.behaviour, config);
            let performance = config.get::<meridian_config::groups::Performance>();
            desktop.behaviour.performance_overlay = performance.overlay;
            desktop.behaviour.cpu_for_focused_app = performance.cpu_for_focused_app;
            desktop.behaviour.vram_for_focused_app = performance.vram_for_focused_app;
            desktop.behaviour.on_screen_keyboard_opens =
                config.get::<meridian_config::groups::Keyboard>().opens;
            desktop.behaviour.screen_time =
                config.get::<meridian_config::groups::Privacy>().screen_time;
            let toggles = config.get::<meridian_config::groups::Toggles>();
            desktop.behaviour.rotation_locked = toggles.rotation_locked;
            desktop.behaviour.on_screen_keyboard_pinned = toggles.on_screen_keyboard_pinned;
            read_windows(&mut desktop.behaviour, &config.get());
            desktop.window_rules = super::rules::read_window_rules(&config.get());
            desktop.behaviour.power_button =
                config.get::<meridian_config::groups::Power>().power_button;
            let workspaces = config.get::<meridian_config::groups::Workspaces>();
            if !workspaces.dynamic {
                desktop.workspaces =
                    WorkspaceCount::Fixed(usize::try_from(workspaces.count.max(1)).unwrap_or(1));
            }
            let sound = config.get::<meridian_config::groups::Sound>();
            desktop.vibration = super::Vibration {
                long_press: sound.vibrate_long_press,
                edges: sound.vibrate_edges,
                keys: sound.vibrate_keys,
                controls: sound.vibrate_controls,
                strength: sound
                    .vibration_strength
                    .clamp(meridian_config::groups::Sound::LEAST_VIBRATION, 1.0),
            };
        }
        desktop
    }

    fn read_shortcuts(&self, input: &mut Input) {
        let accelerators = |settings: &Option<gio::Settings>, bindings: Vec<Binding>| {
            bindings
                .into_iter()
                .map(|binding| {
                    let listed = match settings {
                        Some(settings) => settings
                            .strv(binding.key)
                            .iter()
                            .map(ToString::to_string)
                            .collect(),
                        None => binding
                            .defaults
                            .iter()
                            .map(|&text| text.to_owned())
                            .collect(),
                    };
                    (binding, listed)
                })
                .collect::<Vec<_>>()
        };
        // Meridian's own first, which win where the window manager's
        // settings name the same keys: the system's switch-group takes
        // Super with the key above Tab, the scratchpad's.
        input.shortcuts = shortcuts_of(
            accelerators(&self.meridian_keybindings, meridian_bindings())
                .into_iter()
                .chain(accelerators(&self.keybindings, window_bindings())),
        );
        if let Some(meridian) = &self.meridian_keybindings {
            let custom: Vec<(String, String, String)> =
                meridian.value(CUSTOM_SHORTCUTS).get().unwrap_or_default();
            input.shortcuts.extend(command_shortcuts(
                custom
                    .into_iter()
                    .map(|(_, command, accelerator)| (command, accelerator)),
            ));
        }
    }

    fn read_pointers(&self, input: &mut Input) {
        if let Some(mouse) = &self.mouse {
            input.mouse.speed = mouse.double("speed");
            input.mouse.natural_scroll = mouse.boolean("natural-scroll");
            input.mouse.left_handed = mouse.boolean("left-handed");
            input.mouse.accel = AccelProfile::parse(&mouse.string("accel-profile"));
        }
        if let Some(pad) = &self.touchpad {
            let touchpad = &mut input.touchpad;
            touchpad.speed = pad.double("speed");
            touchpad.natural_scroll = pad.boolean("natural-scroll");
            touchpad.tap_to_click = pad.boolean("tap-to-click");
            touchpad.two_finger_scroll = pad.boolean("two-finger-scrolling-enabled");
            touchpad.edge_scroll = pad.boolean("edge-scrolling-enabled");
            touchpad.disable_while_typing = pad.boolean("disable-while-typing");
            touchpad.left_handed = match pad.string("left-handed").as_str() {
                "left" => Some(true),
                "right" => Some(false),
                _ => None,
            };
            touchpad.accel = AccelProfile::parse(&pad.string("accel-profile"));
            touchpad.click = ClickMethod::parse(&pad.string("click-method"));
            touchpad.send_events = SendEvents::parse(&pad.string("send-events"));
        }
    }
}

fn read_windows(behaviour: &mut super::Behaviour, windows: &meridian_config::groups::Windows) {
    behaviour.resize_with_right_button = windows.resize_with_right_button;
    behaviour.edge_tiling = windows.edge_tiling;
    behaviour.cascade_windows = windows.cascade_windows;
    behaviour.swallow_terminals = windows.swallow_terminals;
    let (inner, outer) = windows.gaps();
    behaviour.tile_gaps = super::TileGaps {
        inner: i32::try_from(inner).unwrap_or(0),
        outer: i32::try_from(outer).unwrap_or(0),
    };
    behaviour.snap_layouts = windows.snap_layouts;
    behaviour.hot_corner = windows.hot_corner;
    behaviour.overview_hides_top_bar = windows.overview_hides_top_bar;
    behaviour.overview_hides_dock = windows.overview_hides_dock;
}

fn read_device(behaviour: &mut super::Behaviour, config: &meridian_config::Store) {
    use meridian_config::{Device, groups::DeviceSettings};
    let device = meridian_device::of(&config.get());
    let settings: DeviceSettings = config.clone().on(device).get();
    behaviour.mobile_layout = device == Device::Phone;
    behaviour.handheld = device.handheld();
    behaviour.num_lock_at_start = settings.num_lock_at_start;
    behaviour.double_tap_to_wake = settings.double_tap_to_wake;
    behaviour.bottom_edge_gestures = settings.bottom_edge_gestures;
}

fn read_displays(desktop: &mut Desktop, displays: meridian_config::groups::Displays) {
    use meridian_config::groups::{Displays, VariableRefreshRate};
    let sdr = Displays::SDR_BRIGHTNESS;
    let temperatures = Displays::NIGHT_LIGHT_TEMPERATURES;
    desktop.layouts = displays.layouts;
    desktop.eight_bit = displays.eight_bit;
    desktop.sdr_brightness = Some(displays.sdr_brightness.clamp(*sdr.start(), *sdr.end()));
    desktop.hdr_peaks = displays.hdr_peak;
    desktop.variable_refresh_rate_always =
        displays.variable_refresh_rate == VariableRefreshRate::Always;
    desktop.full_rate_pointer = displays.full_rate_pointer;
    desktop.overlay_planes_off = !displays.overlay_planes;
    desktop.night_light = super::NightLight {
        enabled: displays.night_light,
        temperature: (displays.night_light_temperature)
            .clamp(*temperatures.start(), *temperatures.end()),
        scheduled: displays.night_light_scheduled,
        from: displays.night_light_from.min(Displays::LAST_HOUR),
        to: displays.night_light_to.min(Displays::LAST_HOUR),
    };
    desktop.auto_brightness = super::AutoBrightness {
        enabled: displays.auto_brightness,
        offset: displays.auto_brightness_offset.clamp(-1.0, 1.0),
        lowest: (displays.lowest_brightness).clamp(0.0, Displays::MOST_LOWEST_BRIGHTNESS),
    };
}

fn window_border(appearance: &gio::Settings) -> Option<WindowBorder> {
    let installed = appearance
        .settings_schema()
        .is_some_and(|schema| schema.has_key("window-borders"));
    if !installed || !appearance.boolean("window-borders") {
        return None;
    }
    let gradient = |key: &str| {
        let value = appearance.value(key);
        let (start, end, angle) = value.get::<(String, String, u32)>().unwrap_or_else(|| {
            warn!(
                "the window border colours in {key} are not {}",
                value.type_()
            );
            Default::default()
        });
        let grey = [0.47, 0.46, 0.48, 1.0];
        BorderGradient {
            start: parse_color(&start).unwrap_or(grey),
            end: parse_color(&end).unwrap_or(grey),
            angle: f64::from(angle % 360),
        }
    };
    Some(WindowBorder {
        width: appearance.int("window-border-width").clamp(1, 4),
        colors: (!appearance.boolean("window-border-default")).then(|| {
            [
                gradient("window-border-focused"),
                gradient("window-border-others"),
            ]
        }),
    })
}

fn reduces_motion(value: &glib::Variant) -> bool {
    value
        .get::<bool>()
        .or_else(|| value.str().map(|named| named == "reduce"))
        .unwrap_or(false)
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Mouse, Touchpad};

    fn read(keyfile: &str) -> Desktop {
        read_configured(keyfile, |_| {})
    }

    fn read_configured(keyfile: &str, configure: impl FnOnce(&meridian_config::Store)) -> Desktop {
        let directory = tempfile::tempdir().unwrap();
        let schemas = directory.path().join("schemas");
        std::fs::create_dir(&schemas).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg("--targetdir")
            .arg(&schemas)
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
            .status()
            .expect("glib-compile-schemas runs");
        assert!(status.success());
        let file = directory.path().join("keyfile");
        std::fs::write(&file, keyfile).unwrap();
        let config = meridian_config::Store::at(directory.path());
        configure(&config);
        Store::open(&SettingsSource::Keyfile {
            file,
            schemas,
            config,
        })
        .read()
    }

    #[test]
    fn the_accent_is_a_named_one_or_the_wallpaper_s() {
        let accent = |keyfile: &str| read(keyfile).look.accent;
        assert_eq!(accent(""), 0x3584e4);
        assert_eq!(
            accent("[org/gnome/desktop/interface]\naccent-color='teal'\n"),
            0x2190a4
        );
        assert_eq!(
            accent(
                "[org/gnome/desktop/interface]\naccent-color='teal'\n\
                 [org/meridian/appearance]\nwallpaper-accent=('#112233', '#445566')\n"
            ),
            0x2190a4
        );
        let wallpaper = "[org/meridian/appearance]\naccent-from-wallpaper=true\n\
                         wallpaper-accent=('#112233', '#445566')\n";
        assert_eq!(accent(wallpaper), 0x112233);
        assert_eq!(
            accent(&format!(
                "{wallpaper}[org/gnome/desktop/interface]\ncolor-scheme='prefer-dark'\n"
            )),
            0x445566
        );
    }

    #[test]
    fn glass_is_tinted_only_while_asked() {
        let tint = |keyfile: &str| read(keyfile).look.glass_tint.to_bits();
        assert_eq!(tint(""), 0.0_f32.to_bits());
        assert_eq!(
            tint("[org/meridian/appearance]\nglass-tint-strength=1.0\n"),
            0.0_f32.to_bits()
        );
        assert_eq!(
            tint("[org/meridian/appearance]\nglass-tint=true\nglass-tint-strength=1.0\n"),
            meridian_accent::glass_tint(1.0).to_bits()
        );
    }

    #[test]
    fn reduced_motion_is_read_as_a_name_or_a_flag() {
        assert!(!read("").animations.reduced);
        assert!(
            read("[org/gnome/desktop/a11y/interface]\nreduced-motion='reduce'\n")
                .animations
                .reduced
        );
        assert!(
            !read("[org/gnome/desktop/a11y/interface]\nreduced-motion='no-preference'\n")
                .animations
                .reduced
        );
        assert!(reduces_motion(&true.to_variant()));
        assert!(!reduces_motion(&false.to_variant()));
        assert!(reduces_motion(&"reduce".to_variant()));
        assert!(!reduces_motion(&"no-preference".to_variant()));
    }

    #[test]
    fn mice_and_touchpads_follow_the_session() {
        let desktop = read(
            "[org/gnome/desktop/peripherals/mouse]\n\
             speed=-0.5\nnatural-scroll=true\nleft-handed=true\naccel-profile='flat'\n\
             [org/gnome/desktop/peripherals/touchpad]\n\
             speed=0.25\nnatural-scroll=false\ntap-to-click=true\n\
             two-finger-scrolling-enabled=false\nedge-scrolling-enabled=true\n\
             disable-while-typing=false\nleft-handed='right'\naccel-profile='adaptive'\n\
             click-method='fingers'\nsend-events='disabled-on-external-mouse'\n",
        );
        assert_eq!(
            desktop.input.mouse,
            Mouse {
                speed: -0.5,
                natural_scroll: true,
                left_handed: true,
                accel: AccelProfile::Flat,
            }
        );
        assert_eq!(
            desktop.input.touchpad,
            Touchpad {
                speed: 0.25,
                natural_scroll: false,
                tap_to_click: true,
                two_finger_scroll: false,
                edge_scroll: true,
                disable_while_typing: false,
                left_handed: Some(false),
                accel: AccelProfile::Adaptive,
                click: ClickMethod::Fingers,
                send_events: SendEvents::DisabledOnExternalMouse,
            }
        );
    }

    #[test]
    fn a_touchpad_is_held_in_either_hand_or_as_the_mouse_is() {
        let hand = |setting: &str| {
            read(&format!(
                "[org/gnome/desktop/peripherals/touchpad]\nleft-handed='{setting}'\n"
            ))
            .input
            .touchpad
            .left_handed
        };
        assert_eq!(hand("mouse"), None);
        assert_eq!(hand("left"), Some(true));
    }

    #[test]
    fn the_power_button_suspends_unless_set_to_power_off() {
        use meridian_config::groups::{Power, PowerButton};
        assert_eq!(read("").behaviour.power_button, PowerButton::Suspend);
        let set = read_configured("", |config| {
            (config.update(|power: &mut Power| power.power_button = PowerButton::PowerOff))
                .expect("the power settings written");
        });
        assert_eq!(set.behaviour.power_button, PowerButton::PowerOff);
    }

    #[test]
    fn performance_follows_its_file() {
        use meridian_config::groups::Performance;
        let read = read("");
        assert!(read.behaviour.cpu_for_focused_app && read.behaviour.vram_for_focused_app);
        assert!(!read.behaviour.performance_overlay);
        let set = read_configured("", |config| {
            (config.update(|performance: &mut Performance| {
                performance.overlay = true;
                performance.cpu_for_focused_app = false;
            }))
            .expect("the performance settings written");
        });
        assert!(set.behaviour.performance_overlay);
        assert!(!set.behaviour.cpu_for_focused_app);
        assert!(set.behaviour.vram_for_focused_app);
    }

    #[test]
    fn the_keys_opening_by_themselves_follows_the_keyboard_s_file() {
        use meridian_config::groups::Keyboard;
        assert!(read("").behaviour.on_screen_keyboard_opens);
        let set = read_configured("", |config| {
            (config.update(|keyboard: &mut Keyboard| keyboard.opens = false))
                .expect("the keyboard's settings written");
        });
        assert!(!set.behaviour.on_screen_keyboard_opens);
    }

    #[test]
    fn screen_time_follows_the_privacy_file() {
        use meridian_config::groups::Privacy;
        assert!(!read("").behaviour.screen_time);
        let set = read_configured("", |config| {
            (config.update(|privacy: &mut Privacy| privacy.screen_time = true))
                .expect("the privacy settings written");
        });
        assert!(set.behaviour.screen_time);
    }

    #[test]
    fn window_rules_follow_the_session() {
        use meridian_config::groups::{self, WindowRules};

        let desktop = read_configured("", |config| {
            (config.update(|kept: &mut WindowRules| {
                kept.rules = vec![groups::WindowRule {
                    app_id: "org.example.Chat".to_owned(),
                    workspace: Some(2),
                    width: Some(800),
                    height: Some(600),
                    above: true,
                    ..groups::WindowRule::default()
                }];
            }))
            .expect("the window rules written");
        });
        assert_eq!(
            desktop.window_rules,
            [crate::settings::WindowRule {
                app_id: "org.example.Chat".to_owned(),
                workspace: Some(2),
                size: Some((800, 600)),
                above: true,
                ..crate::settings::WindowRule::default()
            }]
        );
    }
}
