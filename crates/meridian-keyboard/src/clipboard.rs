//! The page of what was copied: the shell's clipboard history, newest first,
//! each entry typed as it is tapped; along the bottom a key back to the
//! letters, a button forgetting them all and Backspace.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

const SHELL: &str = "org.meridian.Shell";
const PATH: &str = "/org/meridian/Shell/ClipboardHistory";
const INTERFACE: &str = "org.meridian.ClipboardHistory";
const SHOWN_CHARS: usize = 300;

type Picked = Rc<dyn Fn(&str)>;

pub struct ClipboardPage {
    pub widget: gtk::Box,
    bar: gtk::Grid,
    rows: gtk::Box,
    empty: gtk::Label,
    picked: Picked,
    heard: RefCell<Option<gio::SignalSubscription>>,
}

impl ClipboardPage {
    /// The page, `first` and `last` at the ends of its bottom row, typing
    /// the entry tapped through `picked`.
    pub fn new(
        first: &gtk::Widget,
        last: &gtk::Widget,
        picked: impl Fn(&str) + 'static,
    ) -> Rc<Self> {
        let rows = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["clipboard-entries"])
            .build();
        let empty = gtk::Label::builder()
            .label(gettext("Nothing copied yet"))
            .css_classes(["clipboard-empty"])
            .vexpand(true)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .build();
        let clear = gtk::Button::builder()
            .label(gettext("Clear All"))
            .css_classes(["key", "function"])
            .focusable(false)
            .build();
        clear.connect_clicked(|_| clear_history());
        // Its ends as wide as the keys they are.
        let bar = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .build();
        bar.attach(first, 0, 0, 3, 1);
        bar.attach(&clear, 3, 0, 6, 1);
        bar.attach(&gtk::Box::builder().can_target(false).build(), 9, 0, 14, 1);
        bar.attach(last, 23, 0, 3, 1);
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["clipboard-page"])
            .build();
        widget.append(&scrolled);
        widget.append(&empty);
        widget.append(&bar);
        Rc::new(Self {
            widget,
            bar,
            rows,
            empty,
            picked: Rc::new(picked),
            heard: RefCell::default(),
        })
    }

    /// Has the row along the bottom as tall as a row of keys, `row`.
    pub fn fit(&self, row: i32) {
        self.bar.set_height_request(row);
    }

    /// Fills the page with the entries, and again as they change.
    pub fn show(self: &Rc<Self>) {
        let page = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(bus) = session_bus().await else {
                return;
            };
            let Some(page) = page.upgrade() else {
                return;
            };
            page.hear_changes(&bus);
            let entries = entries(&bus).await;
            page.fill(&entries);
        });
    }

    fn hear_changes(self: &Rc<Self>, bus: &gio::DBusConnection) {
        if self.heard.borrow().is_some() {
            return;
        }
        let (page, asked) = (Rc::downgrade(self), bus.clone());
        let subscription = bus.subscribe_to_signal(
            Some(SHELL),
            Some(INTERFACE),
            Some("Changed"),
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| {
                let (page, bus) = (page.clone(), asked.clone());
                glib::spawn_future_local(async move {
                    let entries = entries(&bus).await;
                    if let Some(page) = page.upgrade()
                        && page.widget.is_mapped()
                    {
                        page.fill(&entries);
                    }
                });
            },
        );
        self.heard.replace(Some(subscription));
    }

    fn fill(&self, entries: &[String]) {
        while let Some(child) = self.rows.first_child() {
            self.rows.remove(&child);
        }
        for text in entries {
            let shown: String = text.trim().chars().take(SHOWN_CHARS).collect();
            let label = gtk::Label::builder()
                .label(shown)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let entry = gtk::Button::builder()
                .child(&label)
                .css_classes(["key", "clipboard-entry"])
                .focusable(false)
                .build();
            let (picked, text) = (Rc::clone(&self.picked), text.clone());
            entry.connect_clicked(move |_| picked(&text));
            self.rows.append(&entry);
        }
        let empty = entries.is_empty();
        self.rows.set_visible(!empty);
        if let Some(scrolled) = self.rows.ancestor(gtk::ScrolledWindow::static_type()) {
            scrolled.set_visible(!empty);
        }
        self.empty.set_visible(empty);
    }
}

async fn session_bus() -> Option<gio::DBusConnection> {
    gio::bus_get_future(gio::BusType::Session)
        .await
        .inspect_err(|error| tracing::warn!("no session bus for the clipboard history: {error}"))
        .ok()
}

async fn entries(bus: &gio::DBusConnection) -> Vec<String> {
    let answer = bus
        .call_future(
            Some(SHELL),
            PATH,
            INTERFACE,
            "Entries",
            None,
            Some(glib::VariantTy::new("(as)").expect("a type")),
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
        )
        .await;
    match answer {
        Ok(answer) => answer
            .get::<(Vec<String>,)>()
            .map(|(entries,)| entries)
            .unwrap_or_default(),
        Err(error) => {
            tracing::warn!("the clipboard history was not read: {error}");
            Vec::new()
        }
    }
}

fn clear_history() {
    glib::spawn_future_local(async {
        let Some(bus) = session_bus().await else {
            return;
        };
        if let Err(error) = bus
            .call_future(
                Some(SHELL),
                PATH,
                INTERFACE,
                "Clear",
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
        {
            tracing::warn!("the clipboard history was not cleared: {error}");
        }
    });
}
