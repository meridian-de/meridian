//! The accent taken from the wallpaper.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use gio::prelude::*;
use meridian_testing::{Client, Session, SessionBuilder, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");

struct Shell {
    session: Session,
    _shell: Client,
}

impl Shell {
    fn start(builder: SessionBuilder) -> Self {
        let session = builder.start();
        let shell = session.client(session.command(SHELL));
        Self {
            session,
            _shell: shell,
        }
    }

    fn get(&self, schema: &str, key: &str) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", schema, key]);
        let output = command.output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn set(&self, schema: &str, key: &str, value: &str) {
        let mut command = self.session.command("gsettings");
        command.args(["set", schema, key, value]);
        assert!(command.status().unwrap().success());
    }

    #[track_caller]
    fn wait_value(&self, schema: &str, key: &str, value: &str) {
        wait_until(&format!("{schema} {key} to be {value}"), || {
            self.get(schema, key) == value
        });
    }
}

#[test]
fn the_accent_is_taken_from_the_wallpaper() {
    let shell = Shell::start(Session::builder().setting(
        "org/meridian/appearance",
        "accent-from-wallpaper",
        "true",
    ));
    let picture = |name: &str, rgb: [u8; 3]| {
        let path = shell.session.directory().join(name);
        let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), 96, 32);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgb.repeat(96 * 32)).unwrap();
        writer.finish().unwrap();
        gio::File::for_path(&path).uri().to_string()
    };
    let (green, red) = (
        picture("green.png", [40, 160, 50]),
        picture("red.png", [200, 40, 40]),
    );
    (shell.session.config())
        .update::<meridian_config::groups::Wallpaper>(|wallpaper| wallpaper.show(&green, &red))
        .expect("the wallpaper written");
    let named = |hex: &str| {
        let color = meridian_accent::parse(hex).unwrap();
        meridian_accent::NAMED[meridian_accent::nearest_named(color)].name
    };
    wait_until("the wallpaper's accents", || {
        let held = shell.get("org.meridian.appearance", "wallpaper-accent");
        let held: Vec<&str> = held
            .trim_matches(['(', ')'])
            .split(", ")
            .map(|hex| hex.trim_matches('\''))
            .collect();
        held.len() == 2
            && held.iter().all(|hex| hex.len() == 7)
            && named(held[0]) == "green"
            && named(held[1]) == "red"
    });
    shell.wait_value("org.gnome.desktop.interface", "accent-color", "'green'");
    shell.set("org.gnome.desktop.interface", "color-scheme", "prefer-dark");
    shell.wait_value("org.gnome.desktop.interface", "accent-color", "'red'");
}
