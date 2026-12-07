use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    os::fd::AsFd,
    sync::{Arc, Mutex},
};

use meridian_testing::Bus;
use meridian_toolkit::secrets::{SecretError, SecretStore};
use zbus::{
    Connection, interface,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

type Encoded = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn path(raw: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(raw).expect("valid D-Bus path")
}

#[derive(Default)]
struct MemoryKeyring {
    next_id: u32,
    items: HashMap<String, (HashMap<String, String>, Vec<u8>)>,
}

struct FakeSecretService {
    state: Arc<Mutex<MemoryKeyring>>,
}

#[interface(name = "org.freedesktop.Secret.Service")]
impl FakeSecretService {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn open_session(&self, algorithm: &str, input: Value<'_>) -> (OwnedValue, OwnedObjectPath) {
        let _ = (algorithm, input);
        (
            OwnedValue::try_from(Value::from("")).expect("empty variant"),
            path("/org/freedesktop/secrets/session/s1"),
        )
    }

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn read_alias(&self, name: &str) -> OwnedObjectPath {
        let _ = name;
        path("/org/freedesktop/secrets/collection/default")
    }

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        (objects, path("/"))
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus::interface deserializes owned arguments"
    )]
    fn get_secrets(
        &self,
        items: Vec<OwnedObjectPath>,
        session: OwnedObjectPath,
    ) -> HashMap<OwnedObjectPath, Encoded> {
        let state = self.state.lock().expect("lock keyring");
        let mut out = HashMap::new();
        for item_path in items {
            if let Some((_, secret)) = state.items.get(item_path.as_str()) {
                out.insert(
                    item_path,
                    (
                        session.clone(),
                        Vec::new(),
                        secret.clone(),
                        "application/octet-stream".to_owned(),
                    ),
                );
            }
        }
        out
    }
}

struct FakeSession;

#[interface(name = "org.freedesktop.Secret.Session")]
impl FakeSession {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn close(&self) {}
}

struct FakeCollection {
    state: Arc<Mutex<MemoryKeyring>>,
}

#[interface(name = "org.freedesktop.Secret.Collection")]
impl FakeCollection {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus::interface deserializes owned arguments"
    )]
    fn search_items(&self, attributes: HashMap<String, String>) -> Vec<OwnedObjectPath> {
        let state = self.state.lock().expect("lock keyring");
        state
            .items
            .iter()
            .filter(|(_, (attrs, _))| {
                attributes
                    .iter()
                    .all(|(k, v)| attrs.get(k).is_some_and(|have| have == v))
            })
            .map(|(item_path, _)| path(item_path))
            .collect()
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus::interface deserializes owned arguments"
    )]
    fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        secret: Encoded,
        replace: bool,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let _ = replace;
        let attrs: HashMap<String, String> = properties
            .get("org.freedesktop.Secret.Item.Attributes")
            .and_then(|val| {
                val.try_clone()
                    .ok()
                    .and_then(|cloned| HashMap::<String, String>::try_from(cloned).ok())
            })
            .unwrap_or_default();
        let mut state = self.state.lock().expect("lock keyring");
        state.next_id += 1;
        let item_path = format!(
            "/org/freedesktop/secrets/collection/default/{}",
            state.next_id
        );
        state.items.retain(|_, (existing, _)| existing != &attrs);
        state.items.insert(item_path.clone(), (attrs, secret.2));
        (path(&item_path), path("/"))
    }
}

struct FakeItem {
    path: String,
    state: Arc<Mutex<MemoryKeyring>>,
}

#[interface(name = "org.freedesktop.Secret.Item")]
impl FakeItem {
    fn delete(&self) -> OwnedObjectPath {
        self.state
            .lock()
            .expect("lock keyring")
            .items
            .remove(&self.path);
        path("/")
    }
}

struct FakeSecretPortal {
    secret: Vec<u8>,
    response: u32,
}

