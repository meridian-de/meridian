//! The names and icons of apps, kept as their windows open.

use meridian_testing::{Session, Window, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");

#[test]
fn an_app_s_name_and_icon_are_kept_as_its_window_opens() {
    let session = Session::builder().start();
    let icon = session.directory().join("notes.png");
    meridian_testing::Image {
        width: 16,
        height: 16,
        pixels: [0x20, 0x80, 0xE0, 0xFF].repeat(16 * 16),
    }
    .write_png(&icon)
    .unwrap();
    let applications = session.directory().join("data/applications");
    std::fs::create_dir_all(&applications).unwrap();
    std::fs::write(
        applications.join("org.example.Notes.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Notes\nExec=true\nIcon={}\n",
            icon.display()
        ),
    )
    .unwrap();
    let _shell = session.client(session.command(SHELL));
    let _window = Window::open(session.compositor(), "org.example.Notes");
    let kept = session.directory().join("cache/meridian/apps");
    wait_until("the app kept", || {
        std::fs::read_to_string(kept.join("org.example.Notes.ini"))
            .is_ok_and(|keyfile| keyfile.contains("Name=Notes"))
    });
    assert_eq!(
        std::fs::read(kept.join("org.example.Notes.png")).unwrap(),
        std::fs::read(&icon).unwrap()
    );
}
