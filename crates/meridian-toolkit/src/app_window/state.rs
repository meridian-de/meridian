use std::{path::Path, rc::Rc};

use crate::{
    about::about_dialog_sink,
    i18n::tr,
    navigation,
    preferences::WindowButton,
    shortcuts::{ShortcutSection, shortcuts_dialog_sink},
    view::{Sink, View, Widget},
};

use super::{
    ActiveToast, AppWindow, AppWindowMessage, Dispatch, INFO_KEY, LIST_LEAST, LIST_MOST,
    LIST_SHARE, PAGE_LEAST, Rooms, SIDEBAR_KEY, SIDEBAR_LEAST, SIDEBAR_MOST, SIDEBAR_SHARE,
    SUBTITLE_CAPSULE, SWIPE_FAR, Shown, TOAST_FOR,
};

impl AppWindow {
    fn sidebar_width_for(&self, width: f32) -> f32 {
        let (sb_min, sb_max) = self
            .sidebar_bounds
            .get()
            .unwrap_or((SIDEBAR_LEAST, SIDEBAR_MOST));
        (width * SIDEBAR_SHARE).clamp(sb_min, sb_max).round()
    }

    fn list_width_for(&self, width: f32) -> f32 {
        let (list_min, list_max) = self.sidebar_bounds.get().unwrap_or((LIST_LEAST, LIST_MOST));
        (width * LIST_SHARE).clamp(list_min, list_max).round()
    }

    fn info_width_for(&self, width: f32) -> f32 {
        let (info_min, info_max) = self
            .info_bounds
            .get()
            .unwrap_or((SIDEBAR_LEAST, SIDEBAR_MOST));
        (width * SIDEBAR_SHARE).clamp(info_min, info_max).round()
    }

    pub(super) fn docked_sidebar_hidden(&self) -> bool {
        match self.sidebar_controlled.get() {
            Some(open) => !open,
            None => {
                (!self.sidebar_toggled && self.sidebar_hidden_default.get()) || self.sidebar_hidden
            }
        }
    }

    fn left_room_for(&self, width: f32) -> f32 {
        if self.narrow() || self.docked_sidebar_hidden() {
            return 0.0;
        }
        let inset = self.inset();
        if self.has_sidebar.get() {
            self.sidebar_width_for(width) + inset
        } else if self.has_list.get() {
            self.list_width_for(width) + inset
        } else {
            0.0
        }
    }

    /// Applies `message` to the window's state.
    #[cfg(test)]
    pub fn update(&mut self, message: AppWindowMessage) {
        let _ = self.update_changed(message);
    }

    /// Applies `message` to the window's state and reports whether its views
    /// need to be described again.
    pub fn update_changed(&mut self, message: AppWindowMessage) -> bool {
        match message {
            AppWindowMessage::Layout(layout) => {
                let changed = self.layout != layout;
                self.layout = layout;
                changed
            }
            AppWindowMessage::State(state) => {
                let changed = self.state != state;
                self.state = state;
                changed
            }
            AppWindowMessage::Sized(width, height) => self.apply_size(width, height),
            AppWindowMessage::Sidebar => self.toggle_sidebar(),
            AppWindowMessage::SidebarAway => {
                let changed = self.sidebar_out;
                self.sidebar_out = false;
                changed
            }
            AppWindowMessage::SidebarSwiped(along) => self.swipe_sidebar(along),
            AppWindowMessage::Info => self.toggle_info(),
            AppWindowMessage::InfoAway => {
                let changed = self.info_out;
                self.info_out = false;
                changed
            }
            AppWindowMessage::About => {
                self.show(Shown::About);
                true
            }
            AppWindowMessage::Shortcuts => {
                self.show(Shown::Shortcuts);
                true
            }
            AppWindowMessage::Dismissed => self.shown.take().is_some(),
            AppWindowMessage::Scale(scale) => {
                let changed = self.scale.to_bits() != scale.to_bits();
                self.scale = scale;
                changed
            }
            AppWindowMessage::Output(output) => {
                let changed = self.output != output;
                self.output = output;
                changed
            }
            AppWindowMessage::ActionsLeftOut(title, actions) => {
                let changed = self.left_out.get(&title) != Some(&actions);
                self.left_out.insert(title, actions);
                changed
            }
            AppWindowMessage::ToolbarSized(title, height) => self.apply_toolbar_size(title, height),
            AppWindowMessage::ToolbarMiddleFit(title, available, natural) => {
                self.apply_middle_fit(title, available, natural)
            }
            AppWindowMessage::Open(uri) => {
                if let Some(display) = &self.display {
                    let not_opened = Rc::clone(&self.tell_not_opened);
                    crate::sender::Command::open(display, &uri, Some(not_opened));
                }
                false
            }
            AppWindowMessage::NotOpened(uri) => {
                self.toast_gen = self.toast_gen.wrapping_add(1);
                self.toast = Some(ActiveToast {
                    generation: self.toast_gen,
                    text: tr!("could-not-open", what = &named(&uri)),
                    action: None,
                    timeout: TOAST_FOR,
                });
                true
            }
            AppWindowMessage::ToastAway => self.toast.take().is_some(),
        }
    }

