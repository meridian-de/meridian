use std::sync::{Arc, Mutex};

use glib::prelude::*;

use super::*;

const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const STORE_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.PermissionStore">
  <method name="List"><arg type="s" direction="in"/><arg type="as" direction="out"/></method>
  <method name="Lookup">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{sas}" direction="out"/><arg type="v" direction="out"/>
  </method>
  <method name="Delete"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <method name="DeletePermission">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
  </method>
</interface></node>"#;

fn forget(settings: &Settings) -> (i32, i32) {
    settings.views(
        &[(Role::Panel, "Remembered Sharing")],
        Role::Button,
        "Forget",
    )[0]
    .middle()
}

fn settings() -> Settings {
    let settings = Settings::standard().tall(900);
    settings.open(Page::Privacy);
    settings
}

#[test]
fn automatic_lock() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Automatic Screen Lock");
    wait_until("the automatic lock off", || {
        !privacy(&settings).automatic_screen_lock
    });
}

#[test]
fn locking_on_switching_away() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Lock When Switching Away");
    wait_until("left unlocked on switching away", || {
        !privacy(&settings).lock_on_switch_away
    });
}

#[test]
fn clipboard_history() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Clipboard History");
    wait_until("the clipboard history off", || {
        !privacy(&settings).clipboard_history
    });
}

fn store(session: &Session) -> Service {
    store_with(
        session,
        ("screencast", "token", "org.example.Recorder"),
        "yes",
    )
}

fn store_with(
    session: &Session,
    (table, id, app): (&str, &str, &str),
    permission: &str,
) -> Service {
    let permission = permission.to_owned();
    let entries = Arc::new(Mutex::new(vec![(
        table.to_owned(),
        id.to_owned(),
        app.to_owned(),
    )]));
    Service::builder(STORE)
        .object(STORE_PATH, STORE_XML, move |call| {
            let mut entries = entries.lock().unwrap();
            Ok(match call.method.as_str() {
                "List" => {
                    let (table,) = call.parameters.get::<(String,)>().unwrap();
                    let ids: Vec<String> = entries
                        .iter()
                        .filter(|(kept, _, _)| *kept == table)
                        .map(|(_, id, _)| id.clone())
                        .collect();
                    Some((ids,).to_variant())
                }
                "Lookup" => {
                    let (table, id) = call.parameters.get::<(String, String)>().unwrap();
                    let apps: std::collections::HashMap<String, Vec<String>> = entries
                        .iter()
                        .filter(|(kept, kept_id, _)| *kept == table && *kept_id == id)
                        .map(|(_, _, app)| (app.clone(), vec![permission.clone()]))
                        .collect();
                    Some((apps, 0u32.to_variant()).to_variant())
                }
                "Delete" => {
                    let (table, id) = call.parameters.get::<(String, String)>().unwrap();
                    entries.retain(|(kept, kept_id, _)| *kept != table || *kept_id != id);
                    None
                }
                "DeletePermission" => {
                    let forgotten = call.parameters.get::<(String, String, String)>().unwrap();
                    entries.retain(|kept| *kept != forgotten);
                    None
                }
                _ => None,
            })
        })
        .start(session.session_bus().address())
}

/// An app removed since it was allowed to share shows as it was kept.
#[test]
fn a_removed_app_shows_by_its_kept_icon() {
    let mut store = None;
    let settings = Settings::prepared(Session::builder().size(1600, 1000), |session| {
        store = Some(super::privacy::store(session));
        kept_app(session, "org.example.Recorder");
    })
    .tall(1000);
    settings.open(Page::Privacy);
    let (_, y) = forget(&settings);
    settings.wait_kept_icon(300..420, y - 30..y + 30);
}

#[test]
fn a_remembered_screen_share_is_forgotten() {
    let mut store = None;
    let settings = Settings::prepared(Session::builder().size(1600, 1000), |session| {
        store = Some(super::privacy::store(session));
    })
    .tall(1000);
    let store = store.unwrap();
    settings.open(Page::Privacy);
    wait_until("the share listed", || !store.calls_to("Lookup").is_empty());
    settings.session.compositor().settle();
    let (x, y) = forget(&settings);
    let before = settings.session.compositor().screenshot();
    settings.click(x, y);
    wait_until("the share forgotten", || {
        store.calls_to("Delete").iter().any(|call| {
            call.parameters.get::<(String, String)>()
                == Some(("screencast".to_owned(), "token".to_owned()))
        })
    });
    wait_until("the row gone", || {
        settings.session.compositor().screenshot() != before
    });
}

#[test]
fn an_app_kept_from_the_contacts_is_forgotten() {
    let mut store = None;
    let settings = Settings::prepared(Session::builder().size(1600, 1000), |session| {
        store = Some(store_with(
            session,
            ("meridian-records", "contacts", "org.example.Boxed"),
            "no",
        ));
    })
    .tall(1000);
    let store = store.unwrap();
    settings.open(Page::Privacy);
    wait_until("the app listed", || {
        store.calls_to("Lookup").iter().any(|call| {
            call.parameters.get::<(String, String)>()
                == Some(("meridian-records".to_owned(), "contacts".to_owned()))
        })
    });
    settings.session.compositor().settle();
    let (x, y) = forget(&settings);
    let before = settings.session.compositor().screenshot();
    settings.click(x, y);
    wait_until("the answer forgotten", || {
        store.calls_to("DeletePermission").iter().any(|call| {
            call.parameters.get::<(String, String, String)>()
                == Some((
                    "meridian-records".to_owned(),
                    "contacts".to_owned(),
                    "org.example.Boxed".to_owned(),
                ))
        })
    });
    assert!(store.calls_to("Delete").is_empty());
    wait_until("the row gone", || {
        settings.session.compositor().screenshot() != before
    });
}
