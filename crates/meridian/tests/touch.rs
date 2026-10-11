mod support;

use meridian::control::{Fake, Request, TouchAction};

use support::{Heard, Session, Solid, heard::Touching, solid::Running};

const WIDTH: i32 = 400;
const HEIGHT: i32 = 300;

struct Probe {
    session: Session,
    client: Running,
    surface: (i32, i32),
}

impl Probe {
    fn start() -> Self {
        let session = Session::start();
        session.request(Request::Fake(Fake::Touchscreen(true)));
        let (client, window) = session.open_window(
            Solid::new("probe", 0x3584E4)
                .size(WIDTH, HEIGHT)
                .hearing_pointer(),
        );
        session.move_window(window.id, 100, 100);
        session.focus(window.id);
        session.settle();
        let window = session.window(window.id);
        let surface = (window.x, window.y + window.height - HEIGHT);
        Self {
            session,
            client,
            surface,
        }
    }

    fn touch(&self, action: TouchAction) {
        self.session.request(Request::Touch(action));
    }

    fn at(&self, x: i32, y: i32) -> (f64, f64) {
        (f64::from(self.surface.0 + x), f64::from(self.surface.1 + y))
    }

    fn touches_since(&self, mark: usize) -> Vec<Touching> {
        self.session.settle();
        self.client
            .heard()
            .heard()
            .split_off(mark)
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Touch(touching) => Some(touching),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_finger_on_a_window_reaches_it_as_touch() {
    let probe = Probe::start();
    let mark = probe.client.heard().mark();
    let (x, y) = probe.at(20, 30);
    probe.touch(TouchAction::Down { finger: 1, x, y });
    let (x, y) = probe.at(40, 50);
    probe.touch(TouchAction::Move { finger: 1, x, y });
    probe.touch(TouchAction::Up { finger: 1 });
    let touches = probe.touches_since(mark);
    assert!(
        matches!(
            touches.as_slice(),
            [
                Touching::Down {
                    x: 20.0,
                    y: 30.0,
                    ..
                },
                Touching::Motion {
                    x: 40.0,
                    y: 50.0,
                    ..
                },
                Touching::Up { .. },
            ]
        ),
        "{touches:?}"
    );
}

#[test]
fn touch_without_a_touchscreen_is_refused() {
    let session = Session::start();
    let answer = session
        .ask(Request::Touch(TouchAction::Up { finger: 1 }))
        .recv()
        .expect("an answer");
    assert!(
        matches!(answer, meridian::control::Response::Error(_)),
        "{answer:?}"
    );
}
