//! The connection streams are published on. PipeWire's loop runs inside
//! `GLib`'s, so stream callbacks run on the main thread with everything else.

use std::{cell::Cell, os::fd::AsFd, rc::Rc};

use pipewire::{
    context::ContextRc,
    core::{CoreRc, Listener},
    loop_::{LoopRc, Timeout},
};

pub struct PipeWire {
    core: CoreRc,
    _listener: Listener,
    lost: Rc<Cell<bool>>,
    _context: ContextRc,
    _loop: LoopRc,
    watch: Option<meridian_loop::Source>,
}

impl PipeWire {
    pub fn connect() -> Result<Self, pipewire::Error> {
        pipewire::init();
        let pipewire_loop = LoopRc::new(None)?;
        let iterated = pipewire_loop.clone();
        let watch = pipewire_loop
            .fd()
            .as_fd()
            .try_clone_to_owned()
            .and_then(|fd| {
                meridian_loop::readable(fd, move || {
                    iterated.iterate(Timeout::None);
                    true
                })
            })
            .map_err(|error| {
                tracing::warn!("cannot wait for PipeWire: {error}");
                pipewire::Error::CreationFailed
            })?;
        let context = ContextRc::new(&pipewire_loop, None)?;
        let core = context.connect_rc(None)?;
        let lost = Rc::new(Cell::new(false));
        let losing = Rc::clone(&lost);
        let listener = core
            .add_listener_local()
            .error(move |id, _, result, message| {
                if id == pipewire::core::PW_ID_CORE && result == -libc::EPIPE {
                    tracing::warn!("lost the connection to PipeWire: {message}");
                    losing.set(true);
                }
            })
            .register();
        Ok(Self {
            core,
            _listener: listener,
            lost,
            _context: context,
            _loop: pipewire_loop,
            watch: Some(watch),
        })
    }

    /// False once the daemon has gone away.
    pub fn connected(&self) -> bool {
        !self.lost.get()
    }

    pub fn core(&self) -> &CoreRc {
        &self.core
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        // Before the loop it reads goes.
        self.watch.take();
    }
}
