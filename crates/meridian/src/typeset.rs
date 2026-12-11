//! Text Meridian sets itself, in its titles and cards: laid out once in
//! logical pixels, its glyphs drawn from the atlas canvases draw from at
//! each output's own scale.

use std::{
    borrow::Cow,
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Weak},
};

use meridian_text::{Font, Glyph};

use crate::{
    fonts::Face,
    geometry::{Logical, Size},
    scene::Id,
};

/// Text set: the room it takes and its glyphs, by face.
#[derive(Debug)]
pub struct Text {
    pub size: Size<f64, Logical>,
    pub runs: Vec<Run>,
    /// An element for each piece drawn, kept from frame to frame.
    pub pieces: RefCell<Vec<Id>>,
}

/// Glyphs of one face at one size, in logical pixels.
#[derive(Debug)]
pub struct Run {
    pub face: Arc<Face>,
    pub size: f64,
    pub skew: f32,
    pub embolden: bool,
    pub glyphs: Vec<Glyph>,
}

#[derive(Debug, Default)]
pub struct Typesetter(RefCell<Setting>);

#[derive(Debug, Default)]
struct Setting {
    typesetter: meridian_text::Typesetter,
    faces: HashMap<(u64, u32, Vec<i16>), Weak<Face>>,
}

impl Typesetter {
    /// Updates the session monospace font used for [`Font::MONOSPACE`].
    pub fn follow_monospace(&self, monospace: &str) {
        self.0.borrow_mut().typesetter.follow_monospace(monospace);
    }

    /// `text` in `font`, a line for each of its lines, each cut short with
    /// an ellipsis where wider than `width`.
    pub fn set(&self, text: &str, font: &Font, width: Option<f64>) -> Text {
        let setting = &mut *self.0.borrow_mut();
        let set = setting
            .typesetter
            .set(text, font, width.map(|width| width as f32));
        setting.faces.retain(|_, face| face.strong_count() > 0);
        let runs = set
            .runs
            .into_iter()
            .filter_map(|run| {
                let key = (run.font.data.id(), run.font.index, run.coords);
                let face = if let Some(face) = setting.faces.get(&key).and_then(Weak::upgrade) {
                    face
                } else {
                    let face = Arc::new(Face::of(&run.font, &key.2)?);
                    setting.faces.insert(key, Arc::downgrade(&face));
                    face
                };
                Some(Run {
                    face,
                    size: f64::from(run.size),
                    skew: run.skew,
                    embolden: run.embolden,
                    glyphs: run.glyphs,
                })
            })
            .collect();
        Text {
            size: (f64::from(set.width), f64::from(set.height)).into(),
            runs,
            pieces: RefCell::default(),
        }
    }
}

/// `text` on one line: its line breaks as spaces, for a title.
pub fn one_line(text: &str) -> Cow<'_, str> {
    if text.contains(['\n', '\r']) {
        Cow::Owned(text.replace(['\n', '\r'], " "))
    } else {
        Cow::Borrowed(text)
    }
}
