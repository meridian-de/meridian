//! Seamless-only refresh-rate policy for physical displays: caps refresh rate
//! to <= 60 Hz automatically under `power-saver`, and optionally steps down
//! while the screen is static, using only modes proven to switch without
//! `DRM_MODE_ATOMIC_ALLOW_MODESET`.

use std::time::{Duration, Instant};

use meridian_kms::{Commit, Crtc, Device, Request, drm::control::Mode};

/// Upper bound for automatic `power-saver` refresh cap (60.5 Hz covers 59.94 / 60.0x modes).
pub(super) const POWER_SAVER_MAX_MILLIHERTZ: i32 = 60_500;
/// Lower bound for opt-in static-screen idle step-down (29.5 Hz covers 29.97 / 30 Hz modes).
pub(super) const IDLE_MIN_MILLIHERTZ: i32 = 29_500;
/// Static-screen dwell before stepping refresh rate down when opted in.
pub(super) const IDLE_DWELL: Duration = Duration::from_secs(2);

pub(super) fn mode_millihertz(mode: Mode) -> i32 {
    crate::outputs::Mode::from(mode).refresh
}

/// Highest seamless mode at `configured`'s pixel size with refresh `<= 60 Hz`
/// and strictly lower than `configured`.
pub(super) fn power_saver_candidate(configured: Mode, seamless: &[Mode]) -> Option<Mode> {
    let target_size = configured.size();
    let configured_hz = mode_millihertz(configured);
    if configured_hz <= POWER_SAVER_MAX_MILLIHERTZ {
        return None;
    }
    seamless
        .iter()
        .copied()
        .filter(|mode| {
            let hz = mode_millihertz(*mode);
            mode.size() == target_size && hz < configured_hz && hz <= POWER_SAVER_MAX_MILLIHERTZ
        })
        .max_by_key(|mode| mode_millihertz(*mode))
}

/// Lowest seamless mode at `ceiling`'s pixel size with refresh `>= 30 Hz` and
/// strictly lower than `ceiling`.
pub(super) fn idle_step_down_candidate(ceiling: Mode, seamless: &[Mode]) -> Option<Mode> {
    let target_size = ceiling.size();
    let ceiling_hz = mode_millihertz(ceiling);
    seamless
        .iter()
        .copied()
        .filter(|mode| {
            let hz = mode_millihertz(*mode);
            mode.size() == target_size && hz < ceiling_hz && hz >= IDLE_MIN_MILLIHERTZ
        })
        .min_by_key(|mode| mode_millihertz(*mode))
}

#[derive(Debug, Clone)]
pub(super) struct Policy {
    configured: Mode,
    configured_seamless: bool,
    seamless: Vec<Mode>,
    probed: bool,
    idle_since: Option<Instant>,
}

impl Policy {
    pub(super) fn new(configured: Mode) -> Self {
        Self {
            configured,
            configured_seamless: true,
            seamless: Vec::new(),
            probed: false,
            idle_since: None,
        }
    }

    pub(super) fn set_configured(&mut self, mode: Mode) {
        if self.configured != mode {
            self.configured = mode;
            self.configured_seamless = true;
            self.seamless.clear();
            self.probed = false;
            self.idle_since = None;
        }
    }

    pub(super) fn invalidate_probe(&mut self) {
        self.configured_seamless = true;
        self.seamless.clear();
        self.probed = false;
    }

    pub(super) fn probed(&self) -> bool {
        self.probed
    }

    pub(super) fn probe(&mut self, device: &Device, crtc: &Crtc, listed: &[Mode]) {
        self.seamless.clear();
        let size = self.configured.size();
        for &candidate in listed {
            if candidate == self.configured || candidate.size() != size {
                continue;
            }
            if test_seamless_mode(device, crtc, candidate) {
                self.seamless.push(candidate);
            }
        }
        self.probed = true;
    }

    pub(super) fn is_seamless(&self, mode: Mode) -> bool {
        (mode == self.configured && self.configured_seamless) || self.seamless.contains(&mode)
    }

    /// Drops `mode` from the seamless list if a kernel check later rejects it.
    /// Rejecting `configured` disables seamless step-down so the next commit
    /// restores the configured mode with `ALLOW_MODESET`.
    pub(super) fn reject(&mut self, mode: Mode) {
        if mode == self.configured {
            self.configured_seamless = false;
            self.seamless.clear();
        } else {
            self.seamless.retain(|&kept| kept != mode);
        }
    }

    pub(super) fn note_activity(&mut self) {
        self.idle_since = None;
    }

    pub(super) fn note_idle(&mut self, now: Instant) -> bool {
        if self.idle_since.is_none() {
            self.idle_since = Some(now);
            return true;
        }
        false
    }

    pub(super) fn idle_remaining(&self, now: Instant) -> Option<Duration> {
        let since = self.idle_since?;
        IDLE_DWELL
            .checked_sub(now.saturating_duration_since(since))
            .filter(|remaining| !remaining.is_zero())
    }

