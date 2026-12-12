//! The screenshot tool, opened by the Print key over a window painted in
//! one color, the shots it saves to the pictures, and the recordings it
//! has a stand-in recorder make.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use meridian_config::groups;
use meridian_testing::{
    Client, Image, Reply, Service, Session, SessionBuilder, Window, WindowId, wait_until,
};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const GREEN: u32 = 0x00ff00;
const RED: u32 = 0xff0000;
const PEN: u32 = 0xe62d42;
/// The buttons for a shot or a recording, before the kinds of either.
const KINDS: usize = 2;
const STAND_IN_RECORDER: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$(dirname "$0")/../recorder-arguments"
for last; do :; done
printf 'recorded' > "$last"
cat > /dev/null
"#;
const FILE_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.FileManager1">
  <method name="ShowItems">
    <arg type="as" direction="in"/><arg type="s" direction="in"/>
  </method>
</interface></node>"#;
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
        Self::start_with_state(builder, None)
    }

    fn start_with_state(builder: SessionBuilder, screenshot_state: Option<&str>) -> Self {
        // A bar along the whole top edge, which where these tests look is
        // measured from.
        let session = builder
            .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Scheme)
            .dark()
            .start();
        if let Some(json) = screenshot_state {
            let state_path = session.directory().join("state/meridian/screenshot.json");
            fs::create_dir_all(state_path.parent().expect("state dir")).expect("state dir");
            fs::write(&state_path, json).expect("seed screenshot state");
        }
        fs::write(
            session.directory().join("config/user-dirs.dirs"),
            format!(
                "XDG_PICTURES_DIR=\"{}\"\nXDG_VIDEOS_DIR=\"{}\"\n",
                session.directory().join("pictures").display(),
                session.directory().join("videos").display()
            ),
        )
        .expect("the user's folders");
        let recorder = session.directory().join("bin/meridian-recorder");
        fs::write(&recorder, STAND_IN_RECORDER).expect("a stand-in recorder");
        fs::set_permissions(&recorder, fs::Permissions::from_mode(0o755))
            .expect("the stand-in recorder runs");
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
        self.open_dimming(self.middle());
    }

    fn open_dimming(&self, (x, y): (i32, i32)) {
        self.session.compositor().tap("Print");
        wait_until("the tool over the display", || {
            let [red, green, blue] = self.screenshot().pixel(x, y);
            red < 20 && blue < 20 && (100..200).contains(&green)
        });
        self.session.compositor().settle();
    }

    fn choose(&self, index: usize) {
        let (x, y) = self.mode_button(index + KINDS);
        self.session.compositor().click(x, y);
        self.session.compositor().settle();
    }

    fn mode_button(&self, index: usize) -> (i32, i32) {
        let image = self.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        let white = |x: i32, y: i32| image.pixel(x, y).iter().all(|&channel| channel > 230);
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
    decoded(&fs::read(path).expect("a picture")).expect("a PNG")
}

fn decoded(png: &[u8]) -> Option<(i32, i32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut bytes = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut bytes).ok()?;
    assert_eq!(frame.color_type, png::ColorType::Rgba, "a shot in RGBA");
    bytes.truncate(frame.buffer_size());
    Some((
        i32::try_from(frame.width).ok()?,
        i32::try_from(frame.height).ok()?,
        bytes,
    ))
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
fn a_window_clicked_is_saved_on_return() {
    let shots = Shots::start();
    shots.open();
    shots.choose(1);
    let (x, y) = shots.middle();
    shots.session.compositor().click(x, y);
    shots.session.compositor().tap("Return");
    assert_alone_with_its_shadow(&shots);
}

