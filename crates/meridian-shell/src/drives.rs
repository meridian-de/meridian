//! Drives as `UDisks2` has them: those mounted that are not the computer's
//! own disks, which the dock shows, and taking one out.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    rc::Rc,
};

use futures_util::StreamExt;
use meridian_loop::bus::{self, Objects, Properties};
use zbus::zvariant::{OwnedObjectPath, Value};

const UDISKS: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const BUSY: &str = "org.freedesktop.UDisks2.Error.DeviceBusy";

type Changed = Rc<dyn Fn(&Objects, &Objects)>;

/// `UDisks2`'s objects, followed for as long as this is kept.
pub struct Drives {
    objects: RefCell<Objects>,
    followers: RefCell<Vec<(u64, Changed)>>,
    next: Cell<u64>,
    following: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Drives {
    pub fn follow() -> Rc<Self> {
        let drives = Rc::new(Self {
            objects: RefCell::default(),
            followers: RefCell::default(),
            next: Cell::new(0),
            following: RefCell::default(),
        });
        let weak = Rc::downgrade(&drives);
        let following = glib::spawn_future_local(async move {
            let watched = match bus::system().await {
                Ok(system) => bus::watch_objects(&system, UDISKS, ROOT).await,
                Err(error) => Err(error),
            };
            let mut changes = match watched {
                Ok(changes) => Box::pin(changes),
                Err(error) => {
                    tracing::warn!("drives are not followed: {error}");
                    return;
                }
            };
            while let Some(now) = changes.next().await {
                let Some(drives) = weak.upgrade() else {
                    return;
                };
                let before = drives.objects.replace(now.clone());
                let followers: Vec<Changed> = (drives.followers.borrow().iter())
                    .map(|(_, changed)| Rc::clone(changed))
                    .collect();
                for changed in followers {
                    changed(&before, &now);
                }
            }
        });
        drives.following.replace(Some(following));
        drives
    }

    /// Runs `changed` with the objects as they were and as they are, each
    /// time they change, until disconnected by what this gives.
    pub fn connect(&self, changed: impl Fn(&Objects, &Objects) + 'static) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.followers.borrow_mut().push((id, Rc::new(changed)));
        id
    }

    pub fn disconnect(&self, id: u64) {
        self.followers
            .borrow_mut()
            .retain(|(known, _)| *known != id);
    }

    /// The drives mounted that are not the computer's own disks.
    pub fn mounted(&self) -> Vec<Mounted> {
        mounted_in(&self.objects.borrow())
    }

    /// The drive mounted of `key`.
    pub fn find(&self, key: &str) -> Option<Mounted> {
        self.mounted()
            .into_iter()
            .find(|mounted| mounted.key == key)
    }
}

impl Drop for Drives {
    fn drop(&mut self) {
        if let Some(following) = self.following.take() {
            following.abort();
        }
    }
}

/// A file system mounted from a drive that can be taken out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    /// Its root's address, which tells it from others.
    pub key: String,
    pub name: String,
    pub icon: String,
    pub root: PathBuf,
    /// Whether its drive is ejected once it is unmounted.
    pub ejects: bool,
    filesystem: OwnedObjectPath,
    drive: Option<OwnedObjectPath>,
    encrypted: Option<OwnedObjectPath>,
}

fn interface<'a>(objects: &'a Objects, path: &str, name: &str) -> Option<&'a Properties> {
    objects
        .iter()
        .find(|(object, _)| object.as_str() == path)?
        .1
        .get(name)
}

fn text(properties: &Properties, key: &str) -> String {
    bus::get::<String>(properties, key).unwrap_or_default()
}

fn flag(properties: &Properties, key: &str) -> bool {
    bus::get::<bool>(properties, key).unwrap_or(false)
}

fn mount_points(filesystem: &Properties) -> Vec<PathBuf> {
    bus::get::<Vec<Vec<u8>>>(filesystem, "MountPoints")
        .unwrap_or_default()
        .into_iter()
        .map(|mut point| {
            if point.last() == Some(&0) {
                point.pop();
            }
            PathBuf::from(OsStr::from_bytes(&point))
        })
        .collect()
}

