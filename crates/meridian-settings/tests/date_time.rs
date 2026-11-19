use glib::prelude::*;

use super::*;

const TIMEDATED: &str = "org.freedesktop.timedate1";
const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";
const TIMEDATED_XML: &str = r#"<node><interface name="org.freedesktop.timedate1">
  <property name="Timezone" type="s" access="read"/>
  <property name="NTP" type="b" access="read"/>
  <property name="CanNTP" type="b" access="read"/>
  <method name="SetNTP"><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetTimezone"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetTime"><arg type="x" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
  <method name="ListTimezones"><arg type="as" direction="out"/></method>
</interface></node>"#;

fn with_timedated(ntp: bool) -> (Settings, Service) {
    let mut services = Vec::new();
    let settings = Settings::prepared(Session::builder().size(1600, 900).system_bus(), |session| {
        services.push(
            Service::builder(TIMEDATED)
                .object_with_properties(
                    TIMEDATED_PATH,
                    TIMEDATED_XML,
                    &[
                        ("Timezone", "Europe/Berlin".to_variant()),
                        ("NTP", ntp.to_variant()),
                        ("CanNTP", true.to_variant()),
                    ],
                    |call, properties| match call.method.as_str() {
                        "ListTimezones" => Ok(Some(
                            (vec!["America/New_York", "Europe/Berlin", "Europe/Kyiv"],)
                                .to_variant(),
                        )),
                        "SetNTP" => {
                            let (on, _): (bool, bool) = call.parameters.get().unwrap();
                            properties.set("NTP", on.to_variant());
                            Ok(None)
                        }
                        _ => Ok(None),
                    },
                )
                .start(session.system_bus().address()),
        );
    })
    .tall(900);
    settings.open(Page::DateTime);
    (settings, services.pop().unwrap())
}

#[track_caller]
fn wait_call(timedated: &Service, method: &str) -> glib::Variant {
    wait_until(&format!("timedated asked to {method}"), || {
        !timedated.calls_to(method).is_empty()
    });
    timedated.calls_to(method).remove(0).parameters
}

#[test]
fn setting_the_time_from_the_network_turned_off() {
    let (settings, timedated) = with_timedated(true);
    settings.click_on(Role::ToggleButton, "Set Automatically");
    assert_eq!(
        wait_call(&timedated, "SetNTP").get::<(bool, bool)>(),
        Some((false, true))
    );
}

#[test]
fn a_time_zone_found_by_typing() {
    let (settings, timedated) = with_timedated(true);
    let (x, y) = settings.place(Role::Button, "Time Zone");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("kyiv");
    settings.session.compositor().settle();
    settings.keys(&["Return"]);
    assert_eq!(
        wait_call(&timedated, "SetTimezone").get::<(String, bool)>(),
        Some(("Europe/Kyiv".to_owned(), true))
    );
}

#[test]
fn a_city_found_by_typing_is_kept_for_the_calendar() {
    let (settings, _timedated) = with_timedated(true);
    let (x, y) = settings.place(Role::Button, "Add City");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("kyiv");
    settings.session.compositor().settle();
    settings.keys(&["Return"]);
    wait_until("Kyiv kept", || {
        panel(&settings).world_clocks == ["Europe/Kyiv"]
    });
}

#[test]
fn the_time_set_by_hand_an_hour_on() {
    let (settings, timedated) = with_timedated(false);
    let now = jiff::ZonedDateTime::now();
    let hour = now.hour();
    let (x, y) = settings.place(Role::Button, "Date & Time");
    settings.click_to_open(x, y);
    // The hour's, before the minute's.
    let dialog = (Role::Dialog, "Date & Time");
    let (x, y) = settings.views(&[dialog], Role::Button, "Increase")[0].middle();
    settings.click(x, y);
    settings.click_within(&[dialog], Role::Button, "Set");
    let (usec, relative, _): (i64, bool, bool) = wait_call(&timedated, "SetTime").get().unwrap();
    assert!(!relative);
    let set = jiff::Timestamp::from_microsecond(usec)
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    assert_eq!(set.hour(), (hour + 1) % 24);
}
