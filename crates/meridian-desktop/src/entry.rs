//! A desktop entry: an app as its `.desktop` file describes it.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    KeyFile,
    exec::{self, Fields, Target},
};

const GROUP: &str = "Desktop Entry";

/// An app's desktop entry, by its desktop file id. Clones share the file
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    id: String,
    path: PathBuf,
    file: Arc<KeyFile>,
}

/// An icon as an entry names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Icon {
    /// One of the icon theme's.
    Named(String),
    /// A picture's file.
    File(PathBuf),
}

impl Icon {
    /// The icon `name` stands for: the picture at an absolute path, else
    /// the theme's icon of that name, without the image file extension
    /// some entries give it.
    pub fn of(name: &str) -> Self {
        if name.starts_with('/') {
            return Self::File(PathBuf::from(name));
        }
        let named = [".png", ".svg", ".svgz", ".xpm"]
            .into_iter()
            .find_map(|extension| name.strip_suffix(extension))
            .unwrap_or(name);
        Self::Named(named.to_owned())
    }
}

/// One of the things an entry offers to do beside opening it, as
/// `[Desktop Action id]` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    /// In the session's language.
    pub name: String,
    pub icon: Option<Icon>,
    exec: Option<String>,
}

impl DesktopEntry {
    /// The entry `path` holds, as the desktop file id `id`; none for a
    /// file that cannot be read or holds no `[Desktop Entry]`.
    pub fn load(id: impl Into<String>, path: &Path) -> Option<Self> {
        let file = KeyFile::load(path).ok()?;
        Self::of(id, path, file)
    }

    /// The entry `file` says, read from `path`.
    pub fn of(id: impl Into<String>, path: &Path, file: KeyFile) -> Option<Self> {
        file.has_group(GROUP).then(|| Self {
            id: id.into(),
            path: path.to_owned(),
            file: Arc::new(file),
        })
    }

