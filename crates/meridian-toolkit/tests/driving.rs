//! Apps and components driven inside the test, with no compositor.

use std::time::{Duration, Instant};

use meridian_toolkit::{
    App, Body, Context, Font, Page, Sender, Subscription, WidgetInput, button, column, entry,
    entry_row, label, subscription,
    surface::{Component, Surface},
    testing::{AppDriver, Driver},
};

#[derive(Clone)]
enum Counted {
    Add,
    Named(String),
    Done,
}

struct Counter {
    sender: Sender<Counted>,
    count: u32,
    name: String,
}

impl App for Counter {
    type Message = Counted;

    fn update(&mut self, message: Counted) {
        match message {
            Counted::Add => self.count += 1,
            Counted::Named(name) => self.name = name,
            Counted::Done => self.sender.close(),
        }
    }

    fn body(&self, cx: &Context) -> Body<Counted> {
        let content = column![
            label(self.count.to_string()).font(Font::TITLE),
            label(if cx.narrow() { "Narrow" } else { "Wide" }),
            button("Add One").on_press(Counted::Add),
            entry_row("Name", entry(&self.name).on_input(Counted::Named)),
            button("Done").on_press(Counted::Done),
        ];
        Body::page(Page::new(content))
    }
}

fn counter() -> AppDriver<Counter> {
    AppDriver::new(|sender| Counter {
        sender,
        count: 0,
        name: String::new(),
    })
}

#[test]
fn a_button_found_by_its_name_is_pressed_and_what_it_changed_shows() {
    let mut app = counter();
    assert!(app.shows("0"));
    app.press("Add One");
    app.press("Add One");
    assert!(app.shows("2"), "{:?}", app.texts());
    assert_eq!(app.with(|counter| counter.count), 2);
}

#[test]
fn a_field_found_by_its_row_s_title_is_typed_into() {
    let mut app = counter();
    app.type_into("Name", "Ada");
    assert_eq!(app.with(|counter| counter.name.clone()), "Ada");
    assert_eq!(app.value_of("Name").as_deref(), Some("Ada"));
}

#[test]
fn an_app_is_told_how_its_window_is_and_closes_it_itself() {
    let mut app = counter();
    assert!(app.shows("Wide"));
    app.resize(360.0, 600.0);
    assert!(app.shows("Narrow"), "{:?}", app.texts());
    app.press("Done");
    assert!(app.closed());
}

#[derive(Clone)]
enum Waited {
    Show,
    Hide,
}

struct Waiting {
    shown: bool,
}

impl App for Waiting {
    type Message = Waited;

    fn update(&mut self, message: Waited) {
        self.shown = matches!(message, Waited::Show);
    }

    fn body(&self, _: &Context) -> Body<Waited> {
        Body::page(Page::new(label("Waiting"))).on_close(Waited::Hide)
    }

    fn shows(&self) -> bool {
        self.shown
    }
}

#[test]
fn an_app_hides_its_window_when_asked_to_close_and_shows_it_again() {
    let mut app = AppDriver::new(|_| Waiting { shown: false });
    assert!(app.closed());
    app.send(Waited::Show);
    assert!(app.shows("Waiting"));
    app.press("Close");
    assert!(app.closed());
    app.send(Waited::Show);
    assert!(app.shows("Waiting"));
}

#[derive(Clone)]
struct OpenNotes;

struct Opening {
    sender: Sender<OpenNotes>,
}

impl App for Opening {
    type Message = OpenNotes;

    fn update(&mut self, _: OpenNotes) {
        self.sender.open_file("/home/ana/Notes.txt");
    }

    fn body(&self, _: &Context) -> Body<OpenNotes> {
        Body::page(Page::new(button("Open Notes").on_press(OpenNotes)))
    }
}

#[test]
fn a_file_nothing_opens_is_told_in_a_toast_over_the_window() {
    let mut app = AppDriver::new(|sender| Opening { sender });
    let told = |app: &AppDriver<Opening>| {
        (app.texts().iter())
            .any(|text| text.starts_with("Could not open") && text.contains("Notes.txt"))
    };
    app.press("Open Notes");
    assert_eq!(app.opened(), ["file:///home/ana/Notes.txt"]);
    assert!(!told(&app), "{:?}", app.texts());
    app.open_nothing();
    app.press("Open Notes");
    assert!(told(&app), "{:?}", app.texts());
}

struct OpeningIn {
    sender: Sender<OpenNotes>,
}

impl App for OpeningIn {
    type Message = OpenNotes;

