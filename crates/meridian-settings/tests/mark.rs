//! Meridian's mark heading the About page, as the repository draws it: in a
//! binary of its own, as the compositor finds icons through the
//! environment of the process it runs in.

use meridian_testing::{Session, wait_until};

const SETTINGS: &str = env!("CARGO_BIN_EXE_meridian-settings");
const MARKS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons/apps");

// The near arc's left leg and a part of the tile clear of the arcs, with
// the settings window in the top-left corner.
const ARC: (i32, i32) = (576, 131);
const TILE: (i32, i32) = (566, 146);

fn near(pixel: [u8; 3], color: [u8; 3]) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= 6)
}

#[test]
#[expect(unsafe_code, reason = "the marks' place is set in the environment")]
fn the_mark_is_paper_in_the_light_style_and_graphite_in_the_dark() {
    let installed = std::env::temp_dir().join(format!("meridian-mark-{}", std::process::id()));
    let hicolor = installed.join("icons/hicolor");
    let apps = hicolor.join("scalable/apps");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        hicolor.join("index.theme"),
        "[Icon Theme]\nName=Hicolor\nDirectories=scalable/apps\n\n\
         [scalable/apps]\nSize=128\nMinSize=1\nMaxSize=512\nType=Scalable\n",
    )
    .unwrap();
    for mark in ["meridian.svg", "meridian-light.svg"] {
        std::fs::copy(format!("{MARKS}/{mark}"), apps.join(mark)).unwrap();
    }
    // SAFETY: the only test in its binary, before the session and every
    // thread that reads the environment start.
    unsafe {
        std::env::set_var(
            "XDG_DATA_DIRS",
            format!("{}:/usr/share", installed.display()),
        );
    }
    let session = Session::builder().size(1600, 1000).start();
    let compositor = session.compositor();
    let mut command = session.command(SETTINGS);
    command.arg("about");
    let _app = session.client(command);
    let window = compositor.wait_window("org.meridian.Settings").id;
    compositor.move_window(window, 0, 0);
    let shows = |arc: [u8; 3], tile: [u8; 3]| {
        let image = compositor.screenshot();
        near(image.pixel(ARC.0, ARC.1), arc) && near(image.pixel(TILE.0, TILE.1), tile)
    };
    wait_until("dark ink on a paper tile", || {
        shows([0x24, 0x1f, 0x31], [0xfb, 0xfa, 0xf8])
    });
    let mut dark = session.command("gsettings");
    dark.args([
        "set",
        "org.gnome.desktop.interface",
        "color-scheme",
        "prefer-dark",
    ]);
    assert!(dark.status().unwrap().success());
    wait_until("white on a graphite tile", || {
        shows([0xff, 0xff, 0xff], [0x26, 0x23, 0x2e])
    });
    std::fs::remove_dir_all(&installed).unwrap();
}
