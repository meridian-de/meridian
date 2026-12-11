//! Icons from the session's icon theme, found as the freedesktop icon theme
//! specification says: in the theme, then in those it inherits from, then in
//! hicolor, then as a file of its own in a base directory, as apps keep
//! icons in `/usr/share/pixmaps`; and the widgets' own, drawn for Meridian
//! ([`drawn`]), which are found before the theme's.

pub mod drawn;

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

const EXTENSIONS: [&str; 2] = ["png", "svg"];
const FALLBACK: &str = "hicolor";
// Covers full system and user icon themes while bounding malformed index.theme files.
const MAX_WATCHED_PATHS: usize = 4096;

static CACHE: OnceLock<Mutex<HashMap<String, Arc<IconTheme>>>> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(0);

/// A theme and all it inherits from, in the order icons are looked for.
#[derive(Debug, Default)]
pub struct IconTheme {
    themes: Vec<Theme>,
    bases: Vec<Folder>,
    base_paths: Vec<PathBuf>,
    watched: Vec<(PathBuf, Option<SystemTime>)>,
    revision: u64,
}

#[derive(Debug)]
struct Theme {
    specs: Vec<Spec>,
    directories: Vec<Directory>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    path: String,
    size: u32,
    scale: u32,
    kind: Kind,
    min: u32,
    max: u32,
    threshold: u32,
}

#[derive(Debug)]
struct Directory {
    spec: Spec,
    folders: Vec<Folder>,
}

#[derive(Debug)]
struct Folder {
    path: PathBuf,
    entries: OnceLock<HashSet<OsString>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

impl Folder {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            entries: OnceLock::new(),
        }
    }

    fn file(&self, icon: &str) -> Option<PathBuf> {
        let entries = self.entries.get_or_init(|| {
            std::fs::read_dir(&self.path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.file_name())
                .collect()
        });
        let mut name = String::with_capacity(icon.len() + 4);
        for extension in EXTENSIONS {
            name.clear();
            name.push_str(icon);
            name.push('.');
            name.push_str(extension);
            if entries.contains(OsStr::new(&name)) {
                let file = self.path.join(&name);
                if file.is_file() {
                    return Some(file);
                }
            }
        }
        None
    }
}

impl IconTheme {
    /// The theme called `name`, read from where the session keeps themes.
    pub fn load(name: &str) -> Self {
        Self::load_in(base_directories(), name)
    }

    /// The theme called `name`, reused across calls until the search paths
    /// or any watched base, theme root, icon folder, or index file changes
    /// on disk.
    pub fn cached(name: &str) -> Arc<Self> {
        let cache = CACHE.get_or_init(Mutex::default);
        let existing = cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned();
        if let Some(theme) = existing {
            let current = Self::revision();
            if theme.revision == current && theme.is_current() {
                return theme;
            }
            if theme.revision == current {
                REVISION.fetch_add(1, Ordering::AcqRel);
            }
        }
        let loaded = Arc::new(Self::load(name));
        if loaded.revision == Self::revision() {
            cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(name.to_owned(), Arc::clone(&loaded));
        }
        loaded
    }

    /// Monotonic counter that advances whenever cached themes are invalidated
    /// or reloaded after an on-disk change.
    pub fn revision() -> u64 {
        REVISION.load(Ordering::Acquire)
    }

    /// The [`Self::revision`] value when this theme was loaded from disk.
    pub fn loaded_revision(&self) -> u64 {
        self.revision
    }

    /// Drops cached themes and advances [`Self::revision`] so the next lookup
    /// reloads from disk.
    pub fn invalidate_cache() {
        REVISION.fetch_add(1, Ordering::AcqRel);
        if let Some(cache) = CACHE.get() {
            cache.lock().unwrap_or_else(PoisonError::into_inner).clear();
        }
    }

    /// The deduplicated paths whose on-disk changes invalidate this theme.
    pub fn watched_paths(&self) -> impl Iterator<Item = &Path> {
        self.watched.iter().map(|(path, _)| path.as_path())
    }

    /// Whether the search paths and the watched base directories, theme
    /// roots, icon folders, and index files are unchanged since this theme
    /// was loaded.
    pub fn is_current(&self) -> bool {
        self.base_paths == base_directories() && self.watched_current()
    }

