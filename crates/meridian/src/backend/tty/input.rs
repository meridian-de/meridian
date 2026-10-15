//! The mice and touchpads, set up as the settings say.

use smithay::reexports::input::{
    self as libinput, AccelProfile as LibinputAccel, ClickMethod as LibinputClick, ScrollMethod,
    SendEventsMode,
};

use crate::settings::{AccelProfile, ClickMethod, Input, SendEvents};

pub(super) fn configure(device: &mut libinput::Device, input: &Input) {
    let touchpad = device.config_tap_finger_count() > 0;
    let (speed, accel, natural_scroll, left_handed) = if touchpad {
        let pad = &input.touchpad;
        (
            pad.speed,
            pad.accel,
            pad.natural_scroll,
            pad.left_handed.unwrap_or(input.mouse.left_handed),
        )
    } else {
        let mouse = &input.mouse;
        (
            mouse.speed,
            mouse.accel,
            mouse.natural_scroll,
            mouse.left_handed,
        )
    };
    // What a device does not offer, it refuses; there is nothing to do then.
    if device.config_accel_is_available() {
        let _ = device.config_accel_set_speed(speed.clamp(-1.0, 1.0));
        let profile = match accel {
            AccelProfile::Flat => Some(LibinputAccel::Flat),
            AccelProfile::Adaptive => Some(LibinputAccel::Adaptive),
            AccelProfile::Default => device.config_accel_default_profile(),
        };
        if let Some(profile) = profile {
            let _ = device.config_accel_set_profile(profile);
        }
    }
    if device.config_scroll_has_natural_scroll() {
        let _ = device.config_scroll_set_natural_scroll_enabled(natural_scroll);
    }
    if device.config_left_handed_is_available() {
        let _ = device.config_left_handed_set(left_handed);
    }
    if !touchpad {
        return;
    }
    let pad = &input.touchpad;
    let _ = device.config_tap_set_enabled(pad.tap_to_click);
    let scrolls = device.config_scroll_methods();
    let scroll = if pad.two_finger_scroll && scrolls.contains(&ScrollMethod::TwoFinger) {
        ScrollMethod::TwoFinger
    } else if pad.edge_scroll && scrolls.contains(&ScrollMethod::Edge) {
        ScrollMethod::Edge
    } else {
        ScrollMethod::NoScroll
    };
    let _ = device.config_scroll_set_method(scroll);
    if device.config_dwt_is_available() {
        let _ = device.config_dwt_set_enabled(pad.disable_while_typing);
    }
    let clicks = device.config_click_methods();
    // libinput's bindings cannot ask for no click method; the device's own
    // stands in for it.
    let click = match pad.click {
        ClickMethod::Areas if clicks.contains(&LibinputClick::ButtonAreas) => {
            Some(LibinputClick::ButtonAreas)
        }
        ClickMethod::Fingers if clicks.contains(&LibinputClick::Clickfinger) => {
            Some(LibinputClick::Clickfinger)
        }
        _ => device.config_click_default_method(),
    };
    if let Some(click) = click {
        let _ = device.config_click_set_method(click);
    }
    let modes = device.config_send_events_modes();
    let mode = match pad.send_events {
        SendEvents::Disabled if modes.contains(SendEventsMode::DISABLED) => {
            SendEventsMode::DISABLED
        }
        SendEvents::DisabledOnExternalMouse
            if modes.contains(SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE) =>
        {
            SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE
        }
        _ => SendEventsMode::ENABLED,
    };
    let _ = device.config_send_events_set_mode(mode);
}
