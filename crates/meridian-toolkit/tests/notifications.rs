use std::sync::{Arc, Mutex};

use glib::prelude::*;
use meridian_testing::{Bus, Service};
use meridian_toolkit::{
    Component, Context, Subscription, Surface,
    notifications::{InlineReply, Notification, NotificationAction, Notifier, Priority},
    testing::Driver,
};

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
  <signal name="ActionInvoked">
    <arg type="u"/>
    <arg type="s"/>
  </signal>
  <signal name="ActivationToken">
    <arg type="u"/>
    <arg type="s"/>
  </signal>
  <signal name="NotificationReplied">
    <arg type="u"/>
    <arg type="s"/>
  </signal>
  <signal name="NotificationClosed">
    <arg type="u"/>
    <arg type="u"/>
  </signal>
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

struct ActionHarness {
    notifier: Notifier,
    received: Vec<NotificationAction>,
}

impl Component for ActionHarness {
    type Message = NotificationAction;

    fn update(&mut self, message: Self::Message) {
        self.received.push(message);
    }

    fn view(&self, _cx: &Context) -> Vec<Surface<Self::Message>> {
        Vec::new()
    }

    fn subscriptions(&self, _cx: &Context) -> Vec<Subscription<Self::Message>> {
        vec![self.notifier.actions()]
    }
}

fn emit_fdo_signal(service: &Service, signal: &str, body: &glib::Variant) {
    service
        .connection()
        .emit_signal(
            None,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            signal,
            Some(body),
        )
        .expect("emit notification signal");
}

struct RecordedNotify {
    actions: Arc<Mutex<Vec<String>>>,
    placeholder: Arc<Mutex<Option<String>>>,
}

fn start_fdo_notify_service(bus: &Bus) -> (Service, RecordedNotify) {
    let actions = Arc::new(Mutex::new(Vec::<String>::new()));
    let placeholder = Arc::new(Mutex::new(Option::<String>::None));
    let next_id = Arc::new(std::sync::atomic::AtomicU32::new(54));
    let actions_log = Arc::clone(&actions);
    let placeholder_log = Arc::clone(&placeholder);
    let service = Service::builder("org.freedesktop.Notifications")
        .object(
            "/org/freedesktop/Notifications",
            FDO_XML,
            move |call| match call.method.as_str() {
                "Notify" => {
                    let (_app, _replaces, _icon, _summary, _body, list, hints, _timeout): (
                        String,
                        u32,
                        String,
                        String,
                        String,
                        Vec<String>,
                        glib::VariantDict,
                        i32,
                    ) = call.parameters.get().expect("Notify args");
                    let id = next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if id == 55 {
                        *actions_log.lock().expect("actions lock") = list;
                        *placeholder_log.lock().expect("placeholder lock") = hints
                            .lookup::<String>("x-kde-reply-placeholder-text")
                            .expect("placeholder hint");
                    }
                    Ok(Some((id,).to_variant()))
                }
                other => panic!("unexpected method {other}"),
            },
        )
        .start(bus.address());
    (
        service,
        RecordedNotify {
            actions,
            placeholder,
        },
    )
}

fn send_on_driver(driver: &mut Driver<ActionHarness>, notice: Notification) {
    let sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent_flag = Arc::clone(&sent);
    let notifier = driver.with(|h| h.notifier.clone());
    meridian_loop::spawn(async move {
        notifier.send(&notice).await.expect("send notification");
        sent_flag.store(true, std::sync::atomic::Ordering::Release);
    });
    driver.run_until("notification sent", |_| {
        sent.load(std::sync::atomic::Ordering::Acquire)
    });
}

fn wait_for_fdo_subscription(driver: &mut Driver<ActionHarness>, service: &Service) {
    send_on_driver(
        driver,
        Notification::new("probe", "Probe").default_action("probe"),
    );
    driver.run_until("notification subscription ready", |d| {
        if d.with(|h| h.received.iter().any(|action| action.id == "probe")) {
            return true;
        }
        emit_fdo_signal(service, "ActionInvoked", &(54_u32, "default").to_variant());
        false
    });
    emit_fdo_signal(service, "NotificationClosed", &(54_u32, 2_u32).to_variant());
}

#[test]
fn fdo_subscription_delivers_activation_token_action_and_inline_reply() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Bus::start(dir.path());
    let (service, recorded) = start_fdo_notify_service(&bus);

    let address = bus.address().to_owned();
    let conn = zbus::block_on(async move {
        zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap()
    });
    let mut driver = Driver::new(move |_| ActionHarness {
        notifier: Notifier::with_connection(conn, "org.example.Chat", "Chat", false),
        received: Vec::new(),
    });

    wait_for_fdo_subscription(&mut driver, &service);

    let notice = Notification::new("room-55", "Ada")
        .body("Hello")
        .default_action_with_target("open", "room-55")
        .inline_reply(
            InlineReply::new("Reply", "reply")
                .target("room-55")
                .placeholder("Type a message"),
        );
    send_on_driver(&mut driver, notice);
    send_on_driver(
        &mut driver,
        Notification::new("sentinel", "Sentinel").default_action("done"),
    );

    assert_eq!(
        *recorded.actions.lock().unwrap(),
        vec!["default", "", "inline-reply", "Reply"]
    );
    assert_eq!(
        recorded.placeholder.lock().unwrap().as_deref(),
        Some("Type a message")
    );

    emit_fdo_signal(
        &service,
        "ActivationToken",
        &(55_u32, "tok-abc").to_variant(),
    );
    emit_fdo_signal(&service, "ActionInvoked", &(55_u32, "default").to_variant());
    emit_fdo_signal(&service, "ActionInvoked", &(55_u32, "default").to_variant());
    emit_fdo_signal(
        &service,
        "NotificationReplied",
        &(55_u32, "Hi Ada!").to_variant(),
    );
    emit_fdo_signal(
        &service,
        "NotificationClosed",
        &(55_u32, 2_u32).to_variant(),
    );
    emit_fdo_signal(&service, "ActionInvoked", &(55_u32, "default").to_variant());
    emit_fdo_signal(&service, "ActionInvoked", &(56_u32, "default").to_variant());

    driver.run_until("notification signals delivered", |d| {
        d.with(|h| h.received.iter().any(|action| action.id == "sentinel"))
    });

    let room_actions: Vec<NotificationAction> = driver.with(|h| {
        h.received
            .iter()
            .filter(|action| action.id == "room-55")
            .cloned()
            .collect()
    });
    assert_eq!(
        room_actions,
        vec![
            NotificationAction {
                id: "room-55".to_owned(),
                action: "open".to_owned(),
                target: Some("room-55".to_owned()),
                reply_text: None,
                activation_token: Some("tok-abc".to_owned()),
            },
            NotificationAction {
                id: "room-55".to_owned(),
                action: "open".to_owned(),
                target: Some("room-55".to_owned()),
                reply_text: None,
                activation_token: None,
            },
            NotificationAction {
                id: "room-55".to_owned(),
                action: "reply".to_owned(),
                target: Some("room-55".to_owned()),
                reply_text: Some("Hi Ada!".to_owned()),
                activation_token: None,
            },
        ]
    );
}