    fn apply_size(&mut self, width: f32, height: f32) -> bool {
        let was_width = self.width;
        let was_narrow = self.narrow();
        let was_info_docks = self.info_docks();
        let was_sidebar = was_width.map(|w| self.sidebar_width_for(w));
        let was_list = was_width.map(|w| self.list_width_for(w));
        let was_info = was_width.map(|w| self.info_width_for(w));
        self.width = Some(width);
        self.height = Some(height);
        let now_narrow = self.narrow();
        let now_info_docks = self.info_docks();
        let mut changed = was_width.is_none()
            || self.size_read.get()
            || was_narrow != now_narrow
            || was_info_docks != now_info_docks
            || (self.has_sidebar.get() && was_sidebar != Some(self.sidebar_width_for(width)))
            || (self.has_list.get() && !now_narrow && was_list != Some(self.list_width_for(width)))
            || (self.has_info.get() && was_info != Some(self.info_width_for(width)));
        if !now_narrow && self.sidebar_out {
            self.sidebar_out = false;
            changed = true;
        }
        if now_info_docks && self.info_out {
            self.info_out = false;
            changed = true;
        }
        changed
    }

    fn toggle_sidebar(&mut self) -> bool {
        let was_hidden_default = !self.sidebar_toggled && self.sidebar_hidden_default.get();
        self.sidebar_toggled = true;
        if self.narrow() {
            self.sidebar_out = !self.sidebar_out;
            self.info_out = false;
        } else {
            self.sidebar_hidden = if was_hidden_default {
                false
            } else {
                !self.sidebar_hidden
            };
            self.sidebar_out = false;
        }
        true
    }

    fn swipe_sidebar(&mut self, along: f32) -> bool {
        if !self.narrow() {
            return false;
        }
        let was = (self.sidebar_out, self.info_out);
        if along >= SWIPE_FAR {
            self.sidebar_out = true;
            self.info_out = false;
        } else if along <= -SWIPE_FAR {
            self.sidebar_out = false;
        }
        was != (self.sidebar_out, self.info_out)
    }

    fn toggle_info(&mut self) -> bool {
        self.info_toggled = true;
        if self.info_docks() {
            self.info_hidden = !self.info_hidden;
            self.info_out = false;
        } else {
            self.info_out = !self.info_out;
            self.sidebar_out = false;
        }
        true
    }

    fn apply_toolbar_size(&mut self, title: String, height: f32) -> bool {
        if !height.is_finite() || height <= 0.0 {
            return false;
        }
        let base = self.toolbar_height();
        let effective = height.ceil().max(base);
        let previous = self.toolbar_heights.get(&title).copied().unwrap_or(base);
        if (effective - previous).abs() < 0.5 {
            return false;
        }
        if (effective - base).abs() < 0.5 {
            self.toolbar_heights.remove(&title);
        } else {
            self.toolbar_heights.insert(title, effective);
        }
        true
    }

    fn apply_middle_fit(&mut self, title: String, available: f32, natural: f32) -> bool {
        if !available.is_finite() || !natural.is_finite() {
            return false;
        }
        match self.switcher_dropped.get(&title).copied() {
            None if natural > available + 0.5 => {
                self.switcher_dropped.insert(title, natural);
                true
            }
            Some(needed) if available >= needed + 1.0 => {
                self.switcher_dropped.remove(&title);
                true
            }
            _ => false,
        }
    }

    fn show(&mut self, shown: Shown) {
        self.sidebar_out = false;
        self.info_out = false;
        self.shown = Some(shown);
    }

