mod monitors;

use std::process::Output;

use meridian_testing::{Session, wait_until};

use self::monitors::MonitorServer;

const MDCTL: &str = env!("CARGO_BIN_EXE_mdctl");
const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;
const NO_LAYOUTS: &str = "@aa(ssssbiiiiiidbbb) []";

fn layouts(session: &Session) -> String {
    let output = session
        .command("gsettings")
        .args(["get", "org.meridian.displays", "layouts"])
        .output()
        .expect("gsettings runs");
    assert!(output.status.success(), "gsettings failed: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[track_caller]
fn printed(output: &Output) -> String {
    assert!(output.status.success(), "mdctl failed: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[track_caller]
fn failure(output: &Output) -> (i32, String) {
    (
        output.status.code().expect("mdctl exits"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

struct Mdctl {
    session: Session,
    left: String,
    right: String,
}

impl Mdctl {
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
        let mut command = self.session.command(MDCTL);
        command.args(arguments);
        self.session.run(command)
    }

    #[track_caller]
    fn mdctl(&self, arguments: &[&str]) -> String {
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
    let mdctl = Mdctl::start();
    let listing = mdctl.mdctl(&["show", "--modes"]);
    assert!(listing.contains(&format!("{} ", mdctl.left)), "{listing}");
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
            "  scale 1\n  transform normal\n  variable refresh rate unsupported\n  hdr unsupported"
        ),
        "{listing}"
    );
}

#[test]
fn a_display_without_a_variable_refresh_rate_refuses_one() {
    let mdctl = Mdctl::start();
    let left = &mdctl.left;
    let (status, said) = failure(&mdctl.run(&["set", left, "--vrr", "on"]));
    assert_eq!(
        (status, said.trim()),
        (1, format!("{left} has no variable refresh rate").as_str())
    );
    assert!(!mdctl.session.compositor().output(left).adaptive_sync);
    assert_eq!(layouts(&mdctl.session), NO_LAYOUTS);
}

#[test]
fn a_display_that_cannot_show_hdr_refuses_it() {
    let mdctl = Mdctl::start();
    let left = &mdctl.left;
    let (status, said) = failure(&mdctl.run(&["set", left, "--hdr", "on"]));
    assert_eq!(
        (status, said.trim()),
        (1, format!("{left} cannot show HDR").as_str())
    );
    assert!(!mdctl.session.compositor().output(left).hdr);
    assert_eq!(layouts(&mdctl.session), NO_LAYOUTS);
}

#[test]
fn a_display_that_shrinks_keeps_its_neighbour_touching() {
    let mdctl = Mdctl::start();
    let (left, right) = (&mdctl.left, &mdctl.right);
    mdctl.mdctl(&["set", left, "--scale", "2"]);
    mdctl.wait_frame(left, (0, 0, WIDTH / 2, HEIGHT / 2));
    mdctl.wait_frame(right, (WIDTH / 2, 0, WIDTH, HEIGHT));
    mdctl.mdctl(&[
        "set",
        left,
        "--transform",
        "90",
        "--mode",
        "1024x768",
        "--scale",
        "1",
    ]);
    mdctl.wait_frame(left, (0, 0, 768, 1024));
    mdctl.wait_frame(right, (768, 0, WIDTH, HEIGHT));
}

#[test]
fn positions_given_are_taken_as_they_are() {
    let mdctl = Mdctl::start();
    let (left, right) = (&mdctl.left, &mdctl.right);
    let below = format!("0,{HEIGHT}");
    mdctl.mdctl(&[
        "set",
        left,
        "--position",
        &below,
        right,
        "--position",
        "0,0",
    ]);
    mdctl.wait_frame(left, (0, HEIGHT, WIDTH, HEIGHT));
    mdctl.wait_frame(right, (0, 0, WIDTH, HEIGHT));
}

#[test]
fn turning_a_display_off_and_on() {
    let mdctl = Mdctl::start();
    let (left, right) = (&mdctl.left, &mdctl.right);
    mdctl.mdctl(&["set", left, "--off"]);
    wait_until(&format!("{left} off"), || {
        !mdctl.session.compositor().output(left).powered
    });
    mdctl.wait_frame(right, (0, 0, WIDTH, HEIGHT));
    // Back in the mode it was in, though it lists none while off.
    mdctl.mdctl(&["set", left, "--on"]);
    mdctl.wait_frame(left, (WIDTH, 0, WIDTH, HEIGHT));
}

#[test]
fn a_dry_run_changes_nothing() {
    let mdctl = Mdctl::start();
    mdctl.mdctl(&["set", "--dry-run", &mdctl.left, "--scale", "2"]);
    assert_eq!(mdctl.frame(&mdctl.left), (0, 0, WIDTH, HEIGHT));
    assert_eq!(layouts(&mdctl.session), NO_LAYOUTS);
}

#[test]
fn changes_are_kept_for_the_next_time() {
    let mdctl = Mdctl::start();
    let left = &mdctl.left;
    mdctl.mdctl(&["set", left, "--scale", "2"]);
    let kept = layouts(&mdctl.session);
    assert!(
        kept.contains(&format!(
            "('{left}', '', '', '', true, {WIDTH}, {HEIGHT}, 60000, 0, 0, 0, 2.0, false, false, false)"
        )),
        "{kept}"
    );
}

#[test]
fn mirroring_and_joining() {
    let mdctl = Mdctl::start();
    mdctl.mdctl(&["mirror"]);
    mdctl.wait_frame(&mdctl.right, (0, 0, WIDTH, HEIGHT));
    assert_eq!(mdctl.frame(&mdctl.left), (0, 0, WIDTH, HEIGHT));
    mdctl.mdctl(&["join"]);
    wait_until("the displays side by side", || {
        let outputs = mdctl.session.compositor().outputs();
        outputs.iter().map(|output| output.x).collect::<Vec<_>>() == [0, WIDTH]
    });
}

#[test]
fn a_primary_display_is_chosen_and_shown() {
    let mdctl = Mdctl::start();
    let right = &mdctl.right;
    mdctl.mdctl(&["primary", right]);
    let listing = mdctl.mdctl(&["show"]);
    let mut lines = listing.lines();
    lines
        .find(|line| line.starts_with(&format!("{right} ")))
        .expect("the display listed");
    assert_eq!(lines.next(), Some("  primary"), "{listing}");
    wait_until(&format!("{right} primary"), || {
        mdctl.session.compositor().output(right).primary
    });
    assert!(!mdctl.session.compositor().output(&mdctl.left).primary);
    mdctl.mdctl(&["primary", "none"]);
    assert!(!mdctl.mdctl(&["show"]).contains("primary"));
}

#[test]
fn mistakes() {
    let mdctl = Mdctl::start();
    let (left, right) = (&mdctl.left, &mdctl.right);
    assert_eq!(
        failure(&mdctl.run(&["set", "HDMI-9", "--off"])),
        (1, "no display HDMI-9\n".to_owned())
    );
    assert_eq!(
        failure(&mdctl.run(&["set", left, "--transform", "sideways"])),
        (2, "not a transform: sideways\n".to_owned())
    );
    mdctl.mdctl(&["set", right, "--off"]);
    assert_eq!(
        failure(&mdctl.run(&["mirror"])),
        (1, "mirroring needs two displays that are on\n".to_owned())
    );
    assert_eq!(
        failure(&mdctl.run(&["primary", right])),
        (1, format!("{right} is off\n"))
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
            .command(MDCTL)
            .args(arguments)
            .env("WAYLAND_DISPLAY", Self::DISPLAY)
            .output()
            .expect("mdctl runs")
    }

    #[track_caller]
    fn mdctl(&self, arguments: &[&str]) -> String {
        printed(&self.run(arguments))
    }

    fn shown(&self, name: &str) -> Vec<String> {
        let listing = self.mdctl(&["show"]);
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
    let listing = modes.mdctl(&["show", "--modes"]);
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
    modes.mdctl(&["set", "DP-1", "--mode", "1920x1080"]);
    assert_eq!(
        modes.shown("DP-1")[1..3],
        ["  mode 1920x1080 @ 60.000 Hz", "  position 0,0"]
    );
    assert_eq!(modes.shown("DP-2")[2], "  position 1920,0");
    modes.mdctl(&["set", "DP-1", "--mode", "2560x1440"]);
    assert_eq!(modes.shown("DP-1")[1], "  mode 2560x1440 @ 59.951 Hz");
    modes.mdctl(&["set", "DP-1", "--mode", "2560x1440@144"]);
    modes.mdctl(&["set", "DP-1", "--mode", "2560x1440"]);
    assert_eq!(modes.shown("DP-1")[1], "  mode 2560x1440 @ 143.912 Hz");
}

#[test]
fn a_rate_asked_for_is_the_nearest_there_is() {
    let modes = Modes::start();
    modes.mdctl(&[
        "set",
        "DP-1",
        "--mode",
        "2560x1440@144",
        "DP-2",
        "--mode",
        "1920x1080@72",
    ]);
    assert_eq!(modes.shown("DP-1")[1], "  mode 2560x1440 @ 143.912 Hz");
    assert_eq!(modes.shown("DP-2")[1], "  mode 1920x1080 @ 75.000 Hz");
}

#[test]
fn mirroring_takes_the_largest_size_both_have() {
    let modes = Modes::start();
    modes.mdctl(&["mirror"]);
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
        failure(&modes.run(&["set", "DP-1", "--mode", "1000x1000"])),
        (1, "the displays could not be set up that way\n".to_owned())
    );
}

#[test]
fn displays_are_kept_by_serial_number() {
    let modes = Modes::start();
    modes.mdctl(&["set", "DP-2", "--scale", "1.5"]);
    let kept = layouts(&modes.session);
    for expected in [
        "('DP-1', 'Meridian', 'Wide 27', 'WIDE1', true, 2560, 1440, 59951, 0, 0, 0, 1.0, false, false, false)",
        "('DP-2', 'Meridian', 'Office 24', 'OFFICE1', true, 1920, 1080, 60000, 2560, 0, 0, 1.5, false, false, false)",
    ] {
        assert!(kept.contains(expected), "{kept}");
    }
}
