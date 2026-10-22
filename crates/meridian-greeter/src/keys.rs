//! The on-screen keys, started once the seat has a touchscreen to type the
//! password with, and ended with the login screen.

use std::path::Path;

const LIBEXECDIR: &str = match option_env!("LIBEXECDIR") {
    Some(directory) => directory,
    None => "/usr/libexec",
};

#[derive(Default)]
pub struct Keys(Option<gio::Subprocess>);

impl Keys {
    /// Starts the keys, unless they run already.
    pub fn start(&mut self) {
        if self.0.is_some() {
            return;
        }
        let program = Path::new(LIBEXECDIR).join("meridian-keyboard");
        let arguments = [program.as_os_str(), "--login-screen".as_ref()];
        match gio::Subprocess::newv(&arguments, gio::SubprocessFlags::NONE) {
            Ok(running) => self.0 = Some(running),
            Err(error) => tracing::warn!("no on-screen keys at {}: {error}", program.display()),
        }
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        if let Some(running) = self.0.take() {
            running.force_exit();
        }
    }
}
