//! Starting other programs, each with a token from the compositor that
//! brings its window forward when it was asked for with input to one of
//! the toolkit's surfaces.

use meridian_desktop::{
    DesktopEntry, Target,
    launch::{self, Launch},
};
use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_surface::WlSurface};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};

use crate::{
    display::{Display, dispatch_until},
    error::ArcError,
};

/// Why a URI or application could not be launched.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum LaunchError {
    #[error("no application available to open {0}")]
    NoApp(String),
    #[error("cannot launch application: {0}")]
    Failed(#[source] ArcError),
}

fn map_launch_error(error: launch::Error) -> LaunchError {
    match error {
        launch::Error::NoApp(detail) => LaunchError::NoApp(detail),
        other => LaunchError::Failed(ArcError::new(other)),
    }
}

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
    /// a token of its own to come forward with.
    ///
    /// # Errors
    /// When no app opens it, or the app did not start.
    pub fn open_uri(&self, uri: &str) -> impl Future<Output = Result<(), LaunchError>> + use<> {
        let target = Target::of_uri(uri);
        self.open_resolved(target, launch::opener)
    }

    /// Opens `uri` in the app whose id is `app_id`, as [`Display::open_uri`]
    /// opens it in the app that opens it by default.
    ///
    /// # Errors
    /// When the app is not installed, or did not start.
    pub fn open_uri_in(
        &self,
        app_id: &str,
        uri: &str,
    ) -> impl Future<Output = Result<(), LaunchError>> + use<> {
        let app_id = app_id.to_owned();
        let uri_owned = uri.to_owned();
        let target = Target::of_uri(uri);
        self.open_resolved(target, move |_| {
            meridian_desktop::apps::find(&app_id).ok_or_else(|| {
                launch::Error::NoApp(format!("{uri_owned}: {app_id} is not installed"))
            })
        })
    }

    fn open_resolved<F>(
        &self,
        target: Target,
        resolve: F,
    ) -> impl Future<Output = Result<(), LaunchError>> + use<F>
    where
        F: FnOnce(&Target) -> Result<DesktopEntry, launch::Error> + Send + 'static,
    {
        let display = self.clone();
        async move {
            let (app, terminal, target) = meridian_loop::off_thread(move || {
                let app = resolve(&target)?;
                let terminal = app
                    .terminal()
                    .then(|| {
                        let apps = meridian_desktop::apps::all();
                        meridian_desktop::terminal::preferred(&apps, &[]).cloned()
                    })
                    .flatten();
                Ok::<_, launch::Error>((app, terminal, target))
            })
            .await
            .map_err(|_| LaunchError::Failed(ArcError::from_message("finding an app panicked")))?
            .map_err(map_launch_error)?;
            let token = display.activation_token(Some(app.app_id()));
            let bus = meridian_loop::bus::session().await.ok();
            let launching = Launch {
                token,
                terminal: terminal.as_ref(),
                bus: bus.as_ref(),
                ..Launch::default()
            };
            launch::launch(&app, &[target], &launching)
                .await
                .map(drop)
                .map_err(map_launch_error)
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
