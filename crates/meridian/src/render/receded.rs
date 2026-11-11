//! Home on a Mobile display as an app covers it, with glass off: its
//! surfaces drawn into a picture, and the picture drawn smaller about the
//! display's middle and darkened as far as the app covers home. Home is
//! drawn again only where it changes, and the picture is kept a while after
//! home shows whole again, so a launch, a close or the app switcher opening
//! over home draws only what changed of it. With glass on, home stays where
//! it is under the glass across the display.

use std::{rc::Rc, time::Instant};

use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::{OutputElement, Painted, target::Target};
use crate::{
    geometry::{Physical, Rectangle, Size, Transform},
    renderer,
    scene::{self, Content, Draw, Element, History, Id, Sampled, Tracker},
};

const RECEDE: f64 = 0.06;
/// How dark home is, covered whole.
pub const DARKEN: f32 = 0.45;
/// How dark home is behind a Mobile display's app switcher open: its labels
/// are not to be read beside the cards' own.
pub const BEHIND_SWITCHER: f32 = 0.6;
const CLEAR: [f32; 4] = [0.0; 4];

/// Home among what an output shows, receding: from its topmost element,
/// when it has any, to the wallpaper, covered this far, and shaded this
/// `dark`.
#[derive(Debug, Clone, Copy)]
pub struct Receding {
    pub first: Option<Id>,
    pub covered: f32,
    pub dark: f32,
}

/// Home as last drawn.
#[derive(Debug)]
pub struct Picture {
    size: Size<i32, Physical>,
    damage: Tracker<Texture>,
    sharp: Texture,
    drawn: bool,
    history: Rc<History>,
    ids: [Id; 2],
    /// When home last stopped receding, while it does not.
    pub left: Option<Instant>,
}

impl Picture {
    fn new(renderer: &mut Renderer, size: Size<i32, Physical>) -> Result<Self, VulkanError> {
        Ok(Self {
            size,
            damage: Tracker::default(),
            sharp: renderer::picture(renderer, "home", (size.w, size.h))?,
            drawn: false,
            history: Rc::default(),
            ids: [Id::new(), Id::new()],
            left: None,
        })
    }

    fn update(
        &mut self,
        renderer: &mut Renderer,
        home: Vec<OutputElement>,
    ) -> Result<(), VulkanError> {
        let age = usize::from(self.drawn);
        self.drawn = false;
        let drawn = self.damage.frame(home, self.size, age, CLEAR);
        if drawn.is_empty() {
            self.drawn = true;
            return Ok(());
        }
        let mut frame = renderer.frame(&self.sharp, self.sharp.size())?;
        scene::draw(&mut frame, &drawn, self.size, Transform::Normal, CLEAR)?;
        frame.finish()?;
        self.drawn = true;
        let rects = |rects: &[Rectangle<i32, Physical>]| {
            rects
                .iter()
                .map(|rect| {
                    Rectangle::new(
                        (rect.loc.x, rect.loc.y).into(),
                        (rect.size.w, rect.size.h).into(),
                    )
                })
                .collect()
        };
        self.history.changed(rects(&drawn.damage));
        Ok(())
    }

    fn elements(&self, target: &Target, receding: Receding) -> Vec<OutputElement> {
        let covered = receding.covered;
        let scale = 1.0 - RECEDE * f64::from(covered);
        let (width, height) = (
            f64::from(self.size.w) * scale,
            f64::from(self.size.h) * scale,
        );
        #[expect(clippy::cast_possible_truncation, reason = "pixels of a display")]
        let shown = Rectangle::new(
            (
                ((f64::from(self.size.w) - width) / 2.0).round() as i32,
                ((f64::from(self.size.h) - height) / 2.0).round() as i32,
            )
                .into(),
            (width.round() as i32, height.round() as i32).into(),
        );
        let [sharp_id, shade_id] = self.ids;
        let mut elements = Vec::with_capacity(2);
        if receding.dark > 0.0 {
            let mut shade = Element::new(
                shade_id,
                Rectangle::from_size(self.size),
                Draw::Solid(target.color([0.0, 0.0, 0.0, 1.0])),
            );
            shade.alpha = receding.dark;
            elements.push(shade);
        }
        elements.push(picture(sharp_id, &self.sharp, &self.history, shown));
        elements
    }
}

fn picture(
    id: Id,
    image: &Texture,
    history: &Rc<History>,
    geometry: Rectangle<i32, Physical>,
) -> OutputElement {
    let (width, height) = image.size();
    Element::new(
        id,
        geometry,
        Draw::Texture(Sampled {
            image: image.clone(),
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: Transform::Normal,
            content: Some(Content::of(history)),
        }),
    )
}

/// Puts home, from its topmost element to the wallpaper, back among what
/// `painted` shows as it recedes, as `receding` says; keeps its picture
/// as it was while it does not, from `now`.
pub fn recede(
    renderer: &mut Renderer,
    target: &Target,
    (size, now): (Size<i32, Physical>, Instant),
    painted: &mut Painted,
    kept: &mut Option<Picture>,
) {
    let Some(receding) = painted.home.take() else {
        if let Some(picture) = kept {
            picture.left.get_or_insert(now);
        }
        return;
    };
    let first = match receding.first {
        Some(id) => painted
            .elements
            .iter()
            .position(|element| element.id == id)
            .filter(|&first| first < painted.wallpaper),
        None => Some(painted.wallpaper),
    };
    let Some(first) = first else {
        return;
    };
    let fits = kept.as_ref().is_some_and(|picture| picture.size == size);
    if !fits {
        match Picture::new(renderer, size) {
            Ok(picture) => *kept = Some(picture),
            Err(error) => {
                tracing::warn!("cannot draw home receding: {error}");
                return;
            }
        }
    }
    let Some(picture) = kept.as_mut() else {
        return;
    };
    picture.left = None;
    let home: Vec<OutputElement> = painted.elements.drain(first..painted.wallpaper).collect();
    let taken = home.len();
    if let Err(error) = picture.update(renderer, home) {
        tracing::warn!("cannot draw home receding: {error}");
    }
    let shown = picture.elements(target, receding);
    painted.wallpaper = painted.wallpaper - taken + shown.len();
    painted.elements.splice(first..first, shown);
}
