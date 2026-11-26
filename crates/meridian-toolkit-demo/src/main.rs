//! The toolkit's demo: every widget and pattern on a page of its kind,
//! each one working, in the window every app has.

mod pages;

use meridian_toolkit::{
    About, Align, Answer, App, Body, Context, DragPhase, Font, Insets, PillAction, Program, Secret,
    Sorted, View, Widget, WidgetInput, WidgetLayout, WidgetLook, alert, button, column, dialog,
    icon, label, overlay, scrim, sidebar, sidebar_item, sidebar_title, toast,
};

const ID: &str = "org.meridian.ToolkitDemo";
const SIDES: f32 = 16.0;
const PARTS: [Page; 4] = [Page::Buttons, Page::Controls, Page::Lists, Page::Text];
const PATTERNS: [Page; 3] = [Page::Navigation, Page::Feedback, Page::Tables];

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .init();
    let about = About {
        icon: "applications-engineering-symbolic".to_owned(),
        name: "Toolkit Demo".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        developer: "Meridian".to_owned(),
        license: env!("CARGO_PKG_LICENSE").to_owned(),
        ..About::default()
    };
    Program::new(ID)
        .name("Toolkit Demo")
        .size(900, 640)
        .min_size(360, 480)
        .about(about)
        .run(|_| Demo::new())
}

/// A page of the demo, of one kind of widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Buttons,
    Controls,
    Lists,
    Text,
    Navigation,
    Feedback,
    Tables,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Buttons => "Buttons",
            Self::Controls => "Controls",
            Self::Lists => "Lists",
            Self::Text => "Text",
            Self::Navigation => "Navigation",
            Self::Feedback => "Feedback",
            Self::Tables => "Tables",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Buttons => "input-mouse-symbolic",
            Self::Controls => "emblem-system-symbolic",
            Self::Lists => "view-list-symbolic",
            Self::Text => "insert-text-symbolic",
            Self::Navigation => "view-paged-symbolic",
            Self::Feedback => "dialog-information-symbolic",
            Self::Tables => "x-office-spreadsheet-symbolic",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Open(Page),
    Switched,
    Checked(usize),
    Radio(usize),
    Slid(f32, bool),
    Toggled(usize),
    Spun(f64),
    RowSwitched,
    Expanded,
    Picked(usize),
    Rows(f64),
    Typed(String),
    Searched(String),
    Secret(Secret),
    Reveal,
    Note(String),
    View(usize),
    ShowTab(usize),
    CloseTab(usize),
    NewTab,
    DragTab(usize, DragPhase),
    TabOver(usize),
    Toast(Option<String>),
    Ask(bool),
    Discard,
    Dialog(bool),
    Banner(bool),
    Sort(Sorted),
    File(usize),
    Choose(usize),
    ChosenDone(&'static str),
}

/// What every page shows, as it was last left.
pub struct Demo {
    open: Page,
    told: Option<String>,
    asking: bool,
    dialog: bool,
    pub(crate) switched: bool,
    pub(crate) checks: [bool; 2],
    pub(crate) radio: usize,
    pub(crate) slider: f32,
    pub(crate) toggled: usize,
    pub(crate) spun: f64,
    pub(crate) row_switched: bool,
    pub(crate) expanded: bool,
    pub(crate) combo: usize,
    pub(crate) rows: f64,
    pub(crate) typed: String,
    pub(crate) search: String,
    pub(crate) secret: Secret,
    pub(crate) revealed: bool,
    pub(crate) note: String,
    pub(crate) view: usize,
    pub(crate) tabs: Vec<String>,
    pub(crate) tab: usize,
    pub(crate) made_tabs: usize,
    pub(crate) dragged_tab: Option<(usize, usize)>,
    pub(crate) banner: bool,
    pub(crate) sorted: Sorted,
    pub(crate) file: Option<usize>,
    pub(crate) chosen: [bool; 3],
}