    fn update(&mut self, _: OpenNotes) {
        (self.sender).open_in("org.example.Writer", "file:///home/ana/Notes.txt");
    }

    fn body(&self, _: &Context) -> Body<OpenNotes> {
        Body::page(Page::new(button("Open in Writer").on_press(OpenNotes)))
    }
}

#[test]
fn a_file_is_opened_in_the_app_asked_for_and_told_in_a_toast_when_it_is_not() {
    let mut app = AppDriver::new(|sender| OpeningIn { sender });
    let told = |app: &AppDriver<OpeningIn>| {
        (app.texts().iter())
            .any(|text| text.starts_with("Could not open") && text.contains("Notes.txt"))
    };
    app.press("Open in Writer");
    assert_eq!(
        app.opened_in(),
        [(
            "org.example.Writer".to_owned(),
            "file:///home/ana/Notes.txt".to_owned()
        )]
    );
    assert!(!told(&app), "{:?}", app.texts());
    app.open_nothing();
    app.press("Open in Writer");
    assert!(told(&app), "{:?}", app.texts());
}

struct Covering {
    sender: Sender<bool>,
}

impl App for Covering {
    type Message = bool;

    fn update(&mut self, fullscreen: bool) {
        self.sender.fullscreen(fullscreen);
    }

    fn body(&self, cx: &Context) -> Body<bool> {
        let fullscreen = cx.fullscreen();
        let name = if fullscreen {
            "Leave Fullscreen"
        } else {
            "Fullscreen"
        };
        Body::page(Page::new(button(name).on_press(!fullscreen)))
    }
}

#[test]
fn an_app_asks_for_its_window_to_cover_the_screen_and_hears_that_it_does() {
    let mut app = AppDriver::new(|sender| Covering { sender });
    assert_eq!(app.fullscreen_asked(), None);
    app.press("Fullscreen");
    assert_eq!(app.fullscreen_asked(), Some(true));
    app.set_window_state(meridian_toolkit::WindowState::default().fullscreen(true));
    app.press("Leave Fullscreen");
    assert_eq!(app.fullscreen_asked(), Some(false));
}

struct Hiding {
    hidden: bool,
}

impl App for Hiding {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.hidden = !self.hidden;
    }

    fn body(&self, _: &Context) -> Body<()> {
        let page = Page::new(button("Hide or Show").on_press(()))
            .title("Seen Whole")
            .toolbar_hidden(self.hidden);
        Body::page(page)
    }
}

#[test]
fn a_page_hides_its_toolbar_and_the_window_s_buttons_with_it() {
    let mut app = AppDriver::new(|_| Hiding { hidden: false });
    assert!(app.shows("Seen Whole"));
    assert!(app.shows("Close"), "{:?}", app.texts());
    app.press("Hide or Show");
    assert!(!app.shows("Seen Whole"));
    assert!(!app.shows("Close"), "{:?}", app.texts());
    app.press("Hide or Show");
    assert!(app.shows("Seen Whole"));
}

#[derive(Clone)]
enum Ticked {
    Tick,
    Stop,
}

struct Ticking {
    ticks: u32,
    stopped: bool,
}

impl Component for Ticking {
    type Message = Ticked;

