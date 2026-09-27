//! Input methods typing into apps' text fields, as for scripts a keyboard
//! has no keys for.

mod support;

use support::{Heard, Session, Solid, input_method::InputMethod};

#[test]
fn an_input_method_types_into_the_text_field_in_use() {
    let session = Session::start();
    let mut method = InputMethod::new(session.connect());
    let (field, window) = session.open_window(Solid::new("editor", 0xFFFFFF).with_text_field());
    session.focus(window.id);
    method.wait_active();
    method.type_text("привет");
    field.heard().wait_for("the text typed", |heard| {
        *heard == Heard::Typed("привет".to_owned())
    });
}