/// The file systems mounted in `objects` that are not the system's and
/// whose drive, if one, can be taken out, in the order of their roots.
pub fn mounted_in(objects: &Objects) -> Vec<Mounted> {
    let mut mounted: Vec<Mounted> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let filesystem = interfaces.get(FILESYSTEM)?;
            let block = interfaces.get(BLOCK)?;
            let root = mount_points(filesystem).into_iter().next()?;
            if flag(block, "HintIgnore") || flag(block, "HintSystem") {
                return None;
            }
            let encrypted =
                Some(bus::path_of(block, "CryptoBackingDevice")).filter(|backing| backing != "/");
            // An unlocked volume's drive is its encrypted block's.
            let drive_of = |block: &Properties| Some(bus::path_of(block, "Drive"));
            let drive = encrypted
                .as_deref()
                .and_then(|backing| interface(objects, backing, BLOCK))
                .map_or_else(|| drive_of(block), drive_of)
                .filter(|drive| drive != "/");
            let drive_properties = drive
                .as_deref()
                .and_then(|drive| interface(objects, drive, DRIVE));
            if drive_properties.is_some_and(|drive| {
                !flag(drive, "Removable")
                    && !flag(drive, "Ejectable")
                    && !flag(drive, "CanPowerOff")
            }) {
                return None;
            }
            Some(Mounted {
                key: meridian_desktop::exec::uri_of_path(&root),
                name: name_of(block, drive_properties, &root),
                icon: icon_of(block, drive_properties),
                ejects: drive_properties
                    .is_some_and(|drive| flag(drive, "Ejectable") || flag(drive, "CanPowerOff")),
                root,
                filesystem: path.clone(),
                drive: drive.and_then(|drive| OwnedObjectPath::try_from(drive).ok()),
                encrypted: encrypted.and_then(|backing| OwnedObjectPath::try_from(backing).ok()),
            })
        })
        .collect();
    mounted.sort_by(|one, other| one.root.cmp(&other.root));
    mounted
}

