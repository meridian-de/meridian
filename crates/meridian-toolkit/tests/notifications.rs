use std::sync::{Arc, Mutex};

use glib::prelude::*;
use meridian_testing::{Bus, Service};
use meridian_toolkit::notifications::{Notification, Notifier, Priority};

const FDO_XML: &str = r#"<node><interface name="org.freedesktop.Notifications">
  <method name="Notify">
    <arg type="s" direction="in"/>
    <arg type="u" direction="in"/>
    <arg type="s" direction="in"/>
    <arg type="s" direction="in"/>
    <arg type="s" direction="in"/>
    <arg type="as" direction="in"/>
    <arg type="a{sv}" direction="in"/>
    <arg type="i" direction="in"/>
    <arg type="u" direction="out"/>
  </method>
  <method name="CloseNotification">
    <arg type="u" direction="in"/>
  </method>
</interface></node>"#;

const PORTAL_XML: &str = r#"<node><interface name="org.freedesktop.portal.Notification">
  <method name="AddNotification">
    <arg type="s" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
  <method name="RemoveNotification">
    <arg type="s" direction="in"/>
  </method>
</interface></node>"#;

#[test]
fn fdo_notifier_sends_replaces_and_withdraws_by_string_id() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Bus::start(dir.path());
    let seen_replaces = Arc::new(Mutex::new(Vec::<u32>::new()));
    let closed_ids = Arc::new(Mutex::new(Vec::<u32>::new()));
    let replaces_log = Arc::clone(&seen_replaces);
    let closed_log = Arc::clone(&closed_ids);
    let _service = Service::builder("org.freedesktop.Notifications")
        .object(
            "/org/freedesktop/Notifications",
            FDO_XML,
            move |call| match call.method.as_str() {
                "Notify" => {
                    let (app, replaces, icon, summary, body, _actions, _hints, _timeout): (
                        String,
                        u32,
                        String,
                        String,
                        String,
                        Vec<String>,
                        glib::VariantDict,
                        i32,
                    ) = call.parameters.get().expect("Notify args");
                    assert_eq!(app, "TestApp");
                    assert_eq!(icon, "mail-unread-symbolic");
                    assert_eq!(summary, "Ada");
                    assert_eq!(body, "a &lt; b");
                    replaces_log.lock().unwrap().push(replaces);
                    Ok(Some((42_u32,).to_variant()))
                }
                "CloseNotification" => {
                    let (id,): (u32,) = call.parameters.get().expect("CloseNotification arg");
                    closed_log.lock().unwrap().push(id);
                    Ok(None)
                }
                other => panic!("unexpected method {other}"),
            },
        )
        .start(bus.address());

    let address = bus.address().to_owned();
    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let conn = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let notifier = Notifier::with_connection(conn, "org.example.Test", "TestApp", false);
            let notice = Notification::new("room-1", "Ada")
                .body("a < b")
                .icon("mail-unread-symbolic")
                .priority(Priority::High)
                .default_action("open")
                .button("Reply", "reply");
            notifier.send(&notice).await.unwrap();
            notifier.send(&notice).await.unwrap();
            notifier.withdraw("room-1").await.unwrap();
            // Withdrawing an unknown id is a no-op.
            notifier.withdraw("room-1").await.unwrap();
        });
    })
    .unwrap();

    assert_eq!(*seen_replaces.lock().unwrap(), vec![0, 42]);
    assert_eq!(*closed_ids.lock().unwrap(), vec![42]);
}

#[test]
fn portal_notifier_sends_withdraws_and_fails_when_service_missing() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Bus::start(dir.path());
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_log = Arc::clone(&seen);
    let _service = Service::builder("org.freedesktop.portal.Desktop")
        .object(
            "/org/freedesktop/portal/desktop",
            PORTAL_XML,
            move |call| match call.method.as_str() {
                "AddNotification" => {
                    let (id, props): (String, glib::VariantDict) =
                        call.parameters.get().expect("AddNotification args");
                    let title: String = props.lookup("title").unwrap().unwrap();
                    seen_log.lock().unwrap().push((id, title));
                    Ok(None)
                }
                "RemoveNotification" => {
                    let (id,): (String,) = call.parameters.get().expect("RemoveNotification arg");
                    seen_log.lock().unwrap().push((id, "removed".to_owned()));
                    Ok(None)
                }
                other => panic!("unexpected method {other}"),
            },
        )
        .start(bus.address());

    let address = bus.address().to_owned();
    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let conn = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let notifier = Notifier::with_connection(conn, "org.example.Test", "TestApp", true);
            let notice = Notification::new("n1", "Hello").body("World");
            notifier.send(&notice).await.unwrap();
            notifier.withdraw("n1").await.unwrap();
        });
    })
    .unwrap();

    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("n1".to_owned(), "Hello".to_owned()),
            ("n1".to_owned(), "removed".to_owned()),
        ]
    );

    // Unserved bus returns NotificationError::Call instead of succeeding silently.
    let empty_dir = tempfile::tempdir().unwrap();
    let empty_bus = Bus::start(empty_dir.path());
    let empty_addr = empty_bus.address().to_owned();
    let err = crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let conn = zbus::connection::Builder::address(empty_addr.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let notifier = Notifier::with_connection(conn, "org.example.Test", "TestApp", true);
            notifier.send(&Notification::new("n2", "Fail")).await
        })
    })
    .unwrap();
    assert!(err.is_err());
}

#[test]
fn fdo_withdraw_preserves_tracking_when_close_fails() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Bus::start(dir.path());
    let fail_once = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_flag = Arc::clone(&fail_once);
    let closed_ids = Arc::new(Mutex::new(Vec::<u32>::new()));
    let closed_log = Arc::clone(&closed_ids);
    let _service = Service::builder("org.freedesktop.Notifications")
        .object(
            "/org/freedesktop/Notifications",
            FDO_XML,
            move |call| match call.method.as_str() {
                "Notify" => Ok(Some((77_u32,).to_variant())),
                "CloseNotification" => {
                    if fail_flag.swap(false, std::sync::atomic::Ordering::AcqRel) {
                        return Err((
                            "org.example.Transient".to_owned(),
                            "temporary failure".to_owned(),
                        ));
                    }
                    let (id,): (u32,) = call.parameters.get().expect("CloseNotification arg");
                    closed_log.lock().unwrap().push(id);
                    Ok(None)
                }
                other => panic!("unexpected method {other}"),
            },
        )
        .start(bus.address());

    let address = bus.address().to_owned();
    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let conn = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let notifier = Notifier::with_connection(conn, "org.example.Test", "TestApp", false);
            notifier
                .send(&Notification::new("retry-id", "Title"))
                .await
                .unwrap();
            assert!(notifier.withdraw("retry-id").await.is_err());
            notifier.withdraw("retry-id").await.unwrap();
        });
    })
    .unwrap();

    assert_eq!(*closed_ids.lock().unwrap(), vec![77]);
}
