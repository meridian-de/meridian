//! Virtual gamepad construction and force-feedback state shared between
//! `meridian-stream` (direct `/dev/uinput`) and `meridian-uinput-helper`.

use std::{
    collections::HashMap,
    io,
    os::fd::AsFd,
    time::{Duration, Instant},
};

use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventSummary, FFEffectCode, FFEffectKind,
    InputEvent, InputId, KeyCode, UInputCode, UinputAbsSetup, uinput::VirtualDevice,
};

use crate::uinput_protocol::AxisConfig;

/// Maximum simultaneous force-feedback effects supported on a virtual gamepad.
pub const MAX_EFFECTS: u32 = 16;

/// What a game asked a gamepad to do when played: wait, then rumble for a time,
/// and over again as many times as it asked. Of no length, it rumbles until
/// stopped.
#[derive(Debug, Clone, Copy)]
pub struct Effect {
    pub strong: u16,
    pub weak: u16,
    pub delay: Duration,
    pub length: Duration,
}

impl Effect {
    #[must_use]
    pub fn over(&self, played_for: Duration, times: u32) -> bool {
        !self.length.is_zero() && played_for >= (self.delay + self.length) * times
    }

    #[must_use]
    pub fn sounding(&self, played_for: Duration) -> bool {
        if self.length.is_zero() {
            return played_for >= self.delay;
        }
        let each = (self.delay + self.length).as_nanos();
        played_for.as_nanos() % each >= self.delay.as_nanos()
    }
}

/// Builds a nonblocking virtual gamepad device from validated capabilities.
///
/// # Errors
/// Returns an error if `/dev/uinput` cannot be opened, configured, or put into
/// nonblocking mode.
pub fn build_virtual_device(
    name: &[u8],
    ids: (u16, u16, u16, u16),
    keys: &[u16],
    axes: &[AxisConfig],
    rumble: bool,
) -> io::Result<VirtualDevice> {
    let key_set: AttributeSet<KeyCode> = keys.iter().map(|key| KeyCode(*key)).collect();
    let (bus, vendor, product, version) = ids;
    let mut builder = VirtualDevice::builder()?
        .name(name)
        .input_id(InputId::new(BusType(bus), vendor, product, version))
        .with_keys(&key_set)?;
    if rumble {
        let ff: AttributeSet<FFEffectCode> = [FFEffectCode::FF_RUMBLE].into_iter().collect();
        builder = builder.with_ff(&ff)?.with_ff_effects_max(MAX_EFFECTS);
    }
    for axis in axes {
        builder = builder.with_absolute_axis(&UinputAbsSetup::new(
            AbsoluteAxisCode(axis.code),
            AbsInfo::new(
                axis.value,
                axis.minimum,
                axis.maximum,
                axis.fuzz,
                axis.flat,
                axis.resolution,
            ),
        ))?;
    }
    let device = builder.build()?;
    rustix::fs::fcntl_setfl(device.as_fd(), rustix::fs::OFlags::NONBLOCK)?;
    Ok(device)
}

/// Uploaded and currently playing force-feedback rumble effects for one virtual
/// gamepad.
#[derive(Default)]
pub struct ForceFeedback {
    effects: HashMap<u16, Effect>,
    playing: HashMap<u16, (Instant, u32)>,
}

impl ForceFeedback {
    /// Processes pending force-feedback upload, erase, and play events from
    /// `device`.
    ///
    /// # Errors
    /// Returns an error if reading or acknowledging uinput events fails.
    pub fn handle(&mut self, device: &mut VirtualDevice, now: Instant) -> io::Result<()> {
        let events: Vec<InputEvent> = match device.fetch_events() {
            Ok(events) => events.collect(),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) => return Err(error),
        };
        for event in events {
            match event.destructure() {
                EventSummary::UInput(upload, UInputCode::UI_FF_UPLOAD, _) => {
                    let mut upload = device.process_ff_upload(upload)?;
                    let effect = upload.effect();
                    if let FFEffectKind::Rumble {
                        strong_magnitude,
                        weak_magnitude,
                    } = effect.kind
                    {
                        self.effects.insert(
                            upload.effect_id().cast_unsigned(),
                            Effect {
                                strong: strong_magnitude,
                                weak: weak_magnitude,
                                delay: Duration::from_millis(u64::from(effect.replay.delay)),
                                length: Duration::from_millis(u64::from(effect.replay.length)),
                            },
                        );
                    } else {
                        upload.set_retval(-libc::EINVAL);
                    }
                }
                EventSummary::UInput(erase, UInputCode::UI_FF_ERASE, _) => {
                    let erase = device.process_ff_erase(erase)?;
                    let number = erase.effect_id() as u16;
                    self.effects.remove(&number);
                    self.playing.remove(&number);
                }
                EventSummary::ForceFeedback(_, FFEffectCode(number), times) => {
                    if times <= 0 {
                        self.playing.remove(&number);
                    } else if self.effects.contains_key(&number) {
                        self.playing.insert(number, (now, times.cast_unsigned()));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Sums active rumble magnitudes at `now`, dropping effects that finished.
    pub fn rumble_now(&mut self, now: Instant) -> (u16, u16) {
        let effects = &self.effects;
        self.playing.retain(|number, (since, times)| {
            effects
                .get(number)
                .is_some_and(|effect| !effect.over(now.duration_since(*since), *times))
        });
        self.playing
            .iter()
            .filter_map(|(number, (since, _))| {
                let effect = effects.get(number)?;
                effect
                    .sounding(now.duration_since(*since))
                    .then_some((effect.strong, effect.weak))
            })
            .fold((0, 0), |(strong, weak): (u16, u16), (more, more_weak)| {
                (strong.saturating_add(more), weak.saturating_add(more_weak))
            })
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        !self.playing.is_empty()
    }

    #[must_use]
    pub fn has_effects(&self) -> bool {
        !self.effects.is_empty()
    }

    pub fn stop_all(&mut self) {
        self.playing.clear();
    }
}
