//! Window rules: where and how the windows of an app open, which meridian
//! follows from `window-rules` as each window opens. A rule can take the
//! app of a window open, which meridian lists on its control socket.

use meridian_i18n::{tr, tr_noop};
use std::rc::Rc;

use meridian_config::groups;
use meridian_toolkit::{
    Align, Insets, Sender, Side, Steps, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, card_list, column, combo_row, entry, entry_row, expander_row, form_dialog, label,
    list_row, overlay, paint, popover_card, section, sections, spin_row, style::DIM, switch_row,
};
use serde::Deserialize;

use crate::{
    applets::flat_button,
    config,
    rows::row_button,
    window::{Message as Shown, Page, Ui},
};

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
    fn from_kept(kept: &groups::WindowRule) -> Self {
        let pair = |first: Option<i32>, second: Option<i32>| Some((first?, second?));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a percentage within 0 and 100"
        )]
        let opacity = (kept.opacity.unwrap_or(1.0) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u32;
        Self {
            app_id: kept.app_id.clone(),
            title: kept.title.clone(),
            tag: kept.tag.clone(),
            workspace: kept.workspace.unwrap_or(0),
            size: pair(kept.width, kept.height),
            position: pair(kept.x, kept.y),
            maximized: kept.maximized,
            above: kept.above,
            sticky: kept.sticky,
            opacity,
            titlebar: kept.titlebar,
            shadow: kept.shadow,
            hidden_from_captures: kept.hidden_from_captures,
        }
    }

    fn to_kept(&self) -> groups::WindowRule {
        groups::WindowRule {
            app_id: self.app_id.clone(),
            title: self.title.clone(),
            tag: self.tag.clone(),
            workspace: (self.workspace > 0).then_some(self.workspace),
            width: self.size.map(|(width, _)| width),
            height: self.size.map(|(_, height)| height),
            x: self.position.map(|(x, _)| x),
            y: self.position.map(|(_, y)| y),
            maximized: self.maximized,
            above: self.above,
            sticky: self.sticky,
            opacity: (self.opacity < 100).then(|| f64::from(self.opacity) / 100.0),
            titlebar: self.titlebar,
            shadow: self.shadow,
            hidden_from_captures: self.hidden_from_captures,
        }
    }

    fn title(&self) -> String {
        if self.app_id.is_empty() {
            tr!("any-app")
        } else {
            self.app_id.clone()
        }
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.title.is_empty() {
            parts.push(tr!("titled-title", title = &self.title));
        }
        if !self.tag.is_empty() {
            parts.push(tr!("tagged-tag", tag = &self.tag));
        }
        if self.workspace > 0 {
            parts.push(tr!(
                "workspace-number",
                number = &self.workspace.to_string()
            ));
        }
        if let Some((width, height)) = self.size {
            parts.push(format!("{width}×{height}"));
        }
        if let Some((x, y)) = self.position {
            parts.push(tr!("at-x-y", x = &x.to_string(), y = &y.to_string()));
        }
        for (on, what) in [
            (self.maximized, tr_noop!("maximized")),
            (self.above, tr_noop!("always-on-top")),
            (self.sticky, tr_noop!("on-every-workspace")),
        ] {
            if on {
                parts.push(tr!(what));
            }
        }
        if self.opacity < 100 {
            parts.push(tr!("percent-opaque", percent = &self.opacity.to_string()));
        }
        match self.titlebar {
            Some(true) => parts.push(tr!("with-a-titlebar")),
            Some(false) => parts.push(tr!("without-a-titlebar")),
            None => {}
        }
        match self.shadow {
            Some(true) => parts.push(tr!("with-shadow-and-corners")),
            Some(false) => parts.push(tr!("without-shadow-and-corners")),
            None => {}
        }
        if self.hidden_from_captures {
            parts.push(tr!("hidden-from-screen-captures"));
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
    windows: Option<Rc<[OpenWindow]>>,
}

struct Rules {
    sender: Sender<Shown>,
    form: Option<Form>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Rules {
        sender: sender.clone(),
        form: None,
    })
}

fn rules() -> Vec<Rule> {
    (config::get::<groups::WindowRules>().rules)
        .iter()
        .map(Rule::from_kept)
        .collect()
}

