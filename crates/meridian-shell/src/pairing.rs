//! The session's Bluetooth pairing agent: what `BlueZ` asks while a device
//! pairs, a PIN or a passkey to type, one to compare or to type on the
//! device, or leave to pair or connect, asked on a question card whoever
//! started the pairing. Only `BlueZ` itself is answered.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    Shell,
    question::{Answer, Asked, Question},
};

const SERVICE: &str = "org.bluez";
const PATH: &str = "/org/meridian/Shell/BluetoothAgent";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const DEVICE: &str = "org.bluez.Device1";
const INTROSPECTION: &str = r#"<node><interface name="org.bluez.Agent1">
  <method name="Release"/>
  <method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
  <method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
  <method name="DisplayPasskey">
    <arg type="o" direction="in"/><arg type="u" direction="in"/><arg type="q" direction="in"/>
  </method>
  <method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
  <method name="RequestAuthorization"><arg type="o" direction="in"/></method>
  <method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="Cancel"/>
</interface></node>"#;

enum Request {
    PinCode,
    Passkey,
    Show(String),
    Confirmation(u32),
    Authorization,
    Service,
}

pub struct Pairing {
    shell: Rc<Shell>,
    bluez: RefCell<Option<String>>,
    asking: RefCell<Option<(Asked, Option<gio::DBusMethodInvocation>)>>,
    registration: RefCell<Option<gio::RegistrationId>>,
    connection: RefCell<Option<gio::DBusConnection>>,
}

impl Pairing {
    pub fn start(shell: &Rc<Shell>) -> Rc<Self> {
        let pairing = Rc::new(Self {
            shell: Rc::clone(shell),
            bluez: RefCell::default(),
            asking: RefCell::default(),
            registration: RefCell::default(),
            connection: RefCell::default(),
        });
        let weak = Rc::downgrade(&pairing);
        glib::spawn_future_local(async move {
            let Ok(connection) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            if let Some(pairing) = weak.upgrade() {
                pairing.export(&connection);
            }
        });
        pairing
    }

    fn export(self: &Rc<Self>, connection: &gio::DBusConnection) {
        let interface = gio::DBusNodeInfo::for_xml(INTROSPECTION)
            .ok()
            .and_then(|node| node.lookup_interface("org.bluez.Agent1"))
            .expect("the agent interface is well formed");
        let weak = Rc::downgrade(self);
        let registration = connection
            .register_object(PATH, &interface)
            .method_call(move |_, caller, _, _, method, parameters, invocation| {
                let Some(pairing) = weak.upgrade() else {
                    return;
                };
                pairing.called(caller, method, &parameters, invocation);
            })
            .build();
        match registration {
            Ok(registration) => {
                self.registration.replace(Some(registration));
            }
            Err(error) => {
                tracing::warn!("the Bluetooth agent is not there: {error}");
                return;
            }
        }
        self.connection.replace(Some(connection.clone()));
        let (appeared, vanished) = (Rc::downgrade(self), Rc::downgrade(self));
        // Lives as long as the shell.
        let _ = gio::bus_watch_name_on_connection(
            connection,
            SERVICE,
            gio::BusNameWatcherFlags::NONE,
            move |connection, _, owner| {
                if let Some(pairing) = appeared.upgrade() {
                    pairing.bluez.replace(Some(owner.to_owned()));
                    register(&connection);
                }
            },
            move |_, _| {
                if let Some(pairing) = vanished.upgrade() {
                    pairing.bluez.replace(None);
                    pairing.dismiss();
                }
            },
        );
    }