#[interface(name = "org.freedesktop.portal.Secret")]
impl FakeSecretPortal {
    async fn retrieve_secret(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &Connection,
        fd: zbus::zvariant::Fd<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        let token = options
            .get("handle_token")
            .and_then(|val| {
                val.try_clone()
                    .ok()
                    .and_then(|cloned| String::try_from(cloned).ok())
            })
            .unwrap_or_else(|| "t".to_owned());
        let sender = header
            .sender()
            .map(|s| s.as_str().trim_start_matches(':').replace('.', "_"))
            .unwrap_or_default();
        let request_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        if self.response == 0 {
            let owned = fd.as_fd().try_clone_to_owned().expect("clone secret fd");
            let mut file = File::from(owned);
            file.write_all(&self.secret).expect("write portal secret");
            drop(file);
        }
        let emitter = SignalEmitter::new(
            conn,
            ObjectPath::try_from(request_path.as_str()).expect("valid request path"),
        )
        .expect("signal emitter");
        let results: HashMap<&str, Value<'_>> = HashMap::new();
        emitter
            .emit(
                "org.freedesktop.portal.Request",
                "Response",
                &(self.response, results),
            )
            .await
            .expect("emit Response");
        path(&request_path)
    }
}

#[test]
fn secret_store_round_trips_store_lookup_delete_and_master_secret_over_secret_service() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Bus::start(dir.path());
    let address = bus.address().to_owned();
    let state = Arc::new(Mutex::new(MemoryKeyring::default()));
    let state_for_items = Arc::clone(&state);

    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let server = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .name("org.freedesktop.secrets")
                .unwrap()
                .serve_at(
                    "/org/freedesktop/secrets",
                    FakeSecretService {
                        state: Arc::clone(&state),
                    },
                )
                .unwrap()
                .serve_at("/org/freedesktop/secrets/session/s1", FakeSession)
                .unwrap()
                .serve_at(
                    "/org/freedesktop/secrets/collection/default",
                    FakeCollection {
                        state: Arc::clone(&state),
                    },
                )
                .unwrap()
                .serve_at(
                    "/org/freedesktop/secrets/collection/default/1",
                    FakeItem {
                        path: "/org/freedesktop/secrets/collection/default/1".to_owned(),
                        state: Arc::clone(&state_for_items),
                    },
                )
                .unwrap()
                .serve_at(
                    "/org/freedesktop/secrets/collection/default/dup1",
                    FakeItem {
                        path: "/org/freedesktop/secrets/collection/default/dup1".to_owned(),
                        state: Arc::clone(&state_for_items),
                    },
                )
                .unwrap()
                .serve_at(
                    "/org/freedesktop/secrets/collection/default/dup2",
                    FakeItem {
                        path: "/org/freedesktop/secrets/collection/default/dup2".to_owned(),
                        state: Arc::clone(&state_for_items),
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();

            let client = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let store = SecretStore::with_connection(client, "org.example.Chat", false);

            assert_eq!(store.lookup("token").await.unwrap().as_deref(), None);
            store.store("token", "Auth Token", b"s3cr3t").await.unwrap();
            assert_eq!(
                store
                    .lookup("token")
                    .await
                    .unwrap()
                    .as_deref()
                    .map(Vec::as_slice),
                Some(&b"s3cr3t"[..])
            );
            assert!(store.delete("token").await.unwrap());
            assert_eq!(store.lookup("token").await.unwrap().as_deref(), None);

            // Duplicate items matching the same key are all deleted.
            {
                let attrs = HashMap::from([
                    ("xdg:schema".to_owned(), "org.meridian.AppSecret".to_owned()),
                    ("app_id".to_owned(), "org.example.Chat".to_owned()),
                    ("key".to_owned(), "dup".to_owned()),
                ]);
                let mut locked = state.lock().unwrap();
                locked.items.insert(
                    "/org/freedesktop/secrets/collection/default/dup1".to_owned(),
                    (attrs.clone(), b"first".to_vec()),
                );
                locked.items.insert(
                    "/org/freedesktop/secrets/collection/default/dup2".to_owned(),
                    (attrs, b"second".to_vec()),
                );
            }
            assert!(store.delete("dup").await.unwrap());
            assert_eq!(store.lookup("dup").await.unwrap().as_deref(), None);

            // Per-app master secret is created once and persisted across calls.
            let master1 = store.retrieve_app_secret().await.unwrap();
            let master2 = store.retrieve_app_secret().await.unwrap();
            assert_eq!(master1.len(), 64);
            assert_eq!(&*master1, &*master2);

            drop(server);
        });
    })
    .unwrap();
}

