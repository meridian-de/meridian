//! The toolkit's demo: every widget and pattern on a page of its kind,
//! each one working, in the window every app has.

mod pages;

use meridian_toolkit::{
    About, Align, Answer, AppWindow, AppWindowMessage, Body, Component, Context, Display, Insets,
    PillAction, Program, Secret, Sender, Sorted, Surface, TITLE_FONT, View, Widget, WidgetInput,
    WidgetLayout, WidgetLook, WindowOptions, alert, button, column, dialog, icon, icon_button,
    label, overlay, scrim, sidebar, sidebar_item, sidebar_title, toast,
};

const ID: &str = "org.meridian.ToolkitDemo";
const SIDES: f32 = 16.0;
const PARTS: [Page; 4] = [Page::Buttons, Page::Controls, Page::Lists, Page::Text];
const PATTERNS: [Page; 3] = [Page::Navigation, Page::Feedback, Page::Tables];

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .init();
    Program::new(ID).run(|sender, display| Demo::new(&sender, display))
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
    Close,
    Window(AppWindowMessage),
    Switched,
    Checked(usize),
    Radio(usize),
    Slid(f32, bool),
    Toggled(usize),
    SpinTyped(String),
    Spun(f64),
    RowSwitched,
    Expanded,
    ComboOpen(bool),
    Picked(usize),
    RowsTyped(String),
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
    window: AppWindow,
    open: Page,
    closed: bool,
    told: Option<String>,
    asking: bool,
    dialog: bool,
    pub(crate) switched: bool,
    pub(crate) checks: [bool; 2],
    pub(crate) radio: usize,
    pub(crate) slider: (f32, bool),
    pub(crate) toggled: usize,
    pub(crate) spun: (String, f64),
    pub(crate) row_switched: bool,
    pub(crate) expanded: bool,
    pub(crate) combo: (usize, bool),
    pub(crate) rows: (String, f64),
    pub(crate) typed: String,
    pub(crate) search: String,
    pub(crate) secret: Secret,
    pub(crate) revealed: bool,
    pub(crate) note: String,
    pub(crate) view: usize,
    pub(crate) tabs: Vec<String>,
    pub(crate) tab: usize,
    pub(crate) made_tabs: usize,
    pub(crate) banner: bool,
    pub(crate) sorted: Sorted,
    pub(crate) file: Option<usize>,
    pub(crate) chosen: [bool; 3],
}

