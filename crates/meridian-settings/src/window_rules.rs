//! Window rules: where and how the windows of an app open, which meridian
//! follows from `window-rules` as each window opens. A rule can take the
//! app of a window open, which meridian lists on its control socket.

use std::rc::Rc;

use gio::prelude::*;
use glib::{Variant, VariantDict};
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Align, Paint, Sender, Side, Sides, Steps, View, action_row, boxed_list, column, combo_row,
    entry, entry_row, expander_row, form_dialog, label, overlay, popover_card, preferences_group,
    preferences_page, spin_row,
    style::{DIM, Style},
    switch_row,
};
use serde::Deserialize;

use crate::{
    applets::flat_button,
    rows::{installed_settings, row_button, write},
    window::{Message as Shown, Page, Ui},
};

const RULES: &str = "window-rules";
const DIALOG_WIDTH: f32 = 460.0;
/// How wide the list of windows to pick from is, and how tall at most.
const PICKS_WIDTH: f32 = 320.0;
const PICKS_HEIGHT: f32 = 360.0;
const PICKS: &str = "rule-picks";

#[derive(Debug, Clone, PartialEq)]
struct Rule {
    app_id: String,
    title: String,
    tag: String,
    workspace: u32,
    size: Option<(i32, i32)>,
    position: Option<(i32, i32)>,
    maximized: bool,
    above: bool,
    sticky: bool,
    opacity: u32,
    titlebar: Option<bool>,
    shadow: Option<bool>,
    hidden_from_captures: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            app_id: String::new(),
            title: String::new(),
            tag: String::new(),
            workspace: 0,
            size: None,
            position: None,
            maximized: false,
            above: false,
            sticky: false,
            opacity: 100,
            titlebar: None,
            shadow: None,
            hidden_from_captures: false,
        }
    }
}

impl Rule {
    fn from_variant(rule: &Variant) -> Self {
        let dict = VariantDict::new(Some(rule));
        let text = |key: &str| {
            dict.lookup::<String>(key)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let int = |key: &str| dict.lookup::<i32>(key).ok().flatten();
        let flag = |key: &str| dict.lookup::<bool>(key).ok().flatten().unwrap_or(false);
        let pair = |first: &str, second: &str| Some((int(first)?, int(second)?));
        let opacity = dict.lookup::<f64>("opacity").ok().flatten().unwrap_or(1.0);
        Self {
            app_id: text("app-id"),
            title: text("title"),
            tag: text("tag"),
            workspace: dict.lookup::<u32>("workspace").ok().flatten().unwrap_or(0),
            size: pair("width", "height"),
            position: pair("x", "y"),
            maximized: flag("maximized"),
            above: flag("above"),
            sticky: flag("sticky"),
            opacity: (opacity * 100.0).round().clamp(0.0, 100.0) as u32,
            titlebar: dict.lookup::<bool>("titlebar").ok().flatten(),
            shadow: dict.lookup::<bool>("shadow").ok().flatten(),
            hidden_from_captures: flag("hidden-from-captures"),
        }
    }

    fn to_variant(&self) -> Variant {
        let dict = VariantDict::new(None);
        for (key, text) in [
            ("app-id", &self.app_id),
            ("title", &self.title),
            ("tag", &self.tag),
        ] {
            if !text.is_empty() {
                dict.insert(key, text.as_str());
            }
        }
        if self.workspace > 0 {
            dict.insert("workspace", self.workspace);
        }
        for (keys, pair) in [
            (("width", "height"), self.size),
            (("x", "y"), self.position),
        ] {
            if let Some((first, second)) = pair {
                dict.insert(keys.0, first);
                dict.insert(keys.1, second);
            }
        }
        for (key, on) in [
            ("maximized", self.maximized),
            ("above", self.above),
            ("sticky", self.sticky),
            ("hidden-from-captures", self.hidden_from_captures),
        ] {
            if on {
                dict.insert(key, true);
            }
        }
        if self.opacity < 100 {
            dict.insert("opacity", f64::from(self.opacity) / 100.0);
        }
        if let Some(titlebar) = self.titlebar {
            dict.insert("titlebar", titlebar);
        }
        if let Some(shadow) = self.shadow {
            dict.insert("shadow", shadow);
        }
        dict.end()
    }

    fn title(&self) -> String {
        if self.app_id.is_empty() {
            gettext("Any App")
        } else {
            self.app_id.clone()
        }
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.title.is_empty() {
            parts.push(gettext_f("Titled “{title}”", &[("title", &self.title)]));
        }
        if !self.tag.is_empty() {
            parts.push(gettext_f("Tagged “{tag}”", &[("tag", &self.tag)]));
        }
        if self.workspace > 0 {
            parts.push(gettext_f(
                "Workspace {number}",
                &[("number", &self.workspace.to_string())],
            ));
        }
        if let Some((width, height)) = self.size {
            parts.push(format!("{width}×{height}"));
        }
        if let Some((x, y)) = self.position {
            parts.push(gettext_f(
                "At {x}, {y}",
                &[("x", &x.to_string()), ("y", &y.to_string())],
            ));
        }
        for (on, what) in [
            (self.maximized, gettext_noop("Maximized")),
            (self.above, gettext_noop("Always on Top")),
            (self.sticky, gettext_noop("On Every Workspace")),
        ] {
            if on {
                parts.push(gettext(what));
            }
        }
        if self.opacity < 100 {
            parts.push(gettext_f(
                "{percent}% Opaque",
                &[("percent", &self.opacity.to_string())],
            ));
        }
        match self.titlebar {
            Some(true) => parts.push(gettext("With a Titlebar")),
            Some(false) => parts.push(gettext("Without a Titlebar")),
            None => {}
        }
        match self.shadow {
            Some(true) => parts.push(gettext("With Shadow and Corners")),
            Some(false) => parts.push(gettext("Without Shadow and Corners")),
            None => {}
        }
        if self.hidden_from_captures {
            parts.push(gettext("Hidden From Screen Captures"));
        }
        parts.join(" · ")
    }
}

/// A field of the rule typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    AppId,
    Title,
    Tag,
}

