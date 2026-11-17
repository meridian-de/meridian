//! org.freedesktop.impl.portal.Access: the "may this app use the
//! microphone" question, asked on behalf of whichever portal needs an
//! answer.

use zbus::zvariant::OwnedObjectPath;

use crate::{
    options,
    portal::{self, Bus, Call, OBJECT_PATH, Properties, Refusal, Registration, Response, Return},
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
    handle: OwnedObjectPath,
    parent_window: String,
    text: Text,
    choices: Vec<Choice>,
}

impl Dialog {
    fn parse(call: &Call) -> Result<Self, Refusal> {
        let (handle, _app_id, parent_window, title, subtitle, body, options): (
            OwnedObjectPath,
            String,
            String,
            String,
            String,
            String,
            Properties,
        ) = call.args()?;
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
    pub fn export(bus: &Bus) -> Result<Self, Refusal> {
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::no_properties,
            |call| match Dialog::parse(&call) {
                Ok(dialog) => {
                    glib::spawn_future_local(async move {
                        let answer = ask(call.bus(), dialog).await;
                        call.reply(answer);
                    });
                }
                Err(refused) => call.reply(Err(refused)),
            },
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

async fn ask(bus: &Bus, dialog: Dialog) -> Result<Return, Refusal> {
    if !question::can_ask() {
        return Err(portal::failed("there is no display to ask on"));
    }
    let mut request = Request::export(bus, &dialog.handle)?;
    let mut question = Question::new(
        &dialog.text,
        dialog.choices,
        Extra::Nothing,
        &dialog.parent_window,
    );
    let mut results = portal::Results::new();
    let response = match request.unless_closed(question.answer()).await {
        Some(Answer {
            granted, choices, ..
        }) => {
            if !choices.is_empty() {
                results.insert("choices".to_owned(), portal::owned(choices));
            }
            if granted {
                Response::Success
            } else {
                Response::Cancelled
            }
        }
        None => Response::Other,
    };
    Ok(portal::response(response, results))
}

fn choices(options: &Properties) -> Vec<Choice> {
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
