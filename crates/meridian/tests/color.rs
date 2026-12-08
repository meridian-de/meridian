//! Windows drawn in other color spaces than the outputs show, converted.

use crate::support;
use support::{
    Session, Solid, color,
    solid::{ColorSpace, Layered},
};
use wayland_protocols::wp::color_management::v1::client::wp_color_manager_v1::{
    Error as ColorManagerError, Feature, Primaries, TransferFunction,
};

fn middle_of(space: ColorSpace, gray: u32) -> [u8; 3] {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("colored", gray * 0x01_0101)
            .size(200, 100)
            .color_space(space),
    );
    session.settle();
    session
        .screenshot()
        .pixel(window.x + window.width / 2, window.y + window.height / 2)
}

#[test]
fn reference_white_in_pq_shows_as_white() {
    // 0x94 in PQ is 203 cd/m², where SDR white is shown.
    let shown = middle_of(ColorSpace::Pq, 0x94);
    assert!(shown.iter().all(|&channel| channel >= 0xFA), "{shown:02x?}");
}

#[test]
fn a_panel_in_pq_is_converted_as_a_window_is() {
    let session = Session::start();
    let panel = session.open(
        Solid::new("panel", 0x94 * 0x01_0101)
            .size(200, 100)
            .color_space(ColorSpace::Pq)
            .layered(Layered::default()),
    );
    panel
        .heard()
        .wait_for("the panel drawn", |heard| *heard == support::Heard::Drawn);
    session.settle();
    let output = session.output("HEADLESS-1");
    let shown = session
        .screenshot()
        .pixel(output.width / 2, output.height / 2);
    assert!(shown.iter().all(|&channel| channel >= 0xFA), "{shown:02x?}");
}

#[test]
fn half_the_light_is_encoded_for_the_display() {
    // Half the light, at gamma 2.2, is 0xBA.
    let shown = middle_of(ColorSpace::Linear, 0x80);
    assert!(
        shown.iter().all(|&channel| channel.abs_diff(0xBA) <= 2),
        "{shown:02x?}"
    );
}

#[test]
fn a_window_in_the_outputs_own_space_is_drawn_as_it_is() {
    let shown = middle_of(ColorSpace::Gamma22, 0x80);
    assert!(
        shown.iter().all(|&channel| channel.abs_diff(0x80) <= 1),
        "{shown:02x?}"
    );
}

#[test]
fn the_outputs_show_srgb_at_gamma_2_2_and_the_rest_is_offered() {
    let session = Session::start();
    let told = color::ask(session.connect());
    assert!(told.features.contains(&Feature::Parametric));
    assert!(
        told.transfer_functions
            .contains(&TransferFunction::St2084Pq)
    );
    assert!(!told.transfer_functions.contains(&TransferFunction::Srgb));
    assert!(told.primaries.contains(&Primaries::Bt2020));
    assert_eq!(told.output_primaries, Some(Primaries::Srgb));
    assert_eq!(told.output_transfer, Some(TransferFunction::Gamma22));
    assert_eq!(told.output_luminances, Some((2000, 80, 80)));
    assert!(told.done);
}

#[test]
fn a_surface_has_one_color_manager_at_a_time_and_can_reattach_after_destroy() {
    let session = Session::start();
    let error = color::reattach_then_duplicate(session.connect())
        .expect("duplicate get_surface must post a protocol error");
    assert_eq!(error.object_interface, "wp_color_manager_v1");
    assert_eq!(error.code, ColorManagerError::SurfaceExists as u32);
    assert!(
        error.message.contains("color") && !error.message.contains("colour"),
        "expected US spelling in protocol error: {}",
        error.message
    );
}