    pub(super) fn target_mode(&self, power_saver: bool, idle_enabled: bool, now: Instant) -> Mode {
        let ceiling = if power_saver {
            power_saver_candidate(self.configured, &self.seamless).unwrap_or(self.configured)
        } else {
            self.configured
        };
        if idle_enabled
            && self
                .idle_since
                .is_some_and(|since| now.saturating_duration_since(since) >= IDLE_DWELL)
        {
            idle_step_down_candidate(ceiling, &self.seamless).unwrap_or(ceiling)
        } else {
            ceiling
        }
    }
}

fn test_seamless_mode(device: &Device, crtc: &Crtc, mode: Mode) -> bool {
    let Ok(blob) = device.blob_of(&mode) else {
        return false;
    };
    let mut request = Request::new();
    if request
        .set(crtc.handle, &crtc.props, "MODE_ID", blob.id())
        .is_err()
    {
        return false;
    }
    device.test(&request, Commit::default())
}

#[cfg(test)]
mod tests {
    use meridian_kms::drm::control::Mode;

    use super::*;

    fn fake_mode(width: u16, height: u16, hz: u32) -> Mode {
        // Construct a drm_mode_modeinfo with htotal = width, vtotal = height,
        // clock (kHz) = width * height * hz / 1000 so Mode::from matches `hz * 1000` mHz.
        let clock = (u64::from(width) * u64::from(height) * u64::from(hz) / 1000) as u32;
        let raw = drm_ffi::drm_mode_modeinfo {
            clock,
            hdisplay: width,
            hsync_start: width,
            hsync_end: width,
            htotal: width,
            hskew: 0,
            vdisplay: height,
            vsync_start: height,
            vsync_end: height,
            vtotal: height,
            vscan: 0,
            vrefresh: hz,
            flags: 0,
            type_: 0,
            name: [0; 32],
        };
        Mode::from(raw)
    }

    #[test]
    fn power_saver_picks_highest_seamless_mode_at_or_below_60hz() {
        let m120 = fake_mode(1800, 2880, 120);
        let m90 = fake_mode(1800, 2880, 90);
        let m60 = fake_mode(1800, 2880, 60);
        let m48 = fake_mode(1800, 2880, 48);
        let m30 = fake_mode(1800, 2880, 30);
        let other_size = fake_mode(1000, 1000, 60);

        let picked = power_saver_candidate(m120, &[m90, m60, m48, m30, other_size]);
        assert_eq!(picked, Some(m60));

        // Already at 60 Hz => no lower power-saver cap needed.
        assert_eq!(power_saver_candidate(m60, &[m120, m48]), None);
        // Empty seamless list => never forces a non-seamless modeset.
        assert_eq!(power_saver_candidate(m120, &[]), None);
    }

    #[test]
    fn policy_applies_power_saver_and_opt_in_idle_dwell_with_instant_restore() {
        let m120 = fake_mode(1800, 2880, 120);
        let m60 = fake_mode(1800, 2880, 60);
        let m30 = fake_mode(1800, 2880, 30);
        let m24 = fake_mode(1800, 2880, 24);

        let mut policy = Policy::new(m120);
        policy.seamless = vec![m60, m30, m24];
        policy.probed = true;

        let t0 = Instant::now();
        // Normal profile, idle step-down off -> stays at 120 Hz.
        assert_eq!(policy.target_mode(false, false, t0), m120);
        // Power-saver -> drops automatically to 60 Hz.
        assert_eq!(policy.target_mode(true, false, t0), m60);

        // Idle step-down opted in: stays at ceiling before dwell completes.
        assert!(policy.note_idle(t0));
        assert_eq!(
            policy.target_mode(false, true, t0 + Duration::from_secs(1)),
            m120
        );
        // After dwell: drops to lowest seamless mode >= 30 Hz (skips 24 Hz).
        assert_eq!(policy.target_mode(false, true, t0 + IDLE_DWELL), m30);
        // Any activity immediately restores configured refresh rate.
        policy.note_activity();
        assert_eq!(
            policy.target_mode(false, true, t0 + IDLE_DWELL + Duration::from_secs(1)),
            m120
        );
    }

    #[test]
    fn rejecting_configured_mode_allows_modeset_recovery_and_disables_step_down() {
        let m120 = fake_mode(1800, 2880, 120);
        let m60 = fake_mode(1800, 2880, 60);
        let mut policy = Policy::new(m120);
        policy.seamless = vec![m60];
        policy.probed = true;
        assert!(policy.is_seamless(m120));

        policy.reject(m120);
        assert!(!policy.is_seamless(m120));
        assert!(!policy.is_seamless(m60));
        assert_eq!(policy.target_mode(true, true, Instant::now()), m120);
    }

    #[test]
    fn idle_remaining_tracks_leftover_dwell_for_timer_rearm() {
        let m120 = fake_mode(1800, 2880, 120);
        let mut policy = Policy::new(m120);
        let t0 = Instant::now();
        assert_eq!(policy.idle_remaining(t0), None);
        policy.note_idle(t0);
        assert_eq!(
            policy.idle_remaining(t0 + Duration::from_millis(400)),
            Some(IDLE_DWELL.saturating_sub(Duration::from_millis(400)))
        );
        assert_eq!(policy.idle_remaining(t0 + IDLE_DWELL), None);
    }
}