#[test]
fn what_is_painted_on_a_window_is_in_its_shot() {
    let shots = Shots::start();
    shots.open();
    shots.choose(1);
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.click(x, y);
    compositor.tap("p");
    compositor.drag((x - 40, y), (x + 40, y));
    compositor.tap("Return");
    assert_alone_with_its_shadow(&shots);
    let (_, _, pixels) = picture(&shots.saved());
    assert!(pixels_of(&pixels, PEN) > 100, "nothing painted");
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
    shots.session.compositor().tap("Return");
    let screen = shots.session.compositor().outputs()[0].clone();
    let saved = shots.saved();
    let (width, height, _) = picture(&saved);
    assert_eq!((width, height), (screen.width, screen.height));
    let mode = fs::metadata(&saved).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "the shot is open to others");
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
    let shots = Shots::start_with(
        Session::builder()
            .config(|toggles: &mut meridian_config::groups::Toggles| toggles.do_not_disturb = true),
    );
    let size = |shots: &Shots| {
        shots.session.compositor().chord(&["Control_L", "Print"]);
        let saved = shots.saved();
        let size = fs::metadata(&saved).expect("the shot").len();
        fs::remove_file(saved).expect("the shot gone");
        size
    };
    let fast = size(&shots);
    (shots.session.config())
        .update(|screenshots: &mut groups::Screenshots| {
            screenshots.compression = groups::Compression::Small;
        })
        .expect("the screenshots' settings written");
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
        .object("/org/meridian/Audio", AUDIO_XML, |_| Ok(Reply::empty()))
        .start(shots.session.session_bus().address());
    shots.session.compositor().chord(&["Control_L", "Print"]);
    wait_until("the shutter", || {
        daemon
            .calls_to("Play")
            .iter()
            .any(|call| call.try_args::<String>().ok().as_deref() == Some("screen-capture"))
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
        shots.session.config().get::<groups::Screenshots>().pointer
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
    shots.session.compositor().tap("Return");
    let saved = fs::read(shots.saved()).expect("the shot saved");
    wait_until("the shot on the clipboard", || {
        let mut paste = shots.session.command("wl-paste");
        paste.args(["--type", "image/png"]);
        paste.output().is_ok_and(|pasted| pasted.stdout == saved)
    });
}

#[test]
fn what_is_painted_on_a_selection_is_in_its_shot() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 100, y - 75), (x + 100, y + 75));
    compositor.tap("p");
    compositor.drag((x - 60, y), (x + 60, y));
    compositor.tap("Return");
    let (width, height, pixels) = picture(&shots.saved());
    assert_eq!((width, height), (200, 150));
    assert!(pixels_of(&pixels, PEN) > 100, "nothing painted");
}

#[test]
fn undone_marks_are_left_out_and_redone_ones_back() {
    for (keys, painted) in [
        (&[&["Control_L", "z"][..]][..], false),
        (
            &[&["Control_L", "z"][..], &["Control_L", "y"][..]][..],
            true,
        ),
    ] {
        let shots = Shots::start();
        shots.open();
        let (x, y) = shots.middle();
        let compositor = shots.session.compositor();
        compositor.drag((x - 100, y - 75), (x + 100, y + 75));
        compositor.tap("p");
        compositor.drag((x - 60, y), (x + 60, y));
        for chord in keys {
            compositor.chord(chord);
        }
        compositor.tap("Return");
        let (_, _, pixels) = picture(&shots.saved());
        assert_eq!(pixels_of(&pixels, PEN) > 100, painted, "after {keys:?}");
    }
}

#[test]
fn a_numbered_step_is_a_circle_in_the_colour() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 100, y - 75), (x + 100, y + 75));
    compositor.tap("n");
    compositor.click(x, y);
    compositor.tap("Return");
    let (_, _, pixels) = picture(&shots.saved());
    // A circle 28 across, less the number in it.
    let circle = pixels_of(&pixels, PEN);
    assert!(
        (300..620).contains(&circle),
        "{circle} pixels of the circle"
    );
}

#[test]
fn a_part_hidden_is_in_blocks_of_five() {
    let shots = Shots::start();
    let window = shots.session.compositor().window(shots.id);
    // Red over the window's left half, green the rest.
    shots
        .window
        .paint_area((0, 0, window.width / 2, window.height), RED);
    shots.session.compositor().settle();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 50, y - 40), (x + 50, y + 40));
    compositor.tap("r");
    // Over the edge between red and green at 50 in the shot, which falls
    // in the block from 48 to 53, the part starting at 18.
    compositor.drag((x - 32, y - 23), (x + 32, y + 23));
    compositor.tap("Return");
    let (width, _, pixels) = picture(&shots.saved());
    let at = |column: i32, row: i32| {
        let index = (row * width + column) as usize * 4;
        [pixels[index], pixels[index + 1], pixels[index + 2]]
    };
    let (red, green) = ([255, 0, 0], [0, 255, 0]);
    assert_eq!(at(50, 5), green, "the edge moved outside the part");
    let block: Vec<[u8; 3]> = (48..53).map(|column| at(column, 40)).collect();
    assert!(
        block
            .iter()
            .all(|pixel| *pixel == block[0] && *pixel != red && *pixel != green),
        "not one block over the edge: {block:?}"
    );
    assert_eq!(at(47, 40), red, "the block before is not red");
    assert_eq!(at(53, 40), green, "the block after is not green");
}