#[test]
fn secret_store_retrieves_secret_and_handles_cancellation_via_portal() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Bus::start(dir.path());
    let address = bus.address().to_owned();

    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let server = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .name("org.freedesktop.portal.Desktop")
                .unwrap()
                .serve_at(
                    "/org/freedesktop/portal/desktop",
                    FakeSecretPortal {
                        secret: b"portal-master-key-bytes".to_vec(),
                        response: 0,
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();

            let client = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let store = SecretStore::with_connection(client, "org.example.Chat", true);
            let secret = store.retrieve_app_secret().await.unwrap();
            assert_eq!(&*secret, b"portal-master-key-bytes");
            drop(server);

            // Canceled response maps cleanly to SecretError::Canceled.
            let cancel_server = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .name("org.freedesktop.portal.Desktop")
                .unwrap()
                .serve_at(
                    "/org/freedesktop/portal/desktop",
                    FakeSecretPortal {
                        secret: Vec::new(),
                        response: 1,
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();
            let err = store.retrieve_app_secret().await.unwrap_err();
            assert!(matches!(err, SecretError::Cancelled), "got {err:?}");
            drop(cancel_server);

            // A 64 KiB payload written before emitting Response does not deadlock the pipe.
            let large = vec![0x5A_u8; 64 * 1024];
            let large_server = zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .name("org.freedesktop.portal.Desktop")
                .unwrap()
                .serve_at(
                    "/org/freedesktop/portal/desktop",
                    FakeSecretPortal {
                        secret: large.clone(),
                        response: 0,
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();
            let got = store.retrieve_app_secret().await.unwrap();
            assert_eq!(&*got, large.as_slice());
            drop(large_server);
        });
    })
    .unwrap();
}

struct SilentSecretPortal;

#[interface(name = "org.freedesktop.portal.Secret")]
impl SilentSecretPortal {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus::interface deserializes owned arguments"
    )]
    fn retrieve_secret(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        fd: zbus::zvariant::Fd<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        let _ = fd;
        let token = options
            .into_iter()
            .find(|(key, _)| key == "handle_token")
            .and_then(|(_, val)| String::try_from(val).ok())
            .unwrap_or_else(|| "t".to_owned());
        let sender = header
            .sender()
            .map(|s| s.as_str().trim_start_matches(':').replace('.', "_"))
            .unwrap_or_default();
        let request_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        path(&request_path)
    }
}

struct PromptingSecretService;

#[interface(name = "org.freedesktop.Secret.Service")]
impl PromptingSecretService {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn open_session(&self, algorithm: &str, input: Value<'_>) -> (OwnedValue, OwnedObjectPath) {
        let _ = (algorithm, input);
        (
            OwnedValue::try_from(Value::from("")).expect("empty variant"),
            path("/org/freedesktop/secrets/session/s1"),
        )
    }

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn read_alias(&self, name: &str) -> OwnedObjectPath {
        let _ = name;
        path("/org/freedesktop/secrets/collection/default")
    }

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        drop(objects);
        (Vec::new(), path("/org/freedesktop/secrets/prompt/p1"))
    }
}

struct SilentPrompt;

#[interface(name = "org.freedesktop.Secret.Prompt")]
impl SilentPrompt {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn prompt(&self, window_id: &str) {
        let _ = window_id;
    }
}