    fn update(&mut self, message: Ticked) {
        match message {
            Ticked::Tick => self.ticks += 1,
            Ticked::Stop => self.stopped = true,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Ticked>> {
        Vec::new()
    }

    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Ticked>> {
        (!self.stopped)
            .then(|| subscription::every(Duration::from_millis(5)).map(|_| Ticked::Tick))
            .into_iter()
            .collect()
    }
}

#[test]
fn a_component_s_subscriptions_run_as_the_driver_waits() {
    let mut ticking = Driver::new(|_| Ticking {
        ticks: 0,
        stopped: false,
    });
    ticking.run_until("three ticks", |driver| {
        driver.with(|ticking| ticking.ticks >= 3)
    });
    ticking.send(Ticked::Stop);
    let ticks = ticking.with(|ticking| ticking.ticks);
    let until = Instant::now() + Duration::from_millis(50);
    while Instant::now() < until {
        ticking.settle();
    }
    assert_eq!(ticking.with(|ticking| ticking.ticks), ticks);
}

#[derive(Default)]
struct PausingApp {
    ticks: usize,
    last_facts: std::cell::Cell<(bool, bool, bool, bool, bool, bool)>,
}

impl App for PausingApp {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.ticks += 1;
    }

    fn body(&self, cx: &Context) -> Body<()> {
        self.last_facts.set((
            cx.suspended(),
            cx.active(),
            cx.sidebar_open(),
            cx.sidebar_floating(),
            cx.info_open(),
            cx.info_floating(),
        ));
        Body::sidebar(label("Nav"), Page::new(label("Main"))).info(label("Info"))
    }

    fn subscriptions(&self, cx: &Context) -> Vec<Subscription<()>> {
        (!cx.suspended())
            .then(|| subscription::every(Duration::from_millis(5)).map(|_| ()))
            .into_iter()
            .collect()
    }
}

#[test]
fn suspended_window_drops_and_restarts_subscriptions_and_exposes_context_facts() {
    let mut app = AppDriver::new(|_| PausingApp::default());
    app.run_until("initial ticks", |driver| driver.with(|a| a.ticks >= 2));
    app.set_window_state(
        meridian_toolkit::WindowState::default()
            .active(true)
            .suspended(false),
    );
    assert_eq!(
        app.with(|a| a.last_facts.get()),
        (false, true, true, false, false, true)
    );
    app.set_window_state(
        meridian_toolkit::WindowState::default()
            .active(false)
            .suspended(true),
    );
    let paused = app.with(|a| a.ticks);
    let until = Instant::now() + Duration::from_millis(40);
    while Instant::now() < until {
        app.settle();
    }
    assert_eq!(app.with(|a| a.ticks), paused);
    assert_eq!(
        app.with(|a| a.last_facts.get()),
        (true, false, true, false, false, true)
    );
    app.resize(560.0, 600.0);
    assert_eq!(
        app.with(|a| a.last_facts.get()),
        (true, false, false, true, false, true)
    );
    app.set_window_state(
        meridian_toolkit::WindowState::default()
            .active(true)
            .suspended(false),
    );
    app.run_until("resumed ticks", |driver| {
        driver.with(|a| a.ticks >= paused + 2)
    });
}

#[derive(Clone, Debug, PartialEq)]
enum MultiMsg {
    ToggleLogs,
    CloseLogs,
    ToggleInfo,
    ToastPlain,
    Sub(SubMsg),
}

#[derive(Clone, Debug, PartialEq)]
enum SubMsg {
    TriggerToast,
    Undo,
    OpenDialog,
    CloseDialog,
}

struct MultiApp {
    sender: Sender<MultiMsg>,
    logs_open: bool,
    info_open: bool,
    undone: usize,
    dialog_open: bool,
}

impl App for MultiApp {
    type Message = MultiMsg;

    fn update(&mut self, message: MultiMsg) {
        match message {
            MultiMsg::ToggleLogs => self.logs_open = !self.logs_open,
            MultiMsg::CloseLogs => self.logs_open = false,
            MultiMsg::ToggleInfo => self.info_open = !self.info_open,
            MultiMsg::ToastPlain => self.sender.toast("Saved"),
            MultiMsg::Sub(SubMsg::TriggerToast) => {
                let sub = self.sender.map(MultiMsg::Sub);
                sub.toast_action("Item removed", "Undo", SubMsg::Undo);
            }
            MultiMsg::Sub(SubMsg::Undo) => self.undone += 1,
            MultiMsg::Sub(SubMsg::OpenDialog) => self.dialog_open = true,
            MultiMsg::Sub(SubMsg::CloseDialog) => self.dialog_open = false,
        }
    }

    fn body(&self, _cx: &Context) -> Body<MultiMsg> {
        let mut sub_page = Page::new(
            column![
                button("Open Logs").on_press(SubMsg::OpenDialog),
                button("Remove").on_press(SubMsg::TriggerToast),
            ]
            .spacing(8.0),
        );
        if self.dialog_open {
            sub_page = sub_page.dialog(
                meridian_toolkit::dialog("Sub Dialog", SubMsg::CloseDialog, label("Dialog Body"))
                    .width(360.0),
            );
        }
        let page = sub_page
            .map(MultiMsg::Sub)
            .action(button("Show Logs").on_press(MultiMsg::ToggleLogs))
            .action(button("Save").on_press(MultiMsg::ToastPlain));
        Body::page(page)
            .info(label("Inspector"))
            .info_width(220.0, 260.0)
            .info_open(self.info_open, MultiMsg::ToggleInfo)
    }