#[test]
fn the_paint_bar_keeps_off_the_dock() {
    const BAR: [u8; 3] = [0x29, 0x31, 0x31];
    let shots = Shots::start();
    shots.open();
    let compositor = shots.session.compositor();
    let screen = compositor.outputs()[0].clone();
    // Down to just above the dock, which leaves no room for the bar under
    // it.
    let (left, top, bottom) = (screen.width / 2 - 150, 300, screen.height - 100);
    compositor.drag((left, top), (left + 300, bottom));
    compositor.settle();
    let image = shots.screenshot();
    let middle = screen.width / 2;
    let bar_at = |from: i32, to: i32| (from..to).any(|y| image.pixel(middle, y) == BAR);
    assert!(!bar_at(bottom, screen.height), "the bar over the dock");
    assert!(bar_at(top - 80, top), "no bar over the selection");
}

#[test]
fn escape_puts_the_brush_down_before_it_closes() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 100, y - 75), (x + 100, y + 75));
    compositor.tap("p");
    compositor.tap("Escape");
    compositor.settle();
    assert_ne!(shots.screenshot().pixel(x, y - 100), [0, 255, 0], "closed");
    // With no brush, a drag in it moves it.
    compositor.drag((x, y), (x + 30, y));
    compositor.tap("Escape");
    wait_until("the tool to close", || {
        shots.screenshot().pixel(x, y) == [0, 255, 0]
    });
}

#[test]
fn a_selection_is_resized_by_its_corner_and_moved() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    // Over the window's top left corner, half on it.
    let window = compositor.window(shots.id);
    let (left, top) = (window.x - 60, window.y - 40);
    compositor.drag((left, top), (left + 120, top + 80));
    compositor.drag((left + 120, top + 80), (left + 160, top + 100));
    compositor.drag((left + 80, top + 50), (x - 80, y - 50));
    compositor.tap("Return");
    let (width, height, pixels) = picture(&shots.saved());
    assert_eq!((width, height), (160, 100));
    assert_eq!(
        pixels_of(&pixels, GREEN),
        160 * 100,
        "moved onto the window"
    );
}

#[test]
fn the_last_selection_and_kind_come_back() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 70, y - 30), (x + 70, y + 30));
    compositor.tap("Return");
    let first = shots.saved();
    assert_eq!(picture(&first).0, 140);
    fs::remove_file(first).expect("the first shot gone");
    // Beside the selection, on the window.
    shots.open_dimming((x - 130, y));
    compositor.tap("Return");
    let (width, height, _) = picture(&shots.saved());
    assert_eq!((width, height), (140, 60));

    shots.open_dimming((x - 130, y));
    shots.choose(2);
    compositor.tap("Escape");
    // The display under the pointer is not dimmed, as it would be taken.
    wait_until("the tool closed", || {
        shots.screenshot().pixel(x, y) == [0, 255, 0]
    });
    compositor.tap("Print");
    // Under the top bar, whose clock is white too, and left of the
    // notifications of the shots taken.
    wait_until("the tool's bar", || {
        let image = shots.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        (40..120).any(|row| {
            (width / 3..width / 2).any(|column| {
                image
                    .pixel(column, row)
                    .iter()
                    .all(|&channel| channel > 230)
            })
        })
    });
    compositor.settle();
    compositor.click(x, y);
    compositor.tap("Return");
    let screen = compositor.outputs()[0].clone();
    wait_until("the screen saved whole", || {
        fs::read_dir(shots.folder()).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                fs::read(entry.path())
                    .ok()
                    .and_then(|png| decoded(&png))
                    .is_some_and(|(width, height, _)| {
                        (width, height) == (screen.width, screen.height)
                    })
            })
        })
    });
}

#[test]
fn control_c_copies_without_saving() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 40, y - 30), (x + 40, y + 30));
    compositor.chord(&["Control_L", "c"]);
    wait_until("the shot on the clipboard", || {
        let mut paste = shots.session.command("wl-paste");
        paste.args(["--type", "image/png"]);
        paste.output().is_ok_and(|pasted| {
            pasted.status.success()
                && decoded(&pasted.stdout)
                    .is_some_and(|(width, height, _)| (width, height) == (80, 60))
        })
    });
    compositor.settle();
    let saved = fs::read_dir(shots.folder()).map_or(0, Iterator::count);
    assert_eq!(saved, 0, "a shot only copied was saved");
}

