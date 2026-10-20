//! org.freedesktop.impl.portal.Screenshot: a picture of the desktop, or the
//! color of one pixel of it, for an app that cannot look for itself.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    rc::Rc,
    time::Duration,
};

use gio::DBusConnection;
use gio::prelude::*;
use glib::{Variant, VariantDict, variant::ObjectPath};
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{Display, Pixels};

use crate::{
    options,
    portal::{self, OBJECT_PATH, Registration, Response},
    question::{Extra, Question, Text},
    request::Request,
    shot::{self, ShotError},
};

const NAME: &str = "org.freedesktop.impl.portal.Screenshot";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Screenshot">
    <method name="Screenshot">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="PickColor">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

/// Long enough for the compositor to have drawn a frame without the
/// question, which would otherwise be in the picture.
const SETTLE: Duration = Duration::from_millis(80);
/// How long a picture may take before the compositor is given up on.
const PATIENCE: Duration = Duration::from_secs(10);

pub struct Screenshot {
    _registration: Registration,
}

struct Camera {
    display: Display,
}

enum Call {
    Screenshot {
        handle: ObjectPath,
        app_id: String,
        parent_window: String,
        options: VariantDict,
    },
    PickColor {
        handle: ObjectPath,
    },
}

impl DBusMethodCall for Call {
    fn parse_call(
        _: &str,
        _: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        let (handle, app_id, parent_window, options): (ObjectPath, String, String, VariantDict) =
            portal::arguments(method, &parameters)?;
        match method {
            "Screenshot" => Ok(Self::Screenshot {
                handle,
                app_id,
                parent_window,
                options,
            }),
            "PickColor" => Ok(Self::PickColor { handle }),
            _ => Err(portal::unknown_method(method)),
        }
    }
}

impl Screenshot {
    pub fn export(
        connection: &DBusConnection,
        display: Option<&Display>,
    ) -> Result<Self, glib::Error> {
        let camera = display.map(|display| {
            Rc::new(Camera {
                display: display.clone(),
            })
        });
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .typed_method_call::<Call>()
            .invoke_and_return_future_local(move |connection, _, call| {
                let camera = camera.clone();
                async move {
                    let (response, results) = match call {
                        Call::Screenshot {
                            handle,
                            app_id,
                            parent_window,
                            options,
                        } => {
                            let camera = camera.ok_or_else(|| {
                                glib::Error::new(
                                    gio::DBusError::Failed,
                                    "there is no display to take a picture of",
                                )
                            })?;
                            let mut request = Request::export(&connection, &handle)?;
                            request
                                .unless_closed(camera.screenshot(&app_id, &parent_window, &options))
                                .await
                        }
                        Call::PickColor { handle } => {
                            let mut request = Request::export(&connection, &handle)?;
                            request.unless_closed(pick_color()).await
                        }
                    }
                    .unwrap_or_else(nothing);
                    Ok(Some(portal::response(response, &results)))
                }
            })
            .property(|_, _, _, _, _| 2u32.to_variant())
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
        })
    }
}

fn nothing() -> (Response, VariantDict) {
    (Response::Other, VariantDict::new(None))
}

impl Camera {
    async fn screenshot(
        &self,
        app_id: &str,
        parent_window: &str,
        options: &VariantDict,
    ) -> (Response, VariantDict) {
        let results = VariantDict::new(None);
        // The frontend only says the permission is settled once the user
        // has answered this question before; otherwise it is ours to ask.
        if !options::flag(options, "permission_store_checked", false) {
            let who = crate::question::app_name(app_id);
            let text = Text {
                title: gettext("Screenshot"),
                subtitle: gettext("Take a screenshot?"),
                body: gettext_f("{app} wants a picture of the screen.", &[("app", &who)]),
                deny_label: gettext("Cancel"),
                grant_label: gettext("Take Screenshot"),
                icon: "camera-photo-symbolic".to_owned(),
                modal: options::flag(options, "modal", true),
            };
            let mut question = Question::new(&text, Vec::new(), Extra::Nothing, parent_window);
            if !question.answer().await.granted {
                return (Response::Cancelled, results);
            }
            drop(question);
            self.settle().await;
        }
        match self.take().await.and_then(save) {
            Ok(saving) => match saving.await {
                Ok(uri) => {
                    results.insert_value("uri", &uri.to_variant());
                    (Response::Success, results)
                }
                Err(error) => {
                    tracing::warn!("cannot save the screenshot: {error}");
                    (Response::Other, results)
                }
            },
            Err(error) => {
                tracing::warn!("cannot take a screenshot: {error}");
                (Response::Other, results)
            }
        }
    }

