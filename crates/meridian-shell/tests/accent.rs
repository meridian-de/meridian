//! The accent taken from the wallpaper.

use gio::prelude::*;
use meridian_config::groups::{Appearance, Wallpaper, WallpaperAccent};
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
}

#[test]
fn the_accent_is_taken_from_the_wallpaper() {
    let shell = Shell::start(
        Session::builder()
            .config(|appearance: &mut Appearance| appearance.accent_from_wallpaper = true),
    );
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
        .update::<Wallpaper>(|wallpaper| wallpaper.show(&green, &red))
        .expect("the wallpaper written");
    let named = |hex: &str| {
        meridian_accent::parse(hex)
            .map(|color| meridian_accent::NAMED[meridian_accent::nearest_named(color)].name)
    };
    wait_until("the wallpaper's accents", || {
        let taken = shell.session.config().get::<WallpaperAccent>();
        named(&taken.light) == Some("green") && named(&taken.dark) == Some("red")
    });
}
