//! org.freedesktop.impl.portal.Wallpaper: a picture an app hands over shown
//! as the wallpaper, after the user has seen it when the app asks for that.

use meridian_locale::tr;
use zbus::zvariant::OwnedObjectPath;

use crate::{
    options,
    portal::{self, Bus, OBJECT_PATH, Properties, Refusal, Registration, Response, Return},
    question::{self, Extra, Question, Text},
    request::Request,
};

const NAME: &str = "org.freedesktop.impl.portal.Wallpaper";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Wallpaper">
    <method name="SetWallpaperURI">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="uri" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
    </method>
  </interface>
</node>"#;

pub struct Wallpaper {
    _registration: Registration,
}

impl Wallpaper {
    pub fn export(bus: &Bus) -> Result<Self, Refusal> {
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::no_properties,
            |call| {
                let asked = call.args::<(OwnedObjectPath, String, String, String, Properties)>();
                meridian_loop::spawn(async move {
                    let answer = match asked {
                        Ok(asked) => set(call.bus(), asked).await,
                        Err(refused) => Err(refused),
                    };
                    call.reply(answer);
                });
            },
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

async fn set(
    bus: &Bus,
    (handle, app_id, parent_window, uri, options): (
        OwnedObjectPath,
        String,
        String,
        String,
        Properties,
    ),
) -> Result<Return, Refusal> {
    let answer = |response: Response| Ok(Return::with(response as u32));
    let Some(path) = meridian_desktop::exec::path_of_uri(&uri) else {
        tracing::warn!("cannot set {uri} as the wallpaper: only a local picture can be");
        return answer(Response::Other);
    };
    // The lock screen shows the desktop's wallpaper; it has none of its own.
    if options::text(&options, "set-on") == "lockscreen" {
        tracing::warn!("cannot set {uri} on the lock screen alone");
        return answer(Response::Other);
    }
    let mut request = Request::export(bus, handle.as_str())?;
    if options::flag(&options, "show-preview", false) {
        if !question::can_ask() {
            return Err(portal::failed("there is no display to ask on"));
        }
        let text = Text {
            title: tr!("wallpaper"),
            subtitle: tr!("set-the-wallpaper"),
            body: tr!(
                "app-wants-to-show-this-picture",
                app = &question::app_name(&app_id)
            ),
            deny_label: tr!("cancel"),
            grant_label: tr!("set-wallpaper"),
            icon: String::new(),
            modal: options::flag(&options, "modal", true),
        };
        let mut question = Question::new(
            &text,
            Vec::new(),
            Extra::Picture(path.clone()),
            &parent_window,
        );
        match request.unless_closed(question.answer()).await {
            Some(answer) if answer.granted => {}
            Some(_) => return answer(Response::Cancelled),
            None => return answer(Response::Other),
        }
    }
    // A copy is made and the setting written, which waits on the disk.
    let set = meridian_loop::off_thread(move || {
        let store = meridian_config::Store::desktop().on(meridian_device::current());
        meridian_themes::set_wallpaper(&path, &store)
    })
    .await;
    match set {
        Ok(Ok(())) => answer(Response::Success),
        Ok(Err(error)) => {
            tracing::warn!("cannot set {uri} as the wallpaper: {error}");
            answer(Response::Other)
        }
        Err(_) => Err(portal::failed("setting the wallpaper panicked")),
    }
}