    fn watched_current(&self) -> bool {
        self.watched
            .iter()
            .all(|(path, kept)| modified(path) == *kept)
    }

    fn load_in(base_paths: Vec<PathBuf>, name: &str) -> Self {
        let revision = Self::revision();
        let mut watched = Watched::default();
        for base in &base_paths {
            watched.push(base.clone());
        }
        let mut themes = Vec::new();
        let mut theme_roots = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = vec![name.to_owned()];
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            for base in &base_paths {
                watched.push(base.join(&name));
            }
            let Some((theme, inherits, index_path, roots)) = Theme::read(&base_paths, &name) else {
                continue;
            };
            watched.push(index_path);
            theme_roots.push((themes.len(), roots));
            themes.push(theme);
            // Parents in their order, each before the next one's parents.
            pending.extend(inherits.into_iter().rev());
        }
        if !seen.contains(FALLBACK) {
            for base in &base_paths {
                watched.push(base.join(FALLBACK));
            }
            if let Some((theme, _, index_path, roots)) = Theme::read(&base_paths, FALLBACK) {
                watched.push(index_path);
                theme_roots.push((themes.len(), roots));
                themes.push(theme);
            }
        }
        watch_theme_folders(&themes, &theme_roots, &mut watched);
        let bases = base_paths
            .iter()
            .filter(|base| base.is_dir())
            .cloned()
            .map(Folder::new)
            .collect();
        Self {
            themes,
            bases,
            base_paths,
            watched: watched.entries,
            revision,
        }
    }

    /// The file of an icon meant to be `size` pixels at `scale`.
    pub fn find(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        self.find_first(&[icon], size, scale).map(|(_, file)| file)
    }

    /// The first of `names` the theme has and its file, before any a theme
    /// it inherits from has, as the names of a file's type go from its own
    /// to generic ones. Leading names sharing the first name's symbolic or
    /// full-color form are searched through every theme and base directory
    /// before falling back to trailing names of the other form.
    pub fn find_first<'a, N: AsRef<str>>(
        &self,
        names: &'a [N],
        size: u32,
        scale: u32,
    ) -> Option<(&'a str, PathBuf)> {
        let first_symbolic = names
            .first()
            .is_some_and(|name| name.as_ref().ends_with("-symbolic"));
        let leading = names
            .iter()
            .take_while(|name| name.as_ref().ends_with("-symbolic") == first_symbolic)
            .count();
        let rounds = if leading == 0 || leading == names.len() {
            [names, &[]]
        } else {
            [&names[..leading], &names[leading..]]
        };
        rounds.into_iter().find_map(|round| {
            self.themes
                .iter()
                .find_map(|theme| {
                    round.iter().find_map(|name| {
                        let name = name.as_ref();
                        Some((name, theme.find(name, size, scale)?))
                    })
                })
                .or_else(|| {
                    round.iter().find_map(|name| {
                        let name = name.as_ref();
                        self.bases
                            .iter()
                            .find_map(|base| base.file(name).map(|file| (name, file)))
                    })
                })
        })
    }
}

/// The file of an icon an app keeps in a `folder` of its own, as a tray
/// icon can: in the folder itself, or laid out under it as the hicolor
/// theme lays its icons out.
pub fn in_folder(folder: &Path, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
    EXTENSIONS
        .iter()
        .map(|extension| folder.join(format!("{icon}.{extension}")))
        .find(|file| file.is_file())
        .or_else(|| {
            let root = folder.join(FALLBACK);
            if !root.is_dir() {
                return None;
            }
            let fallback = IconTheme::cached(FALLBACK);
            let specs = &fallback.themes.first()?.specs;
            let theme = Theme {
                specs: Vec::new(),
                directories: directories_for(specs, &[root]),
            };
            theme.find(icon, size, scale)
        })
}

impl Theme {
    fn read(bases: &[PathBuf], name: &str) -> Option<(Self, Vec<String>, PathBuf, Vec<PathBuf>)> {
        let roots: Vec<PathBuf> = bases
            .iter()
            .map(|base| base.join(name))
            .filter(|root| root.is_dir())
            .collect();
        let (index_path, index) = roots.iter().find_map(|root| {
            let path = root.join("index.theme");
            std::fs::read_to_string(&path).ok().map(|text| (path, text))
        })?;
        let (specs, inherits) = parse_index(&index);
        let directories = directories_for(&specs, &roots);
        Some((Self { specs, directories }, inherits, index_path, roots))
    }

