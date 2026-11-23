//! An app started from an icon on a Mobile display shows on the tap: a card
//! of one color grows out of the icon to fill the display, the app's icon
//! still in its middle, and the window fades in over it once the app has
//! drawn. The card belongs to the launch's activation token: the window
//! activated with it takes it over, and the app ending without a window,
//! or the token running out first, takes it back into the icon. Its color
//! is the one along the app's top when it last showed, or the style's
//! window color.

use std::{collections::HashMap, time::Instant};

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use meridian_style::{Choices, Scheme, Style};

use crate::{
    activation::TOKEN_LIFETIME,
    animation::{Animated, AnimatedRect, Kind, Pose, Spring},
    geometry::{Logical, Rectangle},
    scene::Id,
    shell::output_area,
    state::State,
    window::WindowId,
};

const ICON_ROUNDING: f64 = 0.22;
const ICON_SHARE: f64 = 1.0 / 3.0;

/// The cards of the launches going on, and the color each app had.
#[derive(Debug, Default)]
pub struct Launches {
    pub cards: Vec<Card>,
    colors: HashMap<String, [f32; 4]>,
}

#[derive(Debug)]
pub struct Card {
    token: String,
    app_id: String,
    /// The display it fills, by name.
    pub output: String,
    from: Rectangle<f64, Logical>,
    to: Rectangle<f64, Logical>,
    frame: AnimatedRect,
    alpha: Animated,
    pub color: [f32; 4],
    /// The app's icon, in the icon theme.
    pub icon: String,
    /// The window it is under, fading in over it.
    pub taken: Option<WindowId>,
    ending: bool,
    home: bool,
    expiry: Option<RegistrationToken>,
    pub fill_id: Id,
    pub icon_id: Id,
}

impl Card {
    /// Where it is at `now`, how round, and how much of it shows.
    pub fn shown(&self, now: Instant) -> (Rectangle<f64, Logical>, f64, f32) {
        let frame = self.frame.value(now);
        let radius =
            (1.0 - self.grown(frame)) * self.from.size.w.min(self.from.size.h) * ICON_ROUNDING;
        #[expect(clippy::cast_possible_truncation, reason = "an opacity")]
        let alpha = self.alpha.value(now).clamp(0.0, 1.0) as f32;
        (frame, radius, alpha)
    }

    fn grown(&self, frame: Rectangle<f64, Logical>) -> f64 {
        let reach = (self.to.size.w - self.from.size.w).max(1.0);
        ((frame.size.w - self.from.size.w) / reach).clamp(0.0, 1.0)
    }

    /// How fast its frame goes at `now`, in a second: across, down, wider
    /// and taller.
    pub fn rate(&self, now: Instant) -> [f64; 4] {
        self.frame.rate(now)
    }

    /// How far it covers home at `now`, from 0 to 1.
    pub fn covering(&self, now: Instant) -> f64 {
        self.grown(self.frame.value(now))
    }

    /// Where its icon is at `frame`: in its middle, growing with it from as
    /// large as the one it came from to [`Self::largest_icon`].
    pub fn icon_area(&self, frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
        let from = self.from.size.w.min(self.from.size.h);
        let side = from + (self.largest_icon() - from) * self.grown(frame);
        Rectangle::new(
            (
                frame.loc.x + (frame.size.w - side) / 2.0,
                frame.loc.y + (frame.size.h - side) / 2.0,
            )
                .into(),
            (side, side).into(),
        )
    }

    /// How large its icon is once it fills the display.
    pub fn largest_icon(&self) -> f64 {
        let from = self.from.size.w.min(self.from.size.h);
        (self.to.size.w.min(self.to.size.h) * ICON_SHARE).max(from)
    }

    fn animating(&self, now: Instant) -> bool {
        !self.frame.done(now) || !self.alpha.done(now)
    }
}

impl Launches {
    pub fn animating(&self, now: Instant) -> bool {
        self.cards.iter().any(|card| card.animating(now))
    }

    /// Keeps `color` as the one along the top of `app_id`'s window.
    pub fn keep_color(&mut self, app_id: &str, color: [f32; 4]) {
        if !app_id.is_empty() {
            self.colors.insert(app_id.to_owned(), color);
        }
    }

    pub fn of_window(&self, id: WindowId) -> Option<&Card> {
        self.cards.iter().find(|card| card.taken == Some(id))
    }
}