#[test]
fn control_s_saves_without_copying() {
    let shots = Shots::start();
    shots.open();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 40, y - 30), (x + 40, y + 30));
    compositor.chord(&["Control_L", "s"]);
    let (width, height, _) = picture(&shots.saved());
    assert_eq!((width, height), (80, 60));
    let mut paste = shots.session.command("wl-paste");
    paste.args(["--list-types"]);
    let types = paste.output().expect("wl-paste runs");
    assert!(
        !String::from_utf8_lossy(&types.stdout).contains("image/png"),
        "a shot only saved was copied"
    );
}

#[test]
fn every_display_is_frozen() {
    let shots = Shots::start_with(Session::builder().outputs(2));
    let compositor = shots.session.compositor();
    let outputs = compositor.outputs();
    let before: Vec<[u8; 3]> = outputs
        .iter()
        .map(|output| {
            compositor
                .screenshot_of(&output.name)
                .pixel(output.width / 2, output.height - 5)
        })
        .collect();
    shots.open();
    for (output, before) in outputs.iter().zip(before) {
        let after = compositor
            .screenshot_of(&output.name)
            .pixel(output.width / 2, output.height - 5);
        let sum = |pixel: [u8; 3]| pixel.iter().map(|&channel| u32::from(channel)).sum::<u32>();
        assert!(
            sum(after) + 60 < sum(before),
            "{} not dimmed: {before:?} then {after:?}",
            output.name
        );
    }
}

#[test]
fn the_notification_shows_the_shot_in_its_folder() {
    let shots = Shots::start();
    let files = Service::builder("org.freedesktop.FileManager1")
        .object("/org/freedesktop/FileManager1", FILE_MANAGER_XML, |_| {
            Ok(Reply::empty())
        })
        .start(shots.session.session_bus().address());
    shots.session.compositor().chord(&["Control_L", "Print"]);
    let saved = shots.saved();
    // The shot, green, in the notification at the top right, and Show in
    // Files under the text beside it.
    let mut shown = None;
    wait_until("the notification of the shot", || {
        let image = shots.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        shown = (0..160)
            .flat_map(|y| (width - 450..width - 10).map(move |x| (x, y)))
            .find(|&(x, y)| image.pixel(x, y) == [0, 255, 0]);
        shown.is_some()
    });
    let (x, y) = shown.expect("the notification");
    shots.session.compositor().click(x + 99, y + 74);
    let uri = meridian_desktop::exec::uri_of_path(&saved);
    wait_until("the shot shown in its folder", || {
        files.calls_to("ShowItems").iter().any(|call| {
            call.try_args::<(Vec<String>, String)>()
                .is_ok_and(|(uris, _)| uris == [uri.clone()])
        })
    });
}