    fn called(
        self: &Rc<Self>,
        caller: Option<&str>,
        method: &str,
        parameters: &glib::Variant,
        invocation: gio::DBusMethodInvocation,
    ) {
        if caller.is_none() || caller != self.bluez.borrow().as_deref() {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.AccessDenied",
                "only BlueZ asks the agent",
            );
            return;
        }
        let device = parameters
            .try_child_value(0)
            .and_then(|device| device.str().map(str::to_owned));
        let request = match method {
            "RequestPinCode" => Some(Request::PinCode),
            "DisplayPinCode" => parameters
                .try_child_value(1)
                .and_then(|pin| pin.str().map(|pin| Request::Show(pin.to_owned()))),
            "RequestPasskey" => Some(Request::Passkey),
            // Told again as each digit is typed on the device, while it is
            // shown already.
            "DisplayPasskey" => match parameters.get::<(glib::variant::ObjectPath, u32, u16)>() {
                Some((_, passkey, 0)) => Some(Request::Show(format!("{passkey:06}"))),
                Some(_) => {
                    invocation.return_value(None);
                    return;
                }
                None => None,
            },
            "RequestConfirmation" => parameters
                .try_child_value(1)
                .and_then(|passkey| passkey.get().map(Request::Confirmation)),
            "RequestAuthorization" => Some(Request::Authorization),
            "AuthorizeService" => Some(Request::Service),
            "Cancel" | "Release" => {
                self.dismiss();
                invocation.return_value(None);
                return;
            }
            _ => None,
        };
        match (request, device) {
            (Some(request), Some(device)) => self.ask(request, device, invocation),
            _ => invocation.return_dbus_error("org.bluez.Error.Rejected", "not understood"),
        }
    }

    fn ask(
        self: &Rc<Self>,
        request: Request,
        device: String,
        invocation: gio::DBusMethodInvocation,
    ) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(pairing) = weak.upgrade() else {
                return;
            };
            let name = pairing.name(&device).await;
            pairing.show(&request, &name, invocation);
        });
    }

    async fn name(&self, device: &str) -> String {
        let connection = self.connection.borrow().clone();
        let fallback = || device.rsplit('/').next().unwrap_or(device).to_owned();
        let Some(connection) = connection else {
            return fallback();
        };
        connection
            .call_future(
                Some(SERVICE),
                device,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(DEVICE, "Alias").to_variant()),
                Some(glib::VariantTy::new("(v)").expect("a type")),
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .ok()
            .and_then(|reply| reply.child_value(0).as_variant())
            .and_then(|alias| alias.str().map(str::to_owned))
            .unwrap_or_else(fallback)
    }

    fn show(self: &Rc<Self>, request: &Request, name: &str, invocation: gio::DBusMethodInvocation) {
        self.dismiss();
        let (question, entered) = question(request, name);
        if let Request::Show(_) = request {
            // Shown, not asked: BlueZ goes on at once.
            invocation.return_value(None);
            self.asking
                .replace(Some((question.ask(&self.shell, || ()), None)));
            return;
        }
        let is_passkey = matches!(request, Request::Passkey);
        let (answered, left) = (Rc::downgrade(self), Rc::downgrade(self));
        let asked = question.ask_or_leave(
            &self.shell,
            move || {
                let Some(invocation) = answered.upgrade().and_then(|pairing| pairing.waiting())
                else {
                    return;
                };
                let text = entered.map(|entry| entry.text().to_string());
                match (text, is_passkey) {
                    (Some(text), true) => match text.trim().parse::<u32>() {
                        Ok(passkey) => invocation.return_value(Some(&(passkey,).to_variant())),
                        Err(_) => invocation
                            .return_dbus_error("org.bluez.Error.Rejected", "not a passkey"),
                    },
                    (Some(text), false) => {
                        invocation.return_value(Some(&(text.trim(),).to_variant()));
                    }
                    (None, _) => invocation.return_value(None),
                }
            },
            move || {
                if let Some(invocation) = left.upgrade().and_then(|pairing| pairing.waiting()) {
                    invocation.return_dbus_error("org.bluez.Error.Rejected", "left unanswered");
                }
            },
        );
        self.asking.replace(Some((asked, Some(invocation))));
    }

    fn waiting(&self) -> Option<gio::DBusMethodInvocation> {
        self.asking
            .borrow_mut()
            .as_mut()
            .and_then(|(_, invocation)| invocation.take())
    }

    fn dismiss(&self) {
        let Some((asked, invocation)) = self.asking.take() else {
            return;
        };
        if let Some(invocation) = invocation {
            invocation.return_dbus_error("org.bluez.Error.Canceled", "canceled");
        }
        asked.dismiss();
    }
}

fn question(request: &Request, name: &str) -> (Question, Option<gtk::Entry>) {
    let device = [("device", name)];
    let entry = gtk::Entry::builder()
        .hexpand(true)
        .activates_default(true)
        .build();
    let (heading, body, answer, entered) = match request {
        Request::PinCode => (
            gettext_f("Pair with “{device}”", &device),
            gettext_f(
                "Type the PIN “{device}” shows, or the one it came with.",
                &device,
            ),
            gettext("_Pair"),
            Some(entry),
        ),
        Request::Passkey => {
            entry.set_input_purpose(gtk::InputPurpose::Digits);
            entry.set_max_length(6);
            (
                gettext_f("Pair with “{device}”", &device),
                gettext_f("Type the passkey “{device}” shows.", &device),
                gettext("_Pair"),
                Some(entry),
            )
        }
        Request::Show(code) => (
            gettext_f("Pair with “{device}”", &device),
            gettext_f(
                "Type {code} on “{device}”, then Enter.",
                &[("code", code), ("device", name)],
            ),
            gettext("_Done"),
            None,
        ),
        Request::Confirmation(passkey) => (
            gettext_f("Pair with “{device}”", &device),
            gettext_f(
                "Does “{device}” show {code}?",
                &[("device", name), ("code", &format!("{passkey:06}"))],
            ),
            gettext("_Pair"),
            None,
        ),
        Request::Authorization => (
            gettext_f("Pair with “{device}”", &device),
            gettext_f("“{device}” asks to pair with this computer.", &device),
            gettext("_Pair"),
            None,
        ),
        Request::Service => (
            gettext_f("Connect “{device}”", &device),
            gettext_f("“{device}” asks to connect to this computer.", &device),
            gettext("_Allow"),
            None,
        ),
    };
    // Typing, or reading a code off this screen, Enter answers; a choice
    // to allow is made by clicking.
    let answer_by_default = entered.is_some() || matches!(request, Request::Show(_));
    let question = Question {
        heading,
        body,
        answer,
        kind: Answer::Suggested,
        answer_by_default,
        extra: entered.clone().map(Cast::upcast),
    };
    (question, entered)
}

/// Registers the agent with `BlueZ` as the one asked by default, so that a
/// device asking to pair is answered here too.
fn register(connection: &gio::DBusConnection) {
    let connection = connection.clone();
    glib::spawn_future_local(async move {
        let path = glib::variant::ObjectPath::try_from(PATH.to_owned()).expect("an object path");
        for (method, parameters) in [
            (
                "RegisterAgent",
                (path.clone(), "KeyboardDisplay").to_variant(),
            ),
            ("RequestDefaultAgent", (path,).to_variant()),
        ] {
            if let Err(error) = connection
                .call_future(
                    Some(SERVICE),
                    "/org/bluez",
                    AGENT_MANAGER,
                    method,
                    Some(&parameters),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            {
                tracing::warn!("BlueZ refused {method}: {error}");
                return;
            }
        }
    });
}

impl Drop for Pairing {
    fn drop(&mut self) {
        if let (Some(connection), Some(registration)) =
            (self.connection.take(), self.registration.take())
        {
            let _ = connection.unregister_object(registration);
        }
    }
}