/// A number of the rule set by a spin row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    Workspace,
    Width,
    Height,
    X,
    Y,
    Opacity,
}

impl Number {
    fn id(self) -> String {
        format!("rule:{self:?}")
    }
}

/// A switch of the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Size,
    Position,
    Maximized,
    Above,
    Sticky,
    Hidden,
}

#[derive(Clone)]
pub enum Message {
    Edit(Option<usize>),
    Typed(Field, String),
    Focused(Field, bool),
    Set(Number, f64),
    Flip(Flag),
    Titlebar(Option<bool>),
    Shadow(Option<bool>),
    Pick,
    Windows(Rc<[OpenWindow]>),
    Picked(OpenWindow),
    Save,
    Remove(usize),
    Cancel,
}

struct Form {
    editing: Option<usize>,
    rule: Rule,
    size: (i32, i32),
    position: (i32, i32),
    focused: Option<Field>,
    windows: Option<Rc<[OpenWindow]>>,
}

struct Rules {
    sender: Sender<Shown>,
    settings: Option<gio::Settings>,
    form: Option<Form>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Rules {
        sender: sender.clone(),
        settings: installed_settings(sender, "org.meridian.behaviour"),
        form: None,
    })
}

fn rules(settings: &gio::Settings) -> Vec<Rule> {
    settings
        .value(RULES)
        .iter()
        .map(|rule| Rule::from_variant(&rule))
        .collect()
}

fn set_rules(settings: &gio::Settings, rules: &[Rule]) {
    let rules = Variant::array_from_iter_with_type(
        glib::VariantTy::VARDICT,
        rules.iter().map(Rule::to_variant),
    );
    write(settings, RULES, &rules);
}

fn can_save(rule: &Rule) -> bool {
    [&rule.app_id, &rule.title, &rule.tag]
        .iter()
        .any(|text| !text.trim().is_empty())
}