    async fn take(&self) -> Result<Pixels, ScreenshotError> {
        glib::future_with_timeout(PATIENCE, shot::desktop(&self.display))
            .await
            .map_err(|_| ScreenshotError::TooLong)?
            .map_err(ScreenshotError::Shot)
    }

    async fn settle(&self) {
        self.display.roundtrip();
        glib::timeout_future(SETTLE).await;
    }
}

#[derive(Debug, thiserror::Error)]
enum ScreenshotError {
    #[error(transparent)]
    Shot(ShotError),
    #[error("the compositor took too long to copy the screen")]
    TooLong,
    #[error("cannot create {}: {source}", .path.display())]
    Folder {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Stamp(#[from] glib::BoolError),
}

fn save(
    pixels: Pixels,
) -> Result<impl Future<Output = Result<String, glib::Error>> + use<>, ScreenshotError> {
    let directory = glib::user_cache_dir().join("meridian");
    std::fs::create_dir_all(&directory).map_err(|source| ScreenshotError::Folder {
        path: directory.clone(),
        source,
    })?;
    let stamp = glib::DateTime::now_local().and_then(|now| now.format("%Y%m%d-%H%M%S-%f"))?;
    let file = gio::File::for_path(directory.join(format!("screenshot-{stamp}.png")));
    Ok(async move {
        let png = gio::spawn_blocking(move || pixels.png(false))
            .await
            .map_err(|_| glib::Error::new(gio::IOErrorEnum::Failed, "the writing thread panicked"))?
            .map_err(|error| glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()))?;
        file.replace_contents_future(png, None, false, gio::FileCreateFlags::PRIVATE)
            .await
            .map_err(|(_, error)| error)?;
        Ok(file.uri().into())
    })
}

#[derive(Debug, thiserror::Error)]
enum PickError {
    #[error("MERIDIAN_SOCKET is not set")]
    NoSocket,
    #[error("the control socket: {0}")]
    Socket(#[from] std::io::Error),
    #[error("the answer is not JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the answer has no colour: {0}")]
    Unexpected(String),
}

async fn pick_color() -> (Response, VariantDict) {
    let results = VariantDict::new(None);
    match picked_color().await {
        Ok(Some(color)) => {
            results.insert_value("color", &color.to_variant());
            (Response::Success, results)
        }
        Ok(None) => (Response::Cancelled, results),
        Err(error) => {
            tracing::warn!("cannot pick a colour: {error}");
            (Response::Other, results)
        }
    }
}

async fn picked_color() -> Result<Option<(f64, f64, f64)>, PickError> {
    let socket = std::env::var_os("MERIDIAN_SOCKET").ok_or(PickError::NoSocket)?;
    let answer = gio::spawn_blocking(move || {
        let mut stream = UnixStream::connect(&socket)?;
        stream.write_all(b"color\n")?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok::<_, std::io::Error>(answer)
    })
    .await
    .map_err(|_| std::io::Error::other("the reading thread panicked"))??;
    let answer: serde_json::Value = serde_json::from_str(&answer)?;
    if answer["ok"] != true {
        return Ok(None);
    }
    answer["color"]
        .as_str()
        .and_then(color_of)
        .map(Some)
        .ok_or_else(|| PickError::Unexpected(answer.to_string()))
}

fn color_of(hex: &str) -> Option<(f64, f64, f64)> {
    let hex = hex.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let channel = |at: usize| {
        u8::from_str_radix(hex.get(at..at + 2)?, 16)
            .ok()
            .map(|value| f64::from(value) / 255.0)
    };
    Some((channel(0)?, channel(2)?, channel(4)?))
}
