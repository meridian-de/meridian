//! No window buttons while a Mobile display is alone, the layout chosen
//! left as it is set.

use meridian_config::groups::{DeviceSettings, DeviceType, WindowButtons, Windows};
use meridian_testing::{Client, Session, SessionBuilder, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const CHOSEN: &str = "appmenu:minimize,maximize,close";

struct Shell {
    session: Session,
    _shell: Client,
}

impl Shell {
    fn start(builder: SessionBuilder) -> Self {
        let session = builder
            .config::<Windows>(|windows| CHOSEN.clone_into(&mut windows.button_layout))
            .start();
        let shell = session.client(session.command(SHELL));
        Self {
            session,
            _shell: shell,
        }
    }

    fn hidden(&self) -> bool {
        self.session.config().get::<WindowButtons>().hidden
    }

    fn layout(&self) -> String {
        self.session.config().get::<Windows>().button_layout
    }
}

#[test]
fn a_mobile_display_alone_has_windows_without_buttons_until_it_is_left() {
    let shell = Shell::start(Session::builder().device(DeviceType::Phone));
    wait_until("the buttons hidden", || shell.hidden());
    assert_eq!(shell.layout(), CHOSEN);

    (shell.session.config())
        .update(|device: &mut DeviceSettings| device.device_type = DeviceType::Desktop)
        .expect("the device type written");
    wait_until("the buttons shown", || !shell.hidden());
    assert_eq!(shell.layout(), CHOSEN);
}

#[test]
fn buttons_hidden_by_a_shell_that_ended_are_shown_again() {
    let shell =
        Shell::start(Session::builder().config::<WindowButtons>(|buttons| buttons.hidden = true));
    wait_until("the buttons shown", || !shell.hidden());
}

#[test]
fn without_a_mobile_display_the_buttons_are_left_as_set() {
    let shell = Shell::start(Session::builder());
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!((shell.hidden(), shell.layout()), (false, CHOSEN.to_owned()));
}
