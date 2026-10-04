//! The screenshot tool, opened by the Print key over a window painted in
//! one color, and the shots it saves to the pictures.

use std::{
    fs,
    path::{Path, PathBuf},
};

use gtk::{gdk, prelude::*};
use meridian_testing::{
    Client, Image, Service, Session, SessionBuilder, Window, WindowId, wait_until,
};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const GREEN: u32 = 0x00ff00;
const RED: u32 = 0xff0000;
const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="Play"><arg type="s" direction="in"/></method>
</interface></node>"#;

struct Shots {
    session: Session,
    window: Window,
    id: WindowId,
    _shell: Client,
}

impl Shots {
    fn start() -> Self {
        Self::start_with(Session::builder())
    }

    fn start_with(builder: SessionBuilder) -> Self {
        let session = builder.start();
        fs::write(
            session.directory().join("config/user-dirs.dirs"),
            format!(
                "XDG_PICTURES_DIR=\"{}\"\n",
                session.directory().join("pictures").display()
            ),
        )
        .expect("the user's folders");
        let shell = session.client(session.command(SHELL));
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        let window = Window::open(session.compositor(), "Green");
        window.paint(GREEN);
        let id = session.compositor().wait_window("Green").id;
        session.compositor().settle();
        Self {
            session,
            window,
            id,
            _shell: shell,
        }
    }

    fn screenshot(&self) -> Image {
        self.session.compositor().screenshot()
    }

    fn middle(&self) -> (i32, i32) {
        let window = self.session.compositor().window(self.id);
        (window.x + window.width / 2, window.y + window.height / 2)
    }

    fn open(&self) {
        let (x, y) = self.middle();
        self.session.compositor().tap("Print");
        wait_until("the tool over the display", || {
            let [red, green, blue] = self.screenshot().pixel(x, y);
            red < 20 && blue < 20 && (100..200).contains(&green)
        });
        self.session.compositor().settle();
    }

    fn choose(&self, index: usize) {
        let (x, y) = self.mode_button(index);
        self.session.compositor().click(x, y);
        self.session.compositor().settle();
    }

    fn mode_button(&self, index: usize) -> (i32, i32) {
        let image = self.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        let white = |x: i32, y: i32| image.pixel(x, y).iter().all(|&channel| channel > 240);
        // The labels are white on the dark bar, under the top bar dimmed
        // with the rest.
        let rows: Vec<i32> = (0..120)
            .filter(|&y| (width / 3..width * 2 / 3).any(|x| white(x, y)))
            .collect();
        let y = rows[rows.len() / 2];
        let lit = |x: i32| image.pixel(x, y).iter().map(|&c| u32::from(c)).sum::<u32>() > 450;
        let mut buttons: Vec<(i32, i32)> = Vec::new();
        for x in (0..width).filter(|&x| lit(x)) {
            match buttons.last_mut() {
                Some((_, end)) if x - *end < 12 => *end = x,
                _ => buttons.push((x, x)),
            }
        }
        assert!(buttons.len() >= 4, "the bar's buttons at {y}: {buttons:?}");
        let (start, end) = buttons[index];
        (i32::midpoint(start, end), y)
    }

    fn folder(&self) -> PathBuf {
        self.session.directory().join("pictures/Screenshots")
    }

    fn saved(&self) -> PathBuf {
        let folder = self.folder();
        let mut found = None;
        wait_until("a screenshot in the pictures", || {
            found = fs::read_dir(&folder).ok().and_then(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|path| path.extension().is_some_and(|end| end == "png"))
            });
            found.is_some()
        });
        found.expect("a screenshot")
    }
}

fn picture(path: &Path) -> (i32, i32, Vec<u8>) {
    let texture = gdk::Texture::from_filename(path).expect("a picture");
    let mut downloader = gdk::TextureDownloader::new(&texture);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = downloader.download_bytes();
    let (width, height) = (texture.width(), texture.height());
    let pixels = (0..height as usize)
        .flat_map(|row| bytes[row * stride..row * stride + width as usize * 4].to_vec())
        .collect();
    (width, height, pixels)
}