    /// Its desktop file id, `org.example.App.desktop`.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Its id without `.desktop`, as the app's windows name it.
    pub fn app_id(&self) -> &str {
        self.id.strip_suffix(".desktop").unwrap_or(&self.id)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file as it was read, for keys this does not name.
    pub fn file(&self) -> &KeyFile {
        &self.file
    }

    pub fn string(&self, key: &str) -> Option<String> {
        self.file.string(GROUP, key)
    }

    pub fn locale_string(&self, key: &str) -> Option<String> {
        self.file.locale_string(GROUP, key)
    }

    pub fn strings(&self, key: &str) -> Vec<String> {
        self.file.strings(GROUP, key).unwrap_or_default()
    }

    pub fn boolean(&self, key: &str) -> bool {
        self.file.boolean(GROUP, key).unwrap_or(false)
    }

    /// `Application`, `Link` or `Directory`.
    pub fn kind(&self) -> Option<String> {
        self.string("Type")
    }

    pub fn name(&self) -> String {
        self.locale_string("Name").unwrap_or_default()
    }

    pub fn generic_name(&self) -> Option<String> {
        self.locale_string("GenericName")
    }

    pub fn comment(&self) -> Option<String> {
        self.locale_string("Comment")
    }

    pub fn icon(&self) -> Option<Icon> {
        self.icon_name().map(|name| Icon::of(&name))
    }

    fn icon_name(&self) -> Option<String> {
        self.locale_string("Icon").filter(|icon| !icon.is_empty())
    }

    pub fn exec(&self) -> Option<String> {
        self.string("Exec").filter(|exec| !exec.is_empty())
    }

    /// The program its command line runs, as written there.
    pub fn program(&self) -> Option<String> {
        exec::split(&self.exec()?)?.into_iter().next()
    }

    /// The folder it is run in, when it names one.
    pub fn working_folder(&self) -> Option<PathBuf> {
        self.string("Path")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    }

    pub fn terminal(&self) -> bool {
        self.boolean("Terminal")
    }

    pub fn categories(&self) -> Vec<String> {
        self.strings("Categories")
    }

    /// Words it is found by beside its names, in the session's language.
    pub fn keywords(&self) -> Vec<String> {
        self.file
            .locale_strings(GROUP, "Keywords")
            .unwrap_or_default()
    }

    /// The file types it opens.
    pub fn mime_types(&self) -> Vec<String> {
        self.strings("MimeType")
    }

    pub fn no_display(&self) -> bool {
        self.boolean("NoDisplay")
    }

    /// Hidden is an entry taken away: one of the same id further down
    /// the data folders is not to be shown either.
    pub fn hidden(&self) -> bool {
        self.boolean("Hidden")
    }

    /// Started through D-Bus under its id, not by its command line.
    pub fn dbus_activatable(&self) -> bool {
        self.boolean("DBusActivatable")
    }

    pub fn startup_wm_class(&self) -> Option<String> {
        self.string("StartupWMClass")
            .filter(|class| !class.is_empty())
    }

    /// The actions its `Actions` key names that have a group of their
    /// own.
    pub fn actions(&self) -> Vec<Action> {
        self.strings("Actions")
            .into_iter()
            .filter_map(|id| {
                let group = format!("Desktop Action {id}");
                let name = self.file.locale_string(&group, "Name")?;
                Some(Action {
                    icon: self
                        .file
                        .locale_string(&group, "Icon")
                        .filter(|icon| !icon.is_empty())
                        .map(|icon| Icon::of(&icon)),
                    exec: self.file.string(&group, "Exec"),
                    name,
                    id,
                })
            })
            .collect()
    }

    /// Whether it is shown in a list of apps on the desktops named
    /// `desktops`, as `XDG_CURRENT_DESKTOP` names them: not when it is
    /// hidden, says it is not displayed, is for other desktops, or its
    /// `TryExec` program is not there.
    pub fn shows_on(&self, desktops: &[String]) -> bool {
        !self.no_display() && !self.hidden() && self.shown_in(desktops) && self.runnable()
    }

    /// [`Self::shows_on`] the desktops the session names.
    pub fn shows(&self) -> bool {
        self.shows_on(&current_desktops())
    }

    /// Whether `OnlyShowIn` and `NotShowIn` let it show on `desktops`:
    /// the first of them either list names decides.
    pub fn shown_in(&self, desktops: &[String]) -> bool {
        let only = self.file.strings(GROUP, "OnlyShowIn");
        let not = self.strings("NotShowIn");
        for desktop in desktops {
            if only.as_ref().is_some_and(|only| only.contains(desktop)) {
                return true;
            }
            if not.contains(desktop) {
                return false;
            }
        }
        only.is_none()
    }

    /// Whether it is an app that can be started: one with a command line
    /// or started through D-Bus, its `TryExec` program there.
    pub fn startable(&self) -> bool {
        self.kind().as_deref() == Some("Application")
            && (self.exec().is_some() || self.dbus_activatable())
            && self.runnable()
    }

    /// Whether its `TryExec` program, if it names one, is there to run.
    pub fn runnable(&self) -> bool {
        self.string("TryExec")
            .filter(|program| !program.is_empty())
            .is_none_or(|program| find_program(&program).is_some())
    }

    /// The command lines it runs to open `targets`; none without a
    /// command line it can be split into.
    pub fn commands(&self, targets: &[Target]) -> Option<Vec<Vec<String>>> {
        self.commands_of(&self.exec()?, targets)
    }

    /// The command lines `action` runs.
    pub fn action_commands(&self, action: &Action) -> Option<Vec<Vec<String>>> {
        self.commands_of(action.exec.as_deref()?, &[])
    }

    fn commands_of(&self, exec: &str, targets: &[Target]) -> Option<Vec<Vec<String>>> {
        let words = exec::words(exec)?;
        let name = self.name();
        let icon = self.icon_name();
        let fields = Fields {
            icon: icon.as_deref(),
            name: &name,
            location: &self.path,
        };
        Some(exec::commands(&words, targets, fields)).filter(|commands| {
            commands
                .iter()
                .all(|command| command.first().is_some_and(|program| !program.is_empty()))
        })
    }
}

/// The desktops the session says it is, most specific first, from
/// `XDG_CURRENT_DESKTOP`.
pub fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Where `program` is: itself when it is a path, else the first file of
/// that name on `PATH` that can be run.
pub fn find_program(program: &str) -> Option<PathBuf> {
    let runnable = |path: &Path| {
        rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok() && path.is_file()
    };
    if program.contains('/') {
        let path = PathBuf::from(program);
        return runnable(&path).then_some(path);
    }
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|folder| folder.join(program))
        .find(|path| runnable(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str) -> DesktopEntry {
        DesktopEntry::of(
            "org.example.Editor.desktop",
            Path::new("/usr/share/applications/org.example.Editor.desktop"),
            KeyFile::parse(text),
        )
        .unwrap()
    }

    fn desktops(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn an_entry_tells_its_keys_and_actions() {
        let editor = entry(
            "[Desktop Entry]\nType=Application\nName=Editor\nIcon=editor\n\
             Exec=editor %U\nCategories=Utility;TextEditor;\nMimeType=text/plain;\n\
             Actions=new;missing;\nStartupWMClass=Editor\n\
             [Desktop Action new]\nName=New Window\nExec=editor --new-window\n",
        );
        assert_eq!(editor.app_id(), "org.example.Editor");
        assert_eq!(editor.kind().as_deref(), Some("Application"));
        assert_eq!(editor.categories(), ["Utility", "TextEditor"]);
        assert_eq!(editor.mime_types(), ["text/plain"]);
        assert_eq!(editor.startup_wm_class().as_deref(), Some("Editor"));
        assert_eq!(editor.icon(), Some(Icon::Named("editor".to_owned())));
        assert_eq!(editor.program().as_deref(), Some("editor"));
        assert_eq!(Icon::of("editor.png"), Icon::Named("editor".to_owned()));
        assert_eq!(
            Icon::of("/opt/editor/icon.png"),
            Icon::File(PathBuf::from("/opt/editor/icon.png"))
        );
        let actions = editor.actions();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].name, "New Window");
        assert_eq!(
            editor.action_commands(&actions[0]),
            Some(vec![vec!["editor".to_owned(), "--new-window".to_owned()]])
        );
        assert_eq!(
            editor.commands(&[Target::Path(PathBuf::from("/tmp/a"))]),
            Some(vec![vec!["editor".to_owned(), "file:///tmp/a".to_owned()]])
        );
    }