    pub(super) fn rooms(
        &self,
        width: f32,
        sidebar_hidden_default: bool,
        controlled_sidebar: Option<bool>,
        info_hidden_default: bool,
        controlled_info: Option<bool>,
    ) -> Rooms {
        let inset = self.inset();
        let narrow = self.narrow();
        let sidebar = self.sidebar_width_for(width);
        let list = self.list_width_for(width);
        let (sidebar_shown, sidebar_out) = if let Some(open) = controlled_sidebar {
            (open, narrow && open)
        } else {
            let hidden = if !self.sidebar_toggled && sidebar_hidden_default {
                true
            } else {
                self.sidebar_hidden
            };
            let out = narrow && self.sidebar_out;
            let shown = if narrow { out } else { !hidden };
            (shown, out)
        };
        let left = self.left_room_for(width);
        let info = self.info_width_for(width);
        let info_docked = info_docks(width, left, info, inset);
        let (info_shown, info_out) = if let Some(open) = controlled_info {
            (open, !info_docked && open)
        } else {
            let hidden = if !self.info_toggled && info_hidden_default {
                true
            } else {
                self.info_hidden
            };
            let out = !info_docked && self.info_out;
            let shown = if info_docked { !hidden } else { out };
            (shown, out)
        };
        self.info_visible.set(info_shown);
        let right = if self.has_info.get() && info_docked && info_shown {
            info + inset
        } else {
            0.0
        };
        Rooms {
            sidebar,
            list,
            info,
            left,
            right,
            sidebar_shown,
            sidebar_out,
            info_docked,
            info_shown,
            info_out,
        }
    }

    pub(super) fn info_docks(&self) -> bool {
        self.width.is_none_or(|width| {
            info_docks(
                width,
                self.left_room_for(width),
                self.info_width_for(width),
                self.inset(),
            )
        })
    }

    pub(super) fn inset(&self) -> f32 {
        self.inset.get()
    }

    pub(super) fn toolbar_height(&self) -> f32 {
        navigation::capsule_height() + 2.0 * self.inset()
    }

    pub(super) fn toolbar_height_for(&self, title: &str, has_subtitle: bool) -> f32 {
        let base = self.toolbar_height();
        if let Some(&measured) = self.toolbar_heights.get(title) {
            return measured.max(base);
        }
        if has_subtitle {
            base.max(SUBTITLE_CAPSULE + 2.0 * self.inset())
        } else {
            base
        }
    }

