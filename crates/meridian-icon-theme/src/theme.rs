//! The theme's folder on disk: its icons by size and context, the names
//! linked to another and the mirrors for displays at twice and three times
//! the scale.

use std::{
    fs, io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

pub struct Theme {
    root: PathBuf,
}

impl Theme {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }

    fn folder(&self, size: &str, context: &str) -> PathBuf {
        self.root.join(size).join(context)
    }

    /// Empties `size/context`, making it when it is not there.
    pub fn clear(&self, size: &str, context: &str) -> io::Result<()> {
        self.clear_but(size, context, &[])
    }

    /// Empties `size/context` but for the files named in `kept`.
    pub fn clear_but(&self, size: &str, context: &str, kept: &[&str]) -> io::Result<()> {
        let folder = self.folder(size, context);
        fs::create_dir_all(&folder)?;
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if !kept.iter().any(|name| entry.file_name() == **name) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    pub fn write(&self, size: &str, context: &str, name: &str, text: &str) -> io::Result<()> {
        let folder = self.folder(size, context);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(format!("{name}.svg")), text)
    }

    /// Links `name` to `target` in `size/context`.
    pub fn link(&self, size: &str, context: &str, name: &str, target: &str) -> io::Result<()> {
        let folder = self.folder(size, context);
        let path = folder.join(format!("{name}.svg"));
        if path.symlink_metadata().is_ok() {
            fs::remove_file(&path)?;
        }
        symlink(format!("{target}.svg"), path)
    }

    /// Makes `size@2/context` and `size@3/context` link to every icon of
    /// `size/context`, so that a display at that scale keeps the drawing
    /// made for the layout size.
    pub fn mirror(&self, size: &str, context: &str) -> io::Result<()> {
        let mut names: Vec<_> = fs::read_dir(self.folder(size, context))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<_>>()?;
        names.sort();
        for scale in [2, 3] {
            let mirror = format!("{size}@{scale}");
            self.clear(&mirror, context)?;
            let folder = self.folder(&mirror, context);
            for name in &names {
                let target = Path::new("../..").join(size).join(context).join(name);
                symlink(target, folder.join(name))?;
            }
        }
        Ok(())
    }

    /// The names of the icons in `size/context`, in order.
    pub fn names(&self, size: &str, context: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(self.folder(size, context))? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if let Some(name) = name.strip_suffix(".svg") {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// The symbolic drawing of `name`, in whichever context holds it.
    pub fn symbolic(&self, name: &str) -> io::Result<Option<String>> {
        for entry in fs::read_dir(self.root.join("symbolic"))? {
            let path = entry?.path().join(format!("{name}-symbolic.svg"));
            if path.exists() {
                return fs::read_to_string(path).map(Some);
            }
        }
        Ok(None)
    }
}
