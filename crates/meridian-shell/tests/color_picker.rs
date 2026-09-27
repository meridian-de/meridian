//! The color picker, on Shift+Super+C: the color clicked on the
//! clipboard.

use meridian_testing::{Client, Session, Window, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const GREEN: u32 = 0x00ff00;

#[test]
fn the_colour_clicked_is_copied() {
    let session = Session::start();
    let _shell: Client = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    let compositor = session.compositor();
    let window = Window::open(compositor, "Green");
    window.paint(GREEN);
    let frame = compositor.wait_window("Green");
    compositor.settle();
    let (x, y) = (frame.x + frame.width / 2, frame.y + frame.height / 2);
    compositor.chord(&["Shift_L", "Super_L", "c"]);
    // Clicked until the picking, which the shell asks for, has begun.
    wait_until("the green on the clipboard", || {
        compositor.click(x, y);
        let mut paste = session.command("wl-paste");
        paste.arg("--no-newline");
        paste
            .output()
            .is_ok_and(|pasted| pasted.stdout == b"#00ff00")
    });
}
