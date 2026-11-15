//! The pages of the demo, each showing one kind of widget at work.

use meridian_toolkit::{
    Align, Crumb, DEFAULT_FONT, HEADING_FONT, Insets, LARGE_TITLE_FONT, Paint, SMALL_FONT, Steps,
    TITLE_FONT, TableColumn, View, Widget, action_row, avatar, banner, boxed_list, button, capsule,
    check, column, columns, combo_row, entry, entry_row, expander_row, icon, icon_button, label,
    list_section, overlay, paint, password_entry, path_bar, preferences_group, progress, radio,
    row, search_entry, slider, spin_button, spin_row, spinner, status_page, switch_row, tab_bar,
    table, toggle_group, view_switcher,
};

use crate::{Demo, Message, Page, SIDES};

const SYMBOL: f32 = 16.0;
const COLOURS: [&str; 4] = ["Blue", "Green", "Orange", "Purple"];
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
    content: impl IntoIterator<Item = View<Message>>,
) -> View<Message> {
    preferences_group(title, description, None, content)
}

fn toasting(text: &str) -> Message {
    Message::Toast(Some(format!("{text} pressed")))
}

impl Demo {
    pub(crate) fn page(&self, page: Page) -> View<Message> {
        let groups = match page {
            Page::Buttons => buttons(),
            Page::Controls => self.controls(),
            Page::Lists => self.lists(),
            Page::Text => self.text(),
            Page::Navigation => self.navigation(),
            Page::Feedback => self.feedback(),
            Page::Tables => self.tables(),
        };
        column(groups)
            .spacing(24.0)
            .margin(Insets {
                top: 0.0,
                ..Insets::all(SIDES)
            })
            .clamp(640.0, 400.0)
            .into()
    }

    fn controls(&self) -> Vec<View<Message>> {
        let checks = ["Show Hidden Files", "Sort Folders First"]
            .iter()
            .enumerate()
            .map(|(at, title)| {
                action_row(
                    *title,
                    "",
                    [check(self.checks[at])],
                    [],
                    Some(Message::Checked(at)),
                )
                .key(*title)
            });
        let switches = std::iter::once(switch_row(
            "Wi-Fi",
            "Join the networks known",
            self.switched,
            Message::Switched,
        ))
        .chain(checks)
        .collect::<Vec<_>>();
        let radios = ["Automatic", "Light", "Dark"]
            .iter()
            .enumerate()
            .map(|(at, title)| {
                action_row(
                    *title,
                    "",
                    [radio(self.radio == at)],
                    [],
                    Some(Message::Radio(at)),
                )
                .key(*title)
            })
            .collect::<Vec<_>>();
        let toggles = toggle_group(
            VIEWS
                .iter()
                .enumerate()
                .map(|(at, name)| (label(*name).into(), String::new(), Message::Toggled(at))),
            Some(self.toggled),
        );
        let (value, held) = self.slider;
        let values = column![
            row![
                slider(value, held, Message::Slid).expand(true, false),
                label(format!("{:.0} %", value * 100.0)).align(Align::End, Align::Center),
            ]
            .spacing(12.0),
            progress(paint::ACCENT, value),
            row![
                spin_button(
                    &self.spun.0,
                    self.spun.1,
                    Steps::new(0.0, 100.0, 1.0),
                    Message::SpinTyped,
                    Message::Spun,
                ),
                spinner()
                    .align(Align::End, Align::Center)
                    .expand(true, false),
            ]
            .spacing(12.0),
        ]
        .spacing(16.0);
        vec![
            group(
                "Switches and Checks",
                "",
                [boxed_list(false, None, switches)],
            ),
            group(
                "Choices",
                "One of several, in a list or side by side.",
                [boxed_list(false, None, radios), toggles],
            ),
            group("Values", "", [values.into()]),
        ]
    }

