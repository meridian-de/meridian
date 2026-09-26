//! A display plugged in by cable whose brightness is set over DDC/CI. The
//! bus is slow, so a level set while another is still being written waits
//! and only the last one is written; a display that keeps failing is left
//! in backoff instead of polling it repeatedly.

use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::{
    LOG_DOMAIN,
    ddc::{self, Device, Found},
};

/// Failures in a row after which a display rests.
const FAILURES: u32 = 3;
const REST: Duration = Duration::from_secs(30);

pub struct External {
    pub connector: String,
    most: u16,
    value: Cell<u16>,
    device: RefCell<Option<Device>>,
    wanted: Cell<Option<u16>>,
    failures: Cell<u32>,
    resting_until: Cell<Option<Instant>>,
}

impl External {
    /// Asks the display its brightness on each of its buses until one
    /// answers; why none did, when none does.
    pub async fn probe(found: Found) -> io::Result<Self> {
        let connector = found.connector.clone();
        let (device, value, most) = gio::spawn_blocking(move || {
            let mut last = io::Error::new(io::ErrorKind::NotFound, "no bus");
            for path in &found.devices {
                let asked = Device::open(path).and_then(|mut device| {
                    let (value, most) = ddc::brightness(&mut device)?;
                    Ok((device, value, most))
                });
                match asked {
                    Ok(answer) => return Ok(answer),
                    Err(error) => {
                        last = io::Error::new(error.kind(), format!("{}: {error}", path.display()));
                    }
                }
            }
            Err(last)
        })
        .await
        .map_err(|_| io::Error::other("the probe panicked"))??;
        Ok(Self {
            connector,
            most,
            value: Cell::new(value.min(most)),
            device: RefCell::new(Some(device)),
            wanted: Cell::default(),
            failures: Cell::default(),
            resting_until: Cell::default(),
        })
    }

    pub fn level(&self) -> f64 {
        f64::from(self.value.get()) / f64::from(self.most)
    }

    pub fn set(self: &Rc<Self>, level: f64) {
        let value = (level.clamp(0.0, 1.0) * f64::from(self.most)).round() as u16;
        self.value.set(value);
        self.wanted.set(Some(value));
        self.write();
    }

    fn resting(&self) -> bool {
        self.resting_until
            .get()
            .is_some_and(|until| Instant::now() < until)
    }

    fn write(self: &Rc<Self>) {
        if self.resting() {
            return;
        }
        let Some(device) = self.device.take() else {
            return;
        };
        let Some(value) = self.wanted.take() else {
            self.device.replace(Some(device));
            return;
        };
        let display = Rc::clone(self);
        glib::spawn_future_local(async move {
            let (mut device, mut value) = (device, value);
            loop {
                let written = gio::spawn_blocking(move || {
                    let result = ddc::set_brightness(&mut device, value);
                    (device, result)
                })
                .await;
                let Ok((back, result)) = written else {
                    return;
                };
                device = back;
                display.wrote(result);
                match display.wanted.take() {
                    Some(next) if !display.resting() => value = next,
                    _ => break,
                }
            }
            display.device.replace(Some(device));
        });
    }

    fn wrote(&self, result: std::io::Result<()>) {
        let Err(error) = result else {
            self.failures.set(0);
            return;
        };
        let failures = self.failures.get() + 1;
        self.failures.set(failures);
        if failures >= FAILURES {
            self.failures.set(0);
            self.resting_until.set(Some(Instant::now() + REST));
            glib::g_warning!(
                LOG_DOMAIN,
                "{} did not take its brightness {failures} times, left alone for {}s: {error}",
                self.connector,
                REST.as_secs()
            );
        }
    }
}
