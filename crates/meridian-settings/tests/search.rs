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
    settings.click(840, 153);
    wait_until("sums not found", || !finds().sums);
    settings.click(840, 208);
    wait_until("windows not found", || !finds().open_windows);
    settings.click(840, 263);
    wait_until("settings not found", || !finds().settings_pages);
}