    fn windows(&self) -> Vec<meridian_toolkit::ExtraWindow<MultiMsg>> {
        if !self.logs_open {
            return Vec::new();
        }
        vec![
            meridian_toolkit::ExtraWindow::new("logs", "Logs", |_| {
                Body::page(Page::new(label("Log output"))).on_close(MultiMsg::CloseLogs)
            })
            .size(500, 400),
        ]
    }
}

#[test]
fn multi_window_app_mapped_page_dialog_controlled_info_and_sender_toasts() {
    let mut app = AppDriver::new(|sender| MultiApp {
        sender,
        logs_open: false,
        info_open: false,
        undone: 0,
        dialog_open: false,
    });
    assert_eq!(app.window_count(), 1);
    assert!(!app.shows("Log output"));

    // Secondary window via App::windows
    app.press("Show Logs");
    assert_eq!(app.window_count(), 2);
    assert!(app.shows("Log output"));
    app.send(MultiMsg::CloseLogs);
    assert_eq!(app.window_count(), 1);
    assert!(!app.shows("Log output"));

    // Mapped Page::dialog renders over the window
    app.press("Open Logs");
    assert!(app.shows("Dialog Body"));
    app.send(MultiMsg::Sub(SubMsg::CloseDialog));
    assert!(!app.shows("Dialog Body"));

    // Controlled info sidebar via Body::info_open
    app.send(MultiMsg::ToggleInfo);
    assert!(app.with(|a| a.info_open));

    // Mapped Sender::toast_action shows toast and delivers mapped message
    app.press("Remove");
    assert!(app.shows("Item removed"));
    app.press("Undo");
    assert_eq!(app.with(|a| a.undone), 1);
    assert!(!app.shows("Item removed"));

    // Plain Sender::toast replaces/shows
    app.press("Save");
    assert!(app.shows("Saved"));
}

#[derive(Clone)]
enum Phase2Msg {
    Search(String),
    Secret(meridian_toolkit::Secret),
    Picked(&'static str),
}

struct Phase2App {
    search: String,
    secret: meridian_toolkit::Secret,
    picked: Vec<&'static str>,
    menu_builds: std::rc::Rc<std::cell::Cell<usize>>,
}

impl App for Phase2App {
    type Message = Phase2Msg;

    fn update(&mut self, message: Phase2Msg) {
        match message {
            Phase2Msg::Search(text) => self.search = text,
            Phase2Msg::Secret(secret) => self.secret = secret,
            Phase2Msg::Picked(what) => self.picked.push(what),
        }
    }

    fn body(&self, _cx: &Context) -> Body<Phase2Msg> {
        let builds = std::rc::Rc::clone(&self.menu_builds);
        let target = button("Item")
            .on_press(Phase2Msg::Picked("item"))
            .context_menu(move || {
                builds.set(builds.get() + 1);
                meridian_toolkit::menu([vec![
                    meridian_toolkit::MenuItem::new("Rename", Phase2Msg::Picked("rename")),
                    meridian_toolkit::MenuItem::submenu(
                        "Share",
                        [vec![
                            meridian_toolkit::MenuItem::new(
                                "Copy Link",
                                Phase2Msg::Picked("copy-link"),
                            ),
                            meridian_toolkit::MenuItem::new("Disabled", Phase2Msg::Picked("no"))
                                .enabled(false),
                        ]],
                    ),
                ]])
            });
        let rows = column![
            target,
            meridian_toolkit::expander_row(
                "Advanced",
                [meridian_toolkit::list_row("Hidden Option")]
            ),
            meridian_toolkit::entry_row(
                "Password",
                meridian_toolkit::password_entry(&self.secret)
                    .revealable()
                    .on_password_input(Phase2Msg::Secret),
            ),
            meridian_toolkit::search_entry(&self.search, "Find", Phase2Msg::Search),
        ]
        .spacing(8.0);
        Body::page(Page::new(rows))
    }
}

#[test]
fn retained_context_menu_submenu_expander_reveal_and_search_clear() {
    let builds = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let mut app = AppDriver::new(|_| Phase2App {
        search: String::new(),
        secret: meridian_toolkit::Secret::from("s3cr3t"),
        picked: Vec::new(),
        menu_builds: std::rc::Rc::clone(&builds),
    });

    // Context menu is lazy until opened, opens cascading submenu beside parent, and closes both on pick.
    assert_eq!(builds.get(), 0);
    assert!(!app.shows("Rename"));
    app.open_context_menu("Item");
    assert_eq!(builds.get(), 1);
    assert!(app.shows("Rename"));
    assert!(app.shows("Share"));
    assert!(!app.shows("Copy Link"));
    app.press("Share");
    assert!(app.shows("Copy Link"));
    assert!(app.shows("Rename"));
    app.press("Copy Link");
    assert_eq!(app.with(|a| a.picked.clone()), vec!["copy-link"]);
    assert!(!app.shows("Copy Link"));
    assert!(!app.shows("Rename"));

    // Uncontrolled expander row toggles without app state.
    assert!(!app.shows("Hidden Option"));
    app.press("Advanced");
    assert!(app.shows("Hidden Option"));
    app.press("Advanced");
    assert!(!app.shows("Hidden Option"));

    // Revealable password entry toggles without app state.
    assert!(app.shows("Show Password"));
    assert!(!app.shows("Hide Password"));
    app.press("Show Password");
    assert!(app.shows("Hide Password"));
    app.press("Hide Password");
    assert!(app.shows("Show Password"));

    // Search entry shows Clear only while non-empty and clears on press.
    assert!(!app.shows("Clear"));
    app.type_into("Find", "query");
    assert_eq!(app.with(|a| a.search.clone()), "query");
    assert!(app.shows("Clear"));
    app.press("Clear");
    assert_eq!(app.with(|a| a.search.clone()), "");
    assert!(!app.shows("Clear"));
}

#[derive(Clone)]
enum LifecycleMsg {
    SetTitle(String),
    ShowLogs(bool),
    Quit,
}

struct LifecycleApp {
    sender: Sender<LifecycleMsg>,
    title: String,
    show_logs: bool,
}

impl App for LifecycleApp {
    type Message = LifecycleMsg;

