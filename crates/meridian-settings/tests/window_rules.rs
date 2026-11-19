use meridian_config::groups;

use super::*;

const CHAT: (Role, &str) = (Role::Panel, "org.example.Chat");

fn add(settings: &Settings) {
    let (x, y) = settings.place(Role::Button, "Add Rule");
    settings.click_to_open(x, y);
}

fn edit_chat(settings: &Settings) {
    let chat = settings.view(&[], CHAT.0, CHAT.1);
    settings.click_to_open(chat.x + chat.width / 3, chat.y + chat.height / 2);
}

fn answer(settings: &Settings, answer: &str) {
    settings.click_on(Role::Button, answer);
}

fn with_a_rule() -> Settings {
    let settings = Settings::start(chat_rule(Session::builder().size(1600, 900)));
    settings.open(Page::WindowRules);
    settings
}

fn chat_rule(session: SessionBuilder) -> SessionBuilder {
    session.config::<groups::WindowRules>(|kept| {
        kept.rules = vec![groups::WindowRule {
            app_id: "org.example.Chat".to_owned(),
            workspace: Some(2),
            ..groups::WindowRule::default()
        }];
    })
}

#[track_caller]
fn wait_rules(settings: &Settings, what: &str, shows: impl Fn(&[groups::WindowRule]) -> bool) {
    wait_until(what, || {
        shows(&settings.session.config().get::<groups::WindowRules>().rules)
    });
}

fn rule(app_id: &str) -> groups::WindowRule {
    groups::WindowRule {
        app_id: app_id.to_owned(),
        ..groups::WindowRule::default()
    }
}

#[test]
fn a_rule_takes_the_app_of_a_window_picked() {
    let settings = with_a_rule();
    add(&settings);
    let (x, y) = settings.place(Role::Button, "Take the App ID of an Open Window");
    settings.click_to_open(x, y);
    settings.click_on(Role::Button, "beside beside");
    answer(&settings, "Add");
    wait_rules(&settings, "a rule for the window beside", |rules| {
        rules.iter().any(|rule| rule.app_id == "beside")
    });
}

#[test]
fn adding_a_rule() {
    let settings = with_a_rule().tall(900);
    add(&settings);
    settings.session.compositor().type_text("org.example.Notes");
    let (x, y) = settings.place_within(&[(Role::Panel, "Opens")], Role::Button, "Increase");
    for _ in 0..3 {
        settings.click(x, y);
    }
    settings.click_on(Role::ToggleButton, "Always on Top");
    answer(&settings, "Add");
    wait_rules(&settings, "the rule added after the first", |rules| {
        rules.get(1)
            == Some(&groups::WindowRule {
                workspace: Some(3),
                above: true,
                ..rule("org.example.Notes")
            })
    });
}

#[test]
fn a_rule_for_the_windows_an_app_tags() {
    let settings = with_a_rule().tall(900);
    add(&settings);
    settings.session.compositor().type_text("org.example.Mail");
    settings.click_on(Role::Entry, "Tag");
    settings.session.compositor().type_text("composer");
    settings.click_on(Role::ToggleButton, "Always on Top");
    answer(&settings, "Add");
    wait_rules(&settings, "a rule for the composer", |rules| {
        rules.get(1)
            == Some(&groups::WindowRule {
                tag: "composer".to_owned(),
                above: true,
                ..rule("org.example.Mail")
            })
    });
}

#[test]
fn editing_a_rule() {
    let settings = with_a_rule().tall(900);
    edit_chat(&settings);
    settings.click_on(Role::ToggleButton, "Always on Top");
    answer(&settings, "Save");
    wait_rules(&settings, "the rule kept above too", |rules| {
        rules
            == [groups::WindowRule {
                workspace: Some(2),
                above: true,
                ..rule("org.example.Chat")
            }]
    });
}

#[test]
fn a_rule_hides_an_app_from_screen_captures() {
    // With the whole dialog shown, in a window taller still.
    let settings = Settings::start(chat_rule(Session::builder().size(1600, 1200)));
    settings.open(Page::WindowRules);
    let settings = settings.tall(1300);
    edit_chat(&settings);
    settings.click_on(Role::ToggleButton, "Hidden From Screen Captures");
    answer(&settings, "Save");
    wait_rules(&settings, "the rule hiding the app", |rules| {
        rules
            == [groups::WindowRule {
                workspace: Some(2),
                hidden_from_captures: true,
                ..rule("org.example.Chat")
            }]
    });
}

#[test]
fn removing_a_rule() {
    let settings = with_a_rule();
    settings.click_within(&[CHAT], Role::Button, "Remove");
    wait_rules(&settings, "the rule removed", <[_]>::is_empty);
}

#[test]
fn named_on_the_command_line_the_page_opens() {
    let settings = Settings::start(chat_rule(Session::builder().size(1600, 900)));
    let mut again = settings.session.command(SETTINGS);
    again.arg("window-rules");
    assert!(again.status().expect("meridian-settings runs").success());
    settings.session.compositor().settle();
    settings.click_within(&[CHAT], Role::Button, "Remove");
    wait_rules(&settings, "the rule removed", <[_]>::is_empty);
}