#[test]
fn the_bar_is_glass_over_the_display_frozen() {
    let shots = Shots::start_with(Session::builder().glass());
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

fn hovered_window_shot(
    corners: groups::Corners,
    simple_corners: bool,
    fullscreen: bool,
) -> (Image, i32, i32) {
    let shots = Shots::start_with(Session::builder().config::<groups::Appearance>(move |a| {
        a.corners = corners;
        a.simple_corners = simple_corners;
    }));
    let compositor = shots.session.compositor();
    if fullscreen {
        compositor.fullscreen(shots.id, true);
        compositor.settle();
    }
    let window = compositor.window(shots.id);
    shots.open();
    shots.choose(1);
    let (mx, my) = (window.x + window.width / 2, window.y + window.height / 2);
    compositor.move_pointer(mx, my);
    compositor.settle();
    (shots.screenshot(), window.x, window.y)
}

#[test]
fn window_selection_corners_match_configured_level_and_shape() {
    let is_bright_green = |[r, g, b]: [u8; 3]| r < 20 && b < 20 && g > 220;
    let is_white = |[r, g, b]: [u8; 3]| r > 200 && g > 200 && b > 200;

    // Largest (30 px) with continuous vs simple corners:
    // (12, 12) lies inside r=30 for both shapes, while double-scaled r=60 dims it.
    let (cont, cx, cy) = hovered_window_shot(groups::Corners::Largest, false, false);
    assert!(
        is_bright_green(cont.pixel(cx + 12, cy + 12)),
        "Largest continuous highlight must not double-scale radius over window corner: {:?}",
        cont.pixel(cx + 12, cy + 12)
    );
    let (simp, sx, sy) = hovered_window_shot(groups::Corners::Largest, true, false);
    assert!(
        is_bright_green(simp.pixel(sx + 12, sy + 12)),
        "Largest simple highlight must not double-scale radius over window corner: {:?}",
        simp.pixel(sx + 12, sy + 12)
    );

    // At (25, 0) along the top edge for r=30: simple circular arc (span 30) is already
    // inside the white outline, whereas continuous superellipse (span 42) is still outside.
    let simp_edge = simp.pixel(sx + 25, sy);
    let cont_edge = cont.pixel(cx + 25, cy);
    let sum = |[r, g, b]: [u8; 3]| u32::from(r) + u32::from(g) + u32::from(b);
    assert!(
        sum(simp_edge) > sum(cont_edge) + 120,
        "simple arc must reach (25, 0) while continuous eases in: simple={simp_edge:?}, continuous={cont_edge:?}"
    );

    // Small (9 px, simple): (2, 2) lies outside r=9 (hypot(7,7)=9.9 > 9), while
    // double-scaled r=5.4 places it inside the white outline.
    let (small, smx, smy) = hovered_window_shot(groups::Corners::Small, true, false);
    assert!(
        !is_white(small.pixel(smx + 2, smy + 2)) && !is_bright_green(small.pixel(smx + 2, smy + 2)),
        "Small highlight corner at (2, 2) must stay outside r=9: {:?}",
        small.pixel(smx + 2, smy + 2)
    );

    // Square corners (Corners::None) and fullscreen windows (even under Largest) have r=0:
    // (1, 1) sits directly on the 2 px white outline.
    let (none, nx, ny) = hovered_window_shot(groups::Corners::None, false, false);
    assert!(
        is_white(none.pixel(nx + 1, ny + 1)),
        "Corners::None highlight must keep square corner at (1, 1): {:?}",
        none.pixel(nx + 1, ny + 1)
    );
    let (full, fx, fy) = hovered_window_shot(groups::Corners::Largest, false, true);
    assert!(
        is_white(full.pixel(fx + 1, fy + 1)),
        "fullscreen window highlight must keep square corner at (1, 1): {:?}",
        full.pixel(fx + 1, fy + 1)
    );
}

impl Shots {
    fn choose_video(&self) {
        let (x, y) = self.mode_button(1);
        self.session.compositor().click(x, y);
        self.session.compositor().settle();
    }

    fn recorder_arguments(&self) -> Vec<String> {
        let path = self.session.directory().join("recorder-arguments");
        let mut arguments = String::new();
        wait_until("the recorder started", || {
            arguments = fs::read_to_string(&path).unwrap_or_default();
            !arguments.is_empty()
        });
        let mut arguments: Vec<String> = arguments.lines().map(str::to_owned).collect();
        let part = arguments.pop().expect("the file");
        assert!(
            Path::new(&part)
                .extension()
                .is_some_and(|end| end == "part"),
            "{part}"
        );
        arguments
    }

    fn pill_columns(&self) -> Vec<i32> {
        let image = self.screenshot();
        let middle = i32::try_from(image.width).expect("a width") / 2;
        (middle..middle + 160)
            .filter(|&x| {
                let [r, g, b] = image.pixel(x, 16);
                r > 0xB0 && g > 0x70 && g < r && b < 0x40
            })
            .collect()
    }

    fn recorded(&self) -> PathBuf {
        let folder = self.session.directory().join("videos/Screencasts");
        let mut found = None;
        wait_until("a recording in the videos", || {
            found = fs::read_dir(&folder).ok().and_then(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|path| path.extension().is_some_and(|end| end == "mp4"))
            });
            found.is_some()
        });
        let found = found.expect("a recording");
        let name = found.file_name().expect("a name").to_string_lossy();
        assert!(name.starts_with("Recording from "), "{name}");
        assert_eq!(fs::read(&found).expect("the recording"), b"recorded");
        found
    }
}