    pub(super) fn shown_of<'a>(
        &self,
        buttons: &'a [WindowButton],
    ) -> impl Iterator<Item = WindowButton> + 'a {
        let no_maximize = self.state.no_maximize;
        buttons
            .iter()
            .copied()
            .filter(move |&button| button != WindowButton::Maximize || !no_maximize)
    }

    pub(super) fn record_body_shortcuts<M>(
        &self,
        default_shortcuts: bool,
        shortcut_sections: Option<Vec<ShortcutSection>>,
        shortcuts: &[(String, M)],
        documented_shortcuts: Vec<(String, String, String)>,
    ) {
        self.default_shortcuts.set(default_shortcuts);
        self.body_shortcut_sections.replace(shortcut_sections);
        self.body_bound_shortcuts.replace(
            shortcuts
                .iter()
                .filter_map(|(accel, _)| crate::accelerator::canonical(accel))
                .collect(),
        );
        let mut sections: Vec<ShortcutSection> = Vec::new();
        for (section, label, accel) in documented_shortcuts {
            merge_shortcut_section(
                &mut sections,
                &ShortcutSection {
                    title: section,
                    shortcuts: vec![(label, vec![accel])],
                },
            );
        }
        self.body_shortcuts.replace(sections);
    }

    #[track_caller]
    pub(super) fn dialog<M: Clone + 'static>(&self, told: &Dispatch<M>) -> Option<View<M>> {
        self.shown.map(|shown| {
            let dismissed = told.sink(AppWindowMessage::Dismissed);
            let opening = told.clone();
            match shown {
                Shown::About => about_dialog_sink(&self.about, dismissed, move |uri| {
                    opening.sink(AppWindowMessage::Open(uri))
                }),
                Shown::Shortcuts => shortcuts_dialog_sink(&self.all_shortcuts(), dismissed),
            }
        })
    }

    pub(super) fn active_toast<M: Clone + 'static>(
        &self,
        told: &Dispatch<M>,
        toast_bottom: Option<f32>,
    ) -> Option<View<M>> {
        let active = self.toast.as_ref()?;
        let dismiss = told.sink(AppWindowMessage::ToastAway);
        let bottom = toast_bottom.unwrap_or(crate::dialog::TOAST_BOTTOM);
        let mut toast = crate::dialog::toast_sink_at(active.text.clone(), dismiss.clone(), bottom);
        if let Some((label, action)) = &active.action {
            let act = Rc::clone(action);
            let dismiss_after = told.clone();
            let run = Sink::Run(Rc::new(move || {
                act();
                if let Dispatch::Run(run) = &dismiss_after {
                    run(AppWindowMessage::ToastAway);
                }
            }));
            toast = toast.action_sink(label.clone(), run);
        }
        if !self.state.suspended {
            toast = toast.timeout(active.timeout);
        }
        Some(toast.key(("app-toast", active.generation)).into())
    }

    pub(super) fn app_overrides_shortcut(&self, accel: &str) -> bool {
        let Some(target) = crate::accelerator::canonical(accel) else {
            return false;
        };
        let matches = |candidate: &str| {
            crate::accelerator::canonical(candidate).as_deref() == Some(target.as_str())
        };
        let overridden = self.body_shortcut_sections.borrow();
        let app_sections: &[ShortcutSection] = overridden.as_deref().unwrap_or(&self.shortcuts);
        self.body_bound_shortcuts
            .borrow()
            .iter()
            .any(|bound| bound == &target)
            || app_sections
                .iter()
                .flat_map(|section| &section.shortcuts)
                .flat_map(|(_, accels)| accels)
                .any(|candidate| matches(candidate))
            || self
                .body_shortcuts
                .borrow()
                .iter()
                .flat_map(|section| &section.shortcuts)
                .flat_map(|(_, accels)| accels)
                .any(|candidate| matches(candidate))
    }

    pub(super) fn all_shortcuts(&self) -> Vec<ShortcutSection> {
        let mut shortcuts = Vec::new();
        let mut has_help = false;
        if self.default_shortcuts.get() {
            if !self.app_overrides_shortcut("<Control>question") {
                shortcuts.push((
                    tr!("keyboard-shortcuts"),
                    vec!["<Control>question".to_owned()],
                ));
                has_help = true;
            }
            if !self.app_overrides_shortcut("<Control>w") {
                shortcuts.push((tr!("close-window"), vec!["<Control>w".to_owned()]));
            }
            if !self.app_overrides_shortcut("<Control>q") {
                shortcuts.push((tr!("quit"), vec!["<Control>q".to_owned()]));
            }
        }
        let insert_at = usize::from(has_help);
        if self.has_info.get() {
            shortcuts.insert(
                insert_at,
                (
                    tr!("show-or-hide-the-info-sidebar"),
                    vec![INFO_KEY.to_owned()],
                ),
            );
        }
        if self.has_sidebar.get() || (self.has_list.get() && !self.narrow()) {
            shortcuts.insert(
                insert_at,
                (
                    tr!("show-or-hide-the-sidebar"),
                    vec![SIDEBAR_KEY.to_owned()],
                ),
            );
        }
        let general = tr!("general");
        let mut merged = Vec::new();
        if !shortcuts.is_empty() {
            merged.push(ShortcutSection {
                title: general.clone(),
                shortcuts,
            });
        }
        let overridden = self.body_shortcut_sections.borrow();
        let app_sections: &[ShortcutSection] = overridden.as_deref().unwrap_or(&self.shortcuts);
        for section in app_sections {
            merge_shortcut_section_for(&mut merged, section, &general);
        }
        for section in self.body_shortcuts.borrow().iter() {
            merge_shortcut_section_for(&mut merged, section, &general);
        }
        merged
    }
}

fn canonical_section_title<'a>(title: &'a str, general: &'a str) -> &'a str {
    if title == "General" || title == general {
        general
    } else {
        title
    }
}

fn merge_shortcut_section(target: &mut Vec<ShortcutSection>, incoming: &ShortcutSection) {
    merge_shortcut_section_for(target, incoming, &tr!("general"));
}