impl State {
    pub(crate) fn start_launch(
        &mut self,
        token: &str,
        app_id: &str,
        from: Rectangle<i32, Logical>,
    ) {
        if !self.shell.desktop.animations.enabled {
            return;
        }
        let Some(output) = self.mobile_output() else {
            return;
        };
        let to = output_area(&output).to_f64();
        let from = from.to_f64();
        if !to.contains(from.loc) {
            return;
        }
        let entry = self.desktop_entry(app_id);
        let icon = entry
            .as_ref()
            .and_then(|entry| entry.string("Desktop Entry", "Icon").ok())
            .map(String::from)
            .filter(|icon| !icon.is_empty())
            .unwrap_or_else(|| "application-x-executable".to_owned());
        let color = self
            .shell
            .launches
            .colors
            .get(app_id)
            .copied()
            .unwrap_or_else(|| window_color(&self.shell.desktop.look));
        let now = Instant::now();
        let spring = Spring::SMOOTH.at_speed(self.pace_on(&output));
        let name = token.to_owned();
        let expiry = self
            .loop_handle
            .insert_source(
                Timer::from_duration(TOKEN_LIFETIME),
                move |_, (), state: &mut State| {
                    state.end_launch(&name);
                    TimeoutAction::Drop
                },
            )
            .inspect_err(|error| tracing::warn!("a launch's card does not run out: {error}"))
            .ok();
        self.shell.launches.cards.push(Card {
            token: token.to_owned(),
            app_id: app_id.to_owned(),
            output: output.name(),
            from,
            to,
            frame: AnimatedRect::at(from).toward(to, spring, now),
            alpha: Animated::at(1.0),
            color,
            icon,
            taken: None,
            ending: false,
            home: false,
            expiry,
            fill_id: Id::new(),
            icon_id: Id::new(),
        });
        self.queue_frame();
    }

    pub(crate) fn launch_taken(&mut self, token: &str, id: WindowId, opening: bool) -> bool {
        let spring = self.launch_spring(Spring::SWIFT);
        let Some(card) = self
            .shell
            .launches
            .cards
            .iter_mut()
            .find(|card| card.token == token && card.taken.is_none())
        else {
            // Taken already as the window opened.
            return self
                .shell
                .launches
                .of_window(id)
                .is_some_and(|card| card.home);
        };
        // Sent home, it stays until no window can come for it.
        if card.home {
            card.taken = Some(id);
            return true;
        }
        if let Some(expiry) = card.expiry.take() {
            self.loop_handle.remove(expiry);
        }
        if opening {
            card.taken = Some(id);
        } else {
            card.alpha = card.alpha.toward(0.0, spring, Instant::now());
            card.ending = true;
        }
        self.queue_frame();
        false
    }

    pub(crate) fn opens_at_home(&self, id: WindowId) -> bool {
        let launches = &self.shell.launches;
        if let Some(card) = launches.of_window(id) {
            return card.home;
        }
        let Some(app_id) = self.shell.window(id).map(crate::window::Window::app_id) else {
            return false;
        };
        launches
            .cards
            .iter()
            .any(|card| card.home && card.taken.is_none() && card.app_id == app_id)
    }

    pub(crate) fn launching(&self, output: &crate::outputs::Output) -> bool {
        let name = output.name();
        self.shell
            .launches
            .cards
            .iter()
            .any(|card| card.output == name && card.taken.is_none() && !card.ending)
    }

    pub(crate) fn send_launches_home(&mut self, output: &crate::outputs::Output) {
        let spring = self.launch_spring(Spring::SMOOTH);
        let (name, now) = (output.name(), Instant::now());
        for card in &mut self.shell.launches.cards {
            if card.output == name && card.taken.is_none() && !card.ending {
                card.ending = true;
                card.home = true;
                card.frame = card.frame.toward(card.from, spring, now);
                card.alpha = card.alpha.toward(0.0, spring, now);
            }
        }
        self.queue_frame();
    }

    pub(crate) fn end_launch(&mut self, token: &str) {
        // One sent home is let go of once no window can come for it.
        self.shell
            .launches
            .cards
            .retain(|card| !(card.token == token && card.home));
        let spring = self.launch_spring(Spring::SMOOTH);
        let Some(card) = self
            .shell
            .launches
            .cards
            .iter_mut()
            .find(|card| card.token == token && card.taken.is_none() && !card.ending)
        else {
            return;
        };
        if let Some(expiry) = card.expiry.take() {
            self.loop_handle.remove(expiry);
        }
        let now = Instant::now();
        card.ending = true;
        card.frame = card.frame.toward(card.from, spring, now);
        card.alpha = card.alpha.toward(0.0, spring, now);
        self.queue_frame();
    }