    fn find(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        let exact = self
            .directories
            .iter()
            .filter(|directory| directory.spec.matches(size, scale))
            .find_map(|directory| directory.file(icon));
        exact.or_else(|| {
            self.directories
                .iter()
                .filter(|directory| !directory.spec.matches(size, scale))
                .filter_map(|directory| {
                    let file = directory.file(icon)?;
                    Some((directory.spec.distance(size, scale), file))
                })
                .min_by_key(|(distance, _)| *distance)
                .map(|(_, file)| file)
        })
    }
}

impl Directory {
    fn file(&self, icon: &str) -> Option<PathBuf> {
        self.folders.iter().find_map(|folder| folder.file(icon))
    }
}

fn directories_for(specs: &[Spec], roots: &[PathBuf]) -> Vec<Directory> {
    specs
        .iter()
        .filter_map(|spec| {
            let folders: Vec<Folder> = roots
                .iter()
                .map(|root| root.join(&spec.path))
                .filter(|path| path.is_dir())
                .map(Folder::new)
                .collect();
            (!folders.is_empty()).then(|| Directory {
                spec: spec.clone(),
                folders,
            })
        })
        .collect()
}

impl Spec {
    fn matches(&self, size: u32, scale: u32) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.kind {
            Kind::Fixed => self.size == size,
            Kind::Scalable => (self.min..=self.max).contains(&size),
            Kind::Threshold => (self.size.saturating_sub(self.threshold)
                ..=self.size.saturating_add(self.threshold))
                .contains(&size),
        }
    }

    /// How far it is from `size` at `scale`, in pixels. An index theme is
    /// any file, so its sizes are taken as large as they come, never
    /// wrapping round to look near.
    fn distance(&self, size: u32, scale: u32) -> u32 {
        let wanted = size.saturating_mul(scale);
        let (low, high) = match self.kind {
            Kind::Fixed => (self.size, self.size),
            Kind::Scalable => (self.min, self.max),
            Kind::Threshold => (
                self.size.saturating_sub(self.threshold),
                self.size.saturating_add(self.threshold),
            ),
        };
        let (low, high) = (
            low.saturating_mul(self.scale),
            high.saturating_mul(self.scale),
        );
        if wanted < low {
            low - wanted
        } else {
            wanted.saturating_sub(high)
        }
    }
}

#[derive(Default)]
struct Watched {
    entries: Vec<(PathBuf, Option<SystemTime>)>,
    seen: HashSet<PathBuf>,
}

impl Watched {
    fn push(&mut self, path: PathBuf) {
        if self.entries.len() < MAX_WATCHED_PATHS && self.seen.insert(path.clone()) {
            let mtime = modified(&path);
            self.entries.push((path, mtime));
        }
    }
}

fn watch_theme_folders(
    themes: &[Theme],
    theme_roots: &[(usize, Vec<PathBuf>)],
    watched: &mut Watched,
) {
    // Existing leaf folders go first so real icon directories keep priority
    // if a theme hits MAX_WATCHED_PATHS.
    for theme in themes {
        for directory in &theme.directories {
            for folder in &directory.folders {
                watched.push(folder.path.clone());
            }
        }
    }
    for (index, roots) in theme_roots {
        for spec in &themes[*index].specs {
            if !is_relative_subpath(Path::new(&spec.path)) {
                continue;
            }
            for root in roots {
                let target = root.join(&spec.path);
                if !target.is_dir()
                    && let Some(ancestor) = nearest_existing_ancestor(root, &target)
                {
                    watched.push(ancestor);
                }
            }
        }
    }
}

fn is_relative_subpath(path: &Path) -> bool {
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
}

