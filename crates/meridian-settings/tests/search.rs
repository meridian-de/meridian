use super::*;

#[test]
fn search_finding_only_apps() {
    let settings = Settings::standard();
    settings.open(Page::Search);
    let finds = || {
        settings
            .session
            .config()
            .get::<meridian_config::groups::Search>()
    };
    settings.click_on(Role::ToggleButton, "Calculator");
    wait_until("sums not found", || !finds().sums);
    settings.click_on(Role::ToggleButton, "Open Windows");
    wait_until("windows not found", || !finds().open_windows);
    settings.click_on(Role::ToggleButton, "Settings");
    wait_until("settings not found", || !finds().settings_pages);
}
