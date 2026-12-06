use super::*;

fn pick_found(settings: &Settings, name: &str, search: &str, found: &str) {
    let (x, y) = settings.place(Role::ComboBox, name);
    settings.click_to_open(x, y);
    settings.session.compositor().type_text(search);
    // The search filters a moment after the typing stops.
    std::thread::sleep(SEARCH_DELAY);
    settings.session.compositor().settle();
    settings.click_on(Role::RadioMenuItem, found);
}
const SEARCH_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

fn with_browsers(session: &Session) {
    let applications = session.directory().join("data").join("applications");
    std::fs::create_dir_all(&applications).unwrap();
    for (id, name) in [("alpha", "Alpha Browser"), ("beta", "Beta Browser")] {
        std::fs::write(
            applications.join(format!("{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=true %u\n\
                 MimeType=x-scheme-handler/http;x-scheme-handler/https;text/html;\n"
            ),
        )
        .unwrap();
    }
    // As update-desktop-database leaves it, which GIO finds types by.
    std::fs::write(
        applications.join("mimeinfo.cache"),
        "[MIME Cache]\nx-scheme-handler/http=alpha.desktop;beta.desktop;\n\
         x-scheme-handler/https=alpha.desktop;beta.desktop;\n\
         text/html=alpha.desktop;beta.desktop;\n",
    )
    .unwrap();
    std::fs::write(
        session.directory().join("config").join("mimeapps.list"),
        "[Default Applications]\nx-scheme-handler/http=alpha.desktop\n",
    )
    .unwrap();
}

fn with_terminals(session: &Session) {
    with_browsers(session);
    let applications = session.directory().join("data").join("applications");
    for (id, name) in [
        ("first-term", "First Terminal"),
        ("second-term", "Second Terminal"),
    ] {
        std::fs::write(
            applications.join(format!("{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=true\n\
                 Categories=System;TerminalEmulator;\n"
            ),
        )
        .unwrap();
    }
    let program = session.directory().join("bin").join("xdg-terminal-exec");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(
        session
            .directory()
            .join("config")
            .join("xdg-terminals.list"),
        "first-term.desktop\nother.desktop\n",
    )
    .unwrap();
}

fn mimeapps(settings: &Settings) -> String {
    std::fs::read_to_string(settings.session.directory().join("config/mimeapps.list"))
        .unwrap_or_default()
}

#[test]
fn another_browser_opens_links() {
    let settings = Settings::prepared(Session::builder().size(1600, 900), with_browsers).tall(900);
    settings.open(Page::DefaultApps);
    pick_found(&settings, "Web", "beta", "Beta Browser");
    wait_until("Beta opening links", || {
        let list = mimeapps(&settings);
        [
            "x-scheme-handler/http",
            "x-scheme-handler/https",
            "text/html",
        ]
        .iter()
        .all(|kind| list.contains(&format!("{kind}=beta.desktop")))
    });
}

#[test]
fn the_terminal_chosen_heads_the_list() {
    let settings = Settings::prepared(Session::builder().size(1600, 900), with_terminals).tall(900);
    settings.open(Page::DefaultApps);
    pick_found(&settings, "Terminal", "second", "Second Terminal");
    let list = settings
        .session
        .directory()
        .join("config/xdg-terminals.list");
    wait_until("Second Terminal first", || {
        std::fs::read_to_string(&list).is_ok_and(|listed| {
            listed == "second-term.desktop\nfirst-term.desktop\nother.desktop\n"
        })
    });
}

/// Unblocks a FIFO reader on drop so a panic never leaves a worker thread
/// blocked on an unopened pipe.
struct PipeCleanup(std::path::PathBuf, bool);

impl Drop for PipeCleanup {
    fn drop(&mut self) {
        if !self.1 {
            let _ = rustix::fs::open(
                &self.0,
                rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
                rustix::fs::Mode::empty(),
            );
        }
    }
}

#[test]
fn default_apps_reads_off_the_ui_thread() {
    use std::io::Write as _;

    let settings = Settings::prepared(Session::builder().size(1600, 900), |session| {
        with_browsers(session);
        let pipe = session
            .directory()
            .join("data/applications/blocked.desktop");
        let status = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo failed");
    })
    .tall(900);
    let pipe = settings
        .session
        .directory()
        .join("data/applications/blocked.desktop");
    let mut cleanup = PipeCleanup(pipe.clone(), false);

    settings.open(Page::DefaultApps);
    wait_until("the page answers while the pipe blocks", || {
        settings
            .access()
            .views(APPLICATION)
            .iter()
            .any(|view| view.name == "Default apps for links, files, and media")
    });

    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&pipe)
        .expect("pipe opens for writing");
    writer
        .write_all(
            b"[Desktop Entry]\nType=Application\nName=Piped Browser\nExec=true %u\n\
              MimeType=x-scheme-handler/http;x-scheme-handler/https;text/html;\n",
        )
        .expect("write desktop entry");
    drop(writer);
    cleanup.1 = true;

    let (x, y) = settings.place(Role::ComboBox, "Web");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("piped");
    std::thread::sleep(SEARCH_DELAY);
    settings.session.compositor().settle();
    settings.view(&[], Role::RadioMenuItem, "Piped Browser");
}