fn nearest_existing_ancestor(root: &Path, target: &Path) -> Option<PathBuf> {
    let mut current = target.parent()?;
    while current != root && current.starts_with(root) {
        if current.is_dir() {
            return Some(current.to_owned());
        }
        current = current.parent()?;
    }
    None
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

fn parse_index(text: &str) -> (Vec<Spec>, Vec<String>) {
    let mut sections: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    let mut current: Option<&str> = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            current = Some(name);
            sections.entry(name).or_default();
        } else if let Some((key, value)) = line.split_once('=')
            && let Some(section) = current
        {
            sections
                .entry(section)
                .or_default()
                .entry(key.trim())
                .or_insert(value.trim());
        }
    }
    let header = sections.get("Icon Theme");
    let list = |key: &str| {
        header
            .and_then(|entries| entries.get(key).copied())
            .into_iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|item| !item.is_empty())
    };
    let directories = list("Directories")
        .chain(list("ScaledDirectories"))
        .filter_map(|path| {
            let entries = sections.get(path)?;
            let number = |key: &str| entries.get(key).and_then(|value| value.parse().ok());
            let size = number("Size")?;
            Some(Spec {
                path: path.to_owned(),
                size,
                scale: number("Scale").unwrap_or(1),
                kind: match entries.get("Type").copied() {
                    Some("Fixed") => Kind::Fixed,
                    Some("Scalable") => Kind::Scalable,
                    _ => Kind::Threshold,
                },
                min: number("MinSize").unwrap_or(size),
                max: number("MaxSize").unwrap_or(size),
                threshold: number("Threshold").unwrap_or(2),
            })
        })
        .collect();
    let inherits = list("Inherits").map(ToOwned::to_owned).collect();
    (directories, inherits)
}

