//! An icon given several names, as a file's type names its own icon and
//! then generic ones.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::num::NonZeroU32;

use meridian_canvas::{Edit, Group, Icon, NodeData, NodeId, Rect};
use support::{Session, canvas::Painted, wait_until};

fn id(n: u32) -> NodeId {
    NodeId(NonZeroU32::new(n).unwrap())
}

fn near(one: [u8; 3], other: [u8; 3]) -> bool {
    one.iter()
        .zip(other)
        .all(|(one, other)| one.abs_diff(other) <= 16)
}

#[test]
#[expect(unsafe_code, reason = "the themes' places are set in the environment")]
fn a_generic_name_the_theme_has_comes_before_one_only_hicolor_has() {
    let installed = tempfile::tempdir().unwrap();
    let specific = installed
        .path()
        .join("icons/hicolor/scalable/mimetypes/application-x-specific.svg");
    std::fs::create_dir_all(specific.parent().unwrap()).unwrap();
    std::fs::write(
        &specific,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#ff0000"/></svg>"##,
    )
    .unwrap();
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");
    // SAFETY: the only test in its binary, before the session and every
    // thread that reads the environment start.
    unsafe {
        std::env::set_var(
            "XDG_DATA_DIRS",
            format!("{}:{data}:/usr/share", installed.path().display()),
        );
    }
    let session = Session::start();
    session.change_settings(|desktop| {
        "Meridian".clone_into(&mut desktop.look.icon_theme);
        desktop.look.accent = 0x3a_94_4a;
    });
    let mut painted = Painted::at_top_left(session.connect(), (200, 100));
    painted.edit(&[
        Edit::Size {
            width: 200,
            height: 100,
        },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: NodeData::Icon(Icon {
                rect: Rect {
                    x: 20.0,
                    y: 20.0,
                    width: 64.0,
                    height: 64.0,
                },
                names: vec!["application-x-specific".to_owned(), "folder".to_owned()],
                palette: [[0.0, 0.0, 0.0, 1.0]; 4],
            }),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2)],
        },
        Edit::Root(Some(id(1))),
    ]);
    // The middle of the folder's front, in the accent; hicolor's icon is
    // red there.
    let front = || session.screenshot().pixel(52, 66);
    wait_until(
        || near(front(), [0x3a, 0x94, 0x4a]),
        "the theme's folder drawn",
    );
}
