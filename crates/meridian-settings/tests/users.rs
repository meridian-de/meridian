use meridian_dm::pin::{self, Pins};

use super::*;

const PASSWORD: &str = "kept secret";
const ADD_ACCOUNT: (Role, &str) = (Role::Dialog, "Add Account");
const GRACE: (Role, &str) = (Role::Panel, "Grace Hopper");

fn with_pins() -> (Settings, Pins) {
    let session = Session::builder().size(1600, 900).accessible().start();
    let socket = session.directory().join("pin");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let pins = Pins::new(session.directory().join("pins"));
    let served = pins.clone();
    let uid = rustix::process::getuid().as_raw();
    std::thread::spawn(move || {
        pin::serve(
            &listener,
            &served,
            move |asking| (asking == uid).then(|| "person".to_owned()),
            |_, password| password == PASSWORD,
        );
    });
    let environment = [(pin::SOCKET_VARIABLE, socket.display().to_string())];
    let settings = Settings::launched(session, &environment).tall(900);
    settings.open(Page::Users);
    (settings, pins)
}

fn pin_length(pins: &Pins) -> Option<u8> {
    let uid = rustix::process::getuid().as_raw();
    match pins.answer(uid, "person", pin::Request::State, |_, _| false) {
        pin::Reply::State { length, .. } => length,
        reply => panic!("no state of the PIN: {reply:?}"),
    }
}

fn fill(settings: &Settings, password: &str, pin: Option<&str>) {
    let compositor = settings.session.compositor();
    compositor.type_text(password);
    if let Some(pin) = pin {
        settings.keys(&["Tab"]);
        compositor.type_text(pin);
        settings.keys(&["Tab"]);
        compositor.type_text(pin);
    }
    settings.keys(&["Return"]);
}

const ACCOUNTS: &str = "org.freedesktop.Accounts";
const ACCOUNTS_PATH: &str = "/org/freedesktop/Accounts";
const ACCOUNTS_XML: &str = r#"<node><interface name="org.freedesktop.Accounts">
  <method name="FindUserByName"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="ListCachedUsers"><arg type="ao" direction="out"/></method>
  <method name="CreateUser">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="i" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
  <method name="DeleteUser"><arg type="x" direction="in"/><arg type="b" direction="in"/></method>
</interface></node>"#;
const USER_XML: &str = r#"<node><interface name="org.freedesktop.Accounts.User">
  <method name="SetRealName"><arg type="s" direction="in"/></method>
  <method name="SetIconFile"><arg type="s" direction="in"/></method>
  <method name="SetAccountType"><arg type="i" direction="in"/></method>
  <method name="SetPassword"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <property name="UserName" type="s" access="read"/>
  <property name="RealName" type="s" access="read"/>
  <property name="AccountType" type="i" access="read"/>
  <property name="IconFile" type="s" access="read"/>
  <property name="Uid" type="t" access="read"/>
  <property name="SystemAccount" type="b" access="read"/>
</interface></node>"#;
const OWN_PATH: &str = "/org/freedesktop/Accounts/User1000";
const OTHER_PATH: &str = "/org/freedesktop/Accounts/User1001";
const MADE_PATH: &str = "/org/freedesktop/Accounts/User1002";
const PASSWD: &str = r#"#!/bin/sh
printf 'Current password: '
read -r current
if [ "$current" != "kept secret" ]; then
  printf '\npasswd: Authentication token manipulation error\npasswd: password unchanged\n'
  exit 10