fn base_directories() -> Vec<PathBuf> {
    std::iter::once(meridian_dirs::home().join(".icons"))
        .chain(
            meridian_dirs::data_folders()
                .into_iter()
                .map(|folder| folder.join("icons")),
        )
        .chain(std::iter::once(PathBuf::from("/usr/share/pixmaps")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = "# comment=ignored\n\
        [Icon Theme]\n\
        Name=Test\n\
        Inherits=Parent, Other\n\
        Directories=16x16/actions,scalable/actions,symbolic/ui\n\
        \n\
        [16x16/actions]\nSize=16\nType=Fixed\n\
        [scalable/actions]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n\
        [symbolic/ui]\nSize=16\nScale=2\n";

    #[test]
    fn an_index_lists_its_directories_and_parents() {
        let (directories, inherits) = parse_index(INDEX);
        assert_eq!(inherits, ["Parent", "Other"]);
        assert_eq!(directories.len(), 3);
        assert_eq!(directories[0].kind, Kind::Fixed);
        assert_eq!((directories[1].min, directories[1].max), (8, 512));
        assert_eq!(
            (
                directories[2].kind,
                directories[2].scale,
                directories[2].threshold
            ),
            (Kind::Threshold, 2, 2)
        );
    }

    #[test]
    fn sizes_match_by_the_kind_of_directory() {
        let (directories, _) = parse_index(INDEX);
        assert!(directories[0].matches(16, 1) && !directories[0].matches(17, 1));
        assert!(directories[1].matches(256, 1) && !directories[1].matches(16, 2));
        assert!(directories[2].matches(18, 2) && !directories[2].matches(19, 2));
        assert_eq!(directories[0].distance(24, 1), 8);
        assert_eq!(directories[1].distance(4, 1), 4);
    }

    #[test]
    fn sizes_past_what_a_number_holds_are_far_from_any_asked_for() {
        let (directories, _) = parse_index(
            "[Icon Theme]\nDirectories=huge,wide\n\
             [huge]\nSize=2147483648\nScale=2\nType=Fixed\n\
             [wide]\nSize=4294967294\nThreshold=4\n",
        );
        assert!(directories[0].distance(16, 1) > 1 << 30);
        assert!(directories[1].matches(4_294_967_295, 1));
        assert!(directories[1].distance(16, 1) > 1 << 30);
    }

    #[test]
    fn an_icon_is_found_in_the_theme_before_its_parents_and_then_unthemed() {
        let base = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = base.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Child/index.theme",
            "[Icon Theme]\nInherits=Parent\nDirectories=a,missing\n\
             [a]\nSize=16\n[missing]\nSize=32\n",
        );
        write(
            "Parent/index.theme",
            "[Icon Theme]\nDirectories=b\n[b]\nSize=16\n",
        );
        write("Child/a/one.svg", "");
        write("Parent/b/one.svg", "");
        write("Parent/b/two.png", "");
        write("Child/a/legacy.xpm", "");
        write("Parent/b/legacy.png", "");
        write("pixmaps/four.svg", "");
        let theme = IconTheme::load_in(
            vec![base.path().to_owned(), base.path().join("pixmaps")],
            "Child",
        );
        // Non-existent subdirectories are pruned at load time.
        assert_eq!(theme.themes[0].directories.len(), 1);
        assert_eq!(
            theme.find("one", 16, 1),
            Some(base.path().join("Child/a/one.svg"))
        );
        assert_eq!(
            theme.find("two", 16, 1),
            Some(base.path().join("Parent/b/two.png"))
        );
        // .xpm is ignored so lookup falls through to the parent's .png.
        assert_eq!(
            theme.find("legacy", 16, 1),
            Some(base.path().join("Parent/b/legacy.png"))
        );
        assert_eq!(
            theme.find("four", 16, 1),
            Some(base.path().join("pixmaps/four.svg"))
        );
        assert_eq!(theme.find("three", 16, 1), None);
    }

    #[test]
    fn watched_modification_times_invalidate_when_a_root_changes() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("Theme");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(
            root.join("index.theme"),
            "[Icon Theme]\nDirectories=a\n[a]\nSize=16\n",
        )
        .unwrap();
        let theme = IconTheme::load_in(vec![base.path().to_owned()], "Theme");
        assert!(theme.watched_current());
        let later = SystemTime::now() + std::time::Duration::from_mins(1);
        std::fs::File::open(&root)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(!theme.watched_current());
    }

    #[test]
    fn leaf_icon_folder_changes_invalidate_without_touching_theme_root() {
        let base = tempfile::tempdir().unwrap();
        let hicolor = base.path().join("hicolor");
        let apps = hicolor.join("scalable/apps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(
            hicolor.join("index.theme"),
            "[Icon Theme]\nDirectories=scalable/apps,scalable/actions\n\
             [scalable/apps]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n\
             [scalable/actions]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n",
        )
        .unwrap();
        let hicolor_mtime = modified(&hicolor);
        let apps_mtime = modified(&apps);
        let theme = IconTheme::load_in(vec![base.path().to_owned()], "Meridian");
        assert_eq!(theme.find("demo", 48, 1), None);
        assert!(theme.watched_current());

        std::fs::write(apps.join("demo.svg"), "<svg/>").unwrap();
        if modified(&apps) == apps_mtime {
            let later = SystemTime::now() + std::time::Duration::from_secs(2);
            std::fs::File::open(&apps)
                .unwrap()
                .set_modified(later)
                .unwrap();
        }
        assert_eq!(
            modified(&hicolor),
            hicolor_mtime,
            "writing into scalable/apps leaves hicolor mtime unchanged"
        );
        assert!(
            !theme.watched_current(),
            "adding an svg to preexisting scalable/apps invalidates the theme"
        );
        let reloaded = IconTheme::load_in(vec![base.path().to_owned()], "Meridian");
        assert_eq!(reloaded.find("demo", 48, 1), Some(apps.join("demo.svg")));
    }

    #[test]
    fn missing_spec_folder_watches_nearest_existing_ancestor() {
        let base = tempfile::tempdir().unwrap();
        let hicolor = base.path().join("hicolor");
        let scalable = hicolor.join("scalable");
        std::fs::create_dir_all(&scalable).unwrap();
        std::fs::write(
            hicolor.join("index.theme"),
            "[Icon Theme]\nDirectories=scalable/apps\n\
             [scalable/apps]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n",
        )
        .unwrap();
        let hicolor_mtime = modified(&hicolor);
        let scalable_mtime = modified(&scalable);
        let theme = IconTheme::load_in(vec![base.path().to_owned()], "Meridian");
        assert!(theme.watched_current());

        let apps = scalable.join("apps");
        std::fs::create_dir(&apps).unwrap();
        if modified(&scalable) == scalable_mtime {
            let later = SystemTime::now() + std::time::Duration::from_secs(2);
            std::fs::File::open(&scalable)
                .unwrap()
                .set_modified(later)
                .unwrap();
        }
        assert_eq!(modified(&hicolor), hicolor_mtime);
        assert!(
            !theme.watched_current(),
            "creating scalable/apps under preexisting scalable invalidates the theme"
        );
    }

    #[test]
    fn invalidate_cache_advances_revision_and_watched_paths_deduplicate() {
        let base = tempfile::tempdir().unwrap();
        let hicolor = base.path().join("hicolor");
        std::fs::create_dir_all(hicolor.join("scalable/apps")).unwrap();
        std::fs::write(
            hicolor.join("index.theme"),
            "[Icon Theme]\nDirectories=scalable/apps,scalable/apps,../outside\n\
             [scalable/apps]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n\
             [../outside]\nSize=48\n",
        )
        .unwrap();
        let before = IconTheme::revision();
        let theme = IconTheme::load_in(
            vec![base.path().to_owned(), base.path().to_owned()],
            "hicolor",
        );
        assert_eq!(theme.loaded_revision(), before);
        let watched: Vec<&Path> = theme.watched_paths().collect();
        let unique: HashSet<&Path> = watched.iter().copied().collect();
        assert_eq!(watched.len(), unique.len());
        assert!(unique.contains(hicolor.join("scalable/apps").as_path()));
        assert!(!unique.contains(base.path().join("outside").as_path()));

        IconTheme::invalidate_cache();
        assert!(IconTheme::revision() > before);
    }

    #[test]
    fn of_several_names_the_first_the_theme_has_comes_before_its_parents() {
        let base = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = base.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Child/index.theme",
            "[Icon Theme]\nInherits=Parent\nDirectories=a\n[a]\nSize=16\n",
        );
        write(
            "Parent/index.theme",
            "[Icon Theme]\nDirectories=b\n[b]\nSize=16\n",
        );
        for file in [
            "Child/a/generic.svg",
            "Child/a/generic-symbolic.svg",
            "Child/a/plain.svg",
            "Parent/b/specific.svg",
            "Parent/b/specific-symbolic.svg",
            "Parent/b/plain-symbolic.svg",
            "pixmaps/loose.png",
        ] {
            write(file, "");
        }
        let theme = IconTheme::load_in(
            vec![base.path().to_owned(), base.path().join("pixmaps")],
            "Child",
        );
        let first = |names: &[&str]| {
            theme
                .find_first(names, 16, 1)
                .map(|(name, file)| (name.to_owned(), file))
        };
        let at = |path: &str| base.path().join(path);
        assert_eq!(
            first(&["specific", "generic"]),
            Some(("generic".to_owned(), at("Child/a/generic.svg")))
        );
        assert_eq!(
            first(&["specific-symbolic", "generic-symbolic"]),
            Some((
                "generic-symbolic".to_owned(),
                at("Child/a/generic-symbolic.svg")
            ))
        );
        assert_eq!(
            first(&["specific-symbolic", "generic"]),
            Some((
                "specific-symbolic".to_owned(),
                at("Parent/b/specific-symbolic.svg")
            )),
            "a symbolic icon asked for first"
        );
        assert_eq!(
            first(&["specific", "generic-symbolic"]),
            Some(("specific".to_owned(), at("Parent/b/specific.svg"))),
            "a full-color icon in an inherited theme comes before a symbolic fallback"
        );
        assert_eq!(
            first(&["loose", "generic-symbolic"]),
            Some(("loose".to_owned(), at("pixmaps/loose.png"))),
            "a full-color icon in a base directory comes before a symbolic fallback"
        );
        assert_eq!(
            first(&["missing", "generic-symbolic"]),
            Some((
                "generic-symbolic".to_owned(),
                at("Child/a/generic-symbolic.svg")
            ))
        );
        assert_eq!(
            first(&["plain", "plain-symbolic"]),
            Some(("plain".to_owned(), at("Child/a/plain.svg")))
        );
        assert_eq!(
            first(&["none", "loose"]),
            Some(("loose".to_owned(), at("pixmaps/loose.png")))
        );
        assert_eq!(first(&["none", "neither"]), None);
    }

    fn workspace_icons() -> Option<PathBuf> {
        let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/icons");
        if icons.is_dir() {
            return Some(icons);
        }
        assert!(
            !Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml")).is_file(),
            "missing workspace icon directory at {}",
            icons.display()
        );
        None
    }

    #[test]
    fn meridians_theme_has_icons_for_file_types_devices_and_its_own_names() {
        let Some(icons) = workspace_icons() else {
            return;
        };
        let theme = IconTheme::load_in(vec![icons], "Meridian");
        // Names as a file's type gives them: its own, then a generic one.
        let shown = |names: &[&str], size| {
            let (_, file) = theme.find_first(names, size, 1).unwrap();
            let file = file.canonicalize().unwrap();
            file.file_stem().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(
            shown(&["text-x-csrc", "text-x-generic"], 64),
            "text-x-script"
        );
        assert_eq!(
            shown(&["text-rust-symbolic", "text-x-generic-symbolic"], 16),
            "text-x-script-symbolic"
        );
        assert_eq!(
            shown(&["application-pdf", "x-office-document"], 48),
            "application-pdf"
        );
        assert_eq!(
            shown(
                &["application-pdf-symbolic", "x-office-document-symbolic"],
                16
            ),
            "x-office-document-symbolic"
        );
        assert_eq!(
            shown(&["application-zip", "package-x-generic"], 32),
            "package-x-generic"
        );
        assert_eq!(
            shown(&["application-octet-stream", "application-x-generic"], 64),
            "application-x-generic"
        );
        // As a disk names a drive, and a device its microphone.
        assert_eq!(
            shown(&["drive-harddisk-solidstate", "drive-harddisk"], 48),
            "drive-harddisk"
        );
        assert_eq!(
            shown(&["audio-input-microphone-symbolic"], 16),
            "microphone-symbolic"
        );
        // Names Meridian's own parts give, as the widgets show them.
        for name in [
            "view-refresh-symbolic",
            "network-wireless-signal-good-symbolic",
            "preferences-system-privacy-symbolic",
            "accessories-calculator-symbolic",
            "emblem-ok-symbolic",
            "emoji-food-symbolic",
        ] {
            assert_eq!(shown(&[name], 16), name);
        }
        assert_eq!(
            shown(&["preferences-system-time-symbolic"], 16),
            "emoji-recent-symbolic"
        );
    }

    #[test]
    fn meridians_theme_has_drawings_of_its_own_for_16_and_24_pixels_at_any_scale() {
        let Some(icons) = workspace_icons() else {
            return;
        };
        let theme = IconTheme::load_in(vec![icons], "Meridian");
        let folder = |name, size, scale| {
            let (_, file) = theme.find_first(&[name], size, scale).unwrap();
            let folder = file.parent().unwrap();
            let size_folder = folder.parent().unwrap().file_name().unwrap();
            format!(
                "{}/{}",
                size_folder.to_string_lossy(),
                folder.file_name().unwrap().to_string_lossy()
            )
        };
        for (name, context) in [
            ("folder", "places"),
            ("x-office-document", "mimetypes"),
            ("computer", "devices"),
        ] {
            assert_eq!(folder(name, 16, 1), format!("16x16/{context}"));
            assert_eq!(folder(name, 24, 1), format!("24x24/{context}"));
            assert_eq!(folder(name, 32, 1), format!("scalable/{context}"));
            // Small icons keep their own drawing at 2x and 3x, drawn larger
            // instead of switching to the 24 px or scalable drawing.
            assert_eq!(folder(name, 16, 2), format!("16x16@2/{context}"));
            assert_eq!(folder(name, 24, 2), format!("24x24@2/{context}"));
            assert_eq!(folder(name, 16, 3), format!("16x16@3/{context}"));
            assert_eq!(folder(name, 24, 3), format!("24x24@3/{context}"));
        }
    }

    #[test]
    fn meridians_symbolic_icons_are_drawn_on_the_24_grid_from_24_pixels() {
        let Some(icons) = workspace_icons() else {
            return;
        };
        let theme = IconTheme::load_in(vec![icons], "Meridian");
        let folder = |size, scale| {
            let (_, file) = theme.find_first(&["folder-symbolic"], size, scale).unwrap();
            let folder = file.parent().unwrap().parent().unwrap();
            folder.file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(folder(16, 1), "symbolic");
        assert_eq!(folder(23, 1), "symbolic");
        assert_eq!(folder(16, 2), "symbolic@2");
        assert_eq!(folder(16, 3), "symbolic@3");
        assert_eq!(folder(24, 1), "symbolic-24");
        assert_eq!(folder(32, 1), "symbolic-24");
        assert_eq!(folder(24, 2), "symbolic-24@2");
        assert_eq!(folder(64, 2), "symbolic-24@2");
        assert_eq!(folder(24, 3), "symbolic-24@3");
        assert_eq!(folder(64, 3), "symbolic-24@3");
    }
}
