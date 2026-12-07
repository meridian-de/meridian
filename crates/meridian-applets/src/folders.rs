//! The folders a program is given of its own, for its cache, its state and
//! its runtime files: one of each for an instance, or for an applet whose
//! instances share one program. They are made as it starts and deleted
//! once what they belong to is forgotten.

use std::{
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

/// What the program is told each folder is by, in the order of `of`.
pub const VARIABLES: [&str; 3] = [
    "MERIDIAN_APPLET_CACHE",
    "MERIDIAN_APPLET_STATE",
    "MERIDIAN_APPLET_RUNTIME",
];

/// The folders of `owner`, an instance or an applet's id: in the user's
/// cache, state and runtime folders.
pub fn of(owner: &str) -> [PathBuf; 3] {
    under(
        [
            &meridian_dirs::cache_home().join("meridian/applet-cache"),
            &meridian_dirs::state_home().join("meridian/applet-state"),
            &meridian_dirs::runtime_dir()
                .unwrap_or_else(meridian_dirs::cache_home)
                .join("meridian-applets"),
        ],
        owner,
    )
}

fn under(roots: [&Path; 3], owner: &str) -> [PathBuf; 3] {
    // Percent-encoding always expands `%` to `%25`, so bare `%` is unique to an empty owner.
    let name = if owner.is_empty() {
        "%".to_owned()
    } else {
        utf8_percent_encode(owner, ESCAPED).to_string()
    };
    roots.map(|root| root.join(&name))
}

/// Makes the folders of `owner`, which only the user can open, and gives
/// them back.
///
/// # Errors
/// When one cannot be made.
pub fn make(owner: &str) -> io::Result<[PathBuf; 3]> {
    let folders = of(owner);
    for folder in &folders {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    Ok(folders)
}

/// Deletes the folders of `owner` and what they hold.
pub fn delete(owner: &str) {
    delete_all(&of(owner));
}

fn delete_all(folders: &[PathBuf]) {
    for folder in folders {
        match std::fs::remove_dir_all(folder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!("cannot delete {}: {error}", folder.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Component;

    use super::*;

    #[test]
    fn an_owner_s_folder_is_one_part_of_a_path() {
        let root = tempfile::tempdir().expect("a folder");
        let roots = [root.path(); 3];
        for owner in ["someone/clock#2", "../..", "a/./b"] {
            for folder in under(roots, owner) {
                assert_eq!(folder.parent(), Some(root.path()), "{owner}");
                assert_ne!(folder.file_name(), None);
            }
        }
        let [first, ..] = under(roots, "someone/clock#2");
        assert_eq!(first, root.path().join("someone%2Fclock%232"));
    }

    #[test]
    fn empty_and_dot_owners_stay_strict_children_of_root() {
        let root = tempfile::tempdir().expect("a folder");
        let roots = [root.path(); 3];
        for owner in ["", ".", ".."] {
            for folder in under(roots, owner) {
                let rel = folder
                    .strip_prefix(root.path())
                    .expect("folder stays under root");
                let mut parts = rel.components();
                assert!(
                    matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none(),
                    "owner {owner:?} resolved to {}",
                    folder.display(),
                );
                assert_eq!(folder.parent(), Some(root.path()), "owner {owner:?}");
            }
        }
        let [empty, ..] = under(roots, "");
        let [percent, ..] = under(roots, "%");
        let [dot, ..] = under(roots, ".");
        let [dot_dot, ..] = under(roots, "..");
        let [encoded_dot, ..] = under(roots, "%2E");
        assert_ne!(empty, percent);
        assert_ne!(dot, dot_dot);
        assert_ne!(dot, encoded_dot);
    }

    #[test]
    fn deleting_empty_or_dot_owners_leaves_root_and_siblings_intact() {
        for owner in ["", ".", ".."] {
            let base = tempfile::tempdir().expect("a base folder");
            let root = base.path().join("applets");
            let other = root.join("other/kept");
            let sibling = base.path().join("sibling/kept");
            std::fs::create_dir_all(other.parent().expect("other parent")).expect("create other");
            std::fs::write(&other, "a").expect("write other");
            std::fs::create_dir_all(sibling.parent().expect("sibling parent"))
                .expect("create sibling");
            std::fs::write(&sibling, "b").expect("write sibling");

            delete_all(&under([root.as_path(); 3], owner));

            assert!(other.exists(), "owner {owner:?} deleted another applet");
            assert!(
                sibling.exists(),
                "owner {owner:?} deleted a sibling of root"
            );
        }
    }

    #[test]
    fn deleting_an_owner_s_folders_takes_what_they_hold() {
        let root = tempfile::tempdir().expect("a folder");
        let folders = under([root.path(); 3], "someone/clock");
        std::fs::create_dir_all(folders[0].join("deep")).expect("a folder in it");
        std::fs::write(folders[0].join("deep/kept"), "x").expect("a file in it");
        delete_all(&folders);
        assert!(!folders[0].exists());
        assert_eq!(std::fs::read_dir(root.path()).expect("the root").count(), 0);
    }
}
