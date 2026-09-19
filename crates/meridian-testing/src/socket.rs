use std::{
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use crate::Compositor;

pub(crate) struct WaylandSocket {
    path: PathBuf,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WaylandSocket {
    pub(crate) fn listen(path: &Path, compositor: Arc<Compositor>) -> Self {
        let listener = UnixListener::bind(path).expect("the Wayland socket");
        let stopping = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stopping = Arc::clone(&stopping);
            move || {
                for stream in listener.incoming() {
                    if stopping.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Ok(stream) = stream {
                        compositor.add_client(stream);
                    }
                }
            }
        });
        Self {
            path: path.to_owned(),
            stopping,
            thread: Some(thread),
        }
    }
}

impl Drop for WaylandSocket {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        // Wakes it from waiting for the next client.
        let _ = UnixStream::connect(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