fn merge_shortcut_section_for(
    target: &mut Vec<ShortcutSection>,
    incoming: &ShortcutSection,
    general: &str,
) {
    let title = canonical_section_title(&incoming.title, general);
    if let Some(existing) = target
        .iter_mut()
        .find(|section| canonical_section_title(&section.title, general) == title)
    {
        for (label, accels) in &incoming.shortcuts {
            if let Some((_, existing_accels)) =
                existing.shortcuts.iter_mut().find(|(l, _)| l == label)
            {
                for accel in accels {
                    if !existing_accels.contains(accel) {
                        existing_accels.push(accel.clone());
                    }
                }
            } else {
                existing.shortcuts.push((label.clone(), accels.clone()));
            }
        }
    } else {
        target.push(ShortcutSection {
            title: title.to_owned(),
            shortcuts: incoming.shortcuts.clone(),
        });
    }
}

fn info_docks(width: f32, left_room: f32, info: f32, inset: f32) -> bool {
    width - left_room - (info + inset) >= PAGE_LEAST
}

fn named(uri: &str) -> String {
    meridian_desktop::exec::path_of_uri(uri)
        .as_deref()
        .and_then(Path::file_name)
        .map_or_else(
            || uri.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::{
        WidgetLayout,
        about::About,
        app_window::{AppWindow, AppWindowMessage, Body, Page},
        dialog::TOAST_BOTTOM,
        draw::drawn,
        sender::ToastAsk,
        surface::WindowOptions,
        tree::Node,
        view::{Key, empty},
    };

    fn noop_run() -> Rc<dyn Fn(AppWindowMessage)> {
        Rc::new(|_| {})
    }

    fn find_key<M>(node: &Node<M>, target: Key) -> Option<(&Node<M>, f32)> {
        if node.key == Some(target) {
            return Some((node, node.place.y));
        }
        for child in &node.children {
            if let Some((found, y)) = find_key(child, target) {
                return Some((found, node.place.y + y));
            }
        }
        None
    }

    fn rendered_toast_bottom(body: Body<()>) -> (f32, f32) {
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.show_toast(ToastAsk {
            target: None,
            text: "Saved".to_owned(),
            action: None,
        });
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 800.0, 600.0);
        let (toast, toast_y) = find_key(&root, Key::of(("app-toast", 1_u64))).expect("toast node");
        (
            toast.layout.margin.bottom,
            600.0 - (toast_y + toast.place.height),
        )
    }

    #[test]
    fn body_toast_bottom_offsets_active_toast_and_sanitizes_invalid_values() {
        let _loop = meridian_loop::Loop::new().expect("loop");

        let (default_margin, default_gap) =
            rendered_toast_bottom(Body::page(Page::new(empty().expand())));
        assert!((default_margin - TOAST_BOTTOM).abs() < f32::EPSILON);
        assert!((default_gap - TOAST_BOTTOM).abs() < 0.5);

        let (raised_margin, raised_gap) =
            rendered_toast_bottom(Body::page(Page::new(empty().expand())).toast_bottom(96.0));
        assert!((raised_margin - 96.0).abs() < f32::EPSILON);
        assert!((raised_gap - 96.0).abs() < 0.5);

        let (clamped_margin, clamped_gap) =
            rendered_toast_bottom(Body::page(Page::new(empty().expand())).toast_bottom(-12.0));
        assert!(clamped_margin.abs() < f32::EPSILON);
        assert!(clamped_gap.abs() < 0.5);

        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (fallback_margin, fallback_gap) = rendered_toast_bottom(
                Body::page(Page::new(empty().expand())).toast_bottom(invalid),
            );
            assert!((fallback_margin - TOAST_BOTTOM).abs() < f32::EPSILON);
            assert!((fallback_gap - TOAST_BOTTOM).abs() < 0.5);
        }
    }

    #[test]
    fn general_shortcut_section_merges_with_localized_built_in_title() {
        use crate::shortcuts::ShortcutSection;

        let localized = "Общие";
        let mut merged = vec![ShortcutSection {
            title: localized.to_owned(),
            shortcuts: vec![("Выход".to_owned(), vec!["<Control>q".to_owned()])],
        }];
        let incoming = ShortcutSection {
            title: "General".to_owned(),
            shortcuts: vec![("Save".to_owned(), vec!["<Control>s".to_owned()])],
        };
        super::merge_shortcut_section_for(&mut merged, &incoming, localized);
        assert_eq!(
            merged.len(),
            1,
            "English 'General' must merge into localized General section: {merged:?}"
        );
        assert_eq!(merged[0].title, localized);
        assert_eq!(merged[0].shortcuts.len(), 2);
    }
}
