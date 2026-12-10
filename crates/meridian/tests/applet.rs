//! `meridian applet`, for writing applets: a folder checked, an instance's
//! program started again or its log shown, and a program run outside the
//! bar.

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use meridian_config::groups;
use meridian_testing::{Service, Session};

const MERIDIAN: &str = env!("CARGO_BIN_EXE_meridian");
const SHELL_XML: &str = r#"<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

fn applet(folder: &Path, name: &str, manifest: &str, script: &str) -> PathBuf {
    let folder = folder.join(name);
    fs::create_dir_all(&folder).expect("the applet's folder");
    fs::write(
        folder.join("applet.ini"),
        format!("[Applet]\nId=someone/{name}\nName={name}\nExec=run\n{manifest}"),
    )
    .expect("the manifest");
    let run = folder.join("run");
    fs::write(&run, format!("#!/bin/sh\n{script}")).expect("the program");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("the program runs");
    folder
}

fn said(output: &Output) -> (bool, String, String) {
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_folder_checked_tells_what_is_wrong_or_that_nothing_is() {
    let folder = tempfile::tempdir().expect("a folder");
    let fine = applet(folder.path(), "fine", "Places=panel;\n", "");
    let output = Command::new(MERIDIAN)
        .args(["applet", "check"])
        .arg(&fine)
        .output()
        .expect("meridian runs");
    assert_eq!(
        said(&output),
        (
            true,
            "someone/fine: nothing wrong\n".to_owned(),
            String::new()
        )
    );

    let odd = applet(
        folder.path(),
        "odd",
        "[Setting every]\nType=number\nDefault=often\n",
        "",
    );
    fs::set_permissions(odd.join("run"), fs::Permissions::from_mode(0o644)).expect("its mode");
    let output = Command::new(MERIDIAN)
        .args(["applet", "check"])
        .arg(&odd)
        .output()
        .expect("meridian runs");
    let (fine, told, _) = said(&output);
    assert!(!fine, "nothing wrong with {told}");
    assert_eq!(
        told.replace(&odd.display().to_string(), "ODD"),
        "ODD/run: not executable\n\
         ODD/applet.ini: [Setting every]: its Default \"often\" is not one it takes\n"
    );
}

#[test]
fn a_program_run_outside_the_bar_shows_what_it_writes_and_hears_what_is_typed() {
    let folder = tempfile::tempdir().expect("a folder");
    let probe = applet(
        folder.path(),
        "probe",
        "[Setting city]\nType=text\nDefault=Kyiv\n",
        "echo \"$MERIDIAN_APPLET_INSTANCE $MERIDIAN_APPLET_PLACE $MERIDIAN_APPLET_STATE\" > env\n\
         echo '{\"label\": \"Hi\", \"odd\": 1}'\n\
         echo 'not a line of JSON'\n\
         while read -r line; do echo \"$line\" >> heard; done\n\
         echo '{\"label\": null}'\n",
    );
    let mut meridian = Command::new(MERIDIAN)
        .args(["applet", "run", "--place", "dock"])
        .arg(&probe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("meridian runs");
    meridian
        .stdin
        .take()
        .expect("its input")
        .write_all(b"menu id=refresh\nmenu refresh\n{\"event\": \"click\", \"button\": 2}\n")
        .expect("events typed");
    let (fine, shown, warned) = said(&meridian.wait_with_output().expect("it ends"));
    assert!(fine, "{warned}");
    assert_eq!(shown, "label: Hi\n\nlabel: cleared\n\n");
    for warning in [
        "the shell does not know \"odd\"",
        "passed over a line that is no JSON object: not a line of JSON",
        "\"refresh\" is not key=value",
    ] {
        assert!(warned.contains(warning), "{warning:?} not in {warned}");
    }
    assert_eq!(
        fs::read_to_string(probe.join("heard")).expect("what it heard"),
        "{\"event\":\"settings\",\"settings\":{\"city\":\"Kyiv\"}}\n\
         {\"event\":\"menu\",\"id\":\"refresh\"}\n\
         {\"button\":2,\"event\":\"click\"}\n"
    );
    let environment = fs::read_to_string(probe.join("env")).expect("its environment");
    let [instance, place, state] = environment.split_whitespace().collect::<Vec<_>>()[..] else {
        panic!("its environment: {environment}");
    };
    assert_eq!((instance, place), ("someone/probe", "dock"));
    assert!(!Path::new(state).exists(), "its folders left behind");
}

#[test]
fn an_instance_placed_is_started_again_through_the_shell() {
    let session = Session::builder()
        .config::<groups::Panel>(|panel| {
            panel.layouts = groups::Panel::laid_out(&[("start", "someone/x#2"), ("end", "clock")]);
        })
        .start();
    let shell = Service::builder("org.meridian.Shell")
        .object("/org/meridian/Shell", SHELL_XML, |_| {
            Ok(meridian_testing::Reply::empty())
        })
        .start(session.session_bus().address());
    let restart = |instance: &str| {
        said(
            &session
                .command(MERIDIAN)
                .args(["applet", "restart", instance])
                .output()
                .expect("meridian runs"),
        )
    };
    assert_eq!(restart("someone/x#2"), (true, String::new(), String::new()));
    let activated: Vec<(
        String,
        Vec<zbus::zvariant::OwnedValue>,
        std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
    )> = shell
        .calls_to("Activate")
        .iter()
        .map(meridian_testing::Call::args)
        .collect();
    assert_eq!(activated.len(), 1);
    assert_eq!(activated[0].0, "restart-applet");
    let params: Vec<&str> = activated[0]
        .1
        .iter()
        .filter_map(|param| param.downcast_ref::<&str>().ok())
        .collect();
    assert_eq!(params, ["someone/x#2"]);
    assert_eq!(activated[0].2, std::collections::HashMap::default());
    assert_eq!(
        restart("someone/x"),
        (
            false,
            String::new(),
            "meridian: no applet someone/x is placed\n".to_owned()
        )
    );
    assert_eq!(
        restart("clock"),
        (
            false,
            String::new(),
            "meridian: clock comes with the shell and runs in it\n".to_owned()
        )
    );
    assert_eq!(shell.calls_to("Activate").len(), 1);
}

#[test]
fn an_instance_s_log_is_what_its_program_wrote_to_the_journal() {
    let session = Session::builder()
        .config::<groups::Panel>(|panel| {
            panel.enabled_applets = BTreeMap::from([
                (
                    "someone/shared".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                ),
                (
                    "someone/alone".to_owned(),
                    groups::EnabledApplet {
                        source: "local".to_owned(),
                        commit: String::new(),
                    },
                ),
            ]);
        })
        .start();
    let applets = session.directory().join("data/meridian/applets");
    applet(&applets, "shared", "Instances=shared\n", "");
    applet(&applets, "alone", "", "");
    let bin = session.directory().join("bin");
    fs::create_dir_all(&bin).expect("a folder for programs");
    let journalctl = bin.join("journalctl");
    fs::write(&journalctl, "#!/bin/sh\necho \"$@\"\n").expect("a journal");
    fs::set_permissions(&journalctl, fs::Permissions::from_mode(0o755)).expect("it runs");
    let log = |instance: &str| {
        said(
            &session
                .command(MERIDIAN)
                .args(["applet", "log", instance, "-f"])
                .output()
                .expect("meridian runs"),
        )
    };
    assert_eq!(
        log("someone/alone#2"),
        (
            true,
            "--user --identifier someone/alone#2 -f\n".to_owned(),
            String::new()
        )
    );
    assert_eq!(
        log("someone/shared#2"),
        (
            true,
            "--user --identifier someone/shared -f\n".to_owned(),
            String::new()
        )
    );
}
