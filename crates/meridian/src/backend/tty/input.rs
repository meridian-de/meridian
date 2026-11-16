//! The mice and touchpads, set up as the settings say.

use input::{
    self as libinput, AccelProfile as LibinputAccel, ClickMethod as LibinputClick, ScrollMethod,
    SendEventsMode,
};

use meridian_config::groups::{
    AccelProfile, ClickMethod, ScrollMethod as Scrolling, SendEvents, TouchpadHand,
};

use crate::settings::Input;

pub(super) fn configure(device: &mut libinput::Device, input: &Input) {
    let touchpad = device.config_tap_finger_count() > 0;
    let mouse = &input.mouse;
    let (speed, accel, natural_scroll, left_handed) = if touchpad {
        (
            mouse.touchpad_speed,
            mouse.touchpad_accel_profile,
            mouse.touchpad_natural_scroll,
            match mouse.touchpad_hand {
                TouchpadHand::Mouse => mouse.left_handed,
                TouchpadHand::Left => true,
                TouchpadHand::Right => false,
            },
        )
    } else {
        (
            mouse.speed,
            mouse.accel_profile,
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
    let _ = device.config_tap_set_enabled(mouse.touchpad_tap_to_click);
    let scrolls = device.config_scroll_methods();
    let scroll = match mouse.touchpad_scrolling {
        Scrolling::TwoFingers if scrolls.contains(&ScrollMethod::TwoFinger) => {
            ScrollMethod::TwoFinger
        }
        Scrolling::Edge if scrolls.contains(&ScrollMethod::Edge) => ScrollMethod::Edge,
        _ => ScrollMethod::NoScroll,
    };
    let _ = device.config_scroll_set_method(scroll);
    if device.config_dwt_is_available() {
        let _ = device.config_dwt_set_enabled(mouse.touchpad_disable_while_typing);
    }
    let clicks = device.config_click_methods();
    // libinput's bindings cannot ask for no click method; the device's own
    // stands in for it.
    let click = match mouse.touchpad_click_method {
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
    let mode = match mouse.touchpad_send_events {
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