impl Demo {
    fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let shown = self.tab == from;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if shown {
            self.tab = to;
        } else if from < self.tab && self.tab <= to {
            self.tab -= 1;
        } else if to <= self.tab && self.tab < from {
            self.tab += 1;
        }
    }

    fn new() -> Self {
        Self {
            open: Page::Buttons,
            told: None,
            asking: false,
            dialog: false,
            switched: true,
            checks: [true, false],
            radio: 0,
            slider: 0.4,
            toggled: 1,
            spun: 12.0,
            row_switched: false,
            expanded: false,
            combo: 0,
            rows: 3.0,
            typed: String::new(),
            search: String::new(),
            secret: Secret::default(),
            revealed: false,
            note: String::new(),
            view: 0,
            tabs: vec!["Notes".to_owned(), "Plans".to_owned(), "Letters".to_owned()],
            tab: 0,
            made_tabs: 0,
            dragged_tab: None,
            banner: false,
            chosen: [false; 3],
            file: None,
            sorted: Sorted {
                column: 0,
                ascending: true,
            },
        }
    }

    fn sidebar(&self) -> View<Message> {
        let rows = |pages: &[Page]| -> Vec<View<Message>> {
            pages
                .iter()
                .map(|&page| {
                    sidebar_item(
                        page.icon(),
                        page.title(),
                        page == self.open,
                        Message::Open(page),
                    )
                    .key(page.title())
                })
                .collect()
        };
        sidebar([
            (sidebar_title("Parts").key("parts"), rows(&PARTS)),
            (sidebar_title("Patterns").key("patterns"), rows(&PATTERNS)),
        ])
        .into()
    }

    fn over(&self) -> Vec<View<Message>> {
        let mut over = Vec::new();
        if self.asking {
            over.push(overlay![
                scrim(Some(Message::Ask(false))),
                alert("Discard the Changes?")
                    .body("What was changed since it was kept is lost.")
                    .answer("Cancel", Answer::Plain, Message::Ask(false))
                    .answer("Discard", Answer::Destructive, Message::Discard),
            ]);
        }
        if self.dialog {
            let content = column![
                label("A dialog holds what is asked or shown for a moment, over its window.")
                    .wrap(),
                button("Done")
                    .suggested()
                    .on_press(Message::Dialog(false))
                    .align(Align::End, Align::Start),
            ]
            .spacing(24.0)
            .margin(Insets::all(24.0));
            over.push(overlay![
                scrim(Some(Message::Dialog(false))),
                dialog("A Dialog", 400.0, Message::Dialog(false), content),
            ]);
        }
        if let Some(text) = &self.told {
            over.push(toast(text.clone(), Message::Toast(None)).into());
        }
        over
    }
}

impl Demo {
    fn details(&self) -> View<Message> {
        let kind = if PARTS.contains(&self.open) {
            "A part every app is made of"
        } else {
            "A pattern parts make together"
        };
        column![
            icon(self.open.icon(), 64.0).align(Align::Center, Align::Start),
            label(self.open.title())
                .font(Font::TITLE)
                .align(Align::Center, Align::Start),
            label(kind)
                .wrap()
                .opacity(meridian_toolkit::style::DIM)
                .align(Align::Center, Align::Start),
        ]
        .spacing(12.0)
        .margin(Insets::all(SIDES))
        .into()
    }
}

