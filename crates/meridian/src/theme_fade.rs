//! Changing the style, accent or icons without every app changing on its own
//! time: each output is pictured as it was, the picture is held over it
//! while the apps draw themselves anew, then fades away.

use std::time::{Duration, Instant};

use smithay::{
    backend::renderer::{element::Id, gles::GlesTexture},
    output::Output,
};

use crate::{animation::ease_out, render::glass::Panes, settings::Look, state::State};

/// Long enough for apps told of the change to have drawn once or twice.
const HOLD: Duration = Duration::from_millis(250);
const FADE: Duration = Duration::from_millis(300);

#[derive(Debug)]
pub struct ThemeFade {
    started: Instant,
    hold: Duration,
    fade: Duration,
    pub pictures: Vec<Picture>,
}

/// An output as it was before the change.
#[derive(Debug)]
pub struct Picture {
    pub output: Output,
    pub texture: GlesTexture,
    pub id: Id,
}

impl ThemeFade {
    /// How much of the picture shows at `now`; none once it is gone.
    pub fn alpha(&self, now: Instant) -> Option<f32> {
        let past = now.saturating_duration_since(self.started);
        if past < self.hold {
            return Some(1.0);
        }
        let along = past.saturating_sub(self.hold).as_secs_f64()
            / self.fade.as_secs_f64().max(f64::EPSILON);
        (along < 1.0).then(|| (1.0 - ease_out(along)) as f32)
    }
}

fn restyled(before: &Look, after: &Look) -> bool {
    before.dark != after.dark
        || before.accent.map(f32::to_bits) != after.accent.map(f32::to_bits)
        || before.icon_theme != after.icon_theme
}

impl State {
    pub(crate) fn fade_restyle(&mut self, after: &Look) {
        let animations = self.shell.desktop.animations;
        if !animations.enabled || !restyled(&self.shell.desktop.look, after) {
            return;
        }
        let now = Instant::now();
        let outputs = self.shell.outputs.clone();
        let mut pictures = Vec::new();
        for output in outputs {
            let gpu = self.backend.gpu_mut();
            // Glass drawn afresh, as the picture is drawn once.
            let elements =
                gpu.output_elements(&output, &mut self.shell, now, false, &mut Panes::default());
            let clear = self.shell.desktop.look.wallpaper.primary.into();
            if let Some(texture) = gpu.output_texture(&output, clear, &elements) {
                pictures.push(Picture {
                    output,
                    texture,
                    id: Id::new(),
                });
            }
        }
        let speed = animations.speed.max(0.01);
        self.shell.theme_fade = Some(ThemeFade {
            started: now,
            hold: HOLD.div_f64(speed),
            fade: FADE.div_f64(speed),
            pictures,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_held_then_fades_away() {
        let started = Instant::now();
        let fade = ThemeFade {
            started,
            hold: HOLD,
            fade: FADE,
            pictures: Vec::new(),
        };
        assert_eq!(fade.alpha(started + HOLD / 2), Some(1.0));
        let halfway = fade.alpha(started + HOLD + FADE / 2).unwrap();
        assert!(halfway > 0.0 && halfway < 0.5, "{halfway}");
        assert_eq!(fade.alpha(started + HOLD + FADE), None);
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
