//! org.freedesktop.impl.portal.Request: the object the frontend holds while
//! a call is in flight, so an app that gives up can take its question back
//! before the user has answered it.

use std::{cell::Cell, future::Future, pin::pin};

use futures_channel::oneshot;
use futures_util::future::{self, Either};
use gio::DBusConnection;

use crate::portal::{self, Registration};

const NAME: &str = "org.freedesktop.impl.portal.Request";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
</node>"#;

pub struct Request {
    _registration: Registration,
    closed: oneshot::Receiver<()>,
}

impl Request {
    /// Puts the request up at `handle`, the path the frontend chose for it.
    pub fn export(connection: &DBusConnection, handle: &str) -> Result<Self, glib::Error> {
        let (close, closed) = oneshot::channel();
        let close = Cell::new(Some(close));
        let id = connection
            .register_object(handle, &portal::interface(INTERFACE, NAME))
            .method_call(move |_, _, _, _, method, _, invocation| {
                if method != "Close" {
                    invocation.return_gerror(portal::unknown_method(method));
                    return;
                }
                invocation.return_value(None);
                if let Some(close) = close.take() {
                    let _ = close.send(());
                }
            })
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
            closed,
        })
    }

    /// What `work` comes to, or nothing when the frontend closes the
    /// request first.
    pub async fn unless_closed<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        let closed = async {
            if (&mut self.closed).await.is_err() {
                // The sender goes with the registration, which this holds.
                future::pending::<()>().await;
            }
        };
        match future::select(pin!(work), pin!(closed)).await {
            Either::Left((done, _)) => Some(done),
            Either::Right(((), _)) => None,
        }
    }
}