impl Page for Rules {
    #[expect(clippy::too_many_lines, reason = "a case for each message")]
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::WindowRules(message) => message,
            Shown::Escape if self.form.is_some() => &Message::Cancel,
            _ => return,
        };
        let Some(settings) = &self.settings else {
            return;
        };
        if let Message::Edit(index) = message {
            let all = rules(settings);
            let editing = index.filter(|&index| index < all.len());
            let rule = editing
                .and_then(|index| all.get(index).cloned())
                .unwrap_or_default();
            self.form = Some(Form {
                editing,
                size: rule.size.unwrap_or((800, 600)),
                position: rule.position.unwrap_or((0, 0)),
                rule,
                focused: None,
                windows: None,
            });
            return;
        }
        if let Message::Remove(index) = message {
            let mut kept = rules(settings);
            if *index < kept.len() {
                kept.remove(*index);
                set_rules(settings, &kept);
            }
            return;
        }
        let Some(form) = &mut self.form else {
            return;
        };
        let rule = &mut form.rule;
        match message {
            Message::Edit(_) | Message::Remove(_) => {}
            Message::Typed(field, text) => match field {
                Field::AppId => rule.app_id.clone_from(text),
                Field::Title => rule.title.clone_from(text),
                Field::Tag => rule.tag.clone_from(text),
            },
            Message::Focused(field, focused) => {
                if *focused {
                    form.focused = Some(*field);
                } else if form.focused == Some(*field) {
                    form.focused = None;
                }
            }
            Message::Set(number, value) => {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "whole numbers within the rows' steps"
                )]
                let value = value.round() as i32;
                match number {
                    Number::Workspace => rule.workspace = value.max(0) as u32,
                    Number::Width => form.size.0 = value,
                    Number::Height => form.size.1 = value,
                    Number::X => form.position.0 = value,
                    Number::Y => form.position.1 = value,
                    Number::Opacity => rule.opacity = value.max(0) as u32,
                }
                if rule.size.is_some() {
                    rule.size = Some(form.size);
                }
                if rule.position.is_some() {
                    rule.position = Some(form.position);
                }
            }
            Message::Flip(flag) => match flag {
                Flag::Size => rule.size = rule.size.xor(Some(form.size)),
                Flag::Position => rule.position = rule.position.xor(Some(form.position)),
                Flag::Maximized => rule.maximized = !rule.maximized,
                Flag::Above => rule.above = !rule.above,
                Flag::Sticky => rule.sticky = !rule.sticky,
                Flag::Hidden => rule.hidden_from_captures = !rule.hidden_from_captures,
            },
            Message::Titlebar(titlebar) => rule.titlebar = *titlebar,
            Message::Shadow(shadow) => rule.shadow = *shadow,
            Message::Pick => {
                form.windows = None;
                let sender = self.sender.clone();
                glib::spawn_future_local(async move {
                    let mut windows = match open_windows().await {
                        Ok(windows) => windows,
                        Err(error) => {
                            tracing::warn!("no windows to pick from: {error}");
                            Vec::new()
                        }
                    };
                    windows.sort_by_key(|window| window.title.to_lowercase());
                    sender.send(Shown::WindowRules(Message::Windows(windows.into())));
                });
            }
            Message::Windows(windows) => form.windows = Some(Rc::clone(windows)),
            Message::Picked(window) => {
                if window.app_id.is_empty() {
                    rule.title.clone_from(&window.title);
                } else {
                    rule.app_id.clone_from(&window.app_id);
                }
            }
            Message::Save => {
                if can_save(rule)
                    && let Some(form) = self.form.take()
                {
                    let mut rule = form.rule;
                    for text in [&mut rule.app_id, &mut rule.title, &mut rule.tag] {
                        *text = text.trim().to_owned();
                    }
                    let mut all = rules(settings);
                    match form.editing.and_then(|index| all.get_mut(index)) {
                        Some(kept) => *kept = rule,
                        None => all.push(rule),
                    }
                    set_rules(settings, &all);
                }
            }
            Message::Cancel => self.form = None,
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let Some(settings) = &self.settings else {
            return preferences_page([]);
        };
        let rows: Vec<View<Shown>> = rules(settings)
            .into_iter()
            .enumerate()
            .map(|(index, rule)| {
                action_row(
                    style,
                    rule.title(),
                    rule.describe(),
                    [],
                    [row_button(
                        "user-trash-symbolic",
                        &gettext("Remove"),
                        Shown::WindowRules(Message::Remove(index)),
                    )],
                    Some(Shown::WindowRules(Message::Edit(Some(index)))),
                )
                .key(index)
            })
            .collect();
        let add = flat_button(
            Some("list-add-symbolic"),
            None,
            &gettext("Add Rule"),
            Shown::WindowRules(Message::Edit(None)),
        )
        .key("add");
        preferences_page([preferences_group(
            gettext("Window Rules"),
            gettext(
                "Where and how the windows of an app open; a later rule wins over an earlier one",
            ),
            Some(add),
            (!rows.is_empty()).then(|| boxed_list(style, false, None, rows)),
        )
        .key("rules")])
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let form = self.form.as_ref()?;
        let rule = &form.rule;
        let field = |field: Field, title: String, text: &str, suffix: Option<View<Shown>>| {
            let typed = entry(text)
                .on_input(move |text| Shown::WindowRules(Message::Typed(field, text)))
                .on_submit(Shown::WindowRules(Message::Save))
                .on_focus(move |focused| Shown::WindowRules(Message::Focused(field, focused)))
                .align(Align::Fill, Align::Center);
            let typed = if field == Field::AppId {
                typed.take_focus("app-id")
            } else {
                typed
            };
            entry_row(
                style,
                title,
                form.focused == Some(field),
                text.is_empty(),
                typed,
                suffix,
            )
            .key(format!("{field:?}"))
        };
        let number = |number: Number, title: String, subtitle: String, value: i32, steps: Steps| {
            let id = number.id();
            let text = ui
                .draft(&id)
                .map_or_else(|| value.to_string(), str::to_owned);
            let edited = id.clone();
            spin_row(
                style,
                title,
                subtitle,
                &text,
                f64::from(value),
                steps,
                move |text| Shown::Draft(edited.clone(), text),
                move |value| {
                    Shown::Both(Rc::from([
                        Shown::WindowRules(Message::Set(number, value)),
                        Shown::Undraft(id.clone()),
                    ]))
                },
            )
            .key(format!("{number:?}"))
        };
        let flag = |flag: Flag, title: String, subtitle: String, on: bool| {
            switch_row(
                style,
                title,
                subtitle,
                on,
                Shown::WindowRules(Message::Flip(flag)),
            )
            .key(format!("{flag:?}"))
        };
        let pair =
            |flag: Flag, title: String, subtitle: String, on: bool, rows: [View<Shown>; 2]| {
                let id = format!("rule:{flag:?}");
                let expanded = ui.is_expanded(&id);
                let enable = if on {
                    Shown::WindowRules(Message::Flip(flag))
                } else {
                    Shown::Both(Rc::from([
                        Shown::WindowRules(Message::Flip(flag)),
                        Shown::Expand(id.clone(), true),
                    ]))
                };
                expander_row(
                    style,
                    title,
                    subtitle,
                    [],
                    expanded,
                    Shown::Expand(id.clone(), !expanded),
                    Some((on, enable)),
                    rows,
                )
                .key(id)
            };
        let mut pick = flat_button(
            Some("view-list-bullet-symbolic"),
            None,
            &gettext("Take the App ID of an Open Window"),
            Shown::Both(Rc::from([
                Shown::Open(PICKS.to_owned()),
                Shown::WindowRules(Message::Pick),
            ])),
        );
        if ui.is_open(PICKS) {
            pick = pick
                .popover(Side::Bottom, picks(style, form.windows.as_deref()))
                .on_popover_dismissed(Shown::Dismiss);
        }
        let large = Steps::new(1.0, 16384.0, 10.0);
        let along = Steps::new(0.0, 16384.0, 10.0);
        let groups = vec![
            preferences_group(
                "",
                gettext("Windows matching all three; leave one empty to match any"),
                None,
                [boxed_list(
                    style,
                    false,
                    None,
                    [
                        field(
                            Field::AppId,
                            gettext("App ID"),
                            &rule.app_id,
                            Some(pick.key("pick")),
                        ),
                        field(Field::Title, gettext("Title Contains"), &rule.title, None),
                        field(Field::Tag, gettext("Tag"), &rule.tag, None),
                    ],
                )],
            )
            .key("match"),
            preferences_group(
                gettext("Opens"),
                "",
                None,
                [boxed_list(
                    style,
                    false,
                    None,
                    [
                        number(
                            Number::Workspace,
                            gettext("On Workspace"),
                            gettext("0 for the one shown"),
                            i32::try_from(rule.workspace).unwrap_or(0),
                            Steps::new(0.0, 36.0, 1.0),
                        ),
                        pair(
                            Flag::Size,
                            gettext("Size"),
                            String::new(),
                            rule.size.is_some(),
                            [
                                number(
                                    Number::Width,
                                    gettext("Width"),
                                    String::new(),
                                    form.size.0,
                                    large,
                                ),
                                number(
                                    Number::Height,
                                    gettext("Height"),
                                    String::new(),
                                    form.size.1,
                                    large,
                                ),
                            ],
                        ),
                        pair(
                            Flag::Position,
                            gettext("Position"),
                            gettext("From the top left of the display"),
                            rule.position.is_some(),
                            [
                                number(
                                    Number::X,
                                    gettext("Across"),
                                    String::new(),
                                    form.position.0,
                                    along,
                                ),
                                number(
                                    Number::Y,
                                    gettext("Down"),
                                    String::new(),
                                    form.position.1,
                                    along,
                                ),
                            ],
                        ),
                    ],
                )],
            )
            .key("opens"),
            preferences_group(
                gettext("Kept"),
                "",
                None,
                [boxed_list(
                    style,
                    false,
                    None,
                    [
                        flag(
                            Flag::Maximized,
                            gettext("Maximized"),
                            String::new(),
                            rule.maximized,
                        ),
                        flag(
                            Flag::Above,
                            gettext("Always on Top"),
                            String::new(),
                            rule.above,
                        ),
                        flag(
                            Flag::Sticky,
                            gettext("On Every Workspace"),
                            String::new(),
                            rule.sticky,
                        ),
                        number(
                            Number::Opacity,
                            gettext("Opacity"),
                            gettext("Percent"),
                            i32::try_from(rule.opacity).unwrap_or(100),
                            Steps::new(10.0, 100.0, 5.0),
                        ),
                        either(
                            ui,
                            style,
                            "rule:titlebar",
                            gettext("Titlebar"),
                            gettext("Always or never, the desktop draws the window's frame"),
                            gettext("As the App Asks"),
                            rule.titlebar,
                            Message::Titlebar,
                        ),
                        either(
                            ui,
                            style,
                            "rule:shadow",
                            gettext("Shadow and Corners"),
                            gettext("Always or never, the desktop rounds and shades it"),
                            gettext("As the Window Looks"),
                            rule.shadow,
                            Message::Shadow,
                        ),
                    ],
                )],
            )
            .key("kept"),
            preferences_group(
                gettext("Privacy"),
                "",
                None,
                [boxed_list(
                    style,
                    false,
                    None,
                    [flag(
                        Flag::Hidden,
                        gettext("Hidden From Screen Captures"),
                        gettext("Black in screenshots, recordings and screen sharing"),
                        rule.hidden_from_captures,
                    )],
                )],
            )
            .key("privacy"),
        ];
        let (title, confirm) = if form.editing.is_some() {
            (gettext("Edit Rule"), gettext("Save"))
        } else {
            (gettext("Add Rule"), gettext("Add"))
        };
        Some(form_dialog(
            style,
            title,
            DIALOG_WIDTH,
            (gettext("Cancel"), Shown::WindowRules(Message::Cancel)),
            (
                confirm,
                can_save(rule).then_some(Shown::WindowRules(Message::Save)),
            ),
            preferences_page(groups).grows_to(ui.dialog_room()),
        ))
    }
}