    fn update(&mut self, message: LifecycleMsg) {
        match message {
            LifecycleMsg::SetTitle(title) => self.title = title,
            LifecycleMsg::ShowLogs(show) => self.show_logs = show,
            LifecycleMsg::Quit => self.sender.quit(),
        }
    }

    fn body(&self, _: &Context) -> Body<LifecycleMsg> {
        Body::page(Page::new(label("Main"))).window_title(self.title.clone())
    }

    fn windows(&self) -> Vec<meridian_toolkit::ExtraWindow<LifecycleMsg>> {
        if !self.show_logs {
            return Vec::new();
        }
        vec![
            meridian_toolkit::ExtraWindow::new("logs", "Logs", |_| {
                Body::page(Page::new(label("Log output")).title("Logs"))
            })
            .size(820, 440)
            .window_menu(false),
        ]
    }
}

#[test]
fn extra_window_reopens_under_same_key_omits_window_menu_and_supports_title_and_quit() {
    let mut app = AppDriver::new(|sender| LifecycleApp {
        sender,
        title: "Initial".to_owned(),
        show_logs: true,
    });
    assert_eq!(app.window_title(), Some("Initial"));
    assert_eq!(app.window_count(), 2);
    assert!(app.shows("Log output"));

    // Dynamic Body::window_title updates the main window title.
    app.send(LifecycleMsg::SetTitle("Renamed".to_owned()));
    assert_eq!(app.window_title(), Some("Renamed"));

    // Only the main window has a Window Menu button (Logs opted out via window_menu(false)),
    // so pressing it by name is unambiguous.
    app.press("Window Menu");
    assert!(app.shows("Keyboard Shortcuts"));

    // Closing Logs hides it; removing and re-adding the same key reopens it.
    app.send(LifecycleMsg::ShowLogs(false));
    assert_eq!(app.window_count(), 1);
    app.send(LifecycleMsg::ShowLogs(true));
    assert_eq!(app.window_count(), 2);
    assert!(app.shows("Log output"));

    // Sender::quit records a quit request without terminating the test process.
    assert!(!app.quit_requested());
    app.send(LifecycleMsg::Quit);
    assert!(app.quit_requested());
}

#[derive(Clone)]
enum ClipboardMsg {
    Copy(String),
    ReadText,
    GotText(Option<String>),
    ReadImage,
    GotImage(Option<meridian_toolkit::ClipboardImage>),
    ReadFiles,
    GotFiles(Option<meridian_toolkit::ClipboardFiles>),
}

struct ClipboardApp {
    sender: Sender<ClipboardMsg>,
    read_texts: Vec<Option<String>>,
    read_images: Vec<Option<meridian_toolkit::ClipboardImage>>,
    read_files: Vec<Option<meridian_toolkit::ClipboardFiles>>,
}

impl App for ClipboardApp {
    type Message = ClipboardMsg;

