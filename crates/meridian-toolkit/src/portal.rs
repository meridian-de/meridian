//! Asking the desktop portal for what an app cannot do by itself, in a
//! window of the portal's over the app's.

use std::{cell::RefCell, collections::HashMap, io, sync::Arc};

use futures_util::{
    StreamExt,
    future::{Either, select},
};
use zbus::{
    MatchRule, MessageStream,
    export::serde::Serialize,
    fdo::DBusProxy,
    message::Type,
    zvariant::{DynamicType, OwnedValue, Value},
};

use crate::{error::ArcError, export::Exported};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REQUEST: &str = "org.freedesktop.portal.Request";

pub(crate) fn sandboxed() -> bool {
    std::path::Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some()
}

/// Why the portal did not answer, or could not do what it was asked.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum PortalError {
    #[error("the session bus cannot be reached: {0}")]
    Bus(#[source] ArcError),
    #[error("the desktop portal cannot be asked: {0}")]
    Unasked(#[source] ArcError),
    #[error("cannot open file for the desktop portal: {0}")]
    Io(#[source] Arc<io::Error>),
    #[error("the desktop portal went away")]
    Lost,
    #[error("the desktop portal could not do what it was asked ({0})")]
    Failed(String),
}

#[derive(Debug, thiserror::Error)]
#[error("{interface}.{method}: {source}")]
struct PortalCallError {
    interface: String,
    method: String,
    #[source]
    source: zbus::Error,
}

pub(crate) type Options = HashMap<&'static str, Value<'static>>;

pub(crate) type Results = HashMap<String, OwnedValue>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Done,
    Declined,
}

type Parent = Box<dyn Fn() -> Option<Exported>>;

thread_local! {
    static PARENT: RefCell<Option<Parent>> = RefCell::default();
}

pub(crate) fn over(export: impl Fn() -> Option<Exported> + 'static) {
    PARENT.set(Some(Box::new(export)));
}

pub(crate) fn watch_owner_gone(
    bus: &zbus::Connection,
    owner: String,
) -> (meridian_loop::Task, async_channel::Receiver<()>) {
    let (tx, rx) = async_channel::bounded(1);
    let watch = meridian_loop::bus::when_gone(bus, owner, move || {
        let _ = tx.try_send(());
    });
    (watch, rx)
}

/// Calls `method` of the portal's `interface` with what `body` makes of
/// the parent window's handle and `options`, and waits for its answer.
///
/// # Errors
/// When the portal cannot be reached or asked, goes away, or fails.
pub(crate) async fn request<B: Serialize + DynamicType>(
    interface: &str,
    method: &str,
    options: Options,
    body: impl FnOnce(String, Options) -> B,
) -> Result<(Answer, Results), PortalError> {
    let bus = meridian_loop::bus::session()
        .await
        .map_err(|error| PortalError::Bus(ArcError::new(error)))?;
    request_on(&bus, interface, method, options, true, body).await
}

/// Calls `method` of the portal's `interface` on an explicit `bus` connection,
/// optionally exporting the parent window handle, and waits for its `Response`.
///
/// Drops `asked` as soon as the D-Bus call returns so any owned file
/// descriptors passed in the request body close before awaiting `Response`.
///
/// # Errors
/// When the portal cannot be reached or asked, goes away, or fails.
pub(crate) async fn request_on<B: Serialize + DynamicType>(
    bus: &zbus::Connection,
    interface: &str,
    method: &str,
    mut options: Options,
    include_parent: bool,
    body: impl FnOnce(String, Options) -> B,
) -> Result<(Answer, Results), PortalError> {
    // Its own among the program's requests; the path holds the caller's.
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let token = format!(
        "meridian_toolkit_{}",
        ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let sender = bus
        .unique_name()
        .map(|name| name.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let request = format!("{PORTAL_PATH}/request/{sender}/{token}");
    // Only the portal answers: answers from anyone else are not taken.
    let portal = DBusProxy::new(bus)
        .await
        .map_err(|error| PortalError::Bus(ArcError::new(error)))?
        .get_name_owner(PORTAL.try_into().expect("the portal's name"))
        .await
        .map_err(|error| {
            PortalError::Unasked(ArcError::new(PortalCallError {
                interface: interface.to_owned(),
                method: method.to_owned(),
                source: error.into(),
            }))
        })?;
    let (_watch, gone_rx) = watch_owner_gone(bus, portal.to_string());
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(portal.as_str())
        .and_then(|rule| rule.path(request.as_str()))
        .and_then(|rule| rule.interface(REQUEST))
        .and_then(|rule| rule.member("Response"))
        .map_err(|error| PortalError::Bus(ArcError::new(error)))?
        .build();
    // Listened for before asking, as the answer can come at once.
    let mut answers = MessageStream::for_match_rule(rule, bus, None)
        .await
        .map_err(|error| PortalError::Bus(ArcError::new(error)))?;
    options.insert("handle_token", Value::from(token));
    // Kept until the portal answers, as its handle is valid only so long.
    let parent = include_parent
        .then(|| PARENT.with_borrow(|export| export.as_ref().and_then(|export| export())))
        .flatten();
    let parent_window = parent
        .as_ref()
        .map(|parent| format!("wayland:{}", parent.handle()))
        .unwrap_or_default();
    let asked = body(parent_window, options);
    let asking = bus.call_method(Some(PORTAL), PORTAL_PATH, Some(interface), method, &asked);
    let mut early = Vec::new();
    meridian_loop::bus::draining(asking, &mut answers, |said| early.push(said))
        .await
        .map_err(|error| {
            PortalError::Unasked(ArcError::new(PortalCallError {
                interface: interface.to_owned(),
                method: method.to_owned(),
                source: error,
            }))
        })?;
    drop(asked);
    let mut answers = futures_util::stream::iter(early).chain(answers);
    let mut gone = std::pin::pin!(gone_rx.recv());
    let (response, results) = loop {
        let said = match select(answers.next(), gone.as_mut()).await {
            Either::Left((Some(said), _)) => said,
            Either::Left((None, _)) | Either::Right(_) => return Err(PortalError::Lost),
        };
        if let Ok(said) = said
            && let Ok(answer) = said.body().deserialize::<(u32, Results)>()
        {
            break answer;
        }
    };
    drop(parent);
    match response {
        0 => Ok((Answer::Done, results)),
        1 => Ok((Answer::Declined, results)),
        code => Err(PortalError::Failed(format!(
            "{interface}.{method} returned response code {code}"
        ))),
    }
}