fi
printf '\nNew password: '
read -r new
case ${#new} in [0-7])
  printf '\nBAD PASSWORD: The password is shorter than 8 characters\npasswd: password unchanged\n'
  exit 1;;
esac
printf '\nRetype new password: '
read -r again
[ "$new" = "$again" ] || exit 1
printf '%s' "$new" > "$0.changed"
printf '\npasswd: all authentication tokens updated successfully.\n'
"#;
/// A second fake passwd that asks for the old password and refuses weak ones
/// in mixed case.
const PASSWD_OLD: &str = r#"#!/bin/sh
printf 'Old password: '
read -r current
if [ "$current" != "kept secret" ]; then
  printf '\npasswd: incorrect password\n'
  exit 1
fi
printf '\nNew password: '
read -r new
case ${#new} in [0-7])
  printf '\nBad password: too weak\nNew password: '
  read -r _
  exit 1;;
esac
printf '\nRetype password: '
read -r again
[ "$new" = "$again" ] || exit 1
printf '%s' "$new" > "$0.changed"
printf '\npasswd: password updated\n'
"#;

fn user(
    login: &str,
    name: &str,
    administrator: bool,
    uid: u64,
) -> Vec<(&'static str, glib::Variant)> {
    use glib::prelude::*;

    vec![
        ("UserName", login.to_variant()),
        ("RealName", name.to_variant()),
        ("AccountType", i32::from(administrator).to_variant()),
        ("IconFile", String::new().to_variant()),
        ("Uid", uid.to_variant()),
        ("SystemAccount", false.to_variant()),
    ]
}

fn with_accounts(administrator: bool) -> (Settings, Service, std::path::PathBuf) {
    with_accounts_and_passwd(administrator, PASSWD)
}

fn with_accounts_and_passwd(
    administrator: bool,
    passwd_script: &str,
) -> (Settings, Service, std::path::PathBuf) {
    use glib::prelude::*;

    let session = Session::builder()
        .size(1600, 900)
        .system_bus()
        .accessible()
        .start();
    let own = glib::user_name().to_string_lossy().into_owned();
    let other = |method: &str| {
        Err((
            "org.freedesktop.DBus.Error.UnknownMethod".to_owned(),
            format!("no method {method}"),
        ))
    };
    let path = |path: &str| glib::variant::ObjectPath::try_from(path.to_owned()).unwrap();
    let found = own.clone();
    let accounts = Service::builder(ACCOUNTS)
        .object(ACCOUNTS_PATH, ACCOUNTS_XML, move |call| {
            match call.method.as_str() {
                "FindUserByName" => {
                    let (login,) = call.parameters.get::<(String,)>().unwrap();
                    match login.as_str() {
                        login if login == found => Ok(Some((path(OWN_PATH),).to_variant())),
                        "grace" => Ok(Some((path(OTHER_PATH),).to_variant())),
                        _ => Err((
                            "org.freedesktop.Accounts.Error.Failed".to_owned(),
                            "no such user".to_owned(),
                        )),
                    }
                }
                "ListCachedUsers" => {
                    Ok(Some((vec![path(OWN_PATH), path(OTHER_PATH)],).to_variant()))
                }
                "CreateUser" => Ok(Some((path(MADE_PATH),).to_variant())),
                "DeleteUser" => Ok(None),
                method => other(method),
            }
        })
        .object_with_properties(
            OWN_PATH,
            USER_XML,
            &user(&own, "Ada Lovelace", administrator, 1000),
            |call, properties| {
                if call.method == "SetRealName" {
                    let (name,) = call.parameters.get::<(String,)>().unwrap();
                    properties.set("RealName", name.to_variant());
                }
                Ok(None)
            },
        )
        .object_with_properties(
            OTHER_PATH,
            USER_XML,
            &user("grace", "Grace Hopper", false, 1001),
            |call, properties| {
                if call.method == "SetAccountType" {
                    let (kind,) = call.parameters.get::<(i32,)>().unwrap();
                    properties.set("AccountType", kind.to_variant());
                }
                Ok(None)
            },
        )
        .object_with_properties(
            MADE_PATH,
            USER_XML,
            &user("made", "", false, 1002),
            |_, _| Ok(None),
        )
        .start(session.system_bus().address());
    let passwd = session.directory().join("passwd");
    std::fs::write(&passwd, passwd_script).unwrap();
    std::fs::set_permissions(&passwd, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let environment = [("MERIDIAN_PASSWD", passwd.display().to_string())];
    let settings = Settings::launched(session, &environment).tall(900);
    settings.open(Page::Users);
    wait_until("the accounts read", || {
        !accounts.calls_to("ListCachedUsers").is_empty()
    });
    settings.wait_still();
    (settings, accounts, passwd.with_extension("changed"))
}

fn heard(accounts: &Service, method: &str) -> Vec<meridian_testing::Call> {
    accounts.calls_to(method)
}

#[test]
fn your_name_is_changed_through_the_account_service() {
    let (settings, accounts, _) = with_accounts(false);
    settings.click_on(Role::Entry, "Name");
    settings.session.compositor().chord(&["Control_L", "a"]);
    settings.session.compositor().type_text("Ada King");
    settings.keys(&["Return"]);
    wait_until("the name changed", || {
        heard(&accounts, "SetRealName").iter().any(|call| {
            call.path == OWN_PATH
                && call.parameters.get::<(String,)>() == Some(("Ada King".to_owned(),))
        })
    });
}

#[test]
fn the_password_is_changed_through_passwd_once_the_current_one_is_right() {
    let (settings, _accounts, changed) = with_accounts(false);
    let (x, y) = settings.place(Role::Button, "Change Password…");
    settings.click_to_open(x, y);
    let compositor = settings.session.compositor();
    compositor.type_text("not it");
    for typed in ["a new secret", "a new secret"] {
        settings.keys(&["Tab"]);
        compositor.type_text(typed);
    }
    settings.keys(&["Return"]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!changed.exists(), "changed with the wrong password");
    // The new password typed stays; the current one is asked again.
    compositor.type_text("kept secret");
    settings.keys(&["Return"]);
    wait_until("the password changed", || {
        std::fs::read_to_string(&changed).is_ok_and(|new| new == "a new secret")
    });
}

#[test]
fn passwd_asking_for_old_password_changes_it_and_reports_a_refusal() {
    let (settings, _accounts, changed) = with_accounts_and_passwd(false, PASSWD_OLD);
    let (x, y) = settings.place(Role::Button, "Change Password…");
    settings.click_to_open(x, y);
    let compositor = settings.session.compositor();
    compositor.type_text("kept secret");
    for typed in ["short", "short"] {
        settings.keys(&["Tab"]);
        compositor.type_text(typed);
    }
    settings.keys(&["Return"]);
    wait_until("the refusal shown", || {
        settings
            .access()
            .views(APPLICATION)
            .iter()
            .any(|view| view.name == "too weak")
    });
    assert!(!changed.exists(), "changed with a refused password");

    // Reopen the dialog so the fields start empty, then supply a valid password.
    settings.keys(&["Escape"]);
    settings.wait_still();
    let (x, y) = settings.place(Role::Button, "Change Password…");
    settings.click_to_open(x, y);
    compositor.type_text("kept secret");
    for typed in ["a new secret", "a new secret"] {
        settings.keys(&["Tab"]);
        compositor.type_text(typed);
    }
    settings.keys(&["Return"]);
    wait_until("the password changed", || {
        std::fs::read_to_string(&changed).is_ok_and(|new| new == "a new secret")
    });
}

#[test]
fn a_standard_account_sees_no_other_accounts() {
    let (settings, accounts, _) = with_accounts(false);
    settings.place(Role::Button, "Change Password…");
    let listed: Vec<String> = (settings.access().views(APPLICATION).into_iter())
        .map(|view| view.name)
        .filter(|name| ["Other Accounts", "Grace Hopper", "Add Account…"].contains(&name.as_str()))
        .collect();
    assert!(listed.is_empty(), "listed: {listed:?}");
    assert!(heard(&accounts, "SetAccountType").is_empty());
}

#[test]
fn an_administrator_makes_another_account_an_administrator_and_removes_it() {
    let (settings, accounts, _) = with_accounts(true);
    settings.click_within(&[GRACE], Role::ToggleButton, "Administrator");
    wait_until("Grace made an administrator", || {
        heard(&accounts, "SetAccountType")
            .iter()
            .any(|call| call.path == OTHER_PATH && call.parameters.get::<(i32,)>() == Some((1,)))
    });
    let (x, y) = settings.place_within(&[GRACE], Role::Button, "Remove Account");
    settings.click_to_open(x, y);
    settings.click_on(Role::Button, "Keep Files");
    wait_until("Grace removed, her files kept", || {
        heard(&accounts, "DeleteUser")
            .iter()
            .any(|call| call.parameters.get::<(i64, bool)>() == Some((1001, false)))
    });
}

#[test]
fn an_administrator_adds_an_account_with_its_password_hashed() {
    let (settings, accounts, _) = with_accounts(true);
    let (x, y) = settings.place(Role::Button, "Add Account…");
    settings.click_to_open(x, y);
    let compositor = settings.session.compositor();
    settings.click_within(&[ADD_ACCOUNT], Role::Entry, "Full Name");
    compositor.type_text("Katherine Johnson");
    settings.click_within(&[ADD_ACCOUNT], Role::ToggleButton, "Administrator");
    for field in ["Password", "Confirm Password"] {
        settings.click_within(&[ADD_ACCOUNT], Role::PasswordText, field);
        compositor.type_text("a new secret");
    }
    settings.keys(&["Return"]);
    wait_until("the account made", || {
        heard(&accounts, "CreateUser").iter().any(|call| {
            call.parameters.get::<(String, String, i32)>()
                == Some(("katherine".to_owned(), "Katherine Johnson".to_owned(), 1))
        })
    });
    wait_until("its password set", || {
        heard(&accounts, "SetPassword").iter().any(|call| {
            call.path == MADE_PATH
                && call
                    .parameters
                    .get::<(String, String)>()
                    .is_some_and(|(hashed, _)| {
                        hashed.starts_with('$') && !hashed.contains("secret")
                    })
        })
    });
}

#[test]
fn a_pin_set_with_the_password_and_removed() {
    let (settings, pins) = with_pins();
    let (x, y) = settings.place(Role::Button, "Set Up PIN…");
    settings.click_to_open(x, y);
    fill(&settings, "not it", Some("2468"));
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(pin_length(&pins), None, "set with a wrong password");
    // The PIN typed stays; the password is asked again.
    fill(&settings, PASSWORD, None);
    wait_until("the PIN set", || pin_length(&pins) == Some(4));
    let (x, y) = settings.place_within(&[(Role::Panel, "PIN")], Role::Button, "Remove PIN");
    settings.click_to_open(x, y);
    fill(&settings, PASSWORD, None);
    wait_until("the PIN removed", || pin_length(&pins).is_none());
}