fn set_rules(rules: &[Rule]) {
    let rules: Vec<_> = rules.iter().map(Rule::to_kept).collect();
    config::change(move |kept: &mut groups::WindowRules| kept.rules = rules);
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
        if let Message::Edit(index) = message {
            let all = rules();
            let editing = index.filter(|&index| index < all.len());
            let rule = editing
                .and_then(|index| all.get(index).cloned())
                .unwrap_or_default();
            self.form = Some(Form {
                editing,
                size: rule.size.unwrap_or((800, 600)),
                position: rule.position.unwrap_or((0, 0)),
                rule,
                windows: None,
            });
            return;
        }
        if let Message::Remove(index) = message {
            let mut kept = rules();
            if *index < kept.len() {
                kept.remove(*index);
                set_rules(&kept);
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
                meridian_loop::spawn(async move {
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
                    let mut all = rules();
                    match form.editing.and_then(|index| all.get_mut(index)) {
                        Some(kept) => *kept = rule,
                        None => all.push(rule),
                    }
                    set_rules(&all);
                }
            }
            Message::Cancel => self.form = None,
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let rows: Vec<View<Shown>> = rules()
            .into_iter()
            .enumerate()
            .map(|(index, rule)| {
                list_row(rule.title())
                    .subtitle(rule.describe())
                    .suffix(row_button(
                        "user-trash-symbolic",
                        &tr!("remove"),
                        Shown::WindowRules(Message::Remove(index)),
                    ))
                    .on_press(Shown::WindowRules(Message::Edit(Some(index))))
                    .key(index)
            })
            .map(Into::into)
            .collect();
        let add = flat_button(
            Some("list-add-symbolic"),
            None,
            &tr!("add-rule"),
            Shown::WindowRules(Message::Edit(None)),
        )
        .key("add");
        sections([section(tr!("window-rules"))
            .description(tr!("where-and-how-the-windows-of"))
            .suffix(add)
            .contents((!rows.is_empty()).then(|| card_list(rows)))
            .key("rules")])
        .into()
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        let form = self.form.as_ref()?;
        let rule = &form.rule;
        let field = |field: Field, title: String, text: &str, suffix: Option<View<Shown>>| {
            let typed = entry(text)
                .on_input(move |text| Shown::WindowRules(Message::Typed(field, text)))
                .on_submit(Shown::WindowRules(Message::Save))
                .align(Align::Fill, Align::Center);
            let typed = if field == Field::AppId {
                typed.focus_on_show()
            } else {
                typed
            };
            entry_row(title, typed)
                .suffixes(suffix)
                .key(format!("{field:?}"))
        };
        let number = |number: Number, title: String, subtitle: String, value: i32, steps: Steps| {
            View::from(
                spin_row(title, f64::from(value), steps, move |value| {
                    Shown::WindowRules(Message::Set(number, value))
                })
                .subtitle(subtitle)
                .key(format!("{number:?}")),
            )
        };
        let flag = |flag: Flag, title: String, subtitle: String, on: bool| {
            switch_row(title, on, Shown::WindowRules(Message::Flip(flag)))
                .subtitle(subtitle)
                .key(format!("{flag:?}"))
                .into()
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
                expander_row(title, rows)
                    .expanded(expanded, Shown::Expand(id.clone(), !expanded))
                    .subtitle(subtitle)
                    .enable_switch(on, enable)
                    .key(id)
            };
        let mut pick = flat_button(
            Some("view-list-bullet-symbolic"),
            None,
            &tr!("take-the-app-id-of-an"),
            Shown::Both(Rc::from([
                Shown::Open(PICKS.to_owned()),
                Shown::WindowRules(Message::Pick),
            ])),
        );
        if ui.is_open(PICKS) {
            pick = pick
                .popover(Side::Bottom, picks(form.windows.as_deref()))
                .on_popover_dismissed(Shown::Dismiss);
        }
        let large = Steps::new(1.0, 16384.0, 10.0);
        let along = Steps::new(0.0, 16384.0, 10.0);
        let groups = vec![
            section("")
                .description(tr!("windows-matching-all-three-leave-one"))
                .rows([
                    field(
                        Field::AppId,
                        tr!("app-id"),
                        &rule.app_id,
                        Some(pick.key("pick")),
                    ),
                    field(Field::Title, tr!("title-contains"), &rule.title, None),
                    field(Field::Tag, tr!("tag"), &rule.tag, None),
                ])
                .key("match"),
            section(tr!("opens"))
                .rows([
                    number(
                        Number::Workspace,
                        tr!("on-workspace"),
                        tr!("n-0-for-the-one-shown"),
                        i32::try_from(rule.workspace).unwrap_or(0),
                        Steps::new(0.0, 36.0, 1.0),
                    ),
                    pair(
                        Flag::Size,
                        tr!("size"),
                        String::new(),
                        rule.size.is_some(),
                        [
                            number(
                                Number::Width,
                                tr!("width"),
                                String::new(),
                                form.size.0,
                                large,
                            ),
                            number(
                                Number::Height,
                                tr!("height"),
                                String::new(),
                                form.size.1,
                                large,
                            ),
                        ],
                    )
                    .into(),
                    pair(
                        Flag::Position,
                        tr!("position"),
                        tr!("from-the-top-left-of-the"),
                        rule.position.is_some(),
                        [
                            number(
                                Number::X,
                                tr!("across"),
                                String::new(),
                                form.position.0,
                                along,
                            ),
                            number(
                                Number::Y,
                                tr!("down"),
                                String::new(),
                                form.position.1,
                                along,
                            ),
                        ],
                    )
                    .into(),
                ])
                .key("opens"),
            section(tr!("kept"))
                .rows([
                    flag(
                        Flag::Maximized,
                        tr!("maximized"),
                        String::new(),
                        rule.maximized,
                    ),
                    flag(Flag::Above, tr!("always-on-top"), String::new(), rule.above),
                    flag(
                        Flag::Sticky,
                        tr!("on-every-workspace"),
                        String::new(),
                        rule.sticky,
                    ),
                    number(
                        Number::Opacity,
                        tr!("opacity"),
                        tr!("percent-2"),
                        i32::try_from(rule.opacity).unwrap_or(100),
                        Steps::new(10.0, 100.0, 5.0),
                    ),
                    either(
                        "rule:titlebar",
                        tr!("titlebar"),
                        tr!("always-or-never-the-desktop-draws"),
                        tr!("as-the-app-asks"),
                        rule.titlebar,
                        Message::Titlebar,
                    ),
                    either(
                        "rule:shadow",
                        tr!("shadow-and-corners"),
                        tr!("always-or-never-the-desktop-rounds"),
                        tr!("as-the-window-looks"),
                        rule.shadow,
                        Message::Shadow,
                    ),
                ])
                .key("kept"),
            section(tr!("privacy"))
                .rows([flag(
                    Flag::Hidden,
                    tr!("hidden-from-screen-captures"),
                    tr!("black-in-screenshots-recordings-and-screen"),
                    rule.hidden_from_captures,
                )])
                .key("privacy"),
        ];
        let (title, confirm) = if form.editing.is_some() {
            (tr!("edit-rule"), tr!("save"))
        } else {
            (tr!("add-rule"), tr!("add"))
        };
        Some(
            form_dialog(
                title,
                sections(groups)
                    .scrolled()
                    .max_content_size(ui.dialog_room()),
            )
            .width(DIALOG_WIDTH)
            .cancel(tr!("cancel"), Shown::WindowRules(Message::Cancel))
            .confirm(
                confirm,
                can_save(rule).then_some(Shown::WindowRules(Message::Save)),
            )
            .into(),
        )
    }
}

fn either(
    id: &str,
    title: String,
    subtitle: String,
    left: String,
    value: Option<bool>,
    chosen: fn(Option<bool>) -> Message,
) -> View<Shown> {
    let values = [None, Some(true), Some(false)];
    let at = values.iter().position(|kept| *kept == value).unwrap_or(0);
    combo_row(title, &[left, tr!("always"), tr!("never")], at, move |at| {
        Shown::WindowRules(chosen(values[at]))
    })
    .subtitle(subtitle)
    .key(id.to_owned())
    .into()
}

fn picks(windows: Option<&[OpenWindow]>) -> View<Shown> {
    let list: View<Shown> = match windows {
        None => overlay![meridian_toolkit::spinner().align(Align::Center, Align::Center)]
            .min_size(0.0, 48.0)
            .into(),
        Some([]) => label(tr!("no-windows"))
            .opacity(DIM)
            .align(Align::Center, Align::Center)
            .margin(Insets {
                top: 12.0,
                bottom: 12.0,
                ..Insets::default()
            })
            .into(),
        Some(windows) => column(windows.iter().map(|window| {
            let title = if window.title.is_empty() {
                window.app_id.clone()
            } else {
                window.title.clone()
            };
            let subtitle = if window.tag.is_empty() {
                window.app_id.clone()
            } else {
                tr!("app-tagged-tag", app = &window.app_id, tag = &window.tag)
            };
            overlay![
                column![
                    label(title.clone())
                        .ellipsize()
                        .align(Align::Start, Align::Center),
                    label(subtitle.clone())
                        .font(meridian_toolkit::Font::SMALL)
                        .opacity(DIM)
                        .ellipsize()
                        .align(Align::Start, Align::Center),
                ]
                .align(Align::Fill, Align::Center)
                .margin(Insets {
                    left: 12.0,
                    right: 12.0,
                    ..Insets::default()
                })
            ]
            .min_size(0.0, 50.0)
            .radius(6.0)
            .accessible_name(title)
            .accessible_description(subtitle)
            .hover_background(paint::ROW_HOVER)
            .pressed_background(paint::LIST_ROW_PRESSED)
            .on_press(Shown::Both(Rc::from([
                Shown::Dismiss,
                Shown::WindowRules(Message::Picked(window.clone())),
            ])))
        }))
        .arrow_navigation()
        .into(),
    };
    popover_card(
        meridian_toolkit::scroll(meridian_toolkit::Axis::Down, list)
            .max_content_size(PICKS_HEIGHT)
            .min_size(PICKS_WIDTH, 0.0),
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
    fn a_rule_is_kept_as_it_is_written() {
        let rule = Rule {
            app_id: "org.example.Chat".to_owned(),
            workspace: 2,
            size: Some((800, 600)),
            above: true,
            opacity: 80,
            titlebar: Some(false),
            ..Rule::default()
        };
        assert_eq!(Rule::from_kept(&rule.to_kept()), rule);
        assert_eq!(
            rule.describe(),
            "Workspace 2 · 800×600 · Always on Top · 80% Opaque · Without a Titlebar"
        );
        assert_eq!(Rule::default().title(), "Any App");
    }
}