    pub(crate) fn grow_from_launch(&mut self, id: WindowId) -> bool {
        let now = Instant::now();
        if self.shell.launches.of_window(id).is_none()
            && let Some(app_id) = self.shell.window(id).map(crate::window::Window::app_id)
            && let Some(token) = self
                .shell
                .launches
                .cards
                .iter()
                .find(|card| {
                    card.taken.is_none() && (!card.ending || card.home) && card.app_id == app_id
                })
                .map(|card| card.token.clone())
        {
            self.launch_taken(&token, id, true);
        }
        // Sent home, it opens in the row unseen: on a workspace not shown,
        // or put aside at home on the one shown.
        if self
            .shell
            .launches
            .of_window(id)
            .is_some_and(|card| card.home)
        {
            let workspaces = &self.shell.workspaces;
            if let Some(window) = self
                .shell
                .windows
                .iter_mut()
                .find(|window| window.id == id)
                .filter(|window| workspaces.shows(window))
            {
                window.aside = true;
                window.set_out(None);
            }
            return true;
        }
        let Some(from) = self.launch_pose(id, now) else {
            return false;
        };
        // It takes over the card's motion, growing on as fast as the card
        // did.
        let rate = self.shell.launches.of_window(id).map(|card| card.rate(now));
        let growing = self
            .paced_motion(id, Kind::Restore, from, None)
            .map(|motion| match rate {
                Some(rate) => motion.carrying(rate, now),
                None => motion,
            });
        if let Some(window) = self.shell.window_mut(id) {
            window.set_out(growing.as_ref());
        }
        true
    }

    fn launch_spring(&self, spring: Spring) -> Spring {
        let pace = self.mobile_output().map_or_else(
            || self.shell.desktop.animations.pace(),
            |output| self.pace_on(&output),
        );
        spring.at_speed(pace)
    }

    pub(crate) fn launch_pose(&self, id: WindowId, now: Instant) -> Option<Pose> {
        let (frame, ..) = self.shell.launches.of_window(id)?.shown(now);
        let here = self.shell.window(id)?.target_pose();
        Some(Pose {
            frame,
            alpha: 0.0,
            ..here
        })
    }
}

impl crate::state::Shell {
    pub(crate) fn finish_launches(&mut self, now: Instant) {
        let windows = &self.windows;
        self.launches.cards.retain(|card| match card.taken {
            // Kept until no window can come for it.
            _ if card.home => true,
            _ if card.ending => card.animating(now),
            Some(id) => windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| window.motion.is_some() || !window.mapped),
            None => true,
        });
    }
}

fn window_color(look: &crate::settings::Look) -> [f32; 4] {
    Style::new(Choices {
        scheme: if look.dark {
            Scheme::Dark
        } else {
            Scheme::Light
        },
        accent: look.accent,
        surface_tint: look.surface_tint,
        ..Choices::default()
    })
    .dialog
    .background
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_grows_with_the_card_to_a_third_of_the_display() {
        let from = Rectangle::new((40.0, 400.0).into(), (40.0, 40.0).into());
        let to = Rectangle::new((0.0, 0.0).into(), (360.0, 780.0).into());
        let card = Card {
            token: String::new(),
            app_id: String::new(),
            output: String::new(),
            from,
            to,
            frame: AnimatedRect::at(from),
            alpha: Animated::at(1.0),
            color: [0.0; 4],
            icon: String::new(),
            taken: None,
            ending: false,
            home: false,
            expiry: None,
            fill_id: Id::new(),
            icon_id: Id::new(),
        };
        assert_eq!(card.icon_area(from), from, "as large as it came from");
        let grown = card.icon_area(to);
        assert_eq!(grown.size, (120.0, 120.0).into());
        assert_eq!(grown.loc, (120.0, 330.0).into(), "in the middle");
        let halfway = Rectangle::new((20.0, 200.0).into(), (200.0, 410.0).into());
        assert_eq!(card.icon_area(halfway).size, (80.0, 80.0).into());
    }
}
