//! Changing the style, accent or icons without every app changing on its own
//! time: each output is pictured as it was, the picture is held over it
//! until the apps in sight have drawn themselves anew and the new style's
//! wallpaper is decoded, then fades away, all of it as one. The
//! lock leaves the same way once unlocked, and a display turned with the
//! device turns under its picture, kept as the display showed it.

use std::time::{Duration, Instant};

use meridian_vulkan::Texture;
use wayland_server::{Resource, backend::ClientId};

use crate::{
    animation::{Animated, Spring},
    geometry::Transform,
    layers::map_of,
    outputs::Output,
    render::glass::Panes,
    scene::Id,
    settings::Look,
    state::State,
};

/// Long enough for apps told of the change to have drawn once or twice.
const HOLD: Duration = Duration::from_millis(250);

/// The longest a new style waits for an app, for those that never draw it
/// or are stuck. Those are not waited for again.
const AWAITED_AT_MOST: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub struct ThemeFade {
    left: Animated,
    pub pictures: Vec<Picture>,
    /// Clients in sight that have not drawn since the change.
    awaited: Vec<ClientId>,
    wallpaper: bool,
    speed: f64,
}

/// An output as it was before the change.
#[derive(Debug)]
pub struct Picture {
    pub output: Output,
    pub texture: Texture,
    pub id: Id,
    /// How the output was turned.
    pub transform: Transform,
}

impl ThemeFade {
    /// How much of the picture shows at `now`; none once it is gone.
    pub fn alpha(&self, now: Instant) -> Option<f32> {
        (!self.left.done(now)).then(|| self.left.value(now) as f32)
    }

    fn held(
        pictures: Vec<Picture>,
        awaited: Vec<ClientId>,
        hold: Duration,
        speed: f64,
        now: Instant,
    ) -> Self {
        Self {
            left: fading(speed, now + hold),
            pictures,
            awaited,
            wallpaper: false,
            speed,
        }
    }

    /// Whether it is still held whole.
    pub fn holding(&self, now: Instant) -> bool {
        now < self.left.start()
    }

    fn heard(&mut self, client: &ClientId, now: Instant) -> bool {
        let before = self.awaited.len();
        self.awaited.retain(|awaited| awaited != client);
        self.awaited.len() < before && self.start_when_ready(now)
    }

    fn wallpaper_shown(&mut self, now: Instant) -> bool {
        std::mem::take(&mut self.wallpaper) && self.start_when_ready(now)
    }

    fn start_when_ready(&mut self, now: Instant) -> bool {
        let starts = self.awaited.is_empty() && !self.wallpaper && self.holding(now);
        if starts {
            self.left = fading(self.speed, now);
        }
        starts
    }

    /// Those that never drew while it lasted.
    pub fn silent(self) -> Vec<ClientId> {
        self.awaited
    }
}

fn fading(speed: f64, from: Instant) -> Animated {
    Animated::let_go(1.0, 0.0, 0.0, Spring::SMOOTH.at_speed(speed), from)
}

/// What turns a picture of an output turned by `before` to show as it did
/// on it turned by `after`; none where one of them mirrors it.
pub fn turned(before: Transform, after: Transform) -> Option<Transform> {
    const TURNS: [Transform; 4] = [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
    ];
    let quarters = |transform| TURNS.iter().position(|&turn| turn == transform);
    Some(TURNS[(quarters(after)? + 4 - quarters(before)?) % 4])
}

fn restyled(before: &Look, after: &Look) -> bool {
    before.dark != after.dark
        || before.accent != after.accent
        || before.icon_theme != after.icon_theme
        || before.corner_scale.to_bits() != after.corner_scale.to_bits()
        || before.simple_corners != after.simple_corners
}

impl State {
    fn picture_outputs(&mut self, now: Instant) -> Vec<Picture> {
        let outputs = self.shell.outputs.clone();
        let mut pictures = Vec::new();
        for output in outputs {
            // In the display's colors, as it is laid over what is drawn.
            let target = self.backend.target(&output);
            let gpu = self.backend.gpu_mut();
            // Glass drawn afresh, as the picture is drawn once.
            let painted = gpu.output_elements(
                &output,
                &target,
                &mut self.shell,
                now,
                false,
                &mut Panes::default(),
            );
            let clear = target.color(self.shell.desktop.look.wallpaper.primary);
            if let Some(texture) = gpu.output_texture(&output, &target, clear, painted.elements) {
                pictures.push(Picture {
                    transform: output.current_transform(),
                    output,
                    texture,
                    id: Id::new(),
                });
            }
        }
        pictures
    }

