//! The text field with the focus, told to input methods through the seat's
//! text input while it is on the surface: enabled, with the field's text,
//! purpose and caret as they change, and enabled again as the field is
//! pressed. Enabled while the seat's last press was a finger's, it asks for
//! the on-screen keys.

use std::rc::Rc;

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
    view::{ImeEvent, ImeHandle, TextPurpose},
};

#[derive(Default)]
pub(crate) struct TextInput {
    object: Option<ZwpTextInputV3>,
    told: Option<(NodeId, Told)>,
    custom: Option<Rc<dyn Fn(ImeEvent)>>,
    pressed: bool,
    /// An input method changed the field since the text input was told.
    composed: bool,
    /// An input method composed for a state since gone, so nothing is told
    /// until it composes again or the field changes otherwise.
    held: bool,
}

impl std::fmt::Debug for TextInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextInput")
            .field("object", &self.object)
            .field("told", &self.told)
            .field("custom", &self.custom.is_some())
            .field("pressed", &self.pressed)
            .field("composed", &self.composed)
            .field("held", &self.held)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Told {
    surrounding: Option<(String, usize, usize)>,
    purpose: TextPurpose,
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

    pub(crate) fn deliver_custom<M>(
        &mut self,
        root: &mut Node<M>,
        focus: &Focus,
        composed: Composed,
        current: bool,
    ) -> bool {
        let Some((_, direct, _)) = focus.custom_ime(root) else {
            return false;
        };
        self.composed(current);
        if composed.delete != (0, 0) {
            (direct.on_ime)(ImeEvent::DeleteSurrounding {
                before: composed.delete.0,
                after: composed.delete.1,
            });
        }
        if let Some(commit) = composed.commit {
            (direct.on_ime)(ImeEvent::Commit(commit.as_str().to_owned()));
        }
        let (text, cursor) = match composed.preedit {
            Some(preedit) => (preedit.text.as_str().to_owned(), preedit.caret),
            None => (String::new(), None),
        };
        (direct.on_ime)(ImeEvent::Preedit { text, cursor });
        true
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
        let (target, custom_cb) = if let Some((id, field, place)) =
            focus.field(root).filter(|(_, field, _)| !field.read_only)
        {
            (Some((id, Told::of(field, place, typesetter))), None)
        } else if let Some((id, direct, place)) = focus.custom_ime(root) {
            (
                Some((id, Told::of_custom(direct.purpose, &direct.handle, place))),
                Some(direct.on_ime),
            )
        } else {
            (None, None)
        };
        if self
            .told
            .as_ref()
            .is_some_and(|(told, _)| target.as_ref().is_none_or(|(id, _)| id != told))
        {
            self.forget(root, typesetter);
            if target.is_none() {
                object.disable();
                seat::commit(&object);
                return true;
            }
        }
        let Some((id, told)) = target else {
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
        self.custom = custom_cb;
        self.told = Some((id, told));
        true
    }

    fn forget<M>(&mut self, root: &mut Node<M>, typesetter: &mut Typesetter) {
        if let Some(on_ime) = self.custom.take() {
            on_ime(ImeEvent::Disabled);
        }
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
        field.follow_caret(place.width, place.height, typesetter);
        let (x, y, height) = field.caret(typesetter);
        let top = field.top(place.height, typesetter);
        let gutter = field.gutter_width(typesetter);
        let Frame {
            x: left,
            y: above,
            scale,
            ..
        } = place.frame;
        let caret = (
            (left + (gutter + x - field.scroll) * scale).round() as i32,
            (above + (top + y) * scale).round() as i32,
            1,
            (height * scale).ceil() as i32,
        );
        let purpose = match (field.secret, field.digits) {
            (true, true) => TextPurpose::Pin,
            (true, false) => TextPurpose::Password,
            (false, true) => TextPurpose::Digits,
            (false, false) => TextPurpose::Normal,
        };
        Self {
            surrounding: field.surrounding(),
            purpose,
            caret,
        }
    }

    fn of_custom(purpose: TextPurpose, handle: &ImeHandle, place: Framed) -> Self {
        let (x, y, width, height) = handle.cursor_rect().unwrap_or((0.0, 0.0, 1.0, 1.0));
        let Frame {
            x: left,
            y: above,
            scale,
            ..
        } = place.frame;
        let caret = (
            (left + x * scale).round() as i32,
            (above + y * scale).round() as i32,
            ((width * scale).ceil() as i32).max(1),
            ((height * scale).ceil() as i32).max(1),
        );
        Self {
            surrounding: None,
            purpose,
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
        if changed(&|before| before.purpose == self.purpose) {
            let (hint, purpose) = match self.purpose {
                TextPurpose::Normal => (ContentHint::None, ContentPurpose::Normal),
                TextPurpose::Terminal => (ContentHint::None, ContentPurpose::Terminal),
                TextPurpose::Password => (
                    ContentHint::SensitiveData | ContentHint::HiddenText,
                    ContentPurpose::Password,
                ),
                TextPurpose::Pin => (
                    ContentHint::SensitiveData | ContentHint::HiddenText,
                    ContentPurpose::Pin,
                ),
                TextPurpose::Digits => (ContentHint::None, ContentPurpose::Digits),
            };
            object.set_content_type(hint, purpose);
        }
        if changed(&|before| before.caret == self.caret) {
            let (x, y, width, height) = self.caret;
            object.set_cursor_rectangle(x, y, width, height);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use meridian_text::Typesetter;

    use super::{TextInput, Told};
    use crate::{
        WidgetInput, WidgetLayout,
        draw::drawn,
        entry::{Composed, Preedit, Secret},
        focus::Focus,
        view::{ImeEvent, ImeHandle, TextPurpose, View, empty},
    };

    #[test]
    fn custom_text_input_receives_ime_events_and_cursor_rect_without_messages() {
        let events = Rc::new(RefCell::new(Vec::<ImeEvent>::new()));
        let events_cb = Rc::clone(&events);
        let handle = ImeHandle::new();
        handle.set_cursor_rect(12.0, 24.0, 8.0, 16.0);
        let view: View<()> = empty().min_size(100.0, 40.0).focusable(true).text_input(
            TextPurpose::Terminal,
            handle.clone(),
            move |ev| {
                events_cb.borrow_mut().push(ev);
            },
        );
        let mut root = drawn(view, 100.0, 40.0);
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert!(focus.pressed(
            &mut root,
            (10.0, 10.0),
            false,
            false,
            std::time::Instant::now(),
            &mut Typesetter::default()
        ));

        let (id, direct, place) = focus.custom_ime(&mut root).expect("custom ime");
        assert_eq!(direct.purpose, TextPurpose::Terminal);
        let told = Told::of_custom(direct.purpose, &direct.handle, place);
        assert_eq!(told.caret, (12, 24, 8, 16));

        handle.set_cursor_rect(20.0, 24.0, 8.0, 16.0);
        let told2 = Told::of_custom(direct.purpose, &direct.handle, place);
        assert_eq!(told2.caret, (20, 24, 8, 16));

        let mut ti = TextInput {
            told: Some((id, told2)),
            custom: Some(direct.on_ime),
            ..TextInput::default()
        };
        let composed = Composed {
            delete: (1, 0),
            commit: Some(Secret::from("a")),
            preedit: Some(Preedit {
                text: Secret::from("b"),
                caret: Some(0..1),
            }),
        };
        assert!(ti.deliver_custom(&mut root, &focus, composed, true));
        ti.forget(&mut root, &mut Typesetter::default());

        assert_eq!(
            *events.borrow(),
            vec![
                ImeEvent::DeleteSurrounding {
                    before: 1,
                    after: 0
                },
                ImeEvent::Commit("a".to_owned()),
                ImeEvent::Preedit {
                    text: "b".to_owned(),
                    cursor: Some(0..1),
                },
                ImeEvent::Disabled,
            ]
        );
    }

    #[test]
    fn numbered_multiline_entry_ime_cursor_rectangle_includes_gutter_width() {
        let view: View<()> = crate::view::entry("abcdefghij\nklmnopqrst")
            .multiline()
            .line_numbers()
            .min_size(300.0, 80.0)
            .into();
        let mut root = drawn(view, 300.0, 80.0);
        let mut typesetter = Typesetter::default();
        let mut focus = Focus::default();
        focus.keyboard(true);
        assert!(focus.pressed(
            &mut root,
            (10.0, 10.0),
            false,
            false,
            std::time::Instant::now(),
            &mut typesetter,
        ));
        let (_, field, place) = focus.field(&mut root).expect("focused entry");
        let gutter = field.gutter_width(&mut typesetter);
        assert!(gutter > 0.0, "expected nonzero line-number gutter");
        let (caret_x, _, _) = field.caret(&mut typesetter);
        let expected_x =
            (place.frame.x + (gutter + caret_x - field.scroll) * place.frame.scale).round() as i32;
        let told = Told::of(field, place, &mut typesetter);
        assert_eq!(
            told.caret.0, expected_x,
            "IME cursor rectangle x must include line-number gutter ({gutter})"
        );
    }
}
