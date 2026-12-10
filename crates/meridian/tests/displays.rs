//! `meridian output` against a headless compositor with two displays,
//! and against a stand-in for one with modes of its own.

#[path = "monitors/mod.rs"]
mod monitors;

use std::process::Output;

use meridian_config::groups::{self, DisplayIdentity, KeptDisplay};
use meridian_testing::{Session, wait_until};

use self::monitors::MonitorServer;

const MERIDIAN: &str = env!("CARGO_BIN_EXE_meridian");
const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;

fn layouts(session: &Session) -> Vec<Vec<KeptDisplay>> {
    session.config().get::<groups::Displays>().layouts
}

fn kept(
    [connector, make, model, serial]: [&str; 4],
    (width, height, refresh): (i32, i32, i32),
    (x, y): (i32, i32),
    scale: f64,
) -> KeptDisplay {
    KeptDisplay {
        identity: DisplayIdentity {
            connector: connector.to_owned(),
            make: make.to_owned(),
            model: model.to_owned(),
            serial: serial.to_owned(),
        },
        enabled: true,
        width,
        height,
        refresh,
        x,
        y,
        transform: 0,
        scale,
        primary: false,
        variable_refresh_rate: false,
        hdr: false,
    }
}

#[track_caller]
fn printed(output: &Output) -> String {
    assert!(
        output.status.success(),
        "the displays command failed: {output:?}"
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[track_caller]
fn failure(output: &Output) -> (i32, String) {
    (
        output.status.code().expect("it exits"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

struct Displays {
    session: Session,
    left: String,
    right: String,
}

impl Displays {
    fn start() -> Self {
        let session = Session::builder().size(WIDTH, HEIGHT).outputs(2).start();
        let [left, right] = <[_; 2]>::try_from(session.compositor().outputs())
            .expect("two outputs")
            .map(|output| output.name);
        Self {
            session,
            left,
            right,
        }
    }

    fn run(&self, arguments: &[&str]) -> Output {
        let mut command = self.session.command(MERIDIAN);
        command.arg("output");
        command.args(arguments);
        self.session.run(command)
    }

    #[track_caller]
    fn say(&self, arguments: &[&str]) -> String {
        printed(&self.run(arguments))
    }

    fn frame(&self, name: &str) -> (i32, i32, i32, i32) {
        let output = self.session.compositor().output(name);
        (output.x, output.y, output.width, output.height)
    }

    #[track_caller]
    fn wait_frame(&self, name: &str, expected: (i32, i32, i32, i32)) {
        wait_until(&format!("{name} at {expected:?}"), || {
            self.frame(name) == expected
        });
    }
}

#[test]
fn show() {
    let displays = Displays::start();
    let listing = displays.say(&["--modes"]);
    assert!(
        listing.contains(&format!("{} ", displays.left)),
        "{listing}"
    );
    assert!(
        listing.contains(&format!("  mode {WIDTH}x{HEIGHT}")),
        "{listing}"
    );
    assert!(
        listing.contains(&format!("  position {WIDTH},0")),
        "{listing}"
    );
    assert!(
        listing.contains(
            "  scale 1\n  transform normal\n  variable refresh rate unsupported\n  hdr unsupported\n  10-bit colour unsupported"
        ),
        "{listing}"
    );
}

#[test]
fn a_display_without_a_variable_refresh_rate_refuses_one() {
    let displays = Displays::start();
    let left = &displays.left;
    let (status, said) = failure(&displays.run(&[left, "vrr", "on"]));
    assert_eq!(
        (status, said.trim()),
        (
            1,
            format!("meridian: {left} has no variable refresh rate").as_str()
        )
    );
    assert!(!displays.session.compositor().output(left).adaptive_sync);
    assert_eq!(layouts(&displays.session), [] as [Vec<KeptDisplay>; 0]);
}

#[test]
fn a_display_that_cannot_show_hdr_refuses_it() {
    let displays = Displays::start();
    let left = &displays.left;
    let (status, said) = failure(&displays.run(&[left, "hdr", "on"]));
    assert_eq!(
        (status, said.trim()),
        (1, format!("meridian: {left} cannot show HDR").as_str())
    );
    assert!(!displays.session.compositor().output(left).hdr);
    assert_eq!(layouts(&displays.session), [] as [Vec<KeptDisplay>; 0]);
}

#[test]
fn a_display_that_cannot_show_ten_bits_refuses_them() {
    let displays = Displays::start();
    let left = &displays.left;
    let (status, said) = failure(&displays.run(&[left, "ten-bit", "on"]));
    assert_eq!(
        (status, said.trim()),
        (
            1,
            format!("meridian: {left} cannot show 10 bits a channel").as_str()
        )
    );
    assert!(!displays.session.compositor().output(left).ten_bit);
    assert_eq!(layouts(&displays.session), [] as [Vec<KeptDisplay>; 0]);
}

#[test]
fn a_display_that_shrinks_keeps_its_neighbour_touching() {
    let displays = Displays::start();
    let (left, right) = (&displays.left, &displays.right);
    displays.say(&[left, "scale", "2"]);
    displays.wait_frame(left, (0, 0, WIDTH / 2, HEIGHT / 2));
    displays.wait_frame(right, (WIDTH / 2, 0, WIDTH, HEIGHT));
    displays.say(&[left, "transform", "90", "mode", "1024x768", "scale", "1"]);
    displays.wait_frame(left, (0, 0, 768, 1024));
    displays.wait_frame(right, (768, 0, WIDTH, HEIGHT));
}

#[test]
fn positions_given_are_taken_as_they_are() {
    let displays = Displays::start();
    let (left, right) = (&displays.left, &displays.right);
    let below = format!("0,{HEIGHT}");
    displays.say(&[left, "position", &below, right, "position", "0,0"]);
    displays.wait_frame(left, (0, HEIGHT, WIDTH, HEIGHT));
    displays.wait_frame(right, (0, 0, WIDTH, HEIGHT));
}

#[test]
fn turning_a_display_off_and_on() {
    let displays = Displays::start();
    let (left, right) = (&displays.left, &displays.right);
    displays.say(&[left, "off"]);
    wait_until(&format!("{left} off"), || {
        !displays.session.compositor().output(left).powered
    });
    displays.wait_frame(right, (0, 0, WIDTH, HEIGHT));
    // Back in the mode it was in, though it lists none while off.
    displays.say(&[left, "on"]);
    displays.wait_frame(left, (WIDTH, 0, WIDTH, HEIGHT));
}

#[test]
fn a_dry_run_changes_nothing() {
    let displays = Displays::start();
    displays.say(&["--dry-run", &displays.left, "scale", "2"]);
    assert_eq!(displays.frame(&displays.left), (0, 0, WIDTH, HEIGHT));
    assert_eq!(layouts(&displays.session), [] as [Vec<KeptDisplay>; 0]);
}

#[test]
fn changes_are_kept_for_the_next_time() {
    let displays = Displays::start();
    let left = &displays.left;
    displays.say(&[left, "scale", "2"]);
    let layouts = layouts(&displays.session);
    let expected = kept([left, "", "", ""], (WIDTH, HEIGHT, 60000), (0, 0), 2.0);
    assert!(layouts.concat().contains(&expected), "{layouts:?}");
}

#[test]
fn changes_made_once_are_not_kept() {
    let displays = Displays::start();
    let left = &displays.left;
    displays.say(&["--once", left, "scale", "2"]);
    displays.wait_frame(left, (0, 0, WIDTH / 2, HEIGHT / 2));
    assert_eq!(layouts(&displays.session), [] as [Vec<KeptDisplay>; 0]);
}

#[test]
fn one_display_is_shown_alone() {
    let displays = Displays::start();
    let listing = displays.say(&[displays.left.as_str()]);
    assert!(
        listing.starts_with(&format!("{} ", displays.left)),
        "{listing}"
    );
    assert!(!listing.contains(&displays.right), "{listing}");
    assert!(listing.contains("  modes\n"), "{listing}");
}

#[test]
fn mirroring_and_joining() {
    let displays = Displays::start();
    displays.say(&["mirror"]);
    displays.wait_frame(&displays.right, (0, 0, WIDTH, HEIGHT));
    assert_eq!(displays.frame(&displays.left), (0, 0, WIDTH, HEIGHT));
    displays.say(&["join"]);
    wait_until("the displays side by side", || {
        let outputs = displays.session.compositor().outputs();
        outputs.iter().map(|output| output.x).collect::<Vec<_>>() == [0, WIDTH]
    });
}

#[test]
fn a_primary_display_is_chosen_and_shown() {
    let displays = Displays::start();
    let right = &displays.right;
    displays.say(&["primary", right]);
    let listing = displays.say(&["--modes"]);
    let mut lines = listing.lines();
    lines
        .find(|line| line.starts_with(&format!("{right} ")))
        .expect("the display listed");
    assert_eq!(lines.next(), Some("  primary"), "{listing}");
    wait_until(&format!("{right} primary"), || {
        displays.session.compositor().output(right).primary
    });
    assert!(!displays.session.compositor().output(&displays.left).primary);
    displays.say(&["primary", "none"]);
    assert!(!displays.say(&["--modes"]).contains("primary"));
}

#[test]
fn mistakes() {
    let displays = Displays::start();
    let (left, right) = (&displays.left, &displays.right);
    assert_eq!(
        failure(&displays.run(&["HDMI-9", "off"])),
        (1, "meridian: no display HDMI-9\n".to_owned())
    );
    assert_eq!(
        failure(&displays.run(&[left, "transform", "sideways"])),
        (2, "meridian: not a transform: sideways\n".to_owned())
    );
    displays.say(&[right, "off"]);
    assert_eq!(
        failure(&displays.run(&["mirror"])),
        (
            1,
            "meridian: mirroring needs two displays that are on\n".to_owned()
        )
    );
    assert_eq!(
        failure(&displays.run(&["primary", right])),
        (1, format!("meridian: {right} is off\n"))
    );
}

struct Modes {
    session: Session,
    _server: MonitorServer,
}

impl Modes {
    const DISPLAY: &str = "monitors";

    fn start() -> Self {
        let session = Session::start();
        let server = MonitorServer::start(&session.runtime().join(Self::DISPLAY));
        Self {
            session,
            _server: server,
        }
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.session
            .command(MERIDIAN)
            .arg("output")
            .args(arguments)
            .env("WAYLAND_DISPLAY", Self::DISPLAY)
            .output()
            .expect("meridian runs")
    }

    #[track_caller]
    fn say(&self, arguments: &[&str]) -> String {
        printed(&self.run(arguments))
    }

    fn shown(&self, name: &str) -> Vec<String> {
        let listing = self.say(&["--modes"]);
        let start = listing.find(name).expect("the display listed");
        listing[start..]
            .lines()
            .take(5)
            .map(str::to_owned)
            .collect()
    }
}

#[test]
fn modes_are_listed() {
    let modes = Modes::start();
    let listing = modes.say(&["--modes"]);
    for expected in [
        "DP-1 \"Meridian Wide 27\"\n  mode 2560x1440 @ 59.951 Hz\n",
        "    2560x1440 @ 59.951 Hz preferred current\n    2560x1440 @ 143.912 Hz\n",
        "    1680x1050 @ 59.954 Hz\n",
    ] {
        assert!(listing.contains(expected), "{listing}");
    }
}

#[test]
fn a_size_keeps_its_rate_or_takes_the_preferred_or_fastest() {
    let modes = Modes::start();
    // Nothing is preferred at 1920x1080 on DP-1.
    modes.say(&["DP-1", "mode", "1920x1080"]);
    assert_eq!(
        modes.shown("DP-1")[1..3],
        ["  mode 1920x1080 @ 60.000 Hz", "  position 0,0"]
    );
    assert_eq!(modes.shown("DP-2")[2], "  position 1920,0");
    modes.say(&["DP-1", "mode", "2560x1440"]);
    assert_eq!(modes.shown("DP-1")[1], "  mode 2560x1440 @ 59.951 Hz");
    modes.say(&["DP-1", "mode", "2560x1440@144"]);
    modes.say(&["DP-1", "mode", "2560x1440"]);
    assert_eq!(modes.shown("DP-1")[1], "  mode 2560x1440 @ 143.912 Hz");
}

#[test]
fn a_rate_asked_for_is_the_nearest_there_is() {
    let modes = Modes::start();
    modes.say(&[
        "DP-1",
        "mode",
        "2560x1440@144",
        "DP-2",
        "mode",
        "1920x1080@72",
    ]);
    assert_eq!(modes.shown("DP-1")[1], "  mode 2560x1440 @ 143.912 Hz");
    assert_eq!(modes.shown("DP-2")[1], "  mode 1920x1080 @ 75.000 Hz");
}

#[test]
fn mirroring_takes_the_largest_size_both_have() {
    let modes = Modes::start();
    modes.say(&["mirror"]);
    for name in ["DP-1", "DP-2"] {
        assert_eq!(
            modes.shown(name)[1..3],
            ["  mode 1920x1080 @ 60.000 Hz", "  position 0,0"]
        );
    }
}

#[test]
fn a_mode_the_display_lacks_fails() {
    let modes = Modes::start();
    assert_eq!(
        failure(&modes.run(&["DP-1", "mode", "1000x1000"])),
        (
            1,
            "meridian: the displays could not be set up that way\n".to_owned()
        )
    );
}

#[test]
fn displays_are_kept_by_serial_number() {
    let modes = Modes::start();
    modes.say(&["DP-2", "scale", "1.5"]);
    let layouts = layouts(&modes.session);
    for expected in [
        kept(
            ["DP-1", "Meridian", "Wide 27", "WIDE1"],
            (2560, 1440, 59951),
            (0, 0),
            1.0,
        ),
        kept(
            ["DP-2", "Meridian", "Office 24", "OFFICE1"],
            (1920, 1080, 60000),
            (2560, 0),
            1.5,
        ),
    ] {
        assert!(layouts.concat().contains(&expected), "{layouts:?}");
    }
}
