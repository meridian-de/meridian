//! The pages of the demo, each showing one kind of widget at work.

use meridian_toolkit::{paint, prelude::*};

use crate::{Demo, DemoPage, Message, SIDES};

const SYMBOL: f32 = 16.0;
const COLORS: [&str; 4] = ["Blue", "Green", "Orange", "Purple"];
const VIEWS: [&str; 3] = ["Day", "Week", "Month"];
const FILES: [(&str, u32, &str); 12] = [
    ("Budget.ods", 48, "Spreadsheet"),
    ("Cover.png", 2310, "Picture"),
    ("Draft.odt", 96, "Document"),
    ("Holiday.mp4", 184_320, "Video"),
    ("Invoice.pdf", 212, "Document"),
    ("Logo.svg", 14, "Picture"),
    ("Minutes.txt", 6, "Text"),
    ("Notes.md", 9, "Text"),
    ("Plan.odp", 1530, "Presentation"),
    ("Song.flac", 31_744, "Sound"),
    ("Talk.ogg", 5120, "Sound"),
    ("Taxes.ods", 64, "Spreadsheet"),
];

fn group(
    title: &str,
    description: &str,
    content: impl IntoIterator<Item = impl IntoView<Message>>,
) -> View<Message> {
    section(title)
        .description(description)
        .contents(content)
        .into()
}

fn toasting(text: &str) -> Message {
    Message::Toast(format!("{text} pressed"))
}

impl Demo {
    pub(crate) fn page(&self, page: DemoPage) -> View<Message> {
        let groups = match page {
            DemoPage::Buttons => buttons(),
            DemoPage::Controls => self.controls(),
            DemoPage::Lists => self.lists(),
            DemoPage::Text => self.text(),
            DemoPage::Navigation => self.navigation(),
            DemoPage::Feedback => self.feedback(),
            DemoPage::Tables => self.tables(),
        };
        column(groups)
            .spacing(24.0)
            .margin(Insets::all(SIDES).top(0.0))
            .clamp(640.0, 400.0)
            .into()
    }

    fn controls(&self) -> Vec<View<Message>> {
        let checks = ["Show Hidden Files", "Sort Folders First"]
            .iter()
            .enumerate()
            .map(|(at, title)| {
                list_row(*title)
                    .prefix(check(self.checks[at]))
                    .on_press(Message::Checked(at))
                    .key(*title)
            });
        let switches = views![
            switch_row("Wi-Fi", self.switched, Message::Switched)
                .subtitle("Join the networks known"),
            ..checks,
        ];
        let radios = ["Automatic", "Light", "Dark"]
            .iter()
            .enumerate()
            .map(|(at, title)| {
                list_row(*title)
                    .prefix(radio(self.radio == at))
                    .on_press(Message::Radio(at))
                    .key(*title)
            });
        let toggles = toggle_group(
            VIEWS
                .iter()
                .enumerate()
                .map(|(at, name)| Toggle::text(*name, Message::Toggled(at))),
            Some(self.toggled),
        );
        let value = self.slider;
        let values = col![
            row![
                slider(value, Message::Slid).expand_width(),
                label(format!("{:.0} %", value * 100.0)).align(Align::End, Align::Center),
            ]
            .spacing(12.0),
            progress(paint::ACCENT, value),
            level_bar(value, 1.0).warn_at(0.75).danger_at(0.9),
            row![
                spin_button(self.spun, Steps::new(0.0, 100.0, 1.0), Message::Spun),
                spinner().align(Align::End, Align::Center).expand_width(),
            ]
            .spacing(12.0),
        ]
        .spacing(16.0);
        vec![
            group("Switches and Checks", "", [card_list(switches)]),
            group(
                "Choices",
                "One of several, in a list or side by side.",
                views![card_list(radios), toggles],
            ),
            group("Values", "", [values]),
        ]
    }

