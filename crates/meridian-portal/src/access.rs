//! org.freedesktop.impl.portal.Access: the "may this app use the
//! microphone" question, asked on behalf of whichever portal needs an
//! answer.

use gio::{DBusConnection, prelude::*};
use glib::{Variant, VariantDict, variant::ObjectPath};

use crate::{
    options,
    portal::{self, OBJECT_PATH, Registration, Response},
    question::{self, Answer, Choice, Extra, Question, Text},
    request::Request,
};

const NAME: &str = "org.freedesktop.impl.portal.Access";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Access">
    <method name="AccessDialog">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="s" name="subtitle" direction="in"/>
      <arg type="s" name="body" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
</node>"#;

pub struct Access {
    _registration: Registration,
}

struct Dialog {
    handle: ObjectPath,
    parent_window: String,
    text: Text,
    choices: Vec<Choice>,
}

impl DBusMethodCall for Dialog {
    fn parse_call(
        _: &str,
        _: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        if method != "AccessDialog" {
            return Err(portal::unknown_method(method));
        }
        let (handle, _app_id, parent_window, title, subtitle, body, options): (
            ObjectPath,
            String,
            String,
            String,
            String,
            String,
            VariantDict,
        ) = portal::arguments(method, &parameters)?;
        Ok(Self {
            handle,
            parent_window,
            text: Text {
                title,
                subtitle,
                body,
                deny_label: options::text(&options, "deny_label"),
                grant_label: options::text(&options, "grant_label"),
                icon: options::text(&options, "icon"),
                modal: options::flag(&options, "modal", true),
            },
            choices: choices(&options),
        })
    }
}

impl Access {
    pub fn export(connection: &DBusConnection) -> Result<Self, glib::Error> {
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .typed_method_call::<Dialog>()
            .invoke_and_return_future_local(|connection, _, dialog| ask(connection, dialog))
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
        })
    }
}

async fn ask(connection: DBusConnection, dialog: Dialog) -> Result<Option<Variant>, glib::Error> {
    if !question::can_ask() {
        return Err(glib::Error::new(
            gio::DBusError::Failed,
            "there is no display to ask on",
        ));
    }
    let mut request = Request::export(&connection, &dialog.handle)?;
    let mut question = Question::new(
        &dialog.text,
        dialog.choices,
        Extra::Nothing,
        &dialog.parent_window,
    );
    let results = VariantDict::new(None);
    let response = match request.unless_closed(question.answer()).await {
        Some(Answer {
            granted, choices, ..
        }) => {
            if !choices.is_empty() {
                results.insert_value("choices", &choices.to_variant());
            }
            if granted {
                Response::Success
            } else {
                Response::Cancelled
            }
        }
        None => Response::Other,
    };
    Ok(Some(portal::response(response, &results)))
}

fn choices(options: &VariantDict) -> Vec<Choice> {
    options::option::<Vec<(String, String, Vec<(String, String)>, String)>>(options, "choices")
        .unwrap_or_default()
        .into_iter()
        .map(|(id, label, options, initial)| Choice {
            id,
            label,
            options,
            initial,
        })
        .collect()
}