fn pixels_of(pixels: &[u8], color: u32) -> usize {
    let [_, red, green, blue] = color.to_be_bytes();
    pixels
        .chunks(4)
        .filter(|pixel| {
            pixel[0].abs_diff(red) < 40
                && pixel[1].abs_diff(green) < 40
                && pixel[2].abs_diff(blue) < 40
        })
        .count()
}

#[test]
fn the_bar_hangs_under_the_top_bar() {
    // The top bar's height, and the gap the cards opening from it leave.
    const TOP_BAR: i32 = 32;
    const GAP: i32 = 8;
    let shots = Shots::start();
    shots.open();
    let (_, y) = shots.mode_button(0);
    // Labels in the middle of buttons 32 tall, 6 in from the bar's edge.
    assert!(
        (TOP_BAR + GAP + 6..TOP_BAR + GAP + 6 + 32).contains(&y),
        "the labels at {y}"
    );
}

#[test]
fn the_tool_shows_the_display_as_it_was_when_it_opened() {
    let shots = Shots::start();
    shots.open();
    shots.window.paint(RED);
    shots.session.compositor().settle();
    let (x, y) = shots.middle();
    let [red, green, _] = shots.screenshot().pixel(x, y);
    assert!(
        red < 20 && green > 100,
        "the window shown red under the tool"
    );
    shots.session.compositor().tap("Escape");
    wait_until("the tool to close", || {
        shots.screenshot().pixel(x, y) == [255, 0, 0]
    });
}

#[test]
fn a_dragged_selection_is_saved() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    shots
        .session
        .compositor()
        .drag((x - 60, y - 40), (x + 60, y + 40));
    shots.session.compositor().tap("Return");
    let (width, height, pixels) = picture(&shots.saved());
    assert_eq!((width, height), (120, 80));
    assert_eq!(pixels_of(&pixels, GREEN), 120 * 80, "not dimmed, all green");
    assert_eq!(
        shots.screenshot().pixel(x, y),
        [0, 255, 0],
        "the tool closed"
    );
}

#[test]
fn a_window_is_saved_by_clicking_it() {
    let shots = Shots::start();
    shots.open();
    shots.choose(1);
    let (x, y) = shots.middle();
    shots.session.compositor().click(x, y);
    assert_alone_with_its_shadow(&shots);
}

fn assert_alone_with_its_shadow(shots: &Shots) {
    let window = shots.session.compositor().window(shots.id);
    let (width, height, pixels) = picture(&shots.saved());
    assert!(
        width > window.width && height > window.height,
        "{width}x{height} for a window {}x{}",
        window.width,
        window.height
    );
    assert!(pixels_of(&pixels, GREEN) >= (window.width * window.height - 4 * 16 * 16) as usize);
    assert_eq!(pixels[3], 0, "the top left corner clear");
    let shadowed = pixels
        .chunks(4)
        .filter(|pixel| pixel[..3] == [0, 0, 0] && (1..255).contains(&pixel[3]))
        .count();
    assert!(shadowed > 0, "no shadow");
}

#[test]
fn the_screen_is_saved_whole() {
    let shots = Shots::start();
    shots.open();
    shots.choose(2);
    let (x, y) = shots.middle();
    shots.session.compositor().click(x, y);
    let screen = shots.session.compositor().outputs()[0].clone();
    let (width, height, _) = picture(&shots.saved());
    assert_eq!((width, height), (screen.width, screen.height));
}

#[test]
fn control_print_saves_the_screen_without_the_tool() {
    let shots = Shots::start();
    shots.session.compositor().chord(&["Control_L", "Print"]);
    let screen = shots.session.compositor().outputs()[0].clone();
    let (width, height, _) = picture(&shots.saved());
    assert_eq!((width, height), (screen.width, screen.height));
}

