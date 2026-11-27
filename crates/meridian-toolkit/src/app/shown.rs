//! A surface shown, what it is made of, told and drawn as.

use meridian_style::Style;
use meridian_text::Typesetter;

use super::{
    On, Popup, Role, Shell, Shown, Surface,
    describe::{chosen, least, sized},
    drawn::measured,
};
use crate::{
    access,
    display::Display,
    draw::Fade,
    input::WindowAsk,
    surface::{KeyboardInteractivity, Parent, Showing, Tint},
    tree::Place,
    view::WindowControl,
};

impl<M: 'static> Shown<M> {
    pub(super) fn tell_access(&mut self) {
        let Some(window) = &mut self.access else {
            return;
        };
        let (role, name) = self.surface.named();
        let mut popups = Vec::new();
        let mut open = &self.drawn.popups;
        // A popup takes the keyboard from the surface it opens from.
        let mut keyboard = self.drawn.focus.has_keyboard();
        while let Some(popup) = open.last() {
            popups.push((popup.anchor, popup.drawn.focus.focused()));
            keyboard |= popup.drawn.focus.has_keyboard();
            open = &popup.drawn.popups;
        }
        let focus = access::focus_of(self.drawn.focus.focused(), popups);
        let mut origins = Vec::new();
        popup_origins(&self.drawn.popups, 0, (0.0, 0.0), &mut origins);
        let sent = self.drawn.take_sent();
        let told = Some((focus, origins));
        if std::mem::take(&mut self.access_stale) || sent || told != self.access_told {
            let root = &self.root;
            let origins = told.as_ref().map_or(&[][..], |(_, origins)| origins);
            window.update(|| access::tree(root, (role, &name), focus, origins));
            self.access_told = told;
        }
        if self.access_keyboard.replace(keyboard) != Some(keyboard) {
            window.focused(keyboard);
        }
    }

    pub(super) fn covered_told(&mut self) -> Option<M> {
        let tell = self.told_covered.as_ref()?;
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let covered = surface.covered();
        (self.covered != covered).then(|| {
            self.covered = covered;
            tell(covered)
        })
    }

    /// Keeps what is behind a layer measured over all of it while its
    /// component wants to be told, and what it is told of it, as that
    /// changes.
    fn behind_told(&mut self) -> Option<M> {
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let wanted = self
            .told_behind
            .as_ref()
            .and_then(|_| surface.size())
            .map(|size| measured(size, self.told_measured));
        if wanted != self.gauged {
            surface.gauge(wanted);
            self.gauged = wanted;
            self.behind = None;
        }
        let tell = self.told_behind.as_ref()?;
        let light = surface.behind()?;
        (self.behind != Some(light)).then(|| {
            self.behind = Some(light);
            tell(light as f32 / 255.0)
        })
    }

    pub(super) fn measured_told(&mut self) -> [Option<M>; 2] {
        [self.behind_told(), self.tint_told()]
    }

    fn tint_told(&mut self) -> Option<M> {
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let wanted = self.told_tint.as_ref().and_then(|&(below, _)| {
            let (width, height) = measured(surface.size()?, self.told_measured);
            Some((width, height, below))
        });
        if wanted != self.tinting {
            surface.tint(wanted);
            self.tinting = wanted;
            self.tint = None;
        }
        let (_, tell) = self.told_tint.as_ref()?;
        let tint = surface.tinted()?;
        (self.tint != Some(tint)).then(|| {
            self.tint = Some(tint);
            #[expect(clippy::cast_precision_loss, reason = "a channel of 255")]
            tell(match tint {
                Tint::Window([red, green, blue]) => {
                    Some([red, green, blue, 255].map(|channel| channel as f32 / 255.0))
                }
                Tint::None => None,
            })
        })
    }

    fn went_on(&mut self, display: &Display) -> Option<M> {
        let tell = self.told_output.as_ref()?;
        let Shell::Layer { surface, .. } = &self.surface else {
            return None;
        };
        let name = display.output_name(&surface.output()?)?;
        if self.output.as_ref() == Some(&name) {
            return None;
        }
        self.output = Some(name.clone());
        Some(tell(name))
    }

    pub(super) fn output_told(&mut self, display: &Display) -> impl Iterator<Item = M> + use<M> {
        let went = self.went_on(display);
        let scaled = self.scale_told();
        went.into_iter()
            .chain(self.mobile_told(display))
            .chain(scaled)
    }

    fn scale_told(&mut self) -> Option<M> {
        if self.told_scale.is_none() && self.runs.scale.is_none() {
            return None;
        }
        let scale = self.surface.showing().scale();
        if self.scale == Some(scale) {
            return None;
        }
        self.scale = Some(scale);
        if let Some(run) = &self.runs.scale {
            run(scale);
        }
        self.told_scale.as_ref().map(|tell| tell(scale))
    }

    fn mobile_told(&mut self, display: &Display) -> Option<M> {
        if self.told_mobile.is_none() && self.runs.mobile.is_none() {
            return None;
        }
        let output = match &self.surface {
            Shell::Layer { surface, .. } => surface.output(),
            Shell::Window { surface, .. } => surface.output(),
            Shell::Lock { .. } | Shell::Copy { .. } => None,
        }?;
        let mobile = display.mobile(&output);
        if self.mobile == Some(mobile) {
            return None;
        }
        self.mobile = Some(mobile);
        if let Some(run) = &self.runs.mobile {
            run(mobile);
        }
        self.told_mobile.as_ref().map(|tell| tell(mobile))
    }

    pub(super) fn window_told(&mut self) -> Vec<M>
    where
        M: Clone,
    {
        let Shell::Window { surface, .. } = &self.surface else {
            return Vec::new();
        };
        let mut told = Vec::new();
        surface.keep_shortcuts(self.told_shortcuts.is_some());
        if let Some(held) = surface.take_shortcuts_taken_back()
            && let Some(taken_back) = &self.told_shortcuts
        {
            told.push(taken_back(held));
        }
        if surface.take_close_asked() {
            if let Some(close) = &self.told_close {
                told.push(close.clone());
            } else if let Some(run) = &self.runs.close {
                run();
            }
        }
        let state = surface.state();
        if self.state != Some(state) {
            self.state = Some(state);
            if let Some(changed) = &self.told_state {
                told.push(changed(state));
            }
            if let Some(run) = &self.runs.state {
                run(state);
            }
        }
        told
    }

    pub(super) fn ask_window(&mut self, display: &Display) {
        let mut asks = std::mem::take(&mut self.drawn.fingers.asks);
        asks.retain(|ask| {
            let WindowAsk::LaunchFrom(icon) = *ask else {
                return true;
            };
            if let Some((_, serial)) = display.pressed() {
                self.surface.showing().launch_from(serial, icon);
            }
            false
        });
        if let Shell::Layer { surface, .. } = &self.surface {
            for ask in asks {
                let Some((seat, serial)) = display.pressed() else {
                    continue;
                };
                match ask {
                    WindowAsk::PullShut => surface.pull_shut(&seat, serial),
                    WindowAsk::PullOpen(pulled) => surface.pull_open(&seat, serial, pulled),
                    _ => continue,
                }
                display.flush();
            }
            return;
        }
        let Shell::Window { surface, .. } = &self.surface else {
            return;
        };
        if asks.is_empty() {
            return;
        }
        for ask in asks {
            match ask {
                WindowAsk::PullShut | WindowAsk::PullOpen(_) | WindowAsk::LaunchFrom(_) => {}
                WindowAsk::Move => {
                    if let Some((seat, serial)) = display.pressed() {
                        surface.start_move(&seat, serial);
                    }
                }
                WindowAsk::Control(WindowControl::Maximize) => surface.toggle_maximized(),
                WindowAsk::Control(WindowControl::Minimize) => surface.minimize(),
                WindowAsk::Menu(x, y) => {
                    if let Some((seat, serial)) = display.pressed() {
                        surface.show_menu(&seat, serial, (x, y));
                    }
                }
            }
        }
        display.flush();
    }

    pub(super) fn copied(&mut self, display: &Display) -> Option<M> {
        let Shell::Copy { surface, copied } = &mut self.surface else {
            return None;
        };
        copied.as_ref()?;
        let result = if surface.asked() {
            surface.take_copied()?
        } else if self.drawn.root.is_some() && self.drawn.pictures.read(display) {
            surface.copy().err().map(Err)?
        } else {
            return None;
        };
        copied.take().map(|copied| copied(result))
    }

    pub(super) fn update(&mut self, described: Surface<M>) {
        self.root.update(described.root, &mut self.gone);
        self.fading = described.fading;
        if !self.drawn_once {
            self.told_shown = described.shown;
        }
        self.told_gone = described.gone;
        self.told_output = described.output;
        self.told_mobile = described.mobile;
        self.told_scale = described.scale;
        self.told_covered = described.covered;
        self.told_behind = described.behind;
        self.told_tint = described.tint;
        self.told_measured = described.measured_over;
        self.told_close = described.close;
        self.told_state = described.state;
        self.told_shortcuts = described.shortcuts;
        self.runs = described.runs;
        match (&mut self.surface, described.role) {
            (Shell::Layer { options, .. }, Role::Layer(mut layer)) => {
                if described.hidden {
                    layer.keyboard = KeyboardInteractivity::None;
                }
                *options = layer;
            }
            (Shell::Window { options, .. }, Role::Window(described)) => *options = described,
            _ => {}
        }
    }

    pub(super) fn hide(&mut self, hidden: bool, told: &mut Vec<M>) {
        if std::mem::replace(&mut self.hidden, hidden) == hidden {
            return;
        }
        if !hidden {
            self.come_back();
            return;
        }
        if let Shell::Layer { surface, .. } = &self.surface {
            surface.let_go();
        }
        let drawn = self.drawn.root.is_some() && !self.surface.closed();
        if self.fading.is_some() && drawn {
            self.leaving = Some(self.drawn.ids.cookie());
        } else if drawn {
            told.extend(self.told_gone.take());
        }
    }

    pub(super) fn come_back(&mut self) {
        self.leaving = None;
        self.fading_out = false;
        self.left = false;
        if let Shell::Layer { sent, surface, .. } = &self.surface {
            surface.take_back(sent.passive);
        }
    }

    fn size(&mut self, typesetter: &mut Typesetter) -> Option<(u32, u32)> {
        Some(match &mut self.surface {
            Shell::Layer {
                options,
                sent,
                surface,
            } => {
                let sizing = sized(options, &mut self.root, typesetter);
                if sizing != *sent {
                    surface.reconfigure(sent, &sizing);
                    *sent = sizing;
                }
                let configured = surface.size()?;
                (
                    if sent.size.0 == 0 {
                        configured.0
                    } else {
                        sent.size.0
                    },
                    if sent.size.1 == 0 {
                        configured.1
                    } else {
                        sent.size.1
                    },
                )
            }
            Shell::Lock { surface, .. } => Showing::size(surface)?,
            Shell::Copy { surface, .. } => surface.sized().0,
            Shell::Window {
                options,
                sent,
                chosen: kept,
                surface,
            } => {
                let least = least(options, &mut self.root, typesetter);
                if options != sent || self.drawn.size.is_none() {
                    surface.reconfigure(sent, options, least);
                    *sent = options.clone();
                } else {
                    surface.set_least(least);
                }
                let configured = surface.configured()?;
                // Along an axis left to its view, it takes the room the view
                // takes now, until the compositor or the person sizes it.
                let picked = if options.size.0 == 0 || options.size.1 == 0 {
                    *kept.insert(chosen(options, least, &mut self.root, typesetter))
                } else {
                    *kept.get_or_insert_with(|| chosen(options, least, &mut self.root, typesetter))
                };
                let size = (
                    if configured.0 == 0 {
                        picked.0
                    } else {
                        configured.0
                    },
                    if configured.1 == 0 {
                        picked.1
                    } else {
                        configured.1
                    },
                );
                surface.set_geometry(size);
                let room = surface.frame_room();
                (size.0 + 2 * room, size.1 + 2 * room)
            }
        })
    }

    /// Whether it is drawn now: the compositor showed what it last
    /// committed, it was never drawn, it has something to commit at once,
    /// or keys wait for it. Otherwise the component wakes once the
    /// compositor has shown that, and draws it then.
    pub(super) fn draws_now(&self) -> bool {
        let showing = self.surface.showing();
        if showing.take_frame()
            || !self.drawn_once
            || showing.closed()
            || showing.pending()
            || self.drawn.keys_held()
        {
            return true;
        }
        showing.await_frame();
        false
    }

    pub(super) fn draw(&mut self, display: &Display, typesetter: &mut Typesetter, style: &Style) {
        if self.surface.closed() {
            return;
        }
        let Some(size) = self.size(typesetter) else {
            return;
        };
        let shows = !self.hidden || self.leaving.is_some();
        let parent = match &self.surface {
            _ if !shows => None,
            Shell::Layer { surface, .. } => Some(Parent::Layer(surface)),
            Shell::Window { surface, .. } => Some(Parent::Window(surface)),
            Shell::Lock { .. } | Shell::Copy { .. } => None,
        };
        let solid = match &self.surface {
            Shell::Layer { sent, surface, .. }
                if sent.passive && self.leaving.is_none() && !self.hidden =>
            {
                Some(surface)
            }
            _ => None,
        };
        // A window framed by the toolkit itself shows its view inside the
        // room for its shadow.
        let room = match &self.surface {
            Shell::Window { surface, .. } => surface.frame_room(),
            _ => 0,
        };
        let on = On {
            surface: self.surface.showing(),
            parent,
            size,
            content: Place {
                x: room as f32,
                y: room as f32,
                width: size.0.saturating_sub(2 * room) as f32,
                height: size.1.saturating_sub(2 * room) as f32,
            },
            solid,
            shows,
        };
        let fade = match (self.fading, self.leaving) {
            (Some(fading), Some(cookie)) => Some(Fade::Out(
                fading.spring,
                cookie,
                fading.zoom,
                meridian_canvas::Point::default(),
            )),
            (Some(fading), None) if self.hidden => Some(Fade::Gone(fading.zoom)),
            (Some(fading), None) => fading.coming.then_some(Fade::In(
                fading.spring,
                fading.zoom,
                meridian_canvas::Point::default(),
            )),
            (None, _) => None,
        };
        let faded = self.drawn.draw(
            on,
            &mut self.root,
            &mut self.gone,
            fade,
            display,
            typesetter,
            style,
        );
        if self.leaving.is_some() && !self.fading_out {
            self.fading_out = true;
            self.left = !faded;
        }
    }
}

fn popup_origins(
    popups: &[Popup],
    space: u32,
    card: (f32, f32),
    origins: &mut Vec<(u32, (f32, f32))>,
) {
    for popup in popups {
        let (Some((x, y, _, _)), Some((room, _, _))) = (popup.surface.placed(), popup.shaped)
        else {
            continue;
        };
        let at = (card.0 + x as f32, card.1 + y as f32);
        let inner = access::popup_space(space, Some(popup.anchor));
        origins.push((inner, (at.0 - room.left as f32, at.1 - room.top as f32)));
        popup_origins(&popup.drawn.popups, inner, at, origins);
    }
}
