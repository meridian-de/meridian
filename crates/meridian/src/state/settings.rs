//! The session's settings followed as they change, and what each change
//! sets going.

use anyhow::Context;
use calloop::channel;

use super::State;
use crate::{
    config::SettingsSource,
    control::Reply,
    settings::{Desktop, SettingsTold, Watcher},
    wallpaper,
};

impl State {
    fn settings_told(&mut self, told: SettingsTold) {
        match told {
            SettingsTold::Desktop(desktop) => self.apply_desktop(*desktop),
            SettingsTold::Style(response) => {
                if let Some(reply) = self.style_replies.pop_front() {
                    reply.send(*response);
                }
            }
        }
    }

    pub(crate) fn ask_style(&mut self, ask: crate::control::StyleAsk, reply: Reply) {
        let Some(settings) = &self.settings else {
            reply.send(crate::control::Response::error(
                "this session has no settings to change",
            ));
            return;
        };
        settings.ask_style(ask, true);
        self.style_replies.push_back(reply);
    }

    pub(super) fn follow_settings(&mut self, source: SettingsSource) -> anyhow::Result<()> {
        let (sender, receiver) = channel::channel();
        self.loop_handle
            .insert_source(receiver, |event, (), state: &mut State| {
                if let channel::Event::Msg(told) = event {
                    state.settings_told(told);
                }
            })
            .map_err(|error| anyhow::anyhow!("listening for settings: {error}"))?;
        let (watcher, read) =
            Watcher::start(source, sender).context("reading the session's settings")?;
        self.settings = Some(watcher);
        let num_lock = read.behaviour.num_lock_at_start;
        self.apply_desktop(read);
        if num_lock {
            self.set_locks(true, false);
        }
        Ok(())
    }

    /// Draws the parts of icons marked as the accent's in the look's
    /// accent, Meridian's and those other apps draw alike.
    pub fn follow_accent(&mut self) {
        let accent = self.shell.desktop.look.accent;
        self.backend.gpu().assets.theme_icons.set_accent(accent);
        if let Some(session) = &mut self.session {
            session.follow_accent(accent);
        }
    }

    /// Follows settings that changed.
    pub fn apply_desktop(&mut self, mut desktop: Desktop) {
        if let Some(wallpaper) = &self.own_wallpaper {
            desktop.look.wallpaper.clone_from(wallpaper);
        }
        if let Some(layout) = &self.own_keyboard_layout {
            desktop.input.layout.clone_from(layout);
        }
        if !self.shortcuts {
            desktop.input.shortcuts.clear();
        }
        self.fade_restyle(&desktop.look);
        let previous = std::mem::replace(&mut self.shell.desktop, desktop);
        self.load_wallpaper();
        self.follow_accent();
        let corner_scale = self.shell.desktop.look.corner_scale;
        for window in &mut self.shell.windows {
            window.corner_scale = corner_scale;
        }
        if previous.look.simple_corners != self.shell.desktop.look.simple_corners {
            self.backend.forget_contents();
        }
        if previous.animations != self.shell.desktop.animations {
            self.set_canvas_pace(std::time::Instant::now());
        }
        let look = &self.shell.desktop.look;
        self.shell
            .cursor
            .set_theme(&look.cursor_theme, look.cursor_size);
        self.name_cursor();
        self.tell_x11_look();
        if previous.layouts != self.shell.desktop.layouts {
            self.restore_layout();
            self.rehome_layers();
        }
        if previous.eight_bit != self.shell.desktop.eight_bit {
            self.restore_ten_bit();
        }
        if previous.sdr_brightness != self.shell.desktop.sdr_brightness
            || previous.hdr_peaks != self.shell.desktop.hdr_peaks
        {
            self.follow_hdr_levels();
        }
        if previous.workspaces != self.shell.desktop.workspaces {
            self.tidy_workspaces();
        }
        if previous.auto_brightness != self.shell.desktop.auto_brightness {
            self.reconsider_light();
        }
        let strength = self.shell.desktop.vibration.strength;
        if previous.vibration.strength.to_bits() != strength.to_bits() {
            self.backend.set_motor_strength(strength);
        }
        if previous.window_rules != self.shell.desktop.window_rules {
            self.follow_window_rules(&previous.window_rules);
        }
        let behaviour = &self.shell.desktop.behaviour;
        let width =
            |border: Option<crate::settings::WindowBorder>| border.map(|border| border.width);
        if previous.behaviour.tile_gaps != behaviour.tile_gaps
            || previous.behaviour.edge_tiling != behaviour.edge_tiling
            || width(previous.look.border) != width(self.shell.desktop.look.border)
        {
            self.retile();
        }
        if previous.night_light != self.shell.desktop.night_light {
            self.follow_night_light();
        }
        if previous.behaviour.mobile_layout != self.shell.desktop.behaviour.mobile_layout {
            self.fade_relayout();
            self.fit_all_to_layout();
            self.tell_mobile_output();
        }
        if previous.behaviour.rotation_locked != self.shell.desktop.behaviour.rotation_locked {
            self.reconsider_rotation();
        }
        if previous.behaviour.screen_time && !self.shell.desktop.behaviour.screen_time {
            self.shell.screen_time.forget(&mut self.shell.disk);
        }
        self.count_screen_time();
        if previous.behaviour.cpu_for_focused_app
            != self.shell.desktop.behaviour.cpu_for_focused_app
            || previous.behaviour.vram_for_focused_app
                != self.shell.desktop.behaviour.vram_for_focused_app
        {
            self.prioritize(self.focused());
        }
        let overlay = self.shell.desktop.behaviour.performance_overlay;
        if previous.behaviour.performance_overlay != overlay {
            self.shell.performance.shown = overlay;
        }
        let input = self.shell.desktop.input.clone();
        if previous.input.layout != input.layout || previous.input.repeat != input.repeat {
            self.configure_keyboard(&input.layout, input.repeat.rate, input.repeat.delay_ms);
            self.tell_keyboard_layout();
        }
        if previous.input.mouse != input.mouse {
            self.backend.configure_devices(&input);
        }
    }