    fn lists(&self) -> Vec<View<Message>> {
        let plain = card_list([
            list_row("A Title"),
            list_row("A Title").subtitle("And what it is about, under it"),
            list_row("Pressed")
                .subtitle("Opens what it names")
                .prefix(icon("folder-symbolic", SYMBOL))
                .on_press(toasting("A row")),
        ]);
        let holding = card_list(views![
            switch_row("A Switch", self.row_switched, Message::RowSwitched)
                .subtitle("Turned on and off from anywhere on the row"),
            combo_row("Color", COLORS, self.combo, Message::Picked),
            spin_row(
                "Copies",
                self.rows,
                Steps::new(1.0, 10.0, 1.0),
                Message::Rows,
            ),
            expander_row("More", [list_row("Inside"), list_row("Inside Too")])
                .subtitle("Rows held until it opens"),
        ]);
        let choosing = card_list(
            ["Ana Lima", "Bruno Costa", "Clinic"]
                .into_iter()
                .enumerate()
                .map(|(at, name)| {
                    let chosen = self.chosen[at];
                    list_row(name)
                        .prefix(check(chosen))
                        .on_press(Message::Choose(at))
                        .when(chosen, |row| row.background(paint::ACCENT.opacity(0.15)))
                }),
        );
        let sections = [
            ("A", ["Ada Moreno", "Alma Ruiz", "Amir Haddad", "Ana Lima"]),
            ("B", ["Bea Santos", "Ben Okafor", "Bruno Costa", "Bui Lan"]),
            ("C", ["Carla Mendes", "Chen Wei", "Clinic", "Cora Diaz"]),
        ]
        .map(|(letter, names)| {
            list_section(
                letter,
                names.map(|name| list_row(name).prefix(avatar(name, 36.0))),
            )
        });
        vec![
            group("Rows", "", [plain]),
            group("Rows Holding Controls", "", [holding]),
            group(
                "Choosing",
                "What can be done with the rows chosen floats at the bottom",
                [choosing],
            ),
            group(
                "Sections",
                "A section's heading stays at the top as its rows scroll by",
                [column(sections).spacing(18.0)],
            ),
        ]
    }

    fn text(&self) -> Vec<View<Message>> {
        let fields = card_list([
            entry_row("Name", entry(&self.typed).on_input(Message::Typed)),
            entry_row(
                "Password",
                password_entry(&self.secret)
                    .revealable()
                    .on_password_input(Message::Secret),
            ),
        ]);
        let lines = text_area(&self.note)
            .placeholder("Lines grow the field as they are written")
            .min_height(44.0)
            .max_height(160.0)
            .on_input(Message::Note);
        let fonts = [
            ("Large Title", Font::LARGE_TITLE),
            ("Title", Font::TITLE),
            ("Heading", Font::HEADING),
            ("Body", Font::BODY),
            ("Small", Font::SMALL),
        ]
        .map(|(name, font)| View::from(label(name).font(font).align(Align::Start, Align::Center)));
        vec![
            group("Fields", "", [fields]),
            group(
                "Search",
                "",
                [search_entry(&self.search, "Search", Message::Searched)],
            ),
            group("Lines", "Ctrl+Enter sends what was written.", [lines]),
            group("Type", "", [column(fonts).spacing(8.0)]),
        ]
    }

    fn navigation(&self) -> Vec<View<Message>> {
        let views = col![
            view_switcher(VIEWS, self.view, Message::View).align(Align::Center, Align::Start),
            label(format!("Showing the {}", VIEWS[self.view].to_lowercase()))
                .opacity(0.7)
                .align(Align::Center, Align::Start),
        ]
        .spacing(12.0);
        let tabs = col![
            tab_bar(
                self.tabs.iter().cloned(),
                self.tab,
                Message::ShowTab,
                Message::CloseTab,
            )
            .on_new_tab(Message::NewTab)
            .on_move(Message::DragTab, Message::TabOver),
        ]
        .spacing(12.0);
        let crumbs = [
            (Some("user-home-symbolic"), "Home"),
            (None, "Documents"),
            (None, "Letters"),
        ]
        .into_iter()
        .map(|(icon, name)| {
            let crumb = Crumb::new(name, Message::Toast(format!("{name} opened")));
            match icon {
                Some(icon) => crumb.icon(icon),
                None => crumb,
            }
        });
        vec![
            group(
                "Views",
                "The views of a page on a pill floating over it.",
                [views],
            ),
            group("Tabs", "Documents open side by side.", [tabs]),
            group(
                "Path",
                "Where a page is, each step opened by a press.",
                [path_bar(crumbs)],
            ),
            group(
                "Pages",
                "Narrow the window: the list and its pages go over each other, a page taken back by its button, Escape or a drag to the right.",
                Vec::<View<_>>::new(),
            ),
        ]
    }