#[expect(clippy::too_many_arguments, reason = "what the row shows and tells")]
fn either(
    ui: &Ui,
    style: &Style,
    id: &str,
    title: String,
    subtitle: String,
    left: String,
    value: Option<bool>,
    chosen: fn(Option<bool>) -> Message,
) -> View<Shown> {
    let values = [None, Some(true), Some(false)];
    let at = values.iter().position(|kept| *kept == value).unwrap_or(0);
    combo_row(
        style,
        title,
        subtitle,
        &[left, gettext("Always"), gettext("Never")],
        at,
        ui.is_open(id),
        Shown::Open(id.to_owned()),
        move |at| {
            Shown::Both(Rc::from([
                Shown::Dismiss,
                Shown::WindowRules(chosen(values[at])),
            ]))
        },
        Shown::Dismiss,
    )
    .key(id.to_owned())
}

fn picks(style: &Style, windows: Option<&[OpenWindow]>) -> View<Shown> {
    let list = match windows {
        None => overlay([meridian_toolkit::spinner().align(Align::Center, Align::Center)])
            .least(0.0, 48.0),
        Some([]) => label(gettext("No Windows"))
            .opacity(DIM)
            .align(Align::Center, Align::Center)
            .margin(Sides {
                top: 12.0,
                bottom: 12.0,
                ..Sides::default()
            }),
        Some(windows) => column(windows.iter().map(|window| {
            let title = if window.title.is_empty() {
                window.app_id.clone()
            } else {
                window.title.clone()
            };
            let subtitle = if window.tag.is_empty() {
                window.app_id.clone()
            } else {
                gettext_f(
                    "{app}, tagged “{tag}”",
                    &[("app", &window.app_id), ("tag", &window.tag)],
                )
            };
            overlay([column([
                label(title).ellipsize().align(Align::Start, Align::Center),
                label(subtitle)
                    .font(meridian_toolkit::SMALL_FONT)
                    .opacity(DIM)
                    .ellipsize()
                    .align(Align::Start, Align::Center),
            ])
            .align(Align::Fill, Align::Center)
            .margin(Sides {
                left: 12.0,
                right: 12.0,
                ..Sides::default()
            })])
            .least(0.0, 50.0)
            .radius(6.0)
            .hovered_fill(Paint::Current(style.row_hover()))
            .pressed_fill(Paint::Current(style.list_row().pressed))
            .on_press(Shown::Both(Rc::from([
                Shown::Dismiss,
                Shown::WindowRules(Message::Picked(window.clone())),
            ])))
        }))
        .arrows(),
    };
    popover_card(
        style,
        meridian_toolkit::scroll(meridian_toolkit::Axis::Down, list)
            .grows_to(PICKS_HEIGHT)
            .least(PICKS_WIDTH, 0.0),
    )
}

