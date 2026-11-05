//! Starting other programs, each with a token from the compositor that
//! brings its window forward when it was asked for with input to one of
//! the toolkit's surfaces.

use gio::{glib, prelude::*, subclass::prelude::*};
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

    /// How programs are started from here: each started is handed a token
    /// of its own.
    pub fn launch_context(&self) -> gio::AppLaunchContext {
        let context: Launching = glib::Object::new();
        let _ = context.imp().display.set(self.clone());
        context.upcast()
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

#[expect(
    unsafe_code,
    reason = "gio's bindings leave the context's virtual methods out"
)]
mod imp {
    use std::cell::OnceCell;

    use gio::{
        ffi, glib,
        glib::translate::{FromGlibPtrBorrow, ToGlibPtr},
        prelude::*,
        subclass::prelude::*,
    };

    use crate::display::Display;

    #[derive(Default)]
    pub(crate) struct Launching {
        pub display: OnceCell<Display>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Launching {
        const NAME: &'static str = "MeridianToolkitLaunching";
        type Type = super::Launching;
        type ParentType = gio::AppLaunchContext;
    }

    impl ObjectImpl for Launching {}

    // SAFETY: the class is gio's own, and only its virtual method that
    // names the token is set.
    unsafe impl IsSubclassable<Launching> for gio::AppLaunchContext {
        fn class_init(class: &mut glib::Class<Self>) {
            Self::parent_class_init::<Launching>(class);
            let class: &mut ffi::GAppLaunchContextClass = class.as_mut();
            class.get_startup_notify_id = Some(startup_notify_id);
        }
    }

    unsafe extern "C" fn startup_notify_id(
        context: *mut ffi::GAppLaunchContext,
        info: *mut ffi::GAppInfo,
        _files: *mut glib::ffi::GList,
    ) -> *mut std::ffi::c_char {
        // SAFETY: gio calls this on contexts of this class, and hands an
        // app's info or none.
        let (context, info) = unsafe {
            (
                gio::AppLaunchContext::from_glib_borrow(context),
                Option::<gio::AppInfo>::from_glib_borrow(info),
            )
        };
        let Some(display) = context
            .downcast_ref::<super::Launching>()
            .and_then(|context| context.imp().display.get())
        else {
            return std::ptr::null_mut();
        };
        let app_id = info.as_ref().as_ref().and_then(AppInfoExt::id).map(|id| {
            id.strip_suffix(".desktop")
                .map_or_else(|| id.to_string(), str::to_owned)
        });
        display.activation_token(app_id.as_deref()).to_glib_full()
    }
}

glib::wrapper! {
    pub(crate) struct Launching(ObjectSubclass<imp::Launching>)
        @extends gio::AppLaunchContext;
}
