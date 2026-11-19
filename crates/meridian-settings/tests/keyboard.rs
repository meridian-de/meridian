use super::*;

// With two input sources: rows 55 px apart, the add row after them.
const FIRST_SOURCE: i32 = 159;
const SOURCE_STEP: i32 = 55;
const MOVE_UP_X: i32 = 848;
const REMOVE_X: i32 = 888;
const ADD: (i32, i32) = (889, 81);
const REPEAT_SWITCH: (i32, i32) = (885, 323);
const OPENS_SWITCH: (i32, i32) = (882, 441);
const NUMBER_ROW_SWITCH: (i32, i32) = (882, 496);
// With no input sources, in a window tall enough for the user's words:
// the on-screen keyboard's switches for words, 55 px apart, and the
// first word's button to take it out.
const WORDS_HEIGHT: i32 = 1400;
const GLIDE_SWITCH: (i32, i32) = (882, 500);
const SWITCH_STEP: i32 = 55;
const FORGET_FIRST_WORD: (i32, i32) = (888, 815);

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
    settings.click_to_open(ADD.0, ADD.1);
    settings.session.compositor().type_text("Greek (simple)");
    settings.keys(&["Return"]);
    wait_layouts(&settings, &["us", "de", "gr+simple"]);
}

#[test]
fn moving_a_layout_up_and_removing_one() {
    let settings = settings();
    settings.click(MOVE_UP_X, FIRST_SOURCE + SOURCE_STEP);
    wait_layouts(&settings, &["de", "us"]);
    settings.click(REMOVE_X, FIRST_SOURCE);
    wait_layouts(&settings, &["us"]);
}

#[test]
fn key_repeat() {
    let settings = settings();
    settings.click(REPEAT_SWITCH.0, REPEAT_SWITCH.1);
    wait_until("key repeat off", || !keyboard(&settings).repeat);
}

#[test]
fn the_on_screen_keyboard_s_number_row() {
    let settings = settings();
    settings.click(NUMBER_ROW_SWITCH.0, NUMBER_ROW_SWITCH.1);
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
    let settings = words_settings();
    let switches: [fn(&meridian_config::groups::Keyboard) -> bool; 4] = [
        |keyboard| keyboard.glide,
        |keyboard| keyboard.glide_trail,
        |keyboard| keyboard.completions,
        |keyboard| keyboard.autocorrect,
    ];
    for (index, on) in (0..).zip(switches) {
        settings.click(GLIDE_SWITCH.0, GLIDE_SWITCH.1 + index * SWITCH_STEP);
        wait_until("switched off", || !on(&keyboard(&settings)));
    }
}

#[test]
fn one_of_the_user_s_words_taken_out() {
    let settings = words_settings();
    settings.click(FORGET_FIRST_WORD.0, FORGET_FIRST_WORD.1);
    wait_until("only teh", || keyboard(&settings).words == ["teh"]);
}

#[test]
fn the_on_screen_keyboard_opening_by_itself() {
    let settings = settings();
    settings.click(OPENS_SWITCH.0, OPENS_SWITCH.1);
    wait_until("the keys opening only when asked", || {
        !keyboard(&settings).opens
    });
}