impl App for Demo {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Open(page) => self.open = page,
            Message::Switched => self.switched = !self.switched,
            Message::Checked(at) => self.checks[at] = !self.checks[at],
            Message::Radio(at) => self.radio = at,
            Message::Slid(value, _) => self.slider = value,
            Message::Toggled(at) => self.toggled = at,
            Message::Spun(value) => self.spun = value,
            Message::RowSwitched => self.row_switched = !self.row_switched,
            Message::Expanded => self.expanded = !self.expanded,
            Message::Picked(at) => self.combo = at,
            Message::Rows(value) => self.rows = value,
            Message::Typed(text) => self.typed = text,
            Message::Searched(text) => self.search = text,
            Message::Secret(secret) => self.secret = secret,
            Message::Reveal => self.revealed = !self.revealed,
            Message::Note(text) => self.note = text,
            Message::View(at) => self.view = at,
            Message::ShowTab(at) => self.tab = at,
            Message::CloseTab(at) => {
                if at < self.tabs.len() {
                    self.tabs.remove(at);
                    self.tab = self.tab.min(self.tabs.len().saturating_sub(1));
                }
            }
            Message::NewTab => {
                self.made_tabs += 1;
                self.tabs.push(format!("Draft {}", self.made_tabs));
                self.tab = self.tabs.len() - 1;
            }
            Message::DragTab(at, phase) => match phase {
                DragPhase::Began => self.dragged_tab = Some((at, at)),
                DragPhase::Refused => {
                    if let Some((from, now)) = self.dragged_tab.take() {
                        self.move_tab(now, from);
                    }
                }
                DragPhase::Ended => self.dragged_tab = None,
                DragPhase::Moved => {}
            },
            Message::TabOver(before) => {
                if let Some((from, now)) = self.dragged_tab {
                    let to = if before > now { before - 1 } else { before };
                    self.move_tab(now, to);
                    self.dragged_tab = Some((from, to));
                }
            }
            Message::Toast(text) => self.told = text,
            Message::Ask(asking) => self.asking = asking,
            Message::Discard => {
                self.asking = false;
                self.told = Some("Changes discarded".to_owned());
            }
            Message::Dialog(open) => self.dialog = open,
            Message::Banner(shown) => self.banner = shown,
            Message::Sort(sorted) => self.sorted = sorted,
            Message::File(file) => self.file = Some(file),
            Message::Choose(at) => self.chosen[at] = !self.chosen[at],
            Message::ChosenDone(done) => {
                let count = self.chosen.iter().filter(|&&chosen| chosen).count();
                self.told = Some(format!("{count} {done}"));
                self.chosen = [false; 3];
            }
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let page = meridian_toolkit::Page::scrolled(self.page(self.open)).title(self.open.title());
        let chosen = self.chosen.iter().filter(|&&chosen| chosen).count();
        let page = if self.open == Page::Lists && chosen > 0 {
            page.action_pill([
                PillAction::new(
                    "send-to-symbolic",
                    "Share",
                    Some(Message::ChosenDone("shared")),
                ),
                PillAction::new(
                    "insert-link-symbolic",
                    "Merge",
                    (chosen > 1).then_some(Message::ChosenDone("merged")),
                ),
                PillAction::new(
                    "user-trash-symbolic",
                    "Delete",
                    Some(Message::ChosenDone("deleted")),
                )
                .destructive(),
            ])
        } else {
            page
        };
        Body::sidebar(self.sidebar(), page)
            .info(self.details())
            .over(self.over())
    }
}

#[cfg(test)]
mod tests {
    use meridian_toolkit::testing::AppDriver;

    use super::{Demo, PARTS, PATTERNS};

    #[test]
    fn every_page_opens_from_the_sidebar() {
        let mut demo = AppDriver::new(|_| Demo::new());
        for page in PARTS.into_iter().chain(PATTERNS) {
            demo.press(page.title());
            assert_eq!(demo.with(|demo| demo.open), page);
        }
    }

    #[test]
    fn a_narrow_window_picks_a_page_from_its_sidebar_and_shows_details_when_asked() {
        let mut demo = AppDriver::new(|_| Demo::new());
        demo.press("Tables");
        demo.resize(500.0, 640.0);
        demo.press("Show Sidebar");
        demo.press("Lists");
        assert_eq!(demo.with(|demo| demo.open), super::Page::Lists);
        demo.press("Show Details");
        assert!(demo.shows("A part every app is made of"));
    }
}
