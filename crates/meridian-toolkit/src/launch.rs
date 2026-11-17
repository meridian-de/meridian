//! Starting other programs, each with a token from the compositor that
//! brings its window forward when it was asked for with input to one of
//! the toolkit's surfaces.

use meridian_desktop::{
    Target,
    launch::{self, Launch},
};
use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_surface::WlSurface};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};

use crate::display::{Display, dispatch_until};

impl Display {
    /// A token for a program started now, whose app id is `app_id` when it
    /// is known; none when the compositor gives none.
    pub fn activation_token(&self, app_id: Option<&str>) -> Option<String> {
        let (activation, input, focus) = {
            let newest = self.last_input();
            let heard = self.shared().heard.borrow();
            (heard.activation.clone()?, newest, heard.keys.focus.clone())
        };
        let mut queue = self.connection().new_event_queue::<Given>();
        let token = activation.get_activation_token(&queue.handle(), ());
        if let Some((seat, serial)) = input {
            token.set_serial(serial, &seat);
        }
        if let Some(surface) = focus {
            token.set_surface(&surface);
        }
        if let Some(app_id) = app_id {
            token.set_app_id(app_id.to_owned());
        }
        token.commit();
        let mut given = Given(None);
        if let Err(error) = dispatch_until(self.connection(), &mut queue, &mut given, |given| {
            given.0.is_some()
        }) {
            tracing::warn!("the compositor gave no activation token: {error}");
        }
        token.destroy();
        given.0
    }

    /// Asks for the window of `surface` to come forward with `token`, the
    /// one it was started with; without one, with a token for the newest
    /// input here, which only marks it as wanting attention unless that
    /// input was to it.
    pub fn activate(&self, token: Option<String>, surface: &WlSurface) {
        let Some(activation) = self.shared().heard.borrow().activation.clone() else {
            return;
        };
        if let Some(token) = token.or_else(|| self.activation_token(None)) {
            activation.activate(token, surface);
            self.flush();
        }
    }

    /// Opens `uri` in the app that opens it by default, which is handed
    /// a token of its own to come forward with. What opens it is found
    /// now; what is returned starts it.
    ///
    /// # Errors
    /// When no app opens it, or the app did not start.
    pub fn open_uri(&self, uri: &str) -> impl Future<Output = Result<(), launch::Error>> + use<> {
        let target = Target::of_uri(uri);
        let opener = launch::opener(&target);
        let token = opener
            .as_ref()
            .ok()
            .and_then(|app| self.activation_token(Some(app.app_id())));
        async move {
            let app = opener?;
            let bus = crate::bus::session().await.ok();
            let terminal = app
                .terminal()
                .then(|| {
                    let apps = meridian_desktop::apps::all();
                    meridian_desktop::terminal::preferred(&apps, &[]).cloned()
                })
                .flatten();
            let launching = Launch {
                token,
                terminal: terminal.as_ref(),
                bus: bus.as_ref(),
                ..Launch::default()
            };
            launch::launch(&app, &[target], &launching).await.map(drop)
        }
    }
}

struct Given(Option<String>);

impl Dispatch<XdgActivationTokenV1, ()> for Given {
    fn event(
        given: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            given.0 = Some(token);
        }
    }
}