impl Demo {
    fn new(sender: &Sender<Message>, display: &Display) -> Self {
        let about = About {
            icon: "applications-engineering-symbolic".to_owned(),
            name: "Toolkit Demo".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            developer: "Meridian".to_owned(),
            license: env!("CARGO_PKG_LICENSE").to_owned(),
            ..About::default()
        };
        Self {
            window: AppWindow::new(display, about, sender, Message::Window),
            open: Page::Buttons,
            closed: false,
            told: None,
            asking: false,
            dialog: false,
            switched: true,
            checks: [true, false],
            radio: 0,
            slider: (0.4, false),
            toggled: 1,
            spun: ("12".to_owned(), 12.0),
            row_switched: false,
            expanded: false,
            combo: (0, false),
            rows: ("3".to_owned(), 3.0),
            typed: String::new(),
            search: String::new(),
            secret: Secret::default(),
            revealed: false,
            note: String::new(),
            view: 0,
            tabs: vec!["Notes".to_owned(), "Plans".to_owned(), "Letters".to_owned()],
            tab: 0,
            made_tabs: 0,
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
    }

    fn over(&self) -> Vec<View<Message>> {
        let mut over = Vec::new();
        if self.asking {
            over.push(overlay![
                scrim(Some(Message::Ask(false))),
                alert(
                    "Discard the Changes?",
                    "What was changed since it was kept is lost.",
                    None,
                    vec![
                        ("Cancel".to_owned(), Answer::Plain, Message::Ask(false)),
                        ("Discard".to_owned(), Answer::Destructive, Message::Discard),
                    ],
                ),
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
            over.push(toast(text.clone(), None, Message::Toast(None)));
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
                .font(TITLE_FONT)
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

impl Component for Demo {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Open(page) => self.open = page,
            Message::Close => self.closed = true,
            Message::Window(message) => self.window.update(message),
            Message::Switched => self.switched = !self.switched,
            Message::Checked(at) => self.checks[at] = !self.checks[at],
            Message::Radio(at) => self.radio = at,
            Message::Slid(value, held) => self.slider = (value, held),
            Message::Toggled(at) => self.toggled = at,
            Message::SpinTyped(text) => self.spun.0 = text,
            Message::Spun(value) => self.spun = (format!("{value}"), value),
            Message::RowSwitched => self.row_switched = !self.row_switched,
            Message::Expanded => self.expanded = !self.expanded,
            Message::ComboOpen(open) => self.combo.1 = open,
            Message::Picked(at) => self.combo = (at, false),
            Message::RowsTyped(text) => self.rows.0 = text,
            Message::Rows(value) => self.rows = (format!("{value}"), value),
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

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if self.closed {
            return Vec::new();
        }
        let details = icon_button("sidebar-show-right-symbolic", "Show Details")
            .on_press(Message::Window(AppWindowMessage::Info));
        let page = meridian_toolkit::Page::scrolled(self.page(self.open))
            .title(self.open.title())
            .action(details);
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
        let body = Body::sidebar(self.sidebar(), page)
            .info(self.details())
            .over(self.over());
        let options = WindowOptions {
            title: "Toolkit Demo".to_owned(),
            app_id: ID.to_owned(),
            size: (900, 640),
            least: (360, 480),
            ..WindowOptions::default()
        };
        vec![
            self.window
                .window("demo", options, body, Message::Window, Message::Close),
        ]
    }
}

#[cfg(test)]
mod tests {
    use meridian_testing::{Session, wait_until};
    use meridian_toolkit::{App, Display};

    use super::{Demo, ID, Message, PARTS, PATTERNS, Page};

    fn run_until(what: &str, mut done: impl FnMut() -> bool) {
        let context = glib::MainContext::ref_thread_default();
        wait_until(what, || {
            while context.iteration(false) {}
            done()
        });
    }

    #[test]
    fn every_page_shows_and_a_narrow_window_picks_one_from_its_sidebar() {
        let session = Session::builder().size(1000, 700).start();
        let compositor = session.compositor();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let display = Display::from_socket(compositor.connect()).unwrap();
                let app = App::new(&display, |sender| Demo::new(&sender, &display));
                let mut id = None;
                run_until("the window", || {
                    id = compositor
                        .windows()
                        .into_iter()
                        .find(|window| window.app_id == ID)
                        .map(|window| window.id);
                    id.is_some()
                });
                let id = id.unwrap();
                compositor.move_window(id, 50, 30);
                // A column down the page between the sidebars, which each
                // page fills with something of its own.
                let page = || {
                    let shot = compositor.screenshot();
                    (0..60)
                        .map(|step| shot.pixel(50 + 450, 30 + 100 + step * 8))
                        .collect::<Vec<_>>()
                };
                let mut shown = Vec::new();
                for chosen in PARTS.into_iter().chain(PATTERNS) {
                    app.sender().send(Message::Open(chosen));
                    run_until(chosen.title(), || {
                        let now = page();
                        let new = !shown.contains(&now);
                        if new {
                            shown.push(now);
                        }
                        new
                    });
                }

                compositor.resize_window(id, 500, 640);
                run_until("narrow", || app.with(|demo| demo.window.narrow()));
                compositor.tap("F9");
                // Buttons, the first page, under the sidebar's top row and
                // the first section's title, in the window as it was put
                // after resizing.
                let window = compositor.window(id);
                compositor.click(window.x + 51, window.y + 104);
                run_until("Buttons picked from the sidebar", || {
                    app.with(|demo| demo.open) == Page::Buttons
                });
            })
            .unwrap();
    }
}
