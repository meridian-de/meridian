use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    Anchor, Component, Context, Display, Insets, KeyboardInteractivity, Layer, LayerOptions,
    Running, Surface, WidgetInput, WidgetLayout, WidgetLook, column, empty, entry, layer, overlay,
};

const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    wait_until(what, || {
        crate::looping::turn();
        done()
    });
}

#[derive(Clone, Debug)]
enum Note {
    Typed(String),
    Sent,
}

#[derive(Default)]
struct Writing {
    typed: String,
    sent: Vec<String>,
}

impl Component for Writing {
    type Message = Note;

    fn update(&mut self, note: Note) {
        match note {
            Note::Typed(typed) => self.typed = typed,
            Note::Sent => self.sent.push(std::mem::take(&mut self.typed)),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Note>> {
        vec![layer(
            "writing",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                size: (300, 300),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            column![
                entry(&self.typed)
                    .multiline()
                    .autofocus()
                    .on_input(Note::Typed)
                    .on_submit(Note::Sent),
                empty().min_size(300.0, 10.0).background(GREEN),
            ],
        )]
    }
}

#[test]
fn lines_typed_grow_the_field_and_ctrl_enter_sends_them() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Writing::default());
        let bar = || {
            let shot = compositor.screenshot();
            (0..300).find(|&y| shot.pixel(150, y) == [0, 0xFF, 0])
        };
        run_until("the bar", || bar().is_some());
        let one_line = bar().unwrap();
        compositor.type_text("first");
        compositor.tap("Return");
        compositor.type_text("second");
        run_until("two lines typed", || {
            app.with(|writing| writing.typed == "first\nsecond")
        });
        run_until("the field a line taller", || {
            bar().is_some_and(|two_lines| two_lines > one_line + 8)
        });
        compositor.chord(&["Control_L", "Return"]);
        run_until("the lines sent", || {
            app.with(|writing| writing.sent == ["first\nsecond"])
        });
    })
    .unwrap();
}

#[derive(Default)]
struct Framed {
    first: String,
    second: String,
}

impl Component for Framed {
    type Message = (bool, String);

    fn update(&mut self, (second, typed): (bool, String)) {
        if second {
            self.second = typed;
        } else {
            self.first = typed;
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<(bool, String)>> {
        vec![layer(
            "framed",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                size: (300, 300),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            column![
                entry(&self.first)
                    .on_input(|typed| (false, typed))
                    .min_size(300.0, 40.0),
                overlay![
                    entry(&self.second)
                        .on_input(|typed| (true, typed))
                        .margin(Insets::all(14.0))
                ]
                .min_size(300.0, 48.0)
                .background(GREEN)
                .focus_within(),
            ],
        )]
    }
}

#[test]
fn a_press_on_a_fields_frame_beside_its_text_gives_it_the_focus() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Framed::default());
        run_until("the frame", || {
            compositor.screenshot().pixel(150, 44) == [0, 0xFF, 0]
        });
        compositor.click(150, 20);
        compositor.settle();
        compositor.type_text("a");
        run_until("typed in the first", || {
            app.with(|framed| framed.first == "a")
        });
        // Above the second field's text, in its frame.
        compositor.click(150, 44);
        compositor.settle();
        compositor.type_text("b");
        run_until("typed in the second", || {
            app.with(|framed| framed.second == "b" && framed.first == "a")
        });
    })
    .unwrap();
}

#[derive(Default)]
struct TakingFocus {
    typed: String,
}

impl Component for TakingFocus {
    type Message = String;

    fn update(&mut self, typed: String) {
        self.typed = typed;
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        vec![layer(
            "taking-focus",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                size: (300, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            entry(&self.typed).focus_on_show().on_input(|typed| typed),
        )]
    }
}

#[test]
fn take_focus_on_first_view_of_exclusive_layer_receives_keys_without_clicking() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| TakingFocus::default());
        run_until("exclusive layer mapped", || {
            compositor.layers().iter().any(|l| l.namespace == "test")
        });
        compositor.type_text("hello");
        run_until("typed without clicking", || {
            app.with(|state| state.typed == "hello")
        });
    })
    .unwrap();
}
