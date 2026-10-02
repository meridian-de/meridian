//! org.freedesktop.impl.portal.Screenshot: a picture of the desktop, or the
//! color of one pixel of it, for an app that cannot look for itself.

use std::{cell::Cell, rc::Rc, time::Duration};

use futures_channel::oneshot;
use futures_util::future;
use gio::DBusConnection;
use glib::{Variant, VariantDict, variant::ObjectPath};
use gtk::{gdk, prelude::*};
use meridian_i18n::{gettext, gettext_f};

use crate::{
    capture::{CaptureError, capture},
    compose::{Composer, Piece},
    options,
    portal::{self, OBJECT_PATH, Registration, Response},
    question::{self, Question, Text},
    request::Request,
    wayland::Wayland,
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
    wayland: Rc<Wayland>,
    composer: Composer,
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
        wayland: Option<&Rc<Wayland>>,
    ) -> Result<Self, glib::Error> {
        let camera = wayland
            .zip(gdk::Display::default().filter(|_| question::can_ask()))
            .map(|(wayland, display)| {
                Rc::new(Camera {
                    wayland: Rc::clone(wayland),
                    composer: Composer::new(&display),
                })
            });
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .typed_method_call::<Call>()
            .invoke_and_return_future_local(move |connection, _, call| {
                let camera = camera.clone();
                async move {
                    let camera = camera.ok_or_else(|| {
                        glib::Error::new(
                            gio::DBusError::Failed,
                            "there is no display to take a picture of",
                        )
                    })?;
                    let (response, results) = match call {
                        Call::Screenshot {
                            handle,
                            app_id,
                            parent_window,
                            options,
                        } => {
                            let mut request = Request::export(&connection, &handle)?;
                            request
                                .unless_closed(camera.screenshot(&app_id, &parent_window, &options))
                                .await
                        }
                        Call::PickColor { handle } => {
                            let mut request = Request::export(&connection, &handle)?;
                            request.unless_closed(camera.pick_color()).await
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
            let who = if app_id.is_empty() {
                gettext("An application")
            } else {
                app_id.to_owned()
            };
            let text = Text {
                title: gettext("Screenshot"),
                subtitle: gettext("Take a screenshot?"),
                body: gettext_f(
                    "{app} is asking for a picture of the screen.",
                    &[("app", &who)],
                ),
                deny_label: gettext("Cancel"),
                grant_label: gettext("Take Screenshot"),
                icon: "camera-photo-symbolic".to_owned(),
                modal: options::flag(options, "modal", true),
            };
            let mut question = Question::new(&text, Vec::new(), None, parent_window);
            if !question.answer().await.granted {
                return (Response::Cancelled, results);
            }
            drop(question);
            settle().await;
        }
        match self.take().await.and_then(|texture| save(&texture)) {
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

    async fn pick_color(&self) -> (Response, VariantDict) {
        let results = VariantDict::new(None);
        let texture = match self.take().await {
            Ok(texture) => texture,
            Err(error) => {
                tracing::warn!("cannot pick a colour: {error}");
                return (Response::Other, results);
            }
        };
        let mut picker = Picker::new(&texture);
        let Some((x, y)) = picker.picked().await else {
            return (Response::Cancelled, results);
        };
        results.insert_value("color", &self.composer.pixel(&texture, x, y).to_variant());
        (Response::Success, results)
    }

    async fn take(&self) -> Result<gdk::Texture, ScreenshotError> {
        let outputs = self.wayland.outputs();
        let pieces = outputs.iter().map(|output| async {
            let source = self.wayland.globals.output_sources.create_source(
                &output.proxy,
                &self.wayland.handle(),
                (),
            );
            let picture = capture(&self.wayland, &source, false).await;
            source.destroy();
            picture.map(|picture| Piece {
                picture,
                area: output.area,
            })
        });
        let pieces = glib::future_with_timeout(PATIENCE, future::try_join_all(pieces))
            .await
            .map_err(|_| ScreenshotError::TooLong)??;
        self.composer
            .compose(&pieces)
            .ok_or(ScreenshotError::NoOutputs)
    }
}

#[derive(Debug, thiserror::Error)]
enum ScreenshotError {
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error("the compositor took too long to copy the screen")]
    TooLong,
    #[error("there are no outputs to take a picture of")]
    NoOutputs,
    #[error("cannot create {}: {source}", .path.display())]
    Folder {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Stamp(#[from] glib::BoolError),
}

async fn settle() {
    if let Some(display) = gdk::Display::default() {
        display.sync();
    }
    glib::timeout_future(SETTLE).await;
}

fn save(
    texture: &gdk::Texture,
) -> Result<impl Future<Output = Result<String, glib::Error>> + use<>, ScreenshotError> {
    let directory = glib::user_cache_dir().join("meridian");
    std::fs::create_dir_all(&directory).map_err(|source| ScreenshotError::Folder {
        path: directory.clone(),
        source,
    })?;
    let stamp = glib::DateTime::now_local().and_then(|now| now.format("%Y%m%d-%H%M%S-%f"))?;
    let file = gio::File::for_path(directory.join(format!("screenshot-{stamp}.png")));
    let png = texture.save_to_png_bytes();
    Ok(async move {
        file.replace_contents_future(png, None, false, gio::FileCreateFlags::PRIVATE)
            .await
            .map_err(|(_, error)| error)?;
        Ok(file.uri().into())
    })
}

struct Picker {
    window: gtk::Window,
    picked: oneshot::Receiver<Option<(u32, u32)>>,
}

impl Picker {
    fn new(texture: &gdk::Texture) -> Self {
        let window = gtk::Window::builder()
            .title(gettext("Pick a Colour"))
            .decorated(false)
            .build();
        let picture = gtk::Picture::for_paintable(texture);
        // The window covers the screen the picture came from, so filling it
        // keeps the widget's coordinates and the picture's pixels in step.
        picture.set_content_fit(gtk::ContentFit::Fill);
        window.set_child(Some(&picture));

        let (sender, picked) = oneshot::channel();
        let sender = Rc::new(Cell::new(Some(sender)));
        let answer = move |pixel: Option<(u32, u32)>| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(pixel);
            }
        };

        let (width, height) = (texture.width(), texture.height());
        let click = gtk::GestureClick::new();
        let clicked = answer.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(widget) = gesture.widget() else {
                return;
            };
            let place = |at: f64, across: i32, pixels: i32| {
                let fraction = if across > 0 {
                    at / f64::from(across)
                } else {
                    0.0
                };
                (fraction * f64::from(pixels)).clamp(0.0, f64::from(pixels - 1)) as u32
            };
            clicked(Some((
                place(x, widget.width(), width),
                place(y, widget.height(), height),
            )));
        });
        picture.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        let escaped = answer.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                escaped(None);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
        window.connect_close_request(move |_| {
            answer(None);
            glib::Propagation::Stop
        });

        window.fullscreen();
        window.present();
        Self { window, picked }
    }

    async fn picked(&mut self) -> Option<(u32, u32)> {
        (&mut self.picked).await.ok().flatten()
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.window.destroy();
    }
}