    fn lists(&self) -> Vec<View<Message>> {
        let plain = boxed_list(
            false,
            None,
            [
                action_row("A Title", "", [], [], None),
                action_row("A Title", "And what it is about, under it", [], [], None),
                action_row(
                    "Pressed",
                    "Opens what it names",
                    [icon("folder-symbolic", SYMBOL).into()],
                    [icon("go-next-symbolic", SYMBOL).opacity(0.5).into()],
                    Some(toasting("A row")),
                ),
            ],
        );
        let colours: Vec<String> = COLOURS.iter().map(|&colour| colour.to_owned()).collect();
        let holding = boxed_list(
            false,
            None,
            [
                switch_row(
                    "A Switch",
                    "Turned on and off from anywhere on the row",
                    self.row_switched,
                    Message::RowSwitched,
                ),
                combo_row(
                    "Colour",
                    "",
                    &colours,
                    self.combo.0,
                    self.combo.1,
                    Message::ComboOpen(true),
                    Message::Picked,
                    Message::ComboOpen(false),
                ),
                spin_row(
                    "Copies",
                    "",
                    &self.rows.0,
                    self.rows.1,
                    Steps::new(1.0, 10.0, 1.0),
                    Message::RowsTyped,
                    Message::Rows,
                ),
                expander_row(
                    "More",
                    "Rows held until it opens",
                    [],
                    self.expanded,
                    Message::Expanded,
                    None,
                    [
                        action_row("Inside", "", [], [], None),
                        action_row("Inside Too", "", [], [], None),
                    ],
                ),
            ],
        );
        let choosing = boxed_list(
            false,
            None,
            ["Ana Lima", "Bruno Costa", "Clinic"]
                .into_iter()
                .enumerate()
                .map(|(at, name)| {
                    let chosen = self.chosen[at];
                    let row = action_row(name, "", [check(chosen)], [], Some(Message::Choose(at)));
                    if chosen {
                        row.background(paint::ACCENT.opacity(0.15))
                    } else {
                        row
                    }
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
                names.map(|name| action_row(name, "", [avatar(36.0, name, None)], [], None)),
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
                [column(sections).spacing(18.0).into()],
            ),
        ]
    }

    fn text(&self) -> Vec<View<Message>> {
        let reveal = icon_button(
            if self.revealed {
                "view-conceal-symbolic"
            } else {
                "view-reveal-symbolic"
            },
            if self.revealed { "Hide" } else { "Show" },
        )
        .flat()
        .on_press(Message::Reveal);
        let fields = boxed_list(
            false,
            None,
            [
                entry_row(
                    "Name",
                    false,
                    self.typed.is_empty(),
                    entry(&self.typed).on_input(Message::Typed),
                    [],
                ),
                entry_row(
                    "Password",
                    false,
                    self.secret.is_empty(),
                    password_entry(&self.secret)
                        .show_password(self.revealed)
                        .on_password_input(Message::Secret),
                    [reveal.into()],
                ),
            ],
        );
        let lines = overlay![
            entry(&self.note)
                .multiline()
                .placeholder("Lines grow the field as they are written")
                .on_input(Message::Note)
                .margin(Insets::all(12.0))
        ]
        .min_size(0.0, 44.0)
        .max_height(160.0)
        .radius(12.0)
        .background(Paint::Foreground(0.08))
        .focus_within();
        let fonts = [
            ("Large Title", LARGE_TITLE_FONT),
            ("Title", TITLE_FONT),
            ("Heading", HEADING_FONT),
            ("Body", DEFAULT_FONT),
            ("Small", SMALL_FONT),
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
            group("Type", "", [column(fonts).spacing(8.0).into()]),
        ]
    }

    fn navigation(&self) -> Vec<View<Message>> {
        let views = column![
            view_switcher(VIEWS, self.view, Message::View).align(Align::Center, Align::Start),
            label(format!("Showing the {}", VIEWS[self.view].to_lowercase()))
                .opacity(0.7)
                .align(Align::Center, Align::Start),
        ]
        .spacing(12.0);
        let tabs = column![
            tab_bar(
                self.tabs.iter().cloned(),
                self.tab,
                Message::ShowTab,
                Message::CloseTab
            ),
            button("New Tab")
                .flat()
                .on_press(Message::NewTab)
                .align(Align::Start, Align::Start),
        ]
        .spacing(12.0);
        let crumbs = [
            (Some("user-home-symbolic"), "Home"),
            (None, "Documents"),
            (None, "Letters"),
        ]
        .into_iter()
        .map(|(icon, name)| Crumb {
            icon: icon.map(str::to_owned),
            name: name.to_owned(),
            open: Message::Toast(Some(format!("{name} opened"))),
        })
        .collect();
        vec![
            group(
                "Views",
                "The views of a page on a pill floating over it.",
                [views.into()],
            ),
            group("Tabs", "Documents open side by side.", [tabs.into()]),
            group(
                "Path",
                "Where a page is, each step opened by a press.",
                [path_bar(crumbs)],
            ),
            group(
                "Pages",
                "Narrow the window: the list and its pages go over each other, a page taken back by its button, Escape or a drag to the right.",
                [],
            ),
        ]
    }

    fn feedback(&self) -> Vec<View<Message>> {
        let choices: [View<Message>; 4] = [
            button("Show a Toast")
                .on_press(Message::Toast(Some("Saved".to_owned())))
                .into(),
            button("Ask a Question").on_press(Message::Ask(true)).into(),
            button("Open a Dialog")
                .on_press(Message::Dialog(true))
                .into(),
            button(if self.banner {
                "Hide the Banner"
            } else {
                "Show a Banner"
            })
            .on_press(Message::Banner(!self.banner))
            .into(),
        ];
        let asking = columns(2, choices).grid_spacing(12.0, 12.0);
        let banner = self.banner.then(|| {
            banner(
                "A banner tells of something on the page until it is seen to.",
                Some(("Hide".to_owned(), Message::Banner(false))),
            )
        });
        let status = boxed_list(
            false,
            None,
            [status_page(
                "folder-symbolic",
                "Nothing Here",
                "A status page stands in for what a page has none of.",
            )
            .margin(Insets::all(24.0))],
        );
        let people = row![
            avatar(48.0, "Ada Lovelace", None),
            avatar(48.0, "Alan Turing", None),
            avatar(48.0, "Grace Hopper", None),
            avatar(48.0, "", None),
        ]
        .spacing(12.0);
        vec![
            group(
                "Asking and Telling",
                "",
                banner.into_iter().chain([asking.into()]),
            ),
            group("Status", "", [status]),
            group(
                "People",
                "Initials on a colour of their own.",
                [people.into()],
            ),
        ]
    }

    fn tables(&self) -> Vec<View<Message>> {
        let columns = [
            TableColumn {
                title: "Name".to_owned(),
                width: None,
            },
            TableColumn {
                title: "Size".to_owned(),
                width: Some(96.0),
            },
            TableColumn {
                title: "Kind".to_owned(),
                width: Some(120.0),
            },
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
        let files = table(
            &columns,
            FILES.len(),
            Some(sorted),
            Message::Sort,
            move |at| Message::File(pressed[at]),
            move |at| file == Some(chosen[at]),
            move |at, column| {
                let (name, size, kind) = FILES[order[at]];
                let text = match column {
                    0 => name.to_owned(),
                    1 => shown_size(size),
                    _ => kind.to_owned(),
                };
                label(text).ellipsize().into()
            },
        );
        vec![group(
            "Files",
            "A press on a title sorts by its column, again the other way; a press on a row chooses it.",
            [overlay![files].min_size(0.0, 360.0)],
        )]
    }
}

fn buttons() -> Vec<View<Message>> {
    let pressed = |text: &str, made: meridian_toolkit::Button<Message>| -> View<Message> {
        made.on_press(toasting(text)).into()
    };
    let kinds = columns(
        2,
        [
            pressed("Plain", button("Plain")),
            pressed("Suggested", button("Suggested").suggested()),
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
            button("Insensitive").enabled(false).into(),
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
            [kinds.into()],
        ),
        group("Sizes", "", [sizes.into()]),
        group(
            "Symbols",
            "A symbol alone, or several together on a capsule floating over a page.",
            [symbols.into()],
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
