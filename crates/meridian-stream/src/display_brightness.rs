//! The client's screen brightness as the stream display's, on the PC's session
//! bus for its brightness controls to show and set, from when the client tells
//! it until the stream ends.

use std::{io, os::fd::OwnedFd, sync::mpsc::Sender, thread};

use meridian_loop::Loop;
use zbus::{
    fdo::{RequestNameFlags, RequestNameReply},
    object_server::SignalEmitter,
};

const NAME: &str = "org.meridian.StreamDisplay";
const PATH: &str = "/org/meridian/StreamDisplay";

/// The stream display's brightness, on the bus while kept.
pub struct DisplayBrightness {
    told: async_channel::Sender<f32>,
    thread: Option<thread::JoinHandle<()>>,
}

impl DisplayBrightness {
    /// Puts `display` on the bus at the client's `level`. What the PC sets it
    /// to goes to `set`, waking `wake`.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(display: String, level: f32, set: Sender<f32>, wake: OwnedFd) -> io::Result<Self> {
        let (told, telling) = async_channel::unbounded();
        let shown = StreamDisplay {
            display,
            level: f64::from(level),
            set,
            wake,
        };
        let thread = thread::Builder::new()
            .name("brightness".to_owned())
            .spawn(move || {
                if let Err(error) = run(shown, telling) {
                    tracing::warn!("the client's brightness cannot be shown: {error}");
                }
            })?;
        Ok(Self {
            told,
            thread: Some(thread),
        })
    }

    /// The client's brightness was set there.
    pub fn tell(&self, level: f32) {
        // Only once the display is no longer shown.
        let _ = self.told.try_send(level);
    }
}

impl Drop for DisplayBrightness {
    fn drop(&mut self) {
        self.told.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shown: StreamDisplay, told: async_channel::Receiver<f32>) -> io::Result<()> {
    let mut main_loop = Loop::new()?;
    meridian_loop::spawn(async move {
        if let Err(error) = show(shown, told).await {
            tracing::warn!("the client's brightness is not the PC's to set: {error}");
        }
        meridian_loop::quit();
    });
    main_loop.run()
}

async fn show(shown: StreamDisplay, told: async_channel::Receiver<f32>) -> zbus::Result<()> {
    let bus = zbus::connection::Builder::session()?
        .serve_at(PATH, shown)?
        .build()
        .await?;
    // Owned once the object is there, for whoever sees the name to read it.
    let reply = bus
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await?;
    if reply != RequestNameReply::PrimaryOwner {
        tracing::warn!("{NAME} is taken: the PC cannot set the client's brightness");
    }
    let shown = bus
        .object_server()
        .interface::<_, StreamDisplay>(PATH)
        .await?;
    while let Ok(level) = told.recv().await {
        let mut display = shown.get_mut().await;
        display.level = f64::from(level);
        if let Err(error) = display.brightness_changed(shown.signal_emitter()).await {
            tracing::warn!("the PC is not told the client's brightness: {error}");
        }
    }
    Ok(())
}

struct StreamDisplay {
    display: String,
    level: f64,
    set: Sender<f32>,
    wake: OwnedFd,
}

#[zbus::interface(name = "org.meridian.StreamDisplay")]
impl StreamDisplay {
    async fn set_brightness(
        &mut self,
        brightness: f64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        self.level = brightness.clamp(0.0, 1.0);
        if let Err(error) = self.brightness_changed(&emitter).await {
            tracing::warn!("the PC is not told the client's brightness: {error}");
        }
        #[expect(clippy::cast_possible_truncation, reason = "a brightness")]
        if self.set.send(self.level as f32).is_ok() {
            let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
        }
    }

    #[zbus(property)]
    fn display(&self) -> &str {
        &self.display
    }

    #[zbus(property)]
    fn brightness(&self) -> f64 {
        self.level
    }
}
