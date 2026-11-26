//! The text field with the focus, told to input methods through the seat's
//! text input while it is on the surface: enabled, with the field's text,
//! purpose and caret as they change, and enabled again as the field is
//! pressed. Enabled while the seat's last press was a finger's, it asks for
//! the on-screen keys.

use meridian_canvas::NodeId;
use meridian_text::Typesetter;
use wayland_client::Proxy;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3,
};

use crate::{
    entry::{Composed, Field},
    focus::{Focus, Framed, entry},
    input::Frame,
    seat,
    tree::Node,
};

#[derive(Debug, Default)]
pub(crate) struct TextInput {
    object: Option<ZwpTextInputV3>,
    told: Option<(NodeId, Told)>,
    pressed: bool,
    /// An input method changed the field since the text input was told.
    composed: bool,
    /// An input method composed for a state since gone, so nothing is told
    /// until it composes again or the field changes otherwise.
    held: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Told {
    surrounding: Option<(String, usize, usize)>,
    secret: bool,
    digits: bool,
    caret: (i32, i32, i32, i32),
}

impl TextInput {
    pub(crate) fn entered<M>(
        &mut self,
        root: &mut Node<M>,
        object: Option<ZwpTextInputV3>,
        typesetter: &mut Typesetter,
    ) {
        self.object = object;
        self.forget(root, typesetter);
    }

    pub(crate) fn pressed(&mut self) {
        self.pressed = true;
    }

    pub(crate) fn composed(&mut self, current: bool) {
        self.composed = true;
        self.held = !current;
    }

    pub(crate) fn tell<M>(
        &mut self,
        root: &mut Node<M>,
        focus: &Focus,
        typesetter: &mut Typesetter,
    ) -> bool {
        let Some(object) = self.object.clone() else {
            return false;
        };
        let field = focus
            .field(root)
            .filter(|(_, field, _)| !field.read_only)
            .map(|(id, field, place)| {
                let told = Told::of(field, place, typesetter);
                (id, told)
            });
        if self
            .told
            .as_ref()
            .is_some_and(|(told, _)| field.as_ref().is_none_or(|(id, _)| id != told))
        {
            self.forget(root, typesetter);
            if field.is_none() {
                object.disable();
                seat::commit(&object);
                return true;
            }
        }
        let Some((id, told)) = field else {
            return false;
        };
        if std::mem::take(&mut self.held) {
            return false;
        }
        let enable = std::mem::take(&mut self.pressed) || self.told.is_none();
        let by_method = std::mem::take(&mut self.composed);
        let before = self.told.as_ref().filter(|_| !enable).map(|(_, told)| told);
        if before == Some(&told) {
            return false;
        }
        if enable {
            object.enable();
        }
        told.send(&object, before, by_method);
        seat::commit(&object);
        // The field in use once committed, the keys are asked for it.
        if enable && object.version() >= 2 && seat::pressed_by_finger(&object) {
            object.show_input_panel();
        }
        self.told = Some((id, told));
        true
    }

    fn forget<M>(&mut self, root: &mut Node<M>, typesetter: &mut Typesetter) {
        if let Some((id, _)) = self.told.take()
            && let Some((field, place)) = entry(root, id)
        {
            field.compose(Composed::default());
            field.follow_caret(place.width, place.height, typesetter);
        }
        self.held = false;
    }
}

impl Told {
    fn of(field: &mut Field, place: Framed, typesetter: &mut Typesetter) -> Self {
        let (x, y, height) = field.caret(typesetter);
        let top = field.top(place.height, typesetter);
        let Frame {
            x: left,
            y: above,
            scale,
            ..
        } = place.frame;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "places on a surface are well within i32"
        )]
        let caret = (
            (left + (x - field.scroll) * scale).round() as i32,
            (above + (top + y) * scale).round() as i32,
            1,
            (height * scale).ceil() as i32,
        );
        Self {
            surrounding: field.surrounding(),
            secret: field.secret,
            digits: field.digits,
            caret,
        }
    }

    fn send(&self, object: &ZwpTextInputV3, before: Option<&Self>, by_method: bool) {
        let changed = |was: &dyn Fn(&Self) -> bool| before.is_none_or(|before| !was(before));
        if changed(&|before| before.surrounding == self.surrounding)
            && let Some((text, caret, anchor)) = &self.surrounding
        {
            let index =
                |index: usize| i32::try_from(index).expect("less text than text-input takes");
            object.set_surrounding_text(text.clone(), index(*caret), index(*anchor));
            object.set_text_change_cause(if by_method {
                ChangeCause::InputMethod
            } else {
                ChangeCause::Other
            });
        }
        if changed(&|before| before.secret == self.secret && before.digits == self.digits) {
            let hint = if self.secret {
                ContentHint::SensitiveData | ContentHint::HiddenText
            } else {
                ContentHint::None
            };
            let purpose = match (self.secret, self.digits) {
                (true, true) => ContentPurpose::Pin,
                (true, false) => ContentPurpose::Password,
                (false, true) => ContentPurpose::Digits,
                (false, false) => ContentPurpose::Normal,
            };
            object.set_content_type(hint, purpose);
        }
        if changed(&|before| before.caret == self.caret) {
            let (x, y, width, height) = self.caret;
            object.set_cursor_rectangle(x, y, width, height);
        }
    }
}
