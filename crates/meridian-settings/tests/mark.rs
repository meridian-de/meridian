//! Meridian's mark heading the About page, as the repository draws it: in a
//! binary of its own, as the compositor finds icons through the
//! environment of the process it runs in.

use meridian_testing::{Session, wait_until};

const SETTINGS: &str = env!("CARGO_BIN_EXE_meridian-settings");
const MARKS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons/apps");

// The near arch's left leg, the far arch's right leg and the page showing
// under the near arch, with the settings window in the top-left corner.
const NEAR: (i32, i32) = (561, 108);
const FAR: (i32, i32) = (627, 108);
const GAP: (i32, i32) = (578, 108);

fn near(pixel: [u8; 3], color: [u8; 3]) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= 6)
}

#[test]
#[expect(unsafe_code, reason = "the marks' place is set in the environment")]
fn the_mark_is_drawn_the_same_in_the_light_style_and_the_dark() {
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
    std::fs::copy(format!("{MARKS}/meridian.svg"), apps.join("meridian.svg")).unwrap();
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
    let shows = |gap: [u8; 3]| {
        let image = compositor.screenshot();
        near(image.pixel(NEAR.0, NEAR.1), [94, 100, 106])
            && near(image.pixel(FAR.0, FAR.1), [143, 147, 151])
            && near(image.pixel(GAP.0, GAP.1), gap)
    };
    wait_until("the arches on the light page", || shows([244, 248, 248]));
    (session.config())
        .update(|appearance: &mut meridian_config::groups::Appearance| {
            appearance.style = meridian_config::groups::Style::Dark;
        })
        .unwrap();
    wait_until("the same arches on the dark page", || shows([19, 24, 24]));
    std::fs::remove_dir_all(&installed).unwrap();
}
