//! The color picker: meridian's crosshair until a click, and the color
//! clicked put on the clipboard as #rrggbb, told of with a swatch of it.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use adw::prelude::*;

use crate::{Shell, session, wayland::Wayland};

const ACTION: &str = "pick-color";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const SWATCH: i32 = 48;

pub fn install(shell: &Rc<Shell>, application: &adw::Application) {
    let action = gio::SimpleAction::new(ACTION, None);
    let wayland = Rc::clone(&shell.wayland);
    let picking = Rc::new(Cell::new(false));
    action.connect_activate(move |_, _| {
        if picking.replace(true) {
            return;
        }
        let (wayland, picking) = (Rc::clone(&wayland), Rc::clone(&picking));
        glib::spawn_future_local(async move {
            let picked = session::ask_meridian(&["color"]).await;
            picking.set(false);
            match picked.and_then(|answer| color_of(&answer)) {
                Ok(Some(color)) => copy(&wayland, &color).await,
                // Given up on.
                Ok(None) => {}
                Err(error) => glib::g_warning!(crate::LOG_DOMAIN, "no colour picked: {error}"),
            }
        });
    });
    application.add_action(&action);
}

fn color_of(answer: &str) -> Result<Option<String>, String> {
    let answer: serde_json::Value =
        serde_json::from_str(answer).map_err(|error| error.to_string())?;
    if answer["ok"] != true {
        return Ok(None);
    }
    answer["color"]
        .as_str()
        .map(|color| Some(color.to_owned()))
        .ok_or_else(|| format!("meridian answered {answer}"))
}

async fn copy(wayland: &Wayland, color: &str) {
    wayland.copy(color);
    let Some(swatch) = swatch(color) else {
        return;
    };
    let bus = match gio::bus_get_future(gio::BusType::Session).await {
        Ok(bus) => bus,
        Err(error) => {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "no session bus to tell of a colour: {error}"
            );
            return;
        }
    };
    let hints = HashMap::from([("image-data", swatch), ("transient", true.to_variant())]);
    let arguments = (
        "Colour Picker",
        0_u32,
        "color-select-symbolic",
        "Colour Copied",
        color,
        Vec::<&str>::new(),
        hints,
        -1_i32,
    )
        .to_variant();
    if let Err(error) = bus
        .call_future(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "Notify",
            Some(&arguments),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
    {
        glib::g_warning!(crate::LOG_DOMAIN, "a colour was not told of: {error}");
    }
}

fn swatch(color: &str) -> Option<glib::Variant> {
    let hex = color.strip_prefix('#')?;
    let channel = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    let pixel = [channel(0)?, channel(2)?, channel(4)?];
    let side = usize::try_from(SWATCH).ok()?;
    let pixels = pixel.repeat(side * side);
    Some((SWATCH, SWATCH, SWATCH * 3, false, 8_i32, 3_i32, pixels).to_variant())
}
