use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    About, Align, App, AppWindow, AppWindowMessage, Component, Context, Display, Sender, Sides,
    Surface, Widget, WindowOptions, capsule, empty,
};

const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    wait_until(what, || {
        while context.iteration(false) {}
        done()
    });
}

#[derive(Clone, Debug)]
enum Told {
    Window(AppWindowMessage),
    Close,
}

struct Kit {
    window: AppWindow,
    closes: usize,
}

impl Kit {
    fn new(sender: &Sender<Told>, display: &Display) -> Self {
        let about = About {
            icon: "org.example.Kit".to_owned(),
            name: "Kit".to_owned(),
            version: "1.0".to_owned(),
            ..About::default()
        };
        Self {
            window: AppWindow::new(display, about, sender, Told::Window),
            closes: 0,
        }
    }
}

impl Component for Kit {
    type Message = Told;

    fn update(&mut self, told: Told) {
        match told {
            Told::Window(message) => self.window.update(message),
            Told::Close => self.closes += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Told>> {
        let options = WindowOptions {
            title: "Kit".to_owned(),
            app_id: "org.example.Kit".to_owned(),
            size: (700, 500),
            ..WindowOptions::default()
        };
        let menu = capsule([self.window.menu_button(Vec::new(), Told::Window)])
            .align(Align::Start, Align::Start)
            .margin(Sides::all(8.0));
        let page = meridian_toolkit::overlay![empty().fill(GREEN).expand(true, true), menu];
        vec![
            self.window
                .window("main", options, page, Told::Window, Told::Close),
        ]
    }
}

fn green([red, green, blue]: [u8; 3]) -> bool {
    green > red.saturating_add(60) && green > blue.saturating_add(60)
}

#[test]
fn an_app_window_closes_by_its_button_and_keys_and_shows_its_shortcuts_and_about() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |sender| Kit::new(&sender, &display));
            let mut id = None;
            run_until("the window", || {
                id = compositor
                    .windows()
                    .into_iter()
                    .find(|window| window.app_id == "org.example.Kit")
                    .map(|window| window.id);
                id.is_some()
            });
            let id = id.unwrap();
            compositor.move_window(id, 50, 50);
            // Left of where the about dialog's 400 reach in the middle of
            // 700, and right of where the shortcuts' 520 reach.
            let pixel = |x: i32, y: i32| compositor.screenshot().pixel(50 + x, 50 + y);
            run_until("the page", || pixel(120, 200) == [0, 0xFF, 0]);

            compositor.chord(&["Control_L", "w"]);
            compositor.chord(&["Control_L", "q"]);
            run_until("closed by its keys", || app.with(|kit| kit.closes) == 2);
            let room = app.with(|kit| kit.window.room());
            assert!(room.right > 0.0, "no buttons at the window's end");
            // Its close button is last, in the corner: a circle 14 wide in
            // a row 28 tall, 8 in from the window's edges.
            let close = (700 - 8 - 7, 8 + 14);
            compositor.move_pointer(50 + close.0, 50 + close.1);
            run_until("close turning red under the pointer", || {
                let [red, green, blue] = pixel(close.0 + 4, close.1 - 3);
                red > green.saturating_add(80) && red > blue.saturating_add(80)
            });
            run_until("its symbol white under the pointer", || {
                pixel(close.0, close.1).iter().all(|&channel| channel > 200)
            });
            // Taken a little below the circle, in the row it stands in.
            compositor.click(50 + close.0, 50 + close.1 + 10);
            run_until("closed by its button", || app.with(|kit| kit.closes) == 3);

            compositor.chord(&["Control_L", "Shift_L", "slash"]);
            run_until("the shortcuts shown", || {
                pixel(30, 200) != [0, 0xFF, 0] && !green(pixel(120, 200))
            });
            compositor.tap("Escape");
            run_until("the shortcuts gone", || pixel(120, 200) == [0, 0xFF, 0]);

            compositor.click(50 + 8 + 4 + 17, 50 + 8 + 4 + 17);
            run_until("the menu", || pixel(100, 80) != [0, 0xFF, 0]);
            compositor.tap("Down");
            compositor.tap("Return");
            run_until("about shown", || {
                let beside = pixel(120, 200);
                !green(pixel(350, 200)) && green(beside) && beside != [0, 0xFF, 0]
            });
        })
        .unwrap();
}