#[test]
fn control_shift_print_records_the_screen_until_pressed_again() {
    let shots = Shots::start_with(
        Session::builder()
            .config::<groups::Screenshots>(|screenshots| screenshots.recording_microphone = true),
    );
    let compositor = shots.session.compositor();
    assert_eq!(shots.pill_columns(), [] as [i32; 0]);
    compositor.chord(&["Control_L", "Shift_L", "Print"]);
    assert_eq!(
        shots.recorder_arguments(),
        [
            "--output",
            "HEADLESS-1",
            "--quality",
            "standard",
            "--microphone"
        ]
    );
    wait_until("the stop beside the clock", || {
        !shots.pill_columns().is_empty()
    });
    compositor.chord(&["Control_L", "Shift_L", "Print"]);
    let recorded = shots.recorded();
    wait_until("nothing beside the clock", || {
        shots.pill_columns().is_empty()
    });
    let uri = meridian_desktop::exec::uri_of_path(&recorded);
    wait_until("the recording on the clipboard", || {
        let mut paste = shots.session.command("wl-paste");
        paste.args(["--type", "text/uri-list"]);
        paste
            .output()
            .is_ok_and(|pasted| String::from_utf8_lossy(&pasted.stdout).trim() == uri.as_str())
    });
}

#[test]
fn a_selection_is_recorded_in_its_pixels_until_stopped_beside_the_clock() {
    let shots = Shots::start();
    let files = Service::builder("org.freedesktop.FileManager1")
        .object("/org/freedesktop/FileManager1", FILE_MANAGER_XML, |_| {
            Ok(Reply::empty())
        })
        .start(shots.session.session_bus().address());
    shots.open();
    shots.choose_video();
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.drag((x - 60, y - 40), (x + 60, y + 40));
    compositor.tap("Return");
    let area = format!("{},{},120x80", x - 60, y - 40);
    assert_eq!(
        shots.recorder_arguments(),
        [
            "--output",
            "HEADLESS-1",
            "--area",
            &area,
            "--quality",
            "standard"
        ]
    );
    // Once the pill has opened out to its width.
    let mut columns = Vec::new();
    wait_until("the stop beside the clock", || {
        let before = columns.len();
        columns = shots.pill_columns();
        !columns.is_empty() && columns.len() == before
    });
    compositor.click(columns[columns.len() / 2], 16);
    let recorded = shots.recorded();
    // The selection, green, in the notification at the top right, and Show
    // in Files under the text beside it.
    let mut shown = None;
    wait_until("the notification of the recording", || {
        let image = shots.screenshot();
        let width = i32::try_from(image.width).expect("a width");
        shown = (0..160)
            .flat_map(|y| (width - 450..width - 10).map(move |x| (x, y)))
            .find(|&(x, y)| image.pixel(x, y) == [0, 255, 0]);
        shown.is_some()
    });
    let (x, y) = shown.expect("the notification");
    compositor.click(x + 99, y + 74);
    let uri = meridian_desktop::exec::uri_of_path(&recorded);
    wait_until("the recording shown in its folder", || {
        files.calls_to("ShowItems").iter().any(|call| {
            call.try_args::<(Vec<String>, String)>()
                .is_ok_and(|(uris, _)| uris == [uri.clone()])
        })
    });
}

#[test]
fn the_record_applet_opens_the_tool_to_record_and_stops_the_recording() {
    let shots = Shots::start_with(Session::builder().config::<groups::Panel>(|panel| {
        panel.layouts = groups::Panel::laid_out(&[
            ("center", "clock"),
            ("center", "privacy"),
            ("end", "record"),
        ]);
    }));
    let compositor = shots.session.compositor();
    let width = compositor.outputs()[0].width;
    let applet = (width - 100..width)
        .rev()
        .find(|&x| {
            shots
                .screenshot()
                .pixel(x, 16)
                .iter()
                .all(|&channel| channel > 200)
        })
        .expect("the applet")
        - 4;
    compositor.click(applet, 16);
    let (x, y) = shots.middle();
    wait_until("the tool over the display", || {
        let [red, green, blue] = shots.screenshot().pixel(x, y);
        red < 20 && blue < 20 && (100..200).contains(&green)
    });
    compositor.settle();
    // Dragging and pressing Return inside the applet-opened tool starts recording
    // without persisting Video mode into screenshot.json.
    compositor.drag((x - 40, y - 30), (x + 40, y + 30));
    compositor.tap("Return");
    shots.recorder_arguments();
    let dot = || {
        let image = shots.screenshot();
        (width - 100..width).find(|&x| {
            let [red, green, blue] = image.pixel(x, 16);
            red > 0xA0
                && u16::from(red) > u16::from(green) + 80
                && u16::from(red) > u16::from(blue) + 80
        })
    };
    wait_until("the applet recording", || dot().is_some());
    compositor.settle();
    assert!(
        shots.pill_columns().is_empty(),
        "a stop beside the clock too"
    );
    compositor.click(dot().expect("the applet") + 2, 16);
    shots.recorded();
    wait_until("the applet no longer recording", || dot().is_none());
    let left = shots
        .session
        .directory()
        .join("state/meridian/screenshot.json");
    if let Ok(saved_state) = fs::read_to_string(left) {
        assert!(!saved_state.contains("\"video\":true"), "{saved_state}");
    }
}

