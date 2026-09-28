mod support;

use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use meridian::control::{Request, Response};
use meridian_dmem::Places;
use support::{Session, Solid, wait_until};

struct Tree {
    _directory: tempfile::TempDir,
    places: Places,
    uid: u32,
    apps: PathBuf,
}

impl Tree {
    fn new(turned_on: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let uid = fs::metadata(directory.path()).unwrap().uid();
        let places = Places {
            cgroups: directory.path().join("cgroup"),
            processes: directory.path().join("proc"),
        };
        let manager = places.user_manager(uid);
        let apps = manager.join("app.slice");
        for cgroup in [
            manager.clone(),
            apps.clone(),
            manager.join("session.slice"),
            apps.join("app-a.scope"),
            apps.join("app-b.scope"),
        ] {
            fs::create_dir_all(&cgroup).unwrap();
            fs::write(cgroup.join("cgroup.subtree_control"), "").unwrap();
            if turned_on {
                fs::write(cgroup.join("dmem.low"), "").unwrap();
            }
        }
        fs::write(
            places.cgroups.join("dmem.capacity"),
            "drm/card/vram0 1000\n",
        )
        .unwrap();
        fs::create_dir_all(places.processes.join(std::process::id().to_string())).unwrap();
        Self {
            _directory: directory,
            places,
            uid,
            apps,
        }
    }

    fn put_in(&self, name: &str) {
        let uid = self.uid;
        fs::write(
            self.places
                .processes
                .join(std::process::id().to_string())
                .join("cgroup"),
            format!(
                "0::/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/app-{name}.scope\n"
            ),
        )
        .unwrap();
    }

    fn unit(&self, name: &str) -> PathBuf {
        self.apps.join(format!("app-{name}.scope"))
    }

    fn session(&self) -> Session {
        let places = self.places.clone();
        Session::configured(|config| config.vram = Some(places))
    }
}

fn read(cgroup: &Path, file: &str) -> String {
    fs::read_to_string(cgroup.join(file)).unwrap()
}

#[track_caller]
fn wait_kept(cgroup: &Path, bytes: u32) {
    let wanted = format!("drm/card/vram0 {bytes}");
    wait_until(
        || read(cgroup, "dmem.low") == wanted,
        &format!("{wanted} kept for {}", cgroup.display()),
    );
}

fn kept_for(session: &Session) -> (bool, Option<String>) {
    match session.request(Request::Vram) {
        Response::Vram {
            available,
            kept_for,
        } => (available, kept_for),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_focused_apps_unit_keeps_most_of_the_graphics_memory() {
    let tree = Tree::new(true);
    let session = tree.session();
    wait_kept(&tree.apps, 1000);
    wait_kept(&tree.apps.with_file_name("session.slice"), 1000);
    // Turned on inside the user's systemd by the session, not by root.
    for cgroup in [tree.apps.parent().unwrap(), &tree.apps] {
        assert_eq!(read(cgroup, "cgroup.subtree_control"), "+dmem");
    }

    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    wait_kept(&tree.unit("a"), 900);
    tree.put_in("b");
    let (_b, _) = session.open_window(Solid::new("b", 0x0000FF));
    wait_kept(&tree.unit("b"), 900);
    wait_kept(&tree.unit("a"), 0);
    assert_eq!(kept_for(&session), (true, Some("app-b.scope".to_owned())));

    session.change_settings(|desktop| desktop.behaviour.vram_for_focused_app = false);
    wait_kept(&tree.unit("b"), 0);
    assert_eq!(kept_for(&session), (true, None));
}

#[test]
fn without_the_system_service_nothing_is_kept() {
    let tree = Tree::new(false);
    let session = tree.session();
    tree.put_in("a");
    let (_a, _) = session.open_window(Solid::new("a", 0xFF0000));
    assert_eq!(kept_for(&session), (false, None));
    for cgroup in [tree.apps.parent().unwrap(), &tree.apps] {
        assert_eq!(read(cgroup, "cgroup.subtree_control"), "");
    }
}
