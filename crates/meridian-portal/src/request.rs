//! org.freedesktop.impl.portal.Request: the object the frontend holds while
//! a call is in flight, so an app that gives up can take its question back
//! before the user has answered it.

use std::{cell::Cell, future::Future, pin::pin};

use futures_channel::oneshot;
use futures_util::future::{self, Either};

use crate::portal::{self, Bus, Registration, Return};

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
    pub fn export(bus: &Bus, handle: &str) -> Result<Self, portal::Refusal> {
        let (close, closed) = oneshot::channel();
        let close = Cell::new(Some(close));
        let registration = bus.register(
            handle,
            (NAME, INTERFACE),
            portal::no_properties,
            move |call| {
                call.reply(Ok(Return::empty()));
                if let Some(close) = close.take() {
                    let _ = close.send(());
                }
            },
        )?;
        Ok(Self {
            _registration: registration,
            closed,
        })
    }

    async fn wait_closed(&mut self) {
        if (&mut self.closed).await.is_err() {
            // The sender goes with the registration, which this holds.
            future::pending::<()>().await;
        }
    }

    /// What `work` comes to, or nothing when the frontend closes the
    /// request first.
    pub async fn unless_closed<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        match future::select(pin!(work), pin!(self.wait_closed())).await {
            Either::Left((done, _)) => Some(done),
            Either::Right(((), _)) => None,
        }
    }

    /// What `work` comes to, or nothing when the frontend closes the
    /// request or `cancelled` fires first.
    pub async fn unless_closed_or<T>(
        &mut self,
        cancelled: oneshot::Receiver<()>,
        work: impl Future<Output = T>,
    ) -> Option<T> {
        let wait_closed = pin!(self.wait_closed());
        let cancelled = pin!(cancelled);
        let stop = future::select(wait_closed, cancelled);
        match future::select(pin!(work), pin!(stop)).await {
            Either::Left((done, _)) => Some(done),
            Either::Right((_, _)) => None,
        }
    }
}
