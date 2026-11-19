use super::*;

const NOTES: (Role, &str) = (Role::ToggleButton, "Notes");

fn entry(name: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName={name}\nComment=Notes to self\nExec=true\n")
}

fn with_entries(session: &Session) {
    let autostart = session.directory().join("config").join("autostart");
    std::fs::create_dir_all(&autostart).unwrap();
    std::fs::write(autostart.join("notes.desktop"), entry("Notes")).unwrap();
    let applications = session.directory().join("data").join("applications");
    std::fs::create_dir_all(&applications).unwrap();
    std::fs::write(applications.join("zeta-chat.desktop"), entry("Zeta Chat")).unwrap();
}

fn open() -> Settings {
    let settings = Settings::prepared(Session::builder().size(1600, 900), with_entries).tall(900);
    settings.open(Page::Autostart);
    settings
}

fn user_entry(settings: &Settings, name: &str) -> Option<String> {
    std::fs::read_to_string(
        settings
            .session
            .directory()
            .join("config/autostart")
            .join(name),
    )
    .ok()
}

#[test]
fn an_app_turned_off_is_hidden_from_the_session() {
    let settings = open();
    settings.click_on(NOTES.0, NOTES.1);
    wait_until("Notes hidden", || {
        user_entry(&settings, "notes.desktop").is_some_and(|entry| entry.contains("Hidden=true"))
    });
}

#[test]
fn an_app_removed_starts_no_more() {
    let settings = open();
    settings.click_within(&[NOTES], Role::Button, "Remove");
    wait_until("Notes gone", || {
        user_entry(&settings, "notes.desktop").is_none()
    });
}

#[test]
fn an_app_found_by_typing_is_added() {
    let settings = open();
    let (x, y) = settings.place(Role::Button, "Add an App");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("zeta");
    settings.session.compositor().settle();
    settings.keys(&["Return"]);
    wait_until("Zeta Chat added", || {
        user_entry(&settings, "zeta-chat.desktop")
            .is_some_and(|entry| entry.contains("Name=Zeta Chat") && !entry.contains("Hidden"))
    });
}
