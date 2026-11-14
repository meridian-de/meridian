use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    Anchor, App, Component, Context, Display, KeyboardInteractivity, Layer, LayerOptions, Sorted,
    Surface, TableColumn, label, layer, table,
};

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    wait_until(what, || {
        while context.iteration(false) {}
        done()
    });
}

#[derive(Clone, Debug, PartialEq)]
enum Told {
    Sort(Sorted),
    Open(usize),
}

#[derive(Default)]
struct Files {
    told: Vec<Told>,
    chosen: Option<usize>,
}

impl Component for Files {
    type Message = Told;

    fn update(&mut self, told: Told) {
        if let Told::Open(row) = told {
            self.chosen = Some(row);
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Told>> {
        let columns = [
            TableColumn {
                title: "Name".to_owned(),
                width: None,
            },
            TableColumn {
                title: "Size".to_owned(),
                width: Some(80.0),
            },
            TableColumn {
                title: "Kind".to_owned(),
                width: Some(100.0),
            },
        ];
        let sorted = Sorted {
            column: 0,
            ascending: true,
        };
        let chosen = self.chosen;
        let files = table(
            &columns,
            50,
            Some(sorted),
            Told::Sort,
            Told::Open,
            move |row| chosen == Some(row),
            |row, column| {
                let text = match column {
                    0 => format!("notes-{row:02}.txt"),
                    1 => format!("{} KB", row * 3),
                    _ => "Text".to_owned(),
                };
                label(text).into()
            },
        );
        vec![layer(
            "files",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                size: (400, 300),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            files,
        )]
    }
}

#[test]
fn a_title_sorts_by_its_column_the_other_way_when_sorted_by_it_and_a_row_is_opened() {
    let session = Session::start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let bare = compositor.screenshot();
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |_| Files::default());
            // The first row's name, under the header.
            run_until("the table", || {
                let shot = compositor.screenshot();
                (8..80).any(|x| (40..72).any(|y| shot.pixel(x, y) != bare.pixel(x, y)))
            });
            // Name takes what Size's 80 and Kind's 100 leave of 400.
            compositor.click(260, 18);
            compositor.click(60, 18);
            compositor.click(100, 92);
            run_until("sorted twice, then opened", || {
                app.with(|files| files.told.len()) == 3
            });
            assert_eq!(
                app.with(|files| files.told.clone()),
                [
                    Told::Sort(Sorted {
                        column: 1,
                        ascending: true
                    }),
                    Told::Sort(Sorted {
                        column: 0,
                        ascending: false
                    }),
                    Told::Open(1)
                ]
            );
        })
        .unwrap();
}

#[test]
fn the_row_chosen_is_shown_in_the_accent() {
    let session = Session::start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let bare = compositor.screenshot();
            let display = Display::from_socket(compositor.connect()).unwrap();
            let _app = App::new(&display, |_| Files::default());
            run_until("the table", || {
                let shot = compositor.screenshot();
                (8..80).any(|x| (40..72).any(|y| shot.pixel(x, y) != bare.pixel(x, y)))
            });
            // Rows of 36 under a header of 36 and 2 between: the second
            // row's empty middle, and the third's below it.
            let (second, third) = ((200, 92), (200, 128));
            let before = compositor.screenshot();
            assert_eq!(
                before.pixel(second.0, second.1),
                before.pixel(third.0, third.1)
            );
            compositor.click(second.0, second.1);
            compositor.move_pointer(390, 20);
            run_until("the second row in the accent", || {
                let shot = compositor.screenshot();
                let [red, _, blue] = shot.pixel(second.0, second.1);
                blue > red.saturating_add(0x40)
                    && shot.pixel(third.0, third.1) == before.pixel(third.0, third.1)
            });
        })
        .unwrap();
}