    #[test]
    fn the_first_desktop_named_decides_where_it_shows() {
        let only = entry("[Desktop Entry]\nOnlyShowIn=Meridian;Other;\n");
        let not = entry("[Desktop Entry]\nNotShowIn=Other;\n");
        let both = entry("[Desktop Entry]\nOnlyShowIn=Meridian;\nNotShowIn=Other;\n");
        assert!(only.shown_in(&desktops(&["Meridian"])));
        assert!(!only.shown_in(&desktops(&["Third"])));
        assert!(!only.shown_in(&[]));
        assert!(!not.shown_in(&desktops(&["Other", "Meridian"])));
        assert!(not.shown_in(&desktops(&["Meridian"])));
        assert!(both.shown_in(&desktops(&["Meridian", "Other"])));
        assert!(!both.shown_in(&desktops(&["Other", "Meridian"])));
    }

    #[test]
    fn hidden_undisplayed_and_missing_programs_do_not_show() {
        let on = desktops(&["Meridian"]);
        assert!(entry("[Desktop Entry]\nTryExec=sh\n").shows_on(&on));
        assert!(!entry("[Desktop Entry]\nTryExec=no-such-program-here\n").shows_on(&on));
        assert!(!entry("[Desktop Entry]\nTryExec=/no/such/program\n").shows_on(&on));
        assert!(!entry("[Desktop Entry]\nNoDisplay=true\n").shows_on(&on));
        assert!(!entry("[Desktop Entry]\nHidden=true\n").shows_on(&on));
        assert!(find_program("sh").is_some());
    }

    fn run(exec: &str, target: &Path) -> Vec<Vec<String>> {
        entry(&format!(
            "[Desktop Entry]\nType=Application\nName=Viewer\nExec={exec}\n"
        ))
        .commands(&[Target::Path(target.to_owned())])
        .unwrap()
    }

    #[test]
    fn a_name_filled_in_a_shell_s_quotes_stays_one_word_of_it() {
        let target = Path::new("/tmp/a'b$(touch x)");
        let quoted = r"cat '/tmp/a'\''b$(touch x)'";
        assert_eq!(run(r#"sh -c "cat %f""#, target), [["sh", "-c", quoted]]);
        assert_eq!(run("sh -c 'cat %f'", target), [["sh", "-c", quoted]]);
        assert_eq!(
            run("foo --file=%f", target),
            [["foo", "--file=/tmp/a'b$(touch x)"]]
        );
    }

    #[test]
    fn a_shell_handed_a_name_does_not_run_what_it_holds() {
        let folder = tempfile::tempdir().unwrap();
        let ran = folder.path().join("ran");
        let target = PathBuf::from(format!("/tmp/a'b$(touch {})", ran.display()));
        let commands = run(r#"sh -c "printf %%s %f""#, &target);
        let [command] = commands.as_slice() else {
            panic!("one command: {commands:?}");
        };
        let output = std::process::Command::new(&command[0])
            .args(&command[1..])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, target.as_os_str().as_encoded_bytes());
        assert!(!ran.exists(), "the name ran");
    }

    #[test]
    fn a_shell_with_quoted_field_codes_does_not_run_what_a_name_holds() {
        let folder = tempfile::tempdir().unwrap();
        let ran = folder.path().join("ran");
        let single_target = PathBuf::from(format!("/tmp/a'b$(touch {})", ran.display()));
        let double_target = PathBuf::from(format!(
            r#"/tmp/a"b\c$(touch {})`touch {}`$HOME"#,
            ran.display(),
            ran.display()
        ));
        for (exec, target) in [
            (r#"sh -c "printf %%s '%f'""#, &single_target),
            (r#"sh -c 'printf %%s "%f"'"#, &double_target),
        ] {
            let commands = run(exec, target);
            let [command] = commands.as_slice() else {
                panic!("one command: {commands:?}");
            };
            let output = std::process::Command::new(&command[0])
                .args(&command[1..])
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, target.as_os_str().as_encoded_bytes());
            assert!(!ran.exists(), "the name ran for {exec}");
        }
    }
}