async fn wait_for_method_returns(
    msgs: &mut zbus::MessageStream,
    sender: &str,
    mut remaining: usize,
) {
    use futures_util::StreamExt;

    while remaining > 0 {
        let Some(msg) = msgs.next().await else {
            panic!("client D-Bus stream ended before {remaining} replies arrived");
        };
        let Ok(msg) = msg else {
            continue;
        };
        let header = msg.header();
        if header.message_type() == zbus::message::Type::MethodReturn
            && header.sender().is_some_and(|from| from.as_str() == sender)
        {
            remaining -= 1;
        }
    }
}

#[test]
fn portal_request_returns_error_when_portal_disconnects_before_response() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bus = Bus::start(dir.path());
    let address = bus.address().to_owned();

    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let server = zbus::connection::Builder::address(address.as_str())
                .expect("server builder")
                .name("org.freedesktop.portal.Desktop")
                .expect("portal name")
                .serve_at("/org/freedesktop/portal/desktop", SilentSecretPortal)
                .expect("serve portal")
                .build()
                .await
                .expect("portal server");
            let portal_name = server
                .unique_name()
                .expect("portal unique name")
                .as_str()
                .to_owned();

            let client = zbus::connection::Builder::address(address.as_str())
                .expect("client builder")
                .build()
                .await
                .expect("client connection");
            let mut client_msgs = zbus::MessageStream::from(&client);
            let store = SecretStore::with_connection(client, "org.example.Chat", true);

            let (done_tx, done_rx) = async_channel::bounded(1);
            meridian_loop::spawn(async move {
                let _ = done_tx.send(store.retrieve_app_secret().await).await;
            });

            wait_for_method_returns(&mut client_msgs, &portal_name, 1).await;
            meridian_loop::yield_now().await;
            let _ = server.close().await;

            let outcome = meridian_loop::within(std::time::Duration::from_secs(2), done_rx.recv())
                .await
                .expect("portal request must fail instead of hanging when portal exits")
                .expect("result channel");
            assert!(
                matches!(outcome, Err(SecretError::Failed(_))),
                "expected SecretError::Failed after portal exit, got {outcome:?}"
            );
        });
    })
    .expect("loop");
}

#[test]
fn secret_prompt_returns_error_when_secret_service_disconnects_before_completed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bus = Bus::start(dir.path());
    let address = bus.address().to_owned();

    crate::looping::on_loop(|| {
        crate::looping::block_on(async move {
            let server = zbus::connection::Builder::address(address.as_str())
                .expect("server builder")
                .name("org.freedesktop.secrets")
                .expect("secrets name")
                .serve_at("/org/freedesktop/secrets", PromptingSecretService)
                .expect("serve secrets")
                .serve_at("/org/freedesktop/secrets/session/s1", FakeSession)
                .expect("serve session")
                .serve_at("/org/freedesktop/secrets/prompt/p1", SilentPrompt)
                .expect("serve prompt")
                .build()
                .await
                .expect("secrets server");
            let secrets_name = server
                .unique_name()
                .expect("secrets unique name")
                .as_str()
                .to_owned();

            let client = zbus::connection::Builder::address(address.as_str())
                .expect("client builder")
                .build()
                .await
                .expect("client connection");
            let mut client_msgs = zbus::MessageStream::from(&client);
            let store = SecretStore::with_connection(client, "org.example.Chat", false);

            let (done_tx, done_rx) = async_channel::bounded(1);
            meridian_loop::spawn(async move {
                let _ = done_tx.send(store.lookup("token").await).await;
            });

            // OpenSession, ReadAlias, Unlock, Prompt.
            wait_for_method_returns(&mut client_msgs, &secrets_name, 4).await;
            meridian_loop::yield_now().await;
            let _ = server.close().await;

            let outcome = meridian_loop::within(std::time::Duration::from_secs(2), done_rx.recv())
                .await
                .expect("secret prompt must fail instead of hanging when service exits")
                .expect("result channel");
            assert!(
                matches!(outcome, Err(SecretError::Failed(_))),
                "expected SecretError::Failed after secret service exit, got {outcome:?}"
            );
        });
    })
    .expect("loop");
}