#[test]
fn a_recording_shows_on_a_bar_short_of_room() {
    let width = 400;
    let shots = Shots::start_with(Session::builder().size(width, 640).config::<groups::Panel>(
        |panel| {
            panel.layouts = groups::Panel::laid_out(&[
                ("start", "search"),
                ("start", "clock"),
                ("start", "clock#2"),
                ("start", "clock#3"),
                ("start", "record"),
                ("end", "control-center"),
            ]);
        },
    ));
    let compositor = shots.session.compositor();
    compositor.chord(&["Control_L", "Shift_L", "Print"]);
    shots.recorder_arguments();
    wait_until("the recording on the bar", || {
        let image = shots.screenshot();
        (0..width).any(|x| {
            let [red, green, blue] = image.pixel(x, 16);
            red > 0xA0
                && u16::from(red) > u16::from(green) + 80
                && u16::from(red) > u16::from(blue) + 80
        })
    });
}

#[test]
fn a_window_is_recorded_by_its_identifier_with_what_is_heard() {
    let shots = Shots::start();
    shots.open();
    shots.choose_video();
    // System Sound, after Selection, Window and Screen.
    shots.choose(3);
    shots.choose(1);
    let (x, y) = shots.middle();
    let compositor = shots.session.compositor();
    compositor.click(x, y);
    compositor.tap("Return");
    let arguments = shots.recorder_arguments();
    assert_eq!(arguments[0], "--window");
    assert!(!arguments[1].is_empty() && !arguments[1].starts_with('-'));
    assert_eq!(arguments[2..], ["--quality", "standard", "--system-sound"]);
    compositor.chord(&["Control_L", "Shift_L", "Print"]);
    shots.recorded();
}

#[test]
fn print_always_opens_in_screenshot_mode_even_after_recording() {
    let shots = Shots::start();
    let compositor = shots.session.compositor();
    let (x, y) = shots.middle();

    // Switch to Video mode + Window area, close, then reopen via Print:
    // Print must start in Photo mode while still remembering Window area mode.
    shots.open();
    shots.choose_video();
    shots.choose(1);
    compositor.tap("Escape");
    compositor.settle();

    let state_path = shots
        .session
        .directory()
        .join("state/meridian/screenshot.json");
    let state = fs::read_to_string(&state_path).expect("screenshot state file");
    assert!(
        !state.contains("\"video\":true"),
        "video mode must not be persisted: {state}"
    );
    assert!(
        state.contains("\"mode\":\"window\""),
        "area mode must still be persisted: {state}"
    );

    shots.open();
    compositor.click(x, y);
    compositor.settle();
    compositor.tap("Return");
    let saved = shots.saved();
    assert!(
        saved.exists(),
        "Print must capture a PNG screenshot, not video"
    );
    assert!(
        !shots
            .session
            .directory()
            .join("recorder-arguments")
            .exists(),
        "Print must not start meridian-recorder after a prior Video session"
    );
    drop(shots);

    // A legacy screenshot.json carrying "video":true must still restore mode
    // and open Print in Photo mode.
    let legacy = Shots::start_with_state(
        Session::builder(),
        Some(r#"{"video":true,"mode":"window","selections":{}}"#),
    );
    let legacy_compositor = legacy.session.compositor();
    let (lx, ly) = legacy.middle();
    legacy.open();
    legacy_compositor.click(lx, ly);
    legacy_compositor.settle();
    legacy_compositor.tap("Return");
    assert!(legacy.saved().exists());
    assert!(
        !legacy
            .session
            .directory()
            .join("recorder-arguments")
            .exists(),
        "legacy video:true state must not open Print in Video mode"
    );
}