fn name_of(block: &Properties, drive: Option<&Properties>, root: &Path) -> String {
    let model = drive
        .map(|drive| {
            [text(drive, "Vendor"), text(drive, "Model")]
                .iter()
                .map(|part| part.trim())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    [text(block, "IdLabel"), text(block, "HintName"), model]
        .into_iter()
        .find(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            root.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

fn icon_of(block: &Properties, drive: Option<&Properties>) -> String {
    let given = text(block, "HintIconName");
    if !given.is_empty() {
        return given;
    }
    let Some(drive) = drive else {
        return "drive-removable-media".to_owned();
    };
    let media = text(drive, "Media");
    if media.starts_with("optical") {
        "media-optical".to_owned()
    } else if media.starts_with("flash") {
        "media-flash".to_owned()
    } else if flag(drive, "Removable") || text(drive, "ConnectionBus") == "usb" {
        "drive-removable-media".to_owned()
    } else {
        "drive-harddisk".to_owned()
    }
}

/// The drives in `objects` that can be taken out, by path.
pub fn removable(objects: &Objects) -> Vec<OwnedObjectPath> {
    objects
        .iter()
        .filter(|(_, interfaces)| {
            interfaces.get(DRIVE).is_some_and(|drive| {
                flag(drive, "Removable") || flag(drive, "Ejectable") || flag(drive, "CanPowerOff")
            })
        })
        .map(|(path, _)| path.clone())
        .collect()
}

/// Why a drive was not taken out.
#[derive(Debug)]
pub enum NotTakenOut {
    /// Programs have files open on it.
    Busy,
    Failed(String),
}

/// Unmounts `mounted`, by `force` when programs still use it, locks the
/// encrypted block it is opened from and ejects its drive when it can be.
///
/// # Errors
/// When it is busy, or `UDisks2` refuses.
pub async fn take_out(mounted: &Mounted, force: bool) -> Result<(), NotTakenOut> {
    let system = bus::system()
        .await
        .map_err(|error| NotTakenOut::Failed(error.to_string()))?;
    let options: HashMap<&str, Value<'_>> = if force {
        HashMap::from([("force", Value::from(true))])
    } else {
        HashMap::new()
    };
    call(
        &system,
        &mounted.filesystem,
        FILESYSTEM,
        "Unmount",
        &options,
    )
    .await?;
    if let Some(encrypted) = &mounted.encrypted {
        call(&system, encrypted, ENCRYPTED, "Lock", &HashMap::new()).await?;
    }
    if mounted.ejects
        && let Some(drive) = &mounted.drive
    {
        let ejected = call(&system, drive, DRIVE, "Eject", &HashMap::new()).await;
        if ejected.is_err() {
            call(&system, drive, DRIVE, "PowerOff", &HashMap::new()).await?;
        }
    }
    Ok(())
}

async fn call(
    system: &zbus::Connection,
    path: &OwnedObjectPath,
    interface: &str,
    method: &str,
    options: &HashMap<&str, Value<'_>>,
) -> Result<(), NotTakenOut> {
    match system
        .call_method(Some(UDISKS), path, Some(interface), method, &(options,))
        .await
    {
        Ok(_) => Ok(()),
        Err(zbus::Error::MethodError(name, ..)) if name.as_str() == BUSY => Err(NotTakenOut::Busy),
        Err(zbus::Error::MethodError(_, Some(message), _)) => Err(NotTakenOut::Failed(message)),
        Err(error) => Err(NotTakenOut::Failed(error.to_string())),
    }
}

/// The processes with a file, their working folder or their root under
/// `root`. It reads every process, so it is run off the main loop.
pub fn holders(root: &Path) -> Vec<u32> {
    let under =
        |link: PathBuf| std::fs::read_link(link).is_ok_and(|target| target.starts_with(root));
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    processes
        .flatten()
        .filter_map(|process| {
            let pid: u32 = process.file_name().to_str()?.parse().ok()?;
            let folder = process.path();
            let holds = ["cwd", "root", "exe"]
                .iter()
                .any(|link| under(folder.join(link)))
                || std::fs::read_dir(folder.join("fd"))
                    .is_ok_and(|fds| fds.flatten().any(|fd| under(fd.path())));
            holds.then_some(pid)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::OwnedValue;

    use super::*;

    fn properties(pairs: &[(&str, Value<'_>)]) -> Properties {
        pairs
            .iter()
            .map(|(key, value)| {
                (
                    (*key).to_owned(),
                    OwnedValue::try_from(value.clone()).unwrap(),
                )
            })
            .collect()
    }

    fn object(objects: &mut Objects, path: &str, interfaces: Vec<(&str, Properties)>) {
        objects.insert(
            OwnedObjectPath::try_from(path.to_owned()).unwrap(),
            interfaces
                .into_iter()
                .map(|(name, properties)| (name.to_owned(), properties))
                .collect(),
        );
    }

    fn mounted_at(point: &str) -> Value<'static> {
        let mut bytes = point.as_bytes().to_vec();
        bytes.push(0);
        Value::from(vec![bytes])
    }

    #[test]
    fn a_drive_shown_is_mounted_and_can_be_taken_out_and_not_the_system_s() {
        let mut objects = Objects::new();
        let drives = "/org/freedesktop/UDisks2/drives";
        let blocks = "/org/freedesktop/UDisks2/block_devices";
        object(
            &mut objects,
            &format!("{drives}/stick"),
            vec![(
                DRIVE,
                properties(&[
                    ("Removable", true.into()),
                    ("Ejectable", true.into()),
                    ("Media", "thumb".into()),
                    ("ConnectionBus", "usb".into()),
                    ("Vendor", "Acme ".into()),
                    ("Model", "Stick".into()),
                ]),
            )],
        );
        object(
            &mut objects,
            &format!("{drives}/disk"),
            vec![(DRIVE, properties(&[("Removable", false.into())]))],
        );
        let stick = OwnedObjectPath::try_from(format!("{drives}/stick")).unwrap();
        let disk = OwnedObjectPath::try_from(format!("{drives}/disk")).unwrap();
        object(
            &mut objects,
            &format!("{blocks}/sdb1"),
            vec![
                (
                    BLOCK,
                    properties(&[
                        ("Drive", Value::from(stick.clone())),
                        ("HintSystem", false.into()),
                        ("IdLabel", "".into()),
                    ]),
                ),
                (
                    FILESYSTEM,
                    properties(&[("MountPoints", mounted_at("/run/media/someone/My Stick"))]),
                ),
            ],
        );
        object(
            &mut objects,
            &format!("{blocks}/sdb2"),
            vec![
                (
                    BLOCK,
                    properties(&[
                        ("Drive", Value::from(stick.clone())),
                        ("IdLabel", "Photos".into()),
                    ]),
                ),
                (
                    FILESYSTEM,
                    properties(&[("MountPoints", Value::from(Vec::<Vec<u8>>::new()))]),
                ),
            ],
        );
        object(
            &mut objects,
            &format!("{blocks}/nvme0n1p2"),
            vec![
                (
                    BLOCK,
                    properties(&[("Drive", Value::from(disk)), ("HintSystem", true.into())]),
                ),
                (FILESYSTEM, properties(&[("MountPoints", mounted_at("/"))])),
            ],
        );
        let shown = mounted_in(&objects);
        assert_eq!(shown.len(), 1, "{shown:?}");
        let [stick_shown] = shown.as_slice() else {
            unreachable!()
        };
        assert_eq!(stick_shown.root, Path::new("/run/media/someone/My Stick"));
        assert_eq!(stick_shown.key, "file:///run/media/someone/My%20Stick");
        assert_eq!(stick_shown.name, "Acme Stick");
        assert_eq!(stick_shown.icon, "drive-removable-media");
        assert!(stick_shown.ejects);
        assert_eq!(removable(&objects), [stick]);
    }

    #[test]
    fn a_process_working_in_a_drive_holds_it() {
        let folder = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(folder.path())
            .spawn()
            .unwrap();
        let held = holders(&folder.path().canonicalize().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(held.contains(&child.id()), "{held:?}");
        assert!(!held.contains(&std::process::id()));
    }
}