    fn name_cursor(&mut self) {
        let (theme, size) = self.shell.cursor.theme();
        let named = [
            ("XCURSOR_THEME", theme.to_owned()),
            ("XCURSOR_SIZE", size.to_string()),
        ];
        let mut renamed = false;
        for (name, value) in &named {
            match self
                .environment
                .iter_mut()
                .rev()
                .find(|(set, _)| set == name)
            {
                Some((_, set)) if set == value.as_str() => {}
                Some((_, set)) => {
                    *set = value.into();
                    renamed = true;
                }
                None => {
                    self.environment.push((name.into(), value.into()));
                    renamed = true;
                }
            }
        }
        if renamed && let Some(session) = &mut self.session {
            session.rename(&named);
        }
    }

    pub(crate) fn load_wallpaper(&mut self) {
        let look = &self.shell.desktop.look;
        let wanted = look.wallpaper.picture_uri(look.dark).map(str::to_owned);
        let other = look
            .wallpaper
            .picture_uri(!look.dark)
            .filter(|other| Some(*other) != wanted.as_deref())
            .map(str::to_owned);
        let displays: Vec<_> = self
            .shell
            .outputs
            .iter()
            .filter_map(|output| {
                let size = output
                    .current_transform()
                    .transform_size(output.current_mode()?.size);
                Some((size, crate::shell::output_area(output)))
            })
            .collect();
        let bounds = displays
            .iter()
            .map(|&(_, area)| area)
            .reduce(crate::geometry::Rectangle::merge)
            .unwrap_or_default();
        let asked = wallpaper::Asked {
            shown: wanted.clone(),
            ready: other,
            cover: wallpaper::cover(look.wallpaper.placement, &displays, bounds),
        };
        self.shell.picture_uri.clone_from(&wanted);
        if asked != self.wallpaper_asked {
            let mut reading = asked.clone();
            // Shown already as it is wanted: nothing to hand back.
            if wanted == self.shell.wallpaper.uri
                && asked.cover == self.wallpaper_asked.cover
                && self.wallpaper_asked.shown == wanted
            {
                reading.shown = None;
            }
            self.wallpaper_asked = asked;
            wallpaper::load(
                reading,
                self.wallpaper_copies.clone(),
                self.backend.gpu().renderer.stager(),
                self.pictures.clone(),
            );
        }
        match wanted {
            Some(uri) if Some(&uri) != self.shell.wallpaper.uri.as_ref() => {}
            Some(uri) => {
                let picture = self.shell.wallpaper.picture.clone();
                self.shell.show_wallpaper(Some(uri), picture);
            }
            None => self.shell.show_wallpaper(None, None),
        }
    }
}
