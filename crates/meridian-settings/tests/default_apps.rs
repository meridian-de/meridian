use super::*;

const WEB: (i32, i32) = (600, 140);
const FOUND: (i32, i32) = (855, 212);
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
    settings.click_to_open(WEB.0, WEB.1);
    settings.session.compositor().type_text("beta");
    // The search filters a moment after the typing stops.
    std::thread::sleep(SEARCH_DELAY);
    settings.session.compositor().settle();
    settings.click(FOUND.0, FOUND.1);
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
    const TERMINAL: (i32, i32) = (600, 195);
    const FOUND: (i32, i32) = (855, 267);
    let settings = Settings::prepared(Session::builder().size(1600, 900), with_terminals).tall(900);
    settings.open(Page::DefaultApps);
    settings.click_to_open(TERMINAL.0, TERMINAL.1);
    settings.session.compositor().type_text("second");
    std::thread::sleep(SEARCH_DELAY);
    settings.session.compositor().settle();
    settings.click(FOUND.0, FOUND.1);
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
