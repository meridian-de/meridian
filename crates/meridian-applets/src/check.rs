//! What keeps an applet's folder from working as its manifest says: a
//! manifest the shell cannot read, a program that cannot run, and what the
//! shell leaves out or reads otherwise than written, which it passes over
//! without a word.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use meridian_desktop::KeyFile;

use crate::{
    program::{MANIFEST, Manifest, ManifestError},
    settings::{Setting, SettingFault},
};

const GROUP: &str = "Applet";

#[derive(Debug, Clone, thiserror::Error)]
pub enum Fault {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("{}: there is no such program", .0.display())]
    NoProgram(PathBuf),
    #[error("{}: not a file the shell can run", .0.display())]
    NotAFile(PathBuf),
    #[error("{}: not executable", .0.display())]
    NotExecutable(PathBuf),
    #[error("{}: Places names {place:?}, neither panel nor dock", .path.display())]
    Place { path: PathBuf, place: String },
    #[error("{}: the icon {icon:?} is no picture in the applet's folder", .path.display())]
    Icon { path: PathBuf, icon: String },
    #[error("{}: [Setting {key}]: {fault}", .path.display())]
    Setting {
        path: PathBuf,
        key: String,
        fault: SettingFault,
    },
}

/// What is wrong with the applet in `folder`; none for one that works as
/// its manifest says.
pub fn check(folder: &Path) -> Vec<Fault> {
    let manifest = match Manifest::read(folder) {
        Ok(manifest) => manifest,
        Err(error) => return vec![error.into()],
    };
    let path = folder.join(MANIFEST);
    let keyfile = match KeyFile::load(&path) {
        Ok(keyfile) => keyfile,
        Err(source) => {
            return vec![
                ManifestError::Unreadable {
                    path,
                    source: Arc::new(source),
                }
                .into(),
            ];
        }
    };
    let mut faults: Vec<Fault> = program_faults(&manifest.exec).into_iter().collect();
    if let Some(places) = keyfile.strings(GROUP, "Places") {
        faults.extend(
            (places.into_iter())
                .filter(|place| !["panel", "dock"].contains(&place.as_str()))
                .map(|place| Fault::Place {
                    path: path.clone(),
                    place,
                }),
        );
    }
    if let Some(icon) = keyfile.string(GROUP, "Icon")
        && icon.contains('/')
        && !Path::new(icon.as_str()).is_absolute()
        && manifest.icon != folder.join(icon.as_str()).to_string_lossy()
    {
        faults.push(Fault::Icon {
            path: path.clone(),
            icon,
        });
    }
    for group in keyfile.groups() {
        let key = group.strip_prefix("Setting ").unwrap_or_default().trim();
        faults.extend(
            Setting::faults(&keyfile, group)
                .into_iter()
                .map(|fault| Fault::Setting {
                    path: path.clone(),
                    key: key.to_owned(),
                    fault,
                }),
        );
    }
    faults
}

fn program_faults(exec: &Path) -> Option<Fault> {
    let Ok(metadata) = exec.metadata() else {
        return Some(Fault::NoProgram(exec.to_owned()));
    };
    if !metadata.is_file() {
        Some(Fault::NotAFile(exec.to_owned()))
    } else if metadata.permissions().mode() & 0o111 == 0 {
        Some(Fault::NotExecutable(exec.to_owned()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn applet(manifest: &str, program: Option<u32>) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a folder");
        fs::write(folder.path().join(MANIFEST), manifest).expect("the manifest");
        if let Some(mode) = program {
            let run = folder.path().join("run");
            fs::write(&run, "#!/bin/sh\n").expect("the program");
            fs::set_permissions(&run, fs::Permissions::from_mode(mode)).expect("its mode");
        }
        folder
    }

    fn told(folder: &Path) -> Vec<String> {
        let shown = folder.display().to_string();
        check(folder)
            .iter()
            .map(|fault| fault.to_string().replace(&shown, "FOLDER"))
            .collect()
    }

    const FINE: &str = "[Applet]\nId=someone/fine\nName=Fine\nExec=run\n";

    #[test]
    fn an_applet_that_works_as_its_manifest_says_has_nothing_wrong() {
        let folder = applet(
            &format!("{FINE}Places=panel;dock;\n[Setting city]\nType=text\nDefault=Kyiv\n"),
            Some(0o755),
        );
        assert_eq!(told(folder.path()), Vec::<String>::new());
    }

    #[test]
    fn a_manifest_that_cannot_be_read_is_all_that_is_told() {
        let folder = applet("[Applet]\nId=fine\nName=Fine\nExec=run\n", None);
        assert_eq!(
            told(folder.path()),
            ["FOLDER/applet.ini: the id \"fine\" is not author/name"]
        );
    }

    #[test]
    fn a_program_that_cannot_run_is_told() {
        let folder = applet(FINE, None);
        assert_eq!(
            told(folder.path()),
            ["FOLDER/run: there is no such program"]
        );
        let folder = applet(FINE, Some(0o644));
        assert_eq!(told(folder.path()), ["FOLDER/run: not executable"]);
        let folder = applet(FINE, None);
        fs::create_dir(folder.path().join("run")).expect("a folder in its place");
        assert_eq!(
            told(folder.path()),
            ["FOLDER/run: not a file the shell can run"]
        );
    }

    #[test]
    fn what_the_shell_passes_over_is_told() {
        let folder = applet(
            &format!(
                "{FINE}Places=panel;desk;\nIcon=pictures/sun.svg\n\
                 [Setting units]\nType=choice\nChoices=metric;imperial;\nDefault=kelvin\n"
            ),
            Some(0o755),
        );
        assert_eq!(
            told(folder.path()),
            [
                "FOLDER/applet.ini: Places names \"desk\", neither panel nor dock",
                "FOLDER/applet.ini: the icon \"pictures/sun.svg\" is no picture in the applet's \
                 folder",
                "FOLDER/applet.ini: [Setting units]: its Default \"kelvin\" is not one it takes",
            ]
        );
        fs::create_dir(folder.path().join("pictures")).expect("its pictures");
        fs::write(folder.path().join("pictures/sun.svg"), "<svg/>").expect("its icon");
        assert_eq!(told(folder.path()).len(), 2, "the icon found");
    }
}