    pub(crate) fn fade_unlock(&mut self) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled {
            return;
        }
        let now = Instant::now();
        let pictures = self.picture_outputs(now);
        self.shell.theme_fade = Some(ThemeFade::held(
            pictures,
            Vec::new(),
            Duration::ZERO,
            animations.speed,
            now,
        ));
    }

    pub(crate) fn fade_restyle(&mut self, after: &Look) {
        if restyled(&self.shell.desktop.look, after) {
            let wallpaper =
                after.wallpaper.picture_uri(after.dark) != self.shell.wallpaper.uri.as_deref();
            self.picture_until_drawn("style", wallpaper);
        }
    }

    pub(crate) fn fade_relayout(&mut self) {
        self.picture_until_drawn("layout", false);
    }

    fn picture_until_drawn(&mut self, what: &str, wallpaper: bool) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled {
            return;
        }
        let now = Instant::now();
        let awaited = self.clients_in_sight();
        let hold = if awaited.is_empty() && !wallpaper {
            Duration::ZERO
        } else {
            AWAITED_AT_MOST.div_f64(animations.speed.max(0.01))
        };
        let pictures = match self.shell.theme_fade.take() {
            Some(fade) if fade.holding(now) => fade.pictures,
            fade => {
                self.shell.keep_silent(fade);
                self.picture_outputs(now)
            }
        };
        self.backend.log_event(
            what,
            format_args!(
                "outputs={} awaited={} wallpaper={wallpaper}",
                pictures.len(),
                awaited.len()
            ),
        );
        let mut fade = ThemeFade::held(pictures, awaited, hold, animations.speed, now);
        fade.wallpaper = wallpaper;
        self.shell.theme_fade = Some(fade);
    }

    pub(crate) fn theme_fade_wallpaper_shown(&mut self) {
        if let Some(fade) = self.shell.theme_fade.as_mut()
            && fade.wallpaper_shown(Instant::now())
        {
            self.backend.log_event("style", format_args!("fading"));
        }
    }

    pub(crate) fn hold_pictures(&mut self) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled {
            return;
        }
        let now = Instant::now();
        let pictures = self.picture_outputs(now);
        let hold = HOLD.div_f64(animations.speed.max(0.01));
        self.shell.theme_fade = Some(ThemeFade::held(
            pictures,
            Vec::new(),
            hold,
            animations.speed,
            now,
        ));
    }

    pub(crate) fn theme_fade_heard(&mut self, client: &ClientId) {
        let Some(fade) = self.shell.theme_fade.as_mut() else {
            return;
        };
        let now = Instant::now();
        if fade.heard(client, now) {
            self.backend.log_event("style", format_args!("fading"));
        }
        self.shell.style_silent.retain(|silent| silent != client);
    }

    /// The clients of what is in sight and not known to ignore the style.
    fn clients_in_sight(&self) -> Vec<ClientId> {
        let windows = self
            .shell
            .windows
            .iter()
            .filter(|window| !self.out_of_sight.contains(&window.id))
            .map(|window| window.wl_surface().clone());
        let layers = self.shell.outputs.iter().flat_map(|output| {
            map_of(output)
                .layers()
                .map(|layer| layer.wl_surface().clone())
                .collect::<Vec<_>>()
        });
        let mut clients: Vec<ClientId> = Vec::new();
        for surface in windows.chain(layers) {
            if let Some(id) = surface.client().map(|client| client.id())
                && !clients.contains(&id)
                && !self.shell.style_silent.contains(&id)
            {
                clients.push(id);
            }
        }
        clients
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_held_then_fades_away() {
        let started = Instant::now();
        let fade = ThemeFade::held(Vec::new(), Vec::new(), HOLD, 1.0, started);
        assert_eq!(fade.alpha(started + HOLD / 2), Some(1.0));
        let fading = fade
            .alpha(started + HOLD + Duration::from_millis(150))
            .unwrap();
        assert!(fading > 0.0 && fading < 0.5, "{fading}");
        assert_eq!(fade.alpha(started + HOLD + Duration::from_secs(2)), None);
    }

    #[test]
    fn a_picture_turns_back_as_far_as_its_display_turned() {
        assert_eq!(
            turned(Transform::Normal, Transform::_90),
            Some(Transform::_90)
        );
        assert_eq!(
            turned(Transform::_90, Transform::Normal),
            Some(Transform::_270)
        );
        assert_eq!(
            turned(Transform::_270, Transform::_90),
            Some(Transform::_180)
        );
        assert_eq!(turned(Transform::Flipped, Transform::_90), None);
    }

    #[test]
    fn only_what_apps_draw_differently_fades() {
        let look = Look::default();
        assert!(restyled(
            &look,
            &Look {
                dark: true,
                ..look.clone()
            }
        ));
        assert!(!restyled(
            &look,
            &Look {
                cursor_size: 48,
                ..look.clone()
            }
        ));
    }
}
