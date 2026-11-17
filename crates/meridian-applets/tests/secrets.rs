//! Applet secrets kept in a stand-in for the Secret Service, on a bus of
//! the test's own.

use std::{
    collections::HashMap,
    future::Future,
    pin::pin,
    task::Poll,
    time::{Duration, Instant},
};

use glib::variant::{ObjectPath, ToVariant};
use meridian_applets::secrets;
use meridian_testing::{Bus, Service};

const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
const SESSION: &str = "/org/freedesktop/secrets/session/1";
const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";
const PROMPT_INTERFACE: &str = "org.freedesktop.Secret.Prompt";

const SERVICE_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Service">
  <method name="ReadAlias"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="Unlock"><arg type="ao" direction="in"/><arg type="ao" direction="out"/><arg type="o" direction="out"/></method>
  <method name="OpenSession"><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="v" direction="out"/><arg type="o" direction="out"/></method>
  <method name="GetSecrets"><arg type="ao" direction="in"/><arg type="o" direction="in"/><arg type="a{o(oayays)}" direction="out"/></method>
</interface></node>"#;
const COLLECTION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Collection">
  <method name="SearchItems"><arg type="a{ss}" direction="in"/><arg type="ao" direction="out"/></method>
  <method name="CreateItem"><arg type="a{sv}" direction="in"/><arg type="(oayays)" direction="in"/><arg type="b" direction="in"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
</interface></node>"#;
const ITEM_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Item">
  <method name="Delete"><arg type="o" direction="out"/></method>
  <property name="Attributes" type="a{ss}" access="read"/>
</interface></node>"#;
const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Session">
  <method name="Close"/>
</interface></node>"#;
const PROMPT_XML: &str = r#"<node><interface name="org.freedesktop.Secret.Prompt">
  <method name="Prompt"><arg type="s" direction="in"/></method>
  <signal name="Completed"><arg type="b"/><arg type="v"/></signal>
</interface></node>"#;

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).expect("an object path")
}

fn keyring(address: &str) -> Service {
    Service::builder("org.freedesktop.secrets")
        .object(SERVICE_PATH, SERVICE_XML, |call| {
            Ok(Some(match call.method.as_str() {
                "ReadAlias" => (path(COLLECTION),).to_variant(),
                "Unlock" => (Vec::<ObjectPath>::new(), path(PROMPT)).to_variant(),
                "OpenSession" => ("".to_variant(), path(SESSION)).to_variant(),
                "GetSecrets" => {
                    let secret = (
                        path(SESSION),
                        Vec::<u8>::new(),
                        b"hunter2".to_vec(),
                        "text/plain",
                    );
                    (HashMap::from([(path(ITEM), secret)]),).to_variant()
                }
                method => panic!("{method} was not expected"),
            }))
        })
        .object(COLLECTION, COLLECTION_XML, |call| {
            Ok(Some(match call.method.as_str() {
                "SearchItems" => (vec![path(ITEM)],).to_variant(),
                "CreateItem" => (path(ITEM), path("/")).to_variant(),
                method => panic!("{method} was not expected"),
            }))
        })
        .object_with_properties(
            ITEM,
            ITEM_XML,
            &[(
                "Attributes",
                HashMap::from([
                    ("key", "token"),
                    ("instance", "someone/x#1"),
                    ("xdg:schema", "org.meridian.Applet"),
                ])
                .to_variant(),
            )],
            |_, _| Ok(Some((path("/"),).to_variant())),
        )
        .object(SESSION, SESSION_XML, |_| Ok(None))
        .object(PROMPT, PROMPT_XML, |_| Ok(None))
        .start(address)
}