    fn update(&mut self, message: ClipboardMsg) {
        match message {
            ClipboardMsg::Copy(text) => self.sender.copy_text(text),
            ClipboardMsg::ReadText => self.sender.read_clipboard_text(ClipboardMsg::GotText),
            ClipboardMsg::GotText(value) => self.read_texts.push(value),
            ClipboardMsg::ReadImage => self.sender.read_clipboard_image(ClipboardMsg::GotImage),
            ClipboardMsg::GotImage(value) => self.read_images.push(value),
            ClipboardMsg::ReadFiles => self.sender.read_clipboard_files(ClipboardMsg::GotFiles),
            ClipboardMsg::GotFiles(value) => self.read_files.push(value),
        }
    }

    fn body(&self, _: &Context) -> Body<ClipboardMsg> {
        Body::page(Page::new(label("Clipboard")))
    }
}

#[test]
fn sender_clipboard_copies_and_reads_text_image_and_files() {
    let mut app = AppDriver::new(|sender| ClipboardApp {
        sender,
        read_texts: Vec::new(),
        read_images: Vec::new(),
        read_files: Vec::new(),
    });

    // Reading empty clipboard yields None for every payload type.
    app.send(ClipboardMsg::ReadText);
    app.send(ClipboardMsg::ReadImage);
    app.send(ClipboardMsg::ReadFiles);
    assert_eq!(app.with(|a| a.read_texts.clone()), vec![None]);
    assert_eq!(app.with(|a| a.read_images.clone()), vec![None]);
    assert_eq!(app.with(|a| a.read_files.clone()), vec![None]);

    // copy_text writes to the clipboard and read_clipboard_text reads it back.
    app.send(ClipboardMsg::Copy("copied secret".to_owned()));
    assert_eq!(app.clipboard_text(), Some("copied secret"));
    app.send(ClipboardMsg::ReadText);
    assert_eq!(
        app.with(|a| a.read_texts.clone()),
        vec![None, Some("copied secret".to_owned())]
    );

    // Seeded image and file payloads round-trip through Sender read callbacks.
    let image = meridian_toolkit::ClipboardImage {
        mime: "image/png".to_owned(),
        bytes: vec![0x89, b'P', b'N', b'G'],
    };
    let files = meridian_toolkit::ClipboardFiles {
        uris: vec!["file:///tmp/photo.png".to_owned()],
        cut: false,
    };
    app.set_clipboard_image(Some(image.clone()));
    app.set_clipboard_files(Some(files.clone()));
    app.send(ClipboardMsg::ReadImage);
    app.send(ClipboardMsg::ReadFiles);
    assert_eq!(app.with(|a| a.read_images.clone()), vec![None, Some(image)]);
    assert_eq!(app.with(|a| a.read_files.clone()), vec![None, Some(files)]);
}

struct SearchComboApp {
    choices: Vec<meridian_toolkit::Choice>,
    chosen: Option<usize>,
    search: String,
    closed: usize,
}

#[derive(Debug, Clone)]
enum SearchComboMsg {
    Searched(String),
    Picked(usize),
    Closed,
}

impl App for SearchComboApp {
    type Message = SearchComboMsg;

    fn update(&mut self, message: SearchComboMsg) {
        match message {
            SearchComboMsg::Searched(text) => self.search = text,
            SearchComboMsg::Picked(index) => self.chosen = Some(index),
            SearchComboMsg::Closed => self.closed += 1,
        }
    }