/// A window as meridian lists it.
#[derive(Debug, Clone, Deserialize)]
pub struct OpenWindow {
    app_id: String,
    title: String,
    #[serde(default)]
    tag: String,
}

#[derive(Debug, Deserialize)]
struct Listed {
    #[serde(default)]
    windows: Vec<OpenWindow>,
}

async fn open_windows() -> Result<Vec<OpenWindow>, crate::meridian::AskError> {
    crate::meridian::ask::<Listed>("window")
        .await
        .map(|listed| listed.windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_keeps_only_what_it_sets() {
        let rule = Rule {
            app_id: "org.example.Chat".to_owned(),
            workspace: 2,
            size: Some((800, 600)),
            above: true,
            opacity: 80,
            titlebar: Some(false),
            ..Rule::default()
        };
        let stored = rule.to_variant();
        let dict = VariantDict::new(Some(&stored));
        for key in [
            "title",
            "tag",
            "x",
            "y",
            "maximized",
            "sticky",
            "hidden-from-captures",
        ] {
            assert!(!dict.contains(key), "{key} kept");
        }
        assert_eq!(Rule::from_variant(&stored), rule);
        assert_eq!(
            rule.describe(),
            "Workspace 2 · 800×600 · Always on Top · 80% Opaque · Without a Titlebar"
        );
        assert_eq!(Rule::default().title(), "Any App");
    }
}