fn run<T>(
    context: &glib::MainContext,
    future: impl Future<Output = T>,
    mut meanwhile: impl FnMut(),
) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut future = pin!(future);
    let waker = std::task::Waker::noop();
    loop {
        if let Poll::Ready(done) = future
            .as_mut()
            .poll(&mut std::task::Context::from_waker(waker))
        {
            return done;
        }
        assert!(Instant::now() < deadline, "timed out");
        meanwhile();
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[expect(
    unsafe_code,
    reason = "the environment is set before any thread reads it"
)]
fn secrets_are_read_through_the_unlock_prompt_and_stored() {
    let directory = tempfile::tempdir().expect("a directory for the bus");
    let bus = Bus::start(directory.path());
    // SAFETY: the only test in its binary, before it connects to any bus.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", bus.address()) };
    let keyring = keyring(bus.address());
    let pretender = Service::builder("org.example.Pretender")
        .object(PROMPT, PROMPT_XML, |_| Ok(None))
        .start(bus.address());
    let context = glib::MainContext::default();
    let _owned = context.acquire().expect("the main context");

    let mut completed = false;
    let read = run(&context, secrets::read("someone/x#1"), || {
        if !completed && !keyring.calls_to("Prompt").is_empty() {
            completed = true;
            // Only the Secret Service says how its prompt went.
            pretender.emit(
                PROMPT,
                PROMPT_INTERFACE,
                "Completed",
                Some(&(true, "".to_variant()).to_variant()),
            );
            keyring.emit(
                PROMPT,
                PROMPT_INTERFACE,
                "Completed",
                Some(&(false, vec![path(COLLECTION)].to_variant()).to_variant()),
            );
        }
    })
    .expect("the secrets read");
    let read: HashMap<String, String> = read
        .into_iter()
        .map(|(key, secret)| (key, secret.as_str().to_owned()))
        .collect();
    assert_eq!(
        read,
        HashMap::from([("token".to_owned(), "hunter2".to_owned())])
    );
    let searched = keyring.calls_to("SearchItems")[0]
        .parameters
        .get::<(HashMap<String, String>,)>()
        .expect("attributes searched for");
    assert_eq!(
        searched.0,
        HashMap::from([
            ("instance".to_owned(), "someone/x#1".to_owned()),
            ("xdg:schema".to_owned(), "org.meridian.Applet".to_owned()),
        ])
    );
    assert_eq!(keyring.calls_to("Close").len(), 1);

    completed = false;
    run(
        &context,
        secrets::store("someone/x#1", "token", "A token", "swordfish"),
        || {
            if !completed && keyring.calls_to("Prompt").len() == 2 {
                completed = true;
                keyring.emit(
                    PROMPT,
                    PROMPT_INTERFACE,
                    "Completed",
                    Some(&(false, Vec::<ObjectPath>::new().to_variant()).to_variant()),
                );
            }
        },
    )
    .expect("the secret stored");
    let created = &keyring.calls_to("CreateItem")[0].parameters;
    let properties = glib::VariantDict::new(Some(&created.child_value(0)));
    assert_eq!(
        properties
            .lookup_value("org.freedesktop.Secret.Item.Label", None)
            .and_then(|label| label.get::<String>()),
        Some("A token".to_owned())
    );
    assert_eq!(
        properties
            .lookup_value("org.freedesktop.Secret.Item.Attributes", None)
            .and_then(|attributes| attributes.get::<HashMap<String, String>>()),
        Some(HashMap::from([
            ("key".to_owned(), "token".to_owned()),
            ("instance".to_owned(), "someone/x#1".to_owned()),
            ("xdg:schema".to_owned(), "org.meridian.Applet".to_owned()),
        ]))
    );
    let secret = created
        .child_value(1)
        .get::<(ObjectPath, Vec<u8>, Vec<u8>, String)>()
        .expect("a secret");
    assert_eq!(
        (secret.0.as_str(), secret.2.as_slice(), secret.3.as_str()),
        (SESSION, b"swordfish".as_slice(), "text/plain; charset=utf8")
    );
    assert_eq!(created.child_value(2).get::<bool>(), Some(true));
}
