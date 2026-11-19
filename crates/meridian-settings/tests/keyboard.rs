use super::*;

// In a window tall enough for the user's words.
const WORDS_HEIGHT: i32 = 1400;

fn settings() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, 900).config(
        |keyboard: &mut groups::Keyboard| {
            keyboard.layouts = vec!["us".to_owned(), "de".to_owned()];
        },
    ));
    settings.open(Page::Keyboard);
    settings
}

#[track_caller]
fn wait_layouts(settings: &Settings, wanted: &[&str]) {
    wait_until(&format!("the layouts {wanted:?}"), || {
        keyboard(settings).layouts == wanted
    });
}

#[test]
fn adding_a_layout() {
    let settings = settings();
    let (x, y) = settings.place(Role::Button, "Add Input Source…");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("Greek (simple)");
    settings.keys(&["Return"]);
    wait_layouts(&settings, &["us", "de", "gr+simple"]);
}

#[test]
fn moving_a_layout_up_and_removing_one() {
    let settings = settings();
    settings.click_on(Role::Button, "Move Up");
    wait_layouts(&settings, &["de", "us"]);
    settings.click_within(&[(Role::Panel, "German")], Role::Button, "Remove");
    wait_layouts(&settings, &["us"]);
}

#[test]
fn key_repeat() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Repeat Keys");
    wait_until("key repeat off", || !keyboard(&settings).repeat);
}

#[test]
fn the_on_screen_keyboard_s_number_row() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Number Row");
    wait_until("the number row", || keyboard(&settings).number_row);
}

fn keyboard(settings: &Settings) -> meridian_config::groups::Keyboard {
    settings.session.config().get()
}

fn words_settings() -> Settings {
    Settings::start(
        Session::builder()
            .size(1600, WORDS_HEIGHT)
            .config::<meridian_config::groups::Keyboard>(|keyboard| {
                keyboard.words = vec!["Meridian".to_owned(), "teh".to_owned()];
            }),
    )
    .tall(WORDS_HEIGHT)
    .at(Page::Keyboard)
}

#[test]
fn the_on_screen_keyboard_s_glides_and_words_turned_off() {
    type Kept = fn(&meridian_config::groups::Keyboard) -> bool;
    let settings = words_settings();
    let switches: [(&str, Kept); 4] = [
        ("Glide Typing", |keyboard| keyboard.glide),
        ("Glide Trail", |keyboard| keyboard.glide_trail),
        ("Word Suggestions", |keyboard| keyboard.completions),
        ("Autocorrect", |keyboard| keyboard.autocorrect),
    ];
    for (name, on) in switches {
        settings.click_on(Role::ToggleButton, name);
        wait_until("switched off", || !on(&keyboard(&settings)));
    }
}

#[test]
fn one_of_the_user_s_words_taken_out() {
    let settings = words_settings();
    settings.click_within(&[(Role::Panel, "Meridian")], Role::Button, "Remove");
    wait_until("only teh", || keyboard(&settings).words == ["teh"]);
}

#[test]
fn the_on_screen_keyboard_opening_by_itself() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Open Automatically");
    wait_until("the keys opening only when asked", || {
        !keyboard(&settings).opens
    });
}
