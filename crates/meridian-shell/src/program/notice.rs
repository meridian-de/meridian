//! Notifications programs have the shell post for them: one clicked opens
//! the card of the applet it came from, as the shell's own do.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_util::StreamExt;
use meridian_i18n::gettext;
use serde_json::{Map, Value};

use super::Program;
use crate::notify;

thread_local! {
    static POSTED: Rc<Posted> = Rc::default();
}

#[derive(Default)]
struct Posted {
    told: RefCell<HashMap<u32, (Weak<Program>, String)>>,
    hearing: Cell<bool>,
}

/// Posts the notification `notice` describes for `program`: in place of
/// the one before of the same id.
pub fn post(program: &Rc<Program>, notice: &Map<String, Value>) {
    let text = |key: &str| {
        notice
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let (id, summary, body) = (text("id"), text("summary"), text("body"));
    let icon = Some(text("icon"))
        .filter(|icon| !icon.is_empty())
        .unwrap_or_else(|| program.icon());
    let icon = if icon.starts_with('/') {
        meridian_desktop::exec::uri_of_path(std::path::Path::new(&icon))
    } else {
        icon
    };
    let program = Rc::downgrade(program);
    glib::spawn_future_local(async move {
        let posted = POSTED.with(Rc::clone);
        posted.hear().await;
        let Some(name) = program.upgrade().map(|program| program.name().to_owned()) else {
            return;
        };
        let open = gettext("Open");
        let notice = notify::Notice {
            app: &name,
            replaces: posted.earlier(&program, &id),
            icon: &icon,
            summary: &summary,
            body: &body,
            actions: &["default", &open],
            hints: HashMap::new(),
        };
        match notify::post(notice).await {
            Ok(shown) => {
                posted.told.borrow_mut().insert(shown, (program, id));
            }
            Err(error) => tracing::warn!("{summary} was not posted: {error}"),
        }
    });
}

impl Posted {
    fn earlier(&self, program: &Weak<Program>, id: &str) -> u32 {
        self.told
            .borrow()
            .iter()
            .find(|(_, (of, given))| Weak::ptr_eq(of, program) && given == id)
            .map_or(0, |(&posted, _)| posted)
    }

    async fn hear(self: &Rc<Self>) {
        if self.hearing.replace(true) {
            return;
        }
        let heard = match notify::follow().await {
            Ok(heard) => heard,
            Err(error) => {
                tracing::warn!("clicks on applets' notifications are not heard: {error}");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut heard = std::pin::pin!(heard);
            while let Some(heard) = heard.next().await {
                let Some(posted) = weak.upgrade() else {
                    return;
                };
                match heard {
                    notify::Heard::Invoked(id, action) if action == "default" => {
                        let program = posted.told.borrow().get(&id).map(|(of, _)| of.clone());
                        if let Some(program) = program.and_then(|program| program.upgrade()) {
                            program.ask_open();
                        }
                    }
                    notify::Heard::Closed(id) => {
                        posted.told.borrow_mut().remove(&id);
                    }
                    notify::Heard::Invoked(..) => {}
                }
            }
        });
    }
}