#[test]
fn a_turned_screen_is_saved_the_right_way_round() {
    let shots = Shots::start();
    let mut randr = shots.session.command("wlr-randr");
    randr.args(["--output", "HEADLESS-1", "--transform", "90"]);
    let turned = shots.session.run(randr);
    assert!(turned.status.success(), "{turned:?}");
    shots.session.compositor().settle();
    let screen = shots.session.compositor().outputs()[0].clone();
    assert!(screen.height > screen.width, "{screen:?} not turned");
    let window = shots.session.compositor().window(shots.id);
    shots.session.compositor().chord(&["Control_L", "Print"]);
    let (width, height, pixels) = picture(&shots.saved());
    assert_eq!((width, height), (screen.width, screen.height));
    let at = |x: i32, y: i32| {
        let index = ((y - screen.y) * width + x - screen.x) as usize * 4;
        [pixels[index], pixels[index + 1], pixels[index + 2]]
    };
    let (x, y) = (window.x + window.width / 4, window.y + window.height / 4);
    assert_eq!(at(x, y), [0, 255, 0], "the window where it is");
    assert_ne!(at(x, window.y + window.height + 20), [0, 255, 0]);
}

#[test]
fn shots_taken_in_the_same_second_are_both_kept() {
    let shots = Shots::start();
    shots.session.compositor().chord(&["Control_L", "Print"]);
    shots.session.compositor().chord(&["Control_L", "Print"]);
    wait_until("two shots in the pictures", || {
        fs::read_dir(shots.folder()).is_ok_and(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|end| end == "png"))
                .count()
                == 2
        })
    });
}

#[test]
fn shots_are_smaller_when_asked() {
    // Without the first shot's banner in the second.
    let shots = Shots::start_with(Session::builder().setting(
        "org/gnome/desktop/notifications",
        "show-banners",
        "false",
    ));
    let size = |shots: &Shots| {
        shots.session.compositor().chord(&["Control_L", "Print"]);
        let saved = shots.saved();
        let size = fs::metadata(&saved).expect("the shot").len();
        fs::remove_file(saved).expect("the shot gone");
        size
    };
    let fast = size(&shots);
    let mut small = shots.session.command("gsettings");
    small.args([
        "set",
        "org.meridian.behaviour",
        "screenshot-compression",
        "small",
    ]);
    assert!(shots.session.run(small).status.success());
    let small = size(&shots);
    assert!(
        small < fast,
        "{small} bytes squeezed small, {fast} written fast"
    );
}

#[test]
fn a_shot_taken_is_heard() {
    let shots = Shots::start();
    let daemon = Service::builder("org.meridian.Daemon")
        .object("/org/meridian/Audio", AUDIO_XML, |_| Ok(None))
        .start(shots.session.session_bus().address());
    shots.session.compositor().chord(&["Control_L", "Print"]);
    wait_until("the shutter", || {
        daemon
            .calls_to("Play")
            .iter()
            .any(|call| call.parameters.get() == Some(("screen-capture".to_owned(),)))
    });
}

#[test]
fn shift_print_saves_the_window_in_use_without_the_tool() {
    let shots = Shots::start();
    shots.session.compositor().focus(shots.id);
    shots.session.compositor().settle();
    shots.session.compositor().chord(&["Shift_L", "Print"]);
    assert_alone_with_its_shadow(&shots);
}

#[test]
fn the_pointer_is_in_the_shots_once_asked_for() {
    let shots = Shots::start();
    let compositor = shots.session.compositor();
    let (x, y) = shots.middle();
    // Around the tip of the pointer, where it would show.
    let around = |pixels: &[u8], width: i32| {
        (y..y + 16)
            .flat_map(|row| (x..x + 8).map(move |column| (row * width + column) as usize * 4))
            .filter(|&at| pixels[at..at + 3] != [0, 255, 0])
            .count()
    };
    compositor.move_pointer(x, y);
    compositor.chord(&["Control_L", "Print"]);
    let saved = shots.saved();
    let (width, _, pixels) = picture(&saved);
    assert_eq!(around(&pixels, width), 0, "a pointer never asked for");
    fs::remove_file(saved).expect("the first shot gone");
    shots.open();
    shots.choose(3);
    wait_until("the pointer kept shown", || {
        let mut command = shots.session.command("gsettings");
        command.args(["get", "org.meridian.behaviour", "screenshot-pointer"]);
        command
            .output()
            .is_ok_and(|output| output.stdout.starts_with(b"true"))
    });
    compositor.tap("Escape");
    compositor.move_pointer(x, y);
    compositor.settle();
    compositor.chord(&["Control_L", "Print"]);
    let (width, _, pixels) = picture(&shots.saved());
    assert!(around(&pixels, width) > 10, "no pointer in the shot");
}

