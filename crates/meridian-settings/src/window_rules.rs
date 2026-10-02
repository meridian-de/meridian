//! Window rules: where and how the windows of an app open, which meridian
//! follows from `window-rules` as each window opens. A rule can take the
//! app of a window open, which meridian lists on its control socket.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use glib::{Variant, VariantDict};
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use serde::Deserialize;

use crate::rows::{builder, installed_settings, object, row_button, write};

const RULES: &str = "window-rules";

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

struct Rules {
    settings: gio::Settings,
    page: adw::PreferencesPage,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("window-rules");
    let page: adw::PreferencesPage = object(&builder, "page");
    let group: adw::PreferencesGroup = object(&builder, "rules");
    let Some(settings) = installed_settings("org.meridian.behaviour") else {
        group.set_visible(false);
        return page.upcast();
    };
    let rules = Rc::new(Rules {
        settings,
        page: page.clone(),
        group,
        rows: RefCell::default(),
    });
    rules.show();
    let weak = Rc::downgrade(&rules);
    rules.settings.connect_changed(Some(RULES), move |_, _| {
        if let Some(rules) = weak.upgrade() {
            rules.show();
        }
    });
    // The button keeps the rest for as long as the page is shown.
    object::<gtk::Button>(&builder, "add").connect_clicked(move |_| rules.edit(None));
    page.upcast()
}

impl Rules {
    fn rules(&self) -> Vec<Rule> {
        self.settings
            .value(RULES)
            .iter()
            .map(|rule| Rule::from_variant(&rule))
            .collect()
    }

    fn set_rules(&self, rules: &[Rule]) {
        let rules = Variant::array_from_iter_with_type(
            glib::VariantTy::VARDICT,
            rules.iter().map(Rule::to_variant),
        );
        write(&self.settings, RULES, &rules);
    }

    fn show(self: &Rc<Self>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let mut rows = Vec::new();
        for (index, rule) in self.rules().into_iter().enumerate() {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(rule.title())
                .subtitle(rule.describe())
                .activatable(true)
                .build();
            let remove = row_button("user-trash-symbolic", &gettext("Remove"));
            row.add_suffix(&remove);
            let weak = Rc::downgrade(self);
            row.connect_activated(move |_| {
                if let Some(rules) = weak.upgrade() {
                    rules.edit(Some(index));
                }
            });
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(rules) = weak.upgrade() {
                    let mut kept = rules.rules();
                    if index < kept.len() {
                        kept.remove(index);
                        rules.set_rules(&kept);
                    }
                }
            });
            self.group.add(&row);
            rows.push(row);
        }
        self.rows.replace(rows);
    }

    fn edit(self: &Rc<Self>, index: Option<usize>) {
        let form = Form::new();
        let rules = self.rules();
        let editing = index.filter(|&index| index < rules.len());
        if let Some(rule) = editing.and_then(|index| rules.get(index)) {
            form.dialog.set_title(&gettext("Edit Rule"));
            form.save.set_label(&gettext("Save"));
            form.fill(rule);
        }
        let owner = form.dialog.downgrade();
        form.cancel.connect_clicked(move |_| {
            if let Some(dialog) = owner.upgrade() {
                dialog.close();
            }
        });
        let (weak, form) = (Rc::downgrade(self), Rc::new(form));
        let filled = Rc::clone(&form);
        form.save.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let mut rules = page.rules();
            let rule = filled.rule();
            match editing.and_then(|index| rules.get_mut(index)) {
                Some(kept) => *kept = rule,
                None => rules.push(rule),
            }
            page.set_rules(&rules);
            filled.dialog.close();
        });
        form.dialog.present(Some(&self.page));
    }
}

struct Form {
    dialog: adw::Dialog,
    cancel: gtk::Button,
    save: gtk::Button,
    app_id: adw::EntryRow,
    title: adw::EntryRow,
    tag: adw::EntryRow,
    workspace: adw::SpinRow,
    size: adw::ExpanderRow,
    width: adw::SpinRow,
    height: adw::SpinRow,
    position: adw::ExpanderRow,
    x: adw::SpinRow,
    y: adw::SpinRow,
    maximized: adw::SwitchRow,
    above: adw::SwitchRow,
    sticky: adw::SwitchRow,
    opacity: adw::SpinRow,
    titlebar: adw::ComboRow,
    shadow: adw::ComboRow,
    hidden_from_captures: adw::SwitchRow,
}