    fn feedback(&self) -> Vec<View<Message>> {
        let choices = views![
            button("Show a Toast").on_press(Message::Toast("Saved".to_owned())),
            button("Ask a Question").on_press(Message::Ask(true)),
            button("Open a Dialog").on_press(Message::Dialog(true)),
            button(if self.banner {
                "Hide the Banner"
            } else {
                "Show a Banner"
            })
            .on_press(Message::Banner(!self.banner)),
        ];
        let asking = columns(2, choices).grid_spacing(12.0, 12.0);
        let banner = self.banner.then(|| {
            banner("A banner tells of something on the page until it is seen to.")
                .action("Hide", Message::Banner(false))
        });
        let status = card_list([empty_state("folder-symbolic", "Nothing Here")
            .description("An empty state stands in for what a page has none of.")
            .margin(Insets::all(24.0))]);
        let people = row![
            avatar("Ada Lovelace", 48.0),
            avatar("Alan Turing", 48.0),
            avatar("Grace Hopper", 48.0),
            avatar("", 48.0),
        ]
        .spacing(12.0);
        let badges = wrap_box![
            badge("Neutral", BadgeKind::Neutral),
            badge("Accent", BadgeKind::Accent),
            badge("Ready", BadgeKind::Success),
            badge("Low Space", BadgeKind::Warning),
            badge("Failed", BadgeKind::Error),
            ..count_badge(7),
            ..count_badge(128),
        ]
        .spacing(8.0);
        vec![
            group("Asking and Telling", "", views![..banner, asking]),
            group(
                "Badges",
                "Compact status pills and unread counts.",
                [badges],
            ),
            group("Empty State", "", [status]),
            group("People", "Initials on a color of their own.", [people]),
        ]
    }

    fn tables(&self) -> Vec<View<Message>> {
        let columns = [
            TableColumn::new("Name"),
            TableColumn::new("Size")
                .width(96.0)
                .align(Align::End)
                .sort_desc_first(),
            TableColumn::new("Kind").width(120.0),
        ];
        let mut order: Vec<usize> = (0..FILES.len()).collect();
        let sorted = self.sorted;
        order.sort_by(|&a, &b| {
            let (a, b) = (FILES[a], FILES[b]);
            let by = match sorted.column {
                0 => a.0.cmp(b.0),
                1 => a.1.cmp(&b.1),
                _ => a.2.cmp(b.2).then(a.0.cmp(b.0)),
            };
            if sorted.ascending { by } else { by.reverse() }
        });
        let (pressed, chosen) = (order.clone(), order.clone());
        let file = self.file;
        let files = table(columns, FILES.len(), move |at, column| {
            let (name, size, kind) = FILES[order[at]];
            let text = match column {
                0 => name.to_owned(),
                1 => shown_size(size),
                _ => kind.to_owned(),
            };
            label(text).ellipsize()
        })
        .sorted(Some(sorted), Message::Sort)
        .on_press(move |at, _| Message::File(pressed[at]))
        .row_selected(move |at| file == Some(chosen[at]));
        vec![group(
            "Files",
            "A press on a title sorts by its column, again the other way; a press on a row chooses it.",
            [files.min_height(360)],
        )]
    }
}

fn buttons() -> Vec<View<Message>> {
    let pressed = |text: &str, made: Button<Message>| -> View<Message> {
        made.on_press(toasting(text)).into()
    };
    let kinds = columns(
        2,
        [
            pressed("Plain", button("Plain")),
            pressed(
                "Suggested",
                button("Suggested")
                    .icon("document-save-symbolic")
                    .suggested(),
            ),
            pressed("Destructive", button("Destructive").destructive()),
            pressed("Flat", button("Flat").flat()),
        ],
    )
    .grid_spacing(12.0, 12.0);
    let sizes = columns(
        2,
        [
            pressed("Small", button("Small").small()),
            pressed("Regular", button("Regular")),
            pressed("Large", button("Large").large().suggested()),
            button("Disabled").enabled(false).into(),
        ],
    )
    .grid_spacing(12.0, 12.0);
    let symbols = row![
        pressed("Edit", icon_button("document-edit-symbolic", "Edit")),
        pressed("Add", icon_button("list-add-symbolic", "Add")),
        pressed("Send", icon_button("go-up-symbolic", "Send").suggested()),
        pressed(
            "Remove",
            icon_button("user-trash-symbolic", "Remove").destructive()
        ),
        capsule([
            pressed(
                "Search",
                icon_button("system-search-symbolic", "Search")
                    .flat()
                    .small(),
            ),
            pressed(
                "Copy",
                icon_button("edit-copy-symbolic", "Copy").flat().small()
            ),
        ])
        .align(Align::Start, Align::Center),
    ]
    .spacing(12.0);
    vec![
        group(
            "Kinds",
            "The suggested button is the one most asked for; the destructive one loses something.",
            [kinds],
        ),
        group("Sizes", "", [sizes]),
        group(
            "Symbols",
            "A symbol alone, or several together on a capsule floating over a page.",
            [symbols],
        ),
    ]
}

fn shown_size(kilobytes: u32) -> String {
    if kilobytes >= 1024 {
        format!("{:.1} MB", f64::from(kilobytes) / 1024.0)
    } else {
        format!("{kilobytes} KB")
    }
}
