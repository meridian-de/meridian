use meridian_config::groups;

use super::*;

const ADD: (i32, i32) = (890, 73);
const FIRST_RULE: (i32, i32) = (500, 133);
const REMOVE_FIRST: (i32, i32) = (890, 133);
// In the rule's dialog.
const SAVE: (i32, i32) = (660, 638);
// In the rule's dialog, with the window 900 tall.
const SAVE_LOWER: (i32, i32) = (660, 842);
const NEXT_WORKSPACE: (i32, i32) = (657, 387);
const ABOVE: (i32, i32) = (652, 667);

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
    const PICK: (i32, i32) = (655, 146);
    // Listed by title: beside, then Settings itself.
    const BESIDE: (i32, i32) = (600, 195);
    let settings = with_a_rule();
    settings.click_to_open(ADD.0, ADD.1);
    settings.click_to_open(PICK.0, PICK.1);
    settings.click(BESIDE.0, BESIDE.1);
    settings.click(SAVE.0, SAVE.1);
    wait_rules(&settings, "a rule for the window beside", |rules| {
        rules.iter().any(|rule| rule.app_id == "beside")
    });
}

#[test]
fn adding_a_rule() {
    let settings = with_a_rule().tall(900);
    settings.click_to_open(ADD.0, ADD.1);
    settings.session.compositor().type_text("org.example.Notes");
    settings.click(NEXT_WORKSPACE.0, NEXT_WORKSPACE.1);
    settings.click(NEXT_WORKSPACE.0, NEXT_WORKSPACE.1);
    settings.click(NEXT_WORKSPACE.0, NEXT_WORKSPACE.1);
    settings.click(ABOVE.0, ABOVE.1);
    settings.click(SAVE_LOWER.0, SAVE_LOWER.1);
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
    const TAG: (i32, i32) = (480, 269);
    let settings = with_a_rule().tall(900);
    settings.click_to_open(ADD.0, ADD.1);
    settings.session.compositor().type_text("org.example.Mail");
    settings.click(TAG.0, TAG.1);
    settings.session.compositor().type_text("composer");
    settings.click(ABOVE.0, ABOVE.1);
    settings.click(SAVE_LOWER.0, SAVE_LOWER.1);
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
    settings.click_to_open(FIRST_RULE.0, FIRST_RULE.1);
    settings.click(ABOVE.0, ABOVE.1);
    settings.click(SAVE_LOWER.0, SAVE_LOWER.1);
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
    const HIDDEN: (i32, i32) = (652, 1088);
    const SAVE_TALL: (i32, i32) = (657, 1155);
    let settings = Settings::start(chat_rule(Session::builder().size(1600, 1200)));
    settings.open(Page::WindowRules);
    let settings = settings.tall(1300);
    settings.click_to_open(FIRST_RULE.0, FIRST_RULE.1);
    settings.click(HIDDEN.0, HIDDEN.1);
    settings.click(SAVE_TALL.0, SAVE_TALL.1);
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
    settings.click(REMOVE_FIRST.0, REMOVE_FIRST.1);
    wait_rules(&settings, "the rule removed", <[_]>::is_empty);
}

#[test]
fn named_on_the_command_line_the_page_opens() {
    let settings = Settings::start(chat_rule(Session::builder().size(1600, 900)));
    let mut again = settings.session.command(SETTINGS);
    again.arg("window-rules");
    assert!(again.status().expect("meridian-settings runs").success());
    settings.session.compositor().settle();
    settings.click(REMOVE_FIRST.0, REMOVE_FIRST.1);
    wait_rules(&settings, "the rule removed", <[_]>::is_empty);
}