impl Form {
    fn new() -> Self {
        let builder = builder("window-rule");
        let form = Self {
            dialog: object(&builder, "dialog"),
            cancel: object(&builder, "cancel"),
            save: object(&builder, "save"),
            app_id: object(&builder, "app_id"),
            title: object(&builder, "title"),
            tag: object(&builder, "tag"),
            workspace: object(&builder, "workspace"),
            size: object(&builder, "size"),
            width: object(&builder, "width"),
            height: object(&builder, "height"),
            position: object(&builder, "position"),
            x: object(&builder, "x"),
            y: object(&builder, "y"),
            maximized: object(&builder, "maximized"),
            above: object(&builder, "above"),
            sticky: object(&builder, "sticky"),
            opacity: object(&builder, "opacity"),
            titlebar: object(&builder, "titlebar"),
            shadow: object(&builder, "shadow"),
            hidden_from_captures: object(&builder, "hidden_from_captures"),
        };
        form.pick_windows(&builder);
        // A rule for every window of every app is none the user means.
        let entries = [&form.app_id, &form.title, &form.tag];
        for entry in entries {
            let save = form.save.downgrade();
            let entries = entries.map(ObjectExt::downgrade);
            entry.connect_changed(move |_| {
                if let Some(save) = save.upgrade() {
                    save.set_sensitive(entries.iter().any(|entry| {
                        entry
                            .upgrade()
                            .is_some_and(|entry| !entry.text().trim().is_empty())
                    }));
                }
            });
        }
        form
    }

    fn fill(&self, rule: &Rule) {
        self.app_id.set_text(&rule.app_id);
        self.title.set_text(&rule.title);
        self.tag.set_text(&rule.tag);
        self.workspace.set_value(f64::from(rule.workspace));
        if let Some((width, height)) = rule.size {
            self.size.set_enable_expansion(true);
            self.width.set_value(f64::from(width));
            self.height.set_value(f64::from(height));
        }
        if let Some((x, y)) = rule.position {
            self.position.set_enable_expansion(true);
            self.x.set_value(f64::from(x));
            self.y.set_value(f64::from(y));
        }
        self.maximized.set_active(rule.maximized);
        self.above.set_active(rule.above);
        self.sticky.set_active(rule.sticky);
        self.opacity.set_value(f64::from(rule.opacity));
        self.titlebar.set_selected(match rule.titlebar {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        });
        self.shadow.set_selected(match rule.shadow {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        });
        self.hidden_from_captures
            .set_active(rule.hidden_from_captures);
    }

    fn pick_windows(&self, builder: &gtk::Builder) {
        let picks: gtk::Popover = object(builder, "picks");
        let list: gtk::ListBox = object(builder, "windows");
        let (app_id, title) = (self.app_id.downgrade(), self.title.downgrade());
        let shown = list.downgrade();
        picks.connect_show(move |picks| {
            let Some(list) = shown.upgrade() else {
                return;
            };
            list.remove_all();
            let (picks, app_id, title) = (picks.downgrade(), app_id.clone(), title.clone());
            glib::spawn_future_local(async move {
                let mut windows = match open_windows().await {
                    Ok(windows) => windows,
                    Err(error) => {
                        tracing::warn!("no windows to pick from: {error}");
                        Vec::new()
                    }
                };
                windows.sort_by_key(|window| window.title.to_lowercase());
                if windows.is_empty() {
                    list.append(
                        &gtk::Label::builder()
                            .label(gettext("No Windows"))
                            .margin_top(12)
                            .margin_bottom(12)
                            .css_classes(["dim-label"])
                            .build(),
                    );
                }
                for window in windows {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .title(if window.title.is_empty() {
                            &window.app_id
                        } else {
                            &window.title
                        })
                        .subtitle(if window.tag.is_empty() {
                            window.app_id.clone()
                        } else {
                            gettext_f(
                                "{app}, tagged “{tag}”",
                                &[("app", &window.app_id), ("tag", &window.tag)],
                            )
                        })
                        .activatable(true)
                        .build();
                    let (picks, app_id, title) = (picks.clone(), app_id.clone(), title.clone());
                    row.connect_activated(move |_| {
                        let (Some(app_id), Some(title)) = (app_id.upgrade(), title.upgrade())
                        else {
                            return;
                        };
                        if window.app_id.is_empty() {
                            title.set_text(&window.title);
                        } else {
                            app_id.set_text(&window.app_id);
                        }
                        if let Some(picks) = picks.upgrade() {
                            picks.popdown();
                        }
                    });
                    list.append(&row);
                }
            });
        });
    }

    fn rule(&self) -> Rule {
        let pair = |shown: &adw::ExpanderRow, first: &adw::SpinRow, second: &adw::SpinRow| {
            shown
                .enables_expansion()
                .then(|| (first.value() as i32, second.value() as i32))
        };
        Rule {
            app_id: self.app_id.text().trim().to_owned(),
            title: self.title.text().trim().to_owned(),
            tag: self.tag.text().trim().to_owned(),
            workspace: self.workspace.value() as u32,
            size: pair(&self.size, &self.width, &self.height),
            position: pair(&self.position, &self.x, &self.y),
            maximized: self.maximized.is_active(),
            above: self.above.is_active(),
            sticky: self.sticky.is_active(),
            opacity: self.opacity.value() as u32,
            titlebar: match self.titlebar.selected() {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            },
            shadow: match self.shadow.selected() {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            },
            hidden_from_captures: self.hidden_from_captures.is_active(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct OpenWindow {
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
    crate::meridian::ask::<Listed>("windows")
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