#[test]
fn a_shot_saved_is_on_the_clipboard_too() {
    let shots = Shots::start();
    shots.open();
    shots.choose(2);
    let (x, y) = shots.middle();
    shots.session.compositor().click(x, y);
    let saved = fs::read(shots.saved()).expect("the shot saved");
    wait_until("the shot on the clipboard", || {
        let mut paste = shots.session.command("wl-paste");
        paste.args(["--type", "image/png"]);
        paste.output().is_ok_and(|pasted| pasted.stdout == saved)
    });
}

#[test]
fn what_is_painted_on_a_shot_is_saved_over_it() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    shots
        .session
        .compositor()
        .drag((x - 100, y - 75), (x + 100, y + 75));
    shots.session.compositor().tap("Return");
    let saved = shots.saved();
    let (_, _, before) = picture(&saved);
    assert_eq!(pixels_of(&before, RED), 0);

    // The notification of it, the shot green on it at the top right above
    // the window, opens it to be painted on.
    let mut shown = None;
    wait_until("the notification of the shot", || {
        let image = shots.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        shown = (width - 450..width - 10)
            .flat_map(|x| (0..160).map(move |y| (x, y)))
            .find(|&(x, y)| image.pixel(x, y) == [0, 255, 0]);
        shown.is_some()
    });
    let (x, y) = shown.expect("the notification");
    shots.session.compositor().click(x + 4, y + 4);
    let editor = shots.session.compositor().wait_window("Screenshot");
    shots.session.compositor().settle();

    // Red is the pen's first color.
    let middle = editor.y + 47 + (editor.height - 47) / 2;
    shots.session.compositor().drag(
        (editor.x + editor.width / 2 - 60, middle),
        (editor.x + editor.width / 2 + 60, middle),
    );
    shots.session.compositor().chord(&["Control_L", "s"]);
    wait_until("the painted shot saved over it", || {
        let (_, _, after) = picture(&saved);
        pixels_of(&after, 0xe62d42) > 100
    });
}

#[test]
fn the_bar_is_glass_over_the_display_frozen() {
    let shots =
        Shots::start_with(Session::builder().setting("org/meridian/appearance", "glass", "true"));
    let width = i32::try_from(shots.screenshot().width).expect("a width");
    // The window's left edge under the middle of the bar.
    let edge = width / 2;
    shots.session.compositor().move_window(shots.id, edge, 0);
    shots.session.compositor().settle();
    shots.open();
    // In the bar, above its buttons.
    let y = 32 + 8 + 3;
    let image = shots.screenshot();
    let greener = |x: i32| {
        let [red, green, _] = image.pixel(x, y);
        i32::from(green) - i32::from(red)
    };
    let (near, far) = (greener(edge - 4), greener(edge - 60));
    assert!(
        near > far + 12,
        "the green is not blurred into the bar: {near} greener by it, {far} away"
    );
}

#[test]
fn a_window_chosen_is_outlined_round_as_it_is() {
    let shots = Shots::start();
    let window = shots.session.compositor().window(shots.id);
    let corner = (window.x + 1, window.y + 1);
    let before = shots.screenshot().pixel(corner.0, corner.1);
    shots.open();
    shots.choose(1);
    let (x, y) = shots.middle();
    shots.session.compositor().move_pointer(x, y);
    shots.session.compositor().settle();
    let after = shots.screenshot().pixel(corner.0, corner.1);
    let sum = |pixel: [u8; 3]| pixel.iter().map(|&channel| u32::from(channel)).sum::<u32>();
    assert!(
        sum(after) + 60 < sum(before),
        "the corner left out of the window is not dimmed: {before:?} then {after:?}"
    );
}
