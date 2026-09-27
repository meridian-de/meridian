//! meridian-settings: the settings of the Meridian session.

mod appearance;
mod arrangement;
mod behaviour;
mod displays;
mod dock;
mod keyboard;
mod mouse;
mod multitasking;
mod rows;
mod screen_lock;
mod shortcuts;
mod sound;
mod themes;
mod topbar;
mod window;
mod window_rules;

use adw::prelude::*;

const LOG_DOMAIN: &str = "meridian-settings";

fn main() -> glib::ExitCode {
    gio::resources_register_include!("settings.gresource").expect("the resources are built in");
    let application = adw::Application::builder()
        .application_id("org.meridian.Settings")
        .build();
    application.connect_activate(|application| {
        let window = application
            .active_window()
            .unwrap_or_else(|| window::new(application).upcast());
        window.present();
    });
    application.run()
}
