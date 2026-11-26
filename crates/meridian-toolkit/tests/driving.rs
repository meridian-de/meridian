//! Apps and components driven inside the test, with no compositor.

use std::time::{Duration, Instant};

use meridian_toolkit::{
    App, Body, Component, Context, Font, Page, Sender, Subscription, Surface, WidgetInput, button,
    column, entry, entry_row, label, subscription,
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
    app.set_window_state(meridian_toolkit::WindowState {
        active: true,
        suspended: false,
        ..Default::default()
    });
    assert_eq!(
        app.with(|a| a.last_facts.get()),
        (false, true, true, false, false, true)
    );
    app.set_window_state(meridian_toolkit::WindowState {
        active: false,
        suspended: true,
        ..Default::default()
    });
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
    app.resize(600.0, 600.0);
    assert_eq!(
        app.with(|a| a.last_facts.get()),
        (true, false, false, true, false, true)
    );
    app.set_window_state(meridian_toolkit::WindowState {
        active: true,
        suspended: false,
        ..Default::default()
    });
    app.run_until("resumed ticks", |driver| {
        driver.with(|a| a.ticks >= paused + 2)
    });
}
