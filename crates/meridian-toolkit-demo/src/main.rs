//! The toolkit's demo: every widget and pattern on a page of its kind,
//! each one working, in the window every app has.

mod pages;

use meridian_toolkit::{
    About, Align, Answer, AppWindow, AppWindowMessage, Axis, Component, Context, Display, Program,
    SPLIT_WIDTH, Secret, Sender, Sides, Sorted, Surface, View, Widget, WindowOptions, action_row,
    alert, boxed_list, button, capsule, column, dialog, icon, label, large_title, overlay, row,
    scroll, shade, split_view, toast,
};

const ID: &str = "org.meridian.ToolkitDemo";
const SIDES: f32 = 16.0;
const ROW_ICON: f32 = 16.0;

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
    const ALL: [Self; 7] = [
        Self::Buttons,
        Self::Controls,
        Self::Lists,
        Self::Text,
        Self::Navigation,
        Self::Feedback,
        Self::Tables,
    ];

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

    fn told(self) -> &'static str {
        match self {
            Self::Buttons => "Kinds, shapes and symbols",
            Self::Controls => "Switches, choices and values",
            Self::Lists => "Rows and what they hold",
            Self::Text => "Fields, search and type",
            Self::Navigation => "Views, tabs and paths",
            Self::Feedback => "Toasts, dialogs and status",
            Self::Tables => "Columns sorted by a title",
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
    Back,
    Sized(f32, f32),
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
}

/// What every page shows, as it was last left.
pub struct Demo {
    window: AppWindow,
    width: f32,
    open: Option<Page>,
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
            width: 900.0,
            open: None,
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
            sorted: Sorted {
                column: 0,
                ascending: true,
            },
        }
    }

    pub(crate) fn room(&self) -> Sides {
        self.window.room()
    }

    fn list(&self, shown: Option<Page>, narrow: bool) -> View<Message> {
        let room = self.window.room();
        let menu = self.window.menu_button(Vec::new(), Message::Window);
        let head = row![large_title("Toolkit").expand(true, false), capsule([menu])]
            .spacing(12.0)
            .margin(Sides {
                left: beyond(room.left),
                right: if narrow { beyond(room.right) } else { 0.0 },
                ..Sides::default()
            });
        let rows: Vec<View<Message>> = Page::ALL
            .iter()
            .map(|&page| {
                action_row(
                    page.title(),
                    page.told(),
                    [icon(page.icon(), ROW_ICON).into()],
                    [icon("go-next-symbolic", ROW_ICON).opacity(0.5).into()],
                    Some(Message::Open(page)),
                )
                .list_item(shown == Some(page))
                .key(page.title())
            })
            .collect();
        column![
            head,
            scroll(
                Axis::Down,
                boxed_list(false, None, rows).align(Align::Fill, Align::Start)
            )
            .expand(true, true),
        ]
        .spacing(12.0)
        .margin(Sides::all(SIDES))
        .expand(true, true)
        .into()
    }

    fn over(&self) -> Vec<View<Message>> {
        let mut over = Vec::new();
        if self.asking {
            over.push(overlay![
                shade(Some(Message::Ask(false))),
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
            .margin(Sides::all(24.0));
            over.push(overlay![
                shade(Some(Message::Dialog(false))),
                dialog("A Dialog", 400.0, Message::Dialog(false), content),
            ]);
        }
        if let Some(text) = &self.told {
            over.push(toast(text.clone(), None, Message::Toast(None)));
        }
        over
    }
}

impl Component for Demo {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Open(page) => self.open = Some(page),
            Message::Back => self.open = None,
            Message::Sized(width, _) => self.width = width,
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
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if self.closed {
            return Vec::new();
        }
        let narrow = self.width < SPLIT_WIDTH;
        // Wide, a page always shows beside the list: the first until one
        // is chosen.
        let shown = self.open.or((!narrow).then_some(Page::Buttons));
        let page = shown.map(|page| self.page(page, narrow));
        let pages = split_view(self.width, self.list(shown, narrow), page, Message::Back);
        let root = overlay![pages, ..self.over()].on_sized(Message::Sized);
        let options = WindowOptions {
            title: "Toolkit Demo".to_owned(),
            app_id: ID.to_owned(),
            size: (900, 640),
            least: (360, 480),
            ..WindowOptions::default()
        };
        vec![
            self.window
                .window("demo", options, root, Message::Window, Message::Close),
        ]
    }
}

pub(crate) fn beyond(room: f32) -> f32 {
    (room - SIDES).max(0.0)
}

#[cfg(test)]
mod tests {
    use meridian_testing::{Session, wait_until};
    use meridian_toolkit::{App, Display, SPLIT_WIDTH};

    use super::{Demo, ID, Message, Page};

    fn run_until(what: &str, mut done: impl FnMut() -> bool) {
        let context = glib::MainContext::ref_thread_default();
        wait_until(what, || {
            while context.iteration(false) {}
            done()
        });
    }

    #[test]
    fn every_page_shows_and_escape_goes_back_from_one_when_narrow() {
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
                // A column down the page beside the list, which each page
                // fills with something of its own.
                let page = || {
                    let shot = compositor.screenshot();
                    (0..60)
                        .map(|step| shot.pixel(50 + 700, 30 + 100 + step * 8))
                        .collect::<Vec<_>>()
                };
                let mut shown = Vec::new();
                for chosen in Page::ALL {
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

                compositor.resize_window(id, 400, 640);
                run_until("narrow", || app.with(|demo| demo.width) < SPLIT_WIDTH);
                compositor.tap("Escape");
                run_until("back at the list", || app.with(|demo| demo.open).is_none());
            })
            .unwrap();
    }
}
