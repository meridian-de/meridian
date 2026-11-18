use glib::prelude::*;

use super::*;

const HOSTNAMED: &str = "org.freedesktop.hostname1";
const HOSTNAMED_PATH: &str = "/org/freedesktop/hostname1";
const HOSTNAMED_XML: &str = r#"<node><interface name="org.freedesktop.hostname1">
  <property name="Hostname" type="s" access="read"/>
  <property name="StaticHostname" type="s" access="read"/>
  <property name="PrettyHostname" type="s" access="read"/>
  <method name="SetPrettyHostname"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetStaticHostname"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
</interface></node>"#;
const NAME: (i32, i32) = (600, 280);
const COPY: (i32, i32) = (598, 885);

fn with_hostnamed() -> (Settings, Service) {
    let mut services = Vec::new();
    let settings = Settings::prepared(
        Session::builder().size(1600, 1000).system_bus(),
        |session| {
            services.push(
                Service::builder(HOSTNAMED)
                    .object_with_properties(
                        HOSTNAMED_PATH,
                        HOSTNAMED_XML,
                        &[
                            ("Hostname", "desk".to_variant()),
                            ("StaticHostname", "desk".to_variant()),
                            ("PrettyHostname", "Desk".to_variant()),
                        ],
                        |_, _| Ok(None),
                    )
                    .start(session.system_bus().address()),
            );
        },
    )
    .tall(1000);
    settings.open(Page::About);
    (settings, services.pop().unwrap())
}

#[test]
fn the_details_copied_name_the_device_and_what_it_runs_on() {
    let (settings, _hostnamed) = with_hostnamed();
    let paster = Paster::new(settings.session.compositor());
    settings.click(COPY.0, COPY.1);
    wait_until("the details copied", || !paster.pasted().is_empty());
    let copied = paster.pasted().remove(0);
    assert!(copied.starts_with("Device Name: Desk\n"), "{copied}");
    let version = format!("\nMeridian: {}\n", env!("CARGO_PKG_VERSION"));
    for line in [
        version.as_str(),
        "\nProcessor: ",
        "\nMemory: ",
        "\nGraphics: ",
    ] {
        assert!(copied.contains(line), "{line:?} in {copied}");
    }
}

#[test]
fn the_device_renamed_for_people_and_for_the_network() {
    let (settings, hostnamed) = with_hostnamed();
    settings.click(NAME.0, NAME.1);
    let compositor = settings.session.compositor();
    compositor.chord(&["Control_L", "a"]);
    compositor.type_text("Studio PC");
    compositor.settle();
    settings.keys(&["Return"]);
    for (method, name) in [
        ("SetPrettyHostname", "Studio PC"),
        ("SetStaticHostname", "studio-pc"),
    ] {
        wait_until(&format!("hostnamed asked to {method}"), || {
            !hostnamed.calls_to(method).is_empty()
        });
        assert_eq!(
            hostnamed.calls_to(method)[0]
                .parameters
                .get::<(String, bool)>(),
            Some((name.to_owned(), true)),
            "{method}"
        );
    }
}