    fn body(&self, _: &Context) -> Body<SearchComboMsg> {
        let row = meridian_toolkit::search_combo_row(
            "Device",
            &self.choices,
            self.chosen,
            &self.search,
            SearchComboMsg::Searched,
            SearchComboMsg::Picked,
        )
        .on_close(SearchComboMsg::Closed);
        Body::page(Page::new(meridian_toolkit::card_list([row])).title("Hardware"))
    }
}

#[test]
fn search_combo_row_return_picks_first_match_and_ignores_empty_matches() {
    let mut app = AppDriver::new(|_| SearchComboApp {
        choices: vec![
            meridian_toolkit::Choice::new("CPU"),
            meridian_toolkit::Choice::new("GPU"),
            meridian_toolkit::Choice::new("NPU"),
        ],
        chosen: Some(0),
        search: String::new(),
        closed: 0,
    });

    app.press("Device");
    assert!(app.shows("Search"), "popover should open with search entry");

    // Zero matches: Return leaves the popover open and selection unchanged.
    app.type_into("Search", "ZZZ");
    app.shortcut("Return");
    assert!(
        app.shows("Search"),
        "zero-match Return must keep popover open"
    );
    assert_eq!(app.with(|a| (a.chosen, a.closed)), (Some(0), 0));

    // Matching filter: Return selects the first matching choice and closes.
    app.type_into("Search", "GPU");
    app.shortcut("Return");
    assert_eq!(app.with(|a| (a.chosen, a.closed)), (Some(1), 1));
    assert!(
        !app.shows("Search"),
        "popover should close after Return picks"
    );

    // Highlighted choice via Tab into list + Down: Return selects it and closes.
    app.press("Device");
    app.type_into("Search", "PU");
    app.shortcut("Tab");
    app.shortcut("Tab");
    app.shortcut("Down");
    app.shortcut("Down");
    app.shortcut("Return");
    assert_eq!(app.with(|a| (a.chosen, a.closed)), (Some(2), 2));
    assert!(
        !app.shows("Search"),
        "popover should close after Return picks highlighted item"
    );
}

#[test]
fn driver_shortcut_populates_latin_keysym_and_text() {
    use meridian_toolkit::{Keystroke, Keysym};

    #[derive(Default)]
    struct KeyRecorder {
        seen: Vec<Keystroke>,
    }

    impl App for KeyRecorder {
        type Message = Keystroke;

        fn update(&mut self, key: Keystroke) {
            self.seen.push(key);
        }

        fn body(&self, _: &Context) -> Body<Keystroke> {
            Body::page(Page::new(label("Keys")).title("Keys")).on_key(|key| Some(key.clone()))
        }
    }

    let mut app = AppDriver::new(|_| KeyRecorder::default());
    app.shortcut("a");
    app.shortcut("<Shift>a");
    app.shortcut("<Control>s");
    app.shortcut("space");
    app.shortcut("plus");
    app.shortcut("Escape");

    let seen = app.with(|a| a.seen.clone());
    assert_eq!(seen.len(), 6);

    assert_eq!(seen[0].keysym, Keysym::a);
    assert_eq!(seen[0].plain, Keysym::a);
    assert_eq!(seen[0].latin_keysym, Some(Keysym::a));
    assert_eq!(seen[0].text, "a");

    assert_eq!(seen[1].keysym, Keysym::A);
    assert_eq!(seen[1].plain, Keysym::a);
    assert_eq!(seen[1].latin_keysym, Some(Keysym::a));
    assert_eq!(seen[1].text, "A");
    assert!(seen[1].modifiers.shift);

    assert_eq!(seen[2].keysym, Keysym::s);
    assert_eq!(seen[2].plain, Keysym::s);
    assert_eq!(seen[2].latin_keysym, Some(Keysym::s));
    assert_eq!(seen[2].text, "");
    assert!(seen[2].modifiers.control);

    assert_eq!(seen[3].keysym, Keysym::space);
    assert_eq!(seen[3].latin_keysym, Some(Keysym::space));
    assert_eq!(seen[3].text, " ");

    assert_eq!(seen[4].keysym, Keysym::plus);
    assert_eq!(seen[4].latin_keysym, Some(Keysym::plus));
    assert_eq!(seen[4].text, "+");

    assert_eq!(seen[5].keysym, Keysym::Escape);
    assert_eq!(seen[5].latin_keysym, None);
    assert_eq!(seen[5].text, "");
}

#[test]
fn non_exhaustive_event_structs_support_default_and_builders() {
    use meridian_toolkit::{
        Band, Drag, DragData, DragPhase, DropAction, DropData, DropEvent, DropPhase, Finger,
        Keystroke, Keysym, Modifiers, Phase, Pinch, Placed, ScrollDelta, ScrollSource,
    };

    let ctrl = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let key = Keystroke::new(Keysym::s)
        .plain(Keysym::s)
        .text("s")
        .modifiers(ctrl)
        .pressed(true)
        .repeat(true)
        .keycode(31)
        .latin_keysym(Keysym::s);
    assert_eq!(
        (
            key.keysym,
            key.plain,
            key.text.as_str(),
            key.keycode,
            key.latin_keysym
        ),
        (Keysym::s, Keysym::s, "s", 31, Some(Keysym::s))
    );
    assert_eq!(Keystroke::default().keysym, Keysym::NoSymbol);

    let pinch = Pinch::new(Phase::Moved, 1.5).x(12.0).y(34.0);
    assert_eq!(
        (pinch.phase, pinch.scale, pinch.x, pinch.y),
        (Phase::Moved, 1.5, 12.0, 34.0)
    );
    assert!((Pinch::default().scale - 1.0).abs() < 1e-6);

    let scroll = ScrollDelta::new(1.0, -2.0)
        .notches(true)
        .keys(ctrl)
        .x(5.0)
        .y(6.0)
        .source(ScrollSource::Finger);
    assert_eq!(
        (scroll.dx, scroll.dy, scroll.notches, scroll.source),
        (1.0, -2.0, true, ScrollSource::Finger)
    );

    let band = Band::new([1, 2, 3]).keys(ctrl).ended(true);
    assert_eq!((band.cells.as_slice(), band.ended), (&[1, 2, 3][..], true));

    let drag = Drag::new(DragPhase::Moved)
        .finger(Finger::Touch(2))
        .dx(4.0)
        .dy(5.0)
        .x(10.0)
        .y(20.0)
        .vx(30.0)
        .vy(40.0)
        .keys(ctrl);
    assert_eq!(
        (drag.finger, drag.phase, drag.vx, drag.vy),
        (Finger::Touch(2), DragPhase::Moved, 30.0, 40.0)
    );

    let place = Placed {
        x: 1.0,
        y: 2.0,
        width: 100.0,
        height: 50.0,
    };
    let drop_ev = DropEvent::new(DragData::Files, DropPhase::Dropped(DropData::Files(vec![])))
        .action(DropAction::Move)
        .x(7.0)
        .y(8.0)
        .place(place);
    assert_eq!(
        (drop_ev.action, drop_ev.x, drop_ev.place),
        (DropAction::Move, 7.0, place)
    );
    assert_eq!(DropEvent::default().phase, DropPhase::Over);
}

#[test]
fn non_exhaustive_window_and_output_structs_support_default_and_builders() {
    use meridian_toolkit::{
        ColumnResize, ScrollBounds, WindowGeometry, WindowState, canvas::Transform,
        notifications::NotificationAction, surface::Output,
    };

    let output = Output::new("eDP-1", 1920, 1080)
        .description("Built-in")
        .x(10)
        .y(20)
        .transform(Transform::_90)
        .mode(3840, 2160);
    assert_eq!(
        (output.name.as_str(), output.x, output.y, output.mode),
        ("eDP-1", 10, 20, Some((3840, 2160)))
    );

    let geom = WindowGeometry::new(800.0, 600.0)
        .state(WindowState::default().maximized(true))
        .output(output.clone());
    assert_eq!(
        (geom.width, geom.height, geom.state.maximized),
        (800.0, 600.0, true)
    );
    assert_eq!(geom.output, Some(output));
    assert_eq!(WindowGeometry::default().output, None);

    let col = ColumnResize::new(2, 48.0).ended(true);
    assert_eq!((col.column, col.wider, col.ended), (2, 48.0, true));

    let action = NotificationAction::new("n1", "reply")
        .target("thread-1")
        .reply_text("hello")
        .activation_token("tok");
    assert_eq!(
        (
            action.id.as_str(),
            action.action.as_str(),
            action.target.as_deref(),
            action.reply_text.as_deref(),
            action.activation_token.as_deref(),
        ),
        ("n1", "reply", Some("thread-1"), Some("hello"), Some("tok"))
    );

    let bounds = ScrollBounds::new(300.0, 200.0, 500.0);
    assert_eq!((bounds.max_offset, bounds.at_end), (300.0, true));
    let custom = ScrollBounds::default()
        .offset(10.0)
        .viewport(100.0)
        .content(400.0)
        .max_offset(300.0)
        .at_end(false);
    assert_eq!(
        (custom.offset, custom.max_offset, custom.at_end),
        (10.0, 300.0, false)
    );
}

#[test]
fn driver_shortcut_escape_closes_window_menu_popover_cleanly() {
    #[derive(Default)]
    struct MenuApp {
        picked: usize,
    }

    impl App for MenuApp {
        type Message = ();

        fn update(&mut self, (): ()) {
            self.picked += 1;
        }

        fn body(&self, _: &Context) -> Body<()> {
            Body::page(
                Page::new(label("Main"))
                    .title("Main")
                    .menu([meridian_toolkit::MenuItem::new("Action", ())]),
            )
        }
    }

    let mut app = AppDriver::new(|_| MenuApp::default());

    app.press("Window Menu");
    assert!(app.shows("Action"), "window menu popover should open");
    app.shortcut("Escape");
    assert!(
        !app.shows("Action"),
        "Escape should close owned window menu popover without dirty-tree mismatch"
    );

    app.shortcut("F10");
    assert!(app.shows("Action"), "F10 should open window menu popover");
    app.shortcut("Escape");
    assert!(
        !app.shows("Action"),
        "Escape should close F10-opened window menu popover cleanly"
    );

    app.press("Window Menu");
    app.press("Action");
    assert!(!app.shows("Action"));
    assert_eq!(app.with(|a| a.picked), 1);
}
