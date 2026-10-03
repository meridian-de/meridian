//! A deny/grant question in a window of its own, which is what the Access
//! backend is and what a screenshot asks before it takes one.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use futures_channel::oneshot;
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::gettext;

/// Of the window under glass, as the style rounds it: Meridian's corner
/// radius, which rounds it without glass, so that only colors change.
const RADIUS: i32 = 15;
const LIST_RADIUS: i32 = 12;

/// One of the lists an app can attach to a question. One with no options
/// is a plain on/off choice.
pub struct Choice {
    pub id: String,
    pub label: String,
    /// Each option by its id and its label.
    pub options: Vec<(String, String)>,
    pub initial: String,
}

pub struct Answer {
    pub granted: bool,
    /// What each choice was left at, by the choice's id.
    pub choices: Vec<(String, String)>,
}

#[derive(Default)]
pub struct Text {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub deny_label: String,
    pub grant_label: String,
    pub icon: String,
    pub modal: bool,
}

enum Row {
    Switch(adw::SwitchRow),
    Combo(adw::ComboRow),
}

/// The question on screen until dropped.
pub struct Question {
    window: adw::Window,
    grant: gtk::Button,
    answered: oneshot::Receiver<Answer>,
}

/// The name an app goes by, from its desktop entry.
pub fn app_name(app_id: &str) -> String {
    if app_id.is_empty() {
        return gettext("An application");
    }
    gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop"))
        .map_or_else(|| app_id.to_owned(), |app| app.display_name().to_string())
}

/// Whether there is a display to put a window on. Without one the portal
/// can still answer for settings, but it cannot ask anything.
pub fn can_ask() -> bool {
    gtk::is_initialized_main_thread()
}

impl Question {
    /// Puts the question up, over the app's window when `parent_window` is
    /// one the app exported. `extra` goes under the choices, for a question
    /// that needs more than a list to answer it.
    pub fn new(
        text: &Text,
        choices: Vec<Choice>,
        extra: Option<&gtk::Widget>,
        parent_window: &str,
    ) -> Self {
        let window = adw::Window::builder()
            .title(&text.title)
            .modal(text.modal)
            .resizable(false)
            .default_width(380)
            .build();
        window.add_css_class("portal-question");

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        if !text.icon.is_empty() {
            let icon = gtk::Image::from_icon_name(&text.icon);
            icon.set_pixel_size(48);
            content.append(&icon);
        }
        let heading = if text.subtitle.is_empty() {
            &text.title
        } else {
            &text.subtitle
        };
        content.append(&label(heading, "title-2"));
        if !text.body.is_empty() {
            content.append(&label(&text.body, "body"));
        }
        let rows = choice_rows(&choices);
        if let Some((group, _)) = rows.as_ref() {
            content.append(group);
        }
        if let Some(extra) = extra {
            content.append(extra);
        }

        let buttons = gtk::Box::builder()
            .spacing(12)
            .homogeneous(true)
            .margin_top(12)
            .css_classes(["portal-answers"])
            .build();
        let deny = gtk::Button::with_label(&or(&text.deny_label, || gettext("Don't Allow")));
        let grant = gtk::Button::with_label(&or(&text.grant_label, || gettext("Allow")));
        grant.add_css_class("suggested-action");
        buttons.append(&deny);
        buttons.append(&grant);
        content.append(&buttons);

        window.set_content(Some(&content));

        let (sender, answered) = oneshot::channel();
        let sender = Cell::new(Some(sender));
        let rows: Vec<Row> = rows.map(|(_, rows)| rows).unwrap_or_default();
        let answer: Rc<dyn Fn(bool)> = Rc::new({
            let window = window.downgrade();
            move |granted| {
                let Some(sender) = sender.take() else {
                    return;
                };
                if let Some(window) = window.upgrade() {
                    window.set_visible(false);
                }
                let _ = sender.send(Answer {
                    granted,
                    choices: chosen(&choices, &rows),
                });
            }
        });
        for (button, granted) in [(&deny, false), (&grant, true)] {
            let answer = Rc::clone(&answer);
            button.connect_clicked(move |_| answer(granted));
        }
        // Closing the window is a refusal like any other.
        let closing = Rc::clone(&answer);
        window.connect_close_request(move |_| {
            closing(false);
            glib::Propagation::Stop
        });
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                answer(false);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);

