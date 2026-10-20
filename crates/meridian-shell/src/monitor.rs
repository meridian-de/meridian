//! How busy the machine is, read once a second off the main loop while
//! anything shows it, with a minute of what was read before: one reader for
//! every System Monitor, on the panel and in the dock.

mod readings;

use std::{
    cell::{Cell, Ref, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
    time::Duration,
};

use meridian_i18n::gettext;
use meridian_toolkit::style::{Color, Readings};

pub use readings::{Sample, Used};

/// Readings kept, a second apart.
pub const HISTORY: usize = 60;
const EVERY: Duration = Duration::from_secs(1);

/// What a System Monitor can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Cpu,
    Memory,
    Gpu,
    Vram,
    Temperature,
    Network,
}

impl Resource {
    pub const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Memory,
        Self::Gpu,
        Self::Vram,
        Self::Temperature,
        Self::Network,
    ];

    /// Its key among the applet's settings, and its style class.
    pub fn key(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Gpu => "gpu",
            Self::Vram => "vram",
            Self::Temperature => "temperature",
            Self::Network => "network",
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Cpu => gettext("Processor"),
            Self::Memory => gettext("Memory"),
            Self::Gpu => gettext("Graphics"),
            Self::Vram => gettext("Video Memory"),
            Self::Temperature => gettext("Temperature"),
            Self::Network => gettext("Network"),
        }
    }

    /// Its value in `sample`, as its graph draws it: a share from 0 to 1,
    /// degrees for the temperature, bytes a second for the network.
    pub fn value(self, sample: &Sample) -> Option<f64> {
        match self {
            Self::Cpu => sample.cpu,
            Self::Memory => sample.memory.map(Used::fraction),
            Self::Gpu => sample.gpu,
            Self::Vram => sample.vram.map(Used::fraction),
            Self::Temperature => sample.cpu_temperature.or(sample.gpu_temperature),
            Self::Network => sample.received.zip(sample.sent).map(|(down, up)| down + up),
        }
    }

    /// The most its graph shows: all of it, or for those without an end,
    /// the most in `history`.
    pub fn ceiling<'a>(self, history: impl Iterator<Item = &'a Sample>) -> f64 {
        match self {
            Self::Temperature => 100.0,
            Self::Network => history
                .filter_map(|sample| self.value(sample))
                .fold(64.0 * 1024.0, f64::max),
            _ => 1.0,
        }
    }

    /// The color it is drawn in, among `readings`.
    pub fn color(self, readings: &Readings) -> Color {
        match self {
            Self::Cpu => readings.cpu,
            Self::Memory => readings.memory,
            Self::Gpu => readings.gpu,
            Self::Vram => readings.vram,
            Self::Temperature => readings.temperature,
            Self::Network => readings.network,
        }
    }

    /// Its value in `sample`, short, as the panel shows it.
    pub fn text(self, sample: &Sample) -> Option<String> {
        let value = self.value(sample)?;
        Some(match self {
            Self::Temperature => format!("{value:.0}°"),
            Self::Network => rate(value),
            _ => percent(value),
        })
    }
}

/// `share`, from 0 to 1, as a whole percentage.
pub fn percent(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

/// `bytes`, short, as files and memory are counted.
pub fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// `bytes_per_second`, short.
pub fn rate(bytes_per_second: f64) -> String {
    // Translators: a speed, such as "1.2 MB/s".
    meridian_i18n::gettext_f("{size}/s", &[("size", &size(bytes_per_second as u64))])
}

type Changed = Rc<dyn Fn()>;

pub struct Monitor {
    history: RefCell<VecDeque<Sample>>,
    counters: RefCell<readings::Counters>,
    followers: RefCell<Vec<(u64, Changed)>>,
    next_follower: Cell<u64>,
    reading: RefCell<Option<glib::SourceId>>,
    busy: Cell<bool>,
}

/// Something following the readings, until it is dropped.
pub struct Following {
    monitor: Weak<Monitor>,
    id: u64,
}

impl Monitor {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            history: RefCell::default(),
            counters: RefCell::default(),
            followers: RefCell::default(),
            next_follower: Cell::new(0),
            reading: RefCell::default(),
            busy: Cell::new(false),
        })
    }

    /// The readings of the last minute, the newest last.
    pub fn history(&self) -> Ref<'_, VecDeque<Sample>> {
        self.history.borrow()
    }

    /// Has `changed` run after each reading, and reads while anything
    /// follows.
    pub fn follow(self: &Rc<Self>, changed: impl Fn() + 'static) -> Following {
        let id = self.next_follower.get();
        self.next_follower.set(id + 1);
        self.followers.borrow_mut().push((id, Rc::new(changed)));
        if self.reading.borrow().is_none() {
            self.read();
            let weak = Rc::downgrade(self);
            self.reading
                .replace(Some(glib::timeout_add_local(EVERY, move || {
                    let Some(monitor) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    monitor.read();
                    glib::ControlFlow::Continue
                })));
        }
        Following {
            monitor: Rc::downgrade(self),
            id,
        }
    }

    fn read(self: &Rc<Self>) {
        if self.busy.replace(true) {
            return;
        }
        let before = self.counters.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || readings::read(&before)).await;
            let Some(monitor) = weak.upgrade() else {
                return;
            };
            monitor.busy.set(false);
            let Ok((sample, counters)) = read else {
                return;
            };
            // Nothing follows any more: the next to follow starts afresh.
            if monitor.reading.borrow().is_none() {
                return;
            }
            monitor.counters.replace(counters);
            {
                let mut history = monitor.history.borrow_mut();
                if history.len() == HISTORY {
                    history.pop_front();
                }
                history.push_back(sample);
            }
            let followers: Vec<Changed> = monitor
                .followers
                .borrow()
                .iter()
                .map(|(_, changed)| Rc::clone(changed))
                .collect();
            for changed in followers {
                changed();
            }
        });
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let Some(monitor) = self.monitor.upgrade() else {
            return;
        };
        let mut followers = monitor.followers.borrow_mut();
        followers.retain(|(id, _)| *id != self.id);
        if followers.is_empty()
            && let Some(reading) = monitor.reading.take()
        {
            reading.remove();
            monitor.history.borrow_mut().clear();
            monitor.counters.take();
        }
    }
}
