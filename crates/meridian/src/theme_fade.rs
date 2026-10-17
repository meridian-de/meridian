//! Changing the style, accent or icons without every app changing on its own
//! time: each output is pictured as it was, the picture is held over it
//! while the apps draw themselves anew, then fades away. The lock leaves
//! the same way once unlocked, and a display turned with the device turns
//! under its picture, kept as the display showed it.

use std::time::{Duration, Instant};

use smithay::utils::Transform;

use meridian_vulkan::Texture;

use crate::{
    animation::{Animated, Spring},
    outputs::Output,
    render::glass::Panes,
    scene::Id,
    settings::Look,
    state::State,
};

/// Long enough for apps told of the change to have drawn once or twice.
const HOLD: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub struct ThemeFade {
    left: Animated,
    pub pictures: Vec<Picture>,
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

    fn held(pictures: Vec<Picture>, hold: Duration, speed: f64, now: Instant) -> Self {
        let spring = Spring::SMOOTH.at_speed(speed);
        Self {
            left: Animated::let_go(1.0, 0.0, 0.0, spring, now + hold),
            pictures,
        }
    }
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
        || before.accent.map(f32::to_bits) != after.accent.map(f32::to_bits)
        || before.icon_theme != after.icon_theme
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
            Duration::ZERO,
            animations.speed,
            now,
        ));
    }

    pub(crate) fn fade_restyle(&mut self, after: &Look) {
        if restyled(&self.shell.desktop.look, after) {
            self.hold_pictures();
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
        self.shell.theme_fade = Some(ThemeFade::held(pictures, hold, animations.speed, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_held_then_fades_away() {
        let started = Instant::now();
        let fade = ThemeFade::held(Vec::new(), HOLD, 1.0, started);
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