        window.present();
        glaze(&window, [&deny, &grant]);
        // A question about what an app may do opens on the answer that gives
        // it nothing, so a stray key never grants anything.
        GtkWindowExt::set_focus(&window, Some(&deny));
        parent_to(&window, parent_window);
        Self {
            window,
            grant,
            answered,
        }
    }

    /// The button that grants, for a question that can only be granted
    /// once something is chosen.
    pub fn grant(&self) -> &gtk::Button {
        &self.grant
    }

    pub async fn answer(&mut self) -> Answer {
        (&mut self.answered).await.unwrap_or(Answer {
            granted: false,
            choices: Vec::new(),
        })
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

fn glaze(window: &adw::Window, buttons: [&gtk::Button; 2]) {
    let glass = Glass::shared();
    glass.make(window, Corners::Radius(RADIUS), Tier::Dialog);
    for button in buttons {
        glass.make(button, Corners::Pill, Tier::Inset);
    }
    let mut within = vec![window.clone().upcast::<gtk::Widget>()];
    while let Some(part) = within.pop() {
        if part.has_css_class("boxed-list") {
            glass.make(&part, Corners::Radius(LIST_RADIUS), Tier::Inset);
        }
        within.extend(std::iter::successors(
            part.first_child(),
            gtk::Widget::next_sibling,
        ));
    }
}

fn or(text: &str, fallback: impl FnOnce() -> String) -> String {
    if text.is_empty() {
        fallback()
    } else {
        text.to_owned()
    }
}

fn label(text: &str, style: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes([style])
        .build()
}

fn parent_to(window: &adw::Window, parent_window: &str) {
    let Some(handle) = parent_window.strip_prefix("wayland:") else {
        return;
    };
    if let Some(toplevel) = window
        .surface()
        .and_downcast::<gdk_wayland::WaylandToplevel>()
    {
        toplevel.set_transient_for_exported(handle);
    }
}

fn choice_rows(choices: &[Choice]) -> Option<(adw::PreferencesGroup, Vec<Row>)> {
    if choices.is_empty() {
        return None;
    }
    let group = adw::PreferencesGroup::new();
    let rows = choices
        .iter()
        .map(|choice| {
            if choice.options.is_empty() {
                // The labels are the app's, not markup.
                let row = adw::SwitchRow::builder()
                    .use_markup(false)
                    .title(&choice.label)
                    .active(choice.initial == "true")
                    .build();
                group.add(&row);
                Row::Switch(row)
            } else {
                let labels: Vec<&str> = choice
                    .options
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .collect();
                let selected = choice
                    .options
                    .iter()
                    .position(|(id, _)| *id == choice.initial)
                    .unwrap_or(0);
                let row = adw::ComboRow::builder()
                    .use_markup(false)
                    .title(&choice.label)
                    .model(&gtk::StringList::new(&labels))
                    .selected(u32::try_from(selected).unwrap_or(0))
                    .build();
                group.add(&row);
                Row::Combo(row)
            }
        })
        .collect();
    Some((group, rows))
}

fn chosen(choices: &[Choice], rows: &[Row]) -> Vec<(String, String)> {
    choices
        .iter()
        .zip(rows)
        .filter_map(|(choice, row)| {
            let value = match row {
                Row::Switch(row) => row.is_active().to_string(),
                Row::Combo(row) => choice.options.get(row.selected() as usize)?.0.clone(),
            };
            Some((choice.id.clone(), value))
        })
        .collect()
}
