//! DDC/CI: asking a display for its brightness, and setting it, over the
//! I²C bus its cable carries. Displays answer slowly and not always, so
//! every exchange waits as long as the standard asks, and one that goes
//! wrong is tried again. All of it blocks: it runs off the main loop.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const DISPLAY: usize = 0x37;
/// The display's address as the first byte of what it is sent is checked
/// against.
const DISPLAY_WRITE: u8 = 0x6E;
const HOST: u8 = 0x51;
const HOST_READ: u8 = 0x50;
const LUMINANCE: u8 = 0x10;
const GET_VCP: u8 = 0x01;
const VCP_REPLY: u8 = 0x02;
const SET_VCP: u8 = 0x03;
const I2C_SLAVE: rustix::ioctl::Opcode = 0x0703;
/// How long a display may take to have its reply ready.
const REPLY_WAIT: Duration = Duration::from_millis(40);
/// How long a display may take to act on a setting before it is asked
/// anything more.
const SET_WAIT: Duration = Duration::from_millis(50);
const TRIES: usize = 5;
/// How long a display is left alone after an exchange that went wrong.
const RETRY_WAIT: Duration = Duration::from_millis(50);

/// Where a display's bytes go and come from.
pub trait Channel {
    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn receive(&mut self, bytes: &mut [u8]) -> io::Result<()>;
}

/// A display plugged in by cable, and the I²C devices of its connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The connector's name, as the compositor names outputs: DP-1.
    pub connector: String,
    /// To be tried in turn: which one reaches the display depends on the
    /// driver and the cable.
    pub devices: Vec<PathBuf>,
}

/// The displays plugged into connectors under `drm` (/sys/class/drm) that
/// are not built in, with their devices under `dev` (/dev).
pub fn find(drm: &Path, dev: &Path) -> Vec<Found> {
    let Ok(entries) = fs::read_dir(drm) else {
        return Vec::new();
    };
    let mut found: Vec<Found> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (_, connector) = name.split_once('-')?;
            if connector.starts_with("Writeback") || meridian_displays::is_built_in(connector) {
                return None;
            }
            let path = entry.path();
            let status = fs::read_to_string(path.join("status")).ok()?;
            if status.trim() != "connected" {
                return None;
            }
            let devices: Vec<PathBuf> = buses_of(&path)
                .into_iter()
                .map(|bus| dev.join(bus))
                .collect();
            (!devices.is_empty()).then(|| Found {
                connector: connector.to_owned(),
                devices,
            })
        })
        .collect();
    found.sort_by(|a, b| a.connector.cmp(&b.connector));
    found
}

fn buses_of(connector: &Path) -> Vec<String> {
    let linked = fs::read_link(connector.join("ddc"))
        .ok()
        .and_then(|target| target.file_name()?.to_str().map(str::to_owned));
    let mut beside: Vec<String> = fs::read_dir(connector)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.strip_prefix("i2c-")
                .is_some_and(|number| number.parse::<u32>().is_ok())
        })
        .collect();
    beside.sort();
    linked
        .into_iter()
        .chain(beside)
        .fold(Vec::new(), |mut buses, bus| {
            if !buses.contains(&bus) {
                buses.push(bus);
            }
            buses
        })
}

/// A display's I²C device, opened for DDC/CI.
pub struct Device(File);

impl Device {
    #[expect(
        unsafe_code,
        reason = "choosing the display's address on the bus is an ioctl"
    )]
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        // SAFETY: I2C_SLAVE takes the address as an integer argument, and
        // 0x37 is a valid 7-bit address.
        unsafe {
            rustix::ioctl::ioctl(
                file.as_fd(),
                rustix::ioctl::IntegerSetter::<I2C_SLAVE>::new_usize(DISPLAY),
            )?;
        }
        Ok(Self(file))
    }
}

impl Channel for Device {
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes)
    }

    fn receive(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        self.0.read_exact(bytes)
    }
}

/// Opens every accessible I²C device in `paths`, preserving the last open error
/// if none can be opened.
pub fn open_devices(paths: &[PathBuf]) -> io::Result<Vec<(PathBuf, Device)>> {
    let mut opened = Vec::with_capacity(paths.len());
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no I2C bus");
    for path in paths {
        match Device::open(path) {
            Ok(device) => opened.push((path.clone(), device)),
            Err(error) => {
                last = io::Error::new(error.kind(), format!("{}: {error}", path.display()));
            }
        }
    }
    if opened.is_empty() {
        return Err(last);
    }
    Ok(opened)
}

/// The brightness a display has, and the most it can have.
pub fn brightness(channel: &mut impl Channel) -> io::Result<(u16, u16)> {
    tried(|| brightness_once(channel))
}

/// Single-attempt brightness read without retries.
pub fn brightness_once(channel: &mut impl Channel) -> io::Result<(u16, u16)> {
    channel.send(&request(&[GET_VCP, LUMINANCE]))?;
    thread::sleep(REPLY_WAIT);
    let mut reply = [0; 11];
    channel.receive(&mut reply)?;
    read_reply(&reply)
}

/// Sets a display's brightness, out of the most it said it can have.
pub fn set_brightness(channel: &mut impl Channel, value: u16) -> io::Result<()> {
    tried(|| set_brightness_once(channel, value))
}

/// Single-attempt brightness write without retries.
pub fn set_brightness_once(channel: &mut impl Channel, value: u16) -> io::Result<()> {
    let [high, low] = value.to_be_bytes();
    channel.send(&request(&[SET_VCP, LUMINANCE, high, low]))?;
    thread::sleep(SET_WAIT);
    Ok(())
}

/// Runs a single-attempt `exchange` round-robin across `channels` so a dead
/// candidate bus fails once instead of exhausting all retries before a working
/// bus is tried, returning the winning channel and its answer.
pub fn try_channels<C, T>(
    mut channels: Vec<C>,
    mut exchange: impl FnMut(&mut C) -> io::Result<T>,
) -> io::Result<(C, T)> {
    if channels.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no I2C bus"));
    }
    let mut last = None;
    for attempt in 0..TRIES {
        if attempt > 0 {
            thread::sleep(RETRY_WAIT);
        }
        for index in 0..channels.len() {
            match exchange(&mut channels[index]) {
                Ok(answer) => return Ok((channels.swap_remove(index), answer)),
                // A display that has no brightness to give says so each time.
                Err(error) if error.kind() == io::ErrorKind::Unsupported => return Err(error),
                Err(error) => last = Some(error),
            }
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no tries")))
}

fn tried<T>(mut exchange: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut last = None;
    for attempt in 0..TRIES {
        if attempt > 0 {
            thread::sleep(RETRY_WAIT);
        }
        match exchange() {
            Ok(answer) => return Ok(answer),
            // A display that has no brightness to give says so each time.
            Err(error) if error.kind() == io::ErrorKind::Unsupported => return Err(error),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no tries")))
}

fn request(payload: &[u8]) -> Vec<u8> {
    let length = 0x80 | u8::try_from(payload.len()).expect("a short payload");
    let mut bytes = vec![HOST, length];
    bytes.extend_from_slice(payload);
    bytes.push(checksum(DISPLAY_WRITE, &bytes));
    bytes
}

fn checksum(from: u8, bytes: &[u8]) -> u8 {
    bytes.iter().fold(from, |sum, byte| sum ^ byte)
}

fn read_reply(reply: &[u8; 11]) -> io::Result<(u16, u16)> {
    let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
    // A display not ready yet sends an empty message.
    if reply[1] == 0x80 {
        return Err(invalid("the display was not ready"));
    }
    if reply[1] != 0x88 || reply[2] != VCP_REPLY || reply[4] != LUMINANCE {
        return Err(invalid("not a reply about brightness"));
    }
    if checksum(HOST_READ, &reply[..10]) != reply[10] {
        return Err(invalid("the reply's checksum is wrong"));
    }
    if reply[3] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the display has no brightness to set",
        ));
    }
    let most = u16::from_be_bytes([reply[6], reply[7]]);
    let current = u16::from_be_bytes([reply[8], reply[9]]);
    if most == 0 {
        return Err(invalid("the display says its brightness goes up to 0"));
    }
    Ok((current, most))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        collections::VecDeque,
        io,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
    };

    use super::{
        Channel, Found, HOST_READ, brightness, brightness_once, checksum, find, request,
        set_brightness, set_brightness_once, try_channels,
    };

    pub(crate) struct Display {
        pub(crate) brightness: u16,
        most: u16,
        busy: usize,
        unsupported: bool,
        garbled: usize,
        reply: VecDeque<u8>,
        sent: Vec<Vec<u8>>,
    }

    impl Display {
        pub(crate) fn new(brightness: u16) -> Self {
            Self {
                brightness,
                most: 100,
                busy: 0,
                unsupported: false,
                garbled: 0,
                reply: VecDeque::new(),
                sent: Vec::new(),
            }
        }
    }

    impl Channel for Display {
        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.sent.push(bytes.to_vec());
            let (body, sum) = bytes.split_at(bytes.len() - 1);
            assert_eq!(checksum(0x6E, body), sum[0], "the request's checksum");
            assert_eq!(usize::from(body[1] & 0x7F), body.len() - 2, "its length");
            match body[2..] {
                [0x01, 0x10] => {
                    let busy = self.busy > 0;
                    let mut reply = if busy {
                        self.busy -= 1;
                        vec![0x6E, 0x80]
                    } else {
                        let [most_high, most_low] = self.most.to_be_bytes();
                        let [high, low] = self.brightness.to_be_bytes();
                        let result = u8::from(self.unsupported);
                        vec![
                            0x6E, 0x88, 0x02, result, 0x10, 0x00, most_high, most_low, high, low,
                        ]
                    };
                    let mut sum = checksum(HOST_READ, &reply);
                    if !busy && self.garbled > 0 {
                        self.garbled -= 1;
                        sum ^= 0xFF;
                    }
                    reply.push(sum);
                    reply.resize(11, 0);
                    self.reply = reply.into();
                }
                [0x03, 0x10, high, low] => self.brightness = u16::from_be_bytes([high, low]),
                _ => panic!("an unknown request {body:02x?}"),
            }
            Ok(())
        }

        fn receive(&mut self, bytes: &mut [u8]) -> io::Result<()> {
            for byte in bytes {
                *byte = self.reply.pop_front().unwrap_or(0);
            }
            Ok(())
        }
    }

    #[test]
    fn requests_carry_their_length_and_checksum() {
        // As sent by other tools to ask for brightness.
        assert_eq!(request(&[0x01, 0x10]), [0x51, 0x82, 0x01, 0x10, 0xAC]);
    }

    #[test]
    fn a_display_tells_its_brightness_and_takes_another() {
        let mut display = Display::new(40);
        assert_eq!(brightness(&mut display).unwrap(), (40, 100));
        set_brightness(&mut display, 75).unwrap();
        assert_eq!(display.brightness, 75);
        assert_eq!(brightness(&mut display).unwrap(), (75, 100));
    }

    #[test]
    fn a_display_not_ready_or_misheard_is_asked_again() {
        let mut display = Display::new(40);
        display.busy = 1;
        display.garbled = 1;
        assert_eq!(brightness(&mut display).unwrap(), (40, 100));
        assert_eq!(display.sent.len(), 3);
    }

    #[test]
    fn a_display_too_busy_for_long_is_given_up_on() {
        let mut display = Display::new(40);
        display.busy = 5;
        assert!(brightness(&mut display).is_err());
        assert_eq!(display.sent.len(), 5);
    }

    #[test]
    fn a_display_without_brightness_is_asked_once() {
        let mut display = Display::new(40);
        display.unsupported = true;
        let error = brightness(&mut display).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(display.sent.len(), 1);
    }

    fn connector(drm: &Path, name: &str, status: &str, bus: Option<&str>) {
        let path = drm.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("status"), format!("{status}\n")).unwrap();
        if let Some(bus) = bus {
            symlink(format!("../../i2c/{bus}"), path.join("ddc")).unwrap();
        }
    }

    #[test]
    fn displays_plugged_in_are_found_by_their_connectors() {
        let root = tempfile::tempdir().unwrap();
        let drm = root.path().join("drm");
        connector(&drm, "card1-DP-1", "connected", Some("i2c-5"));
        connector(&drm, "card1-HDMI-A-1", "disconnected", Some("i2c-6"));
        connector(&drm, "card1-eDP-1", "connected", Some("i2c-7"));
        connector(&drm, "card1-DP-2", "connected", None);
        std::fs::create_dir_all(drm.join("card1-DP-2/i2c-9")).unwrap();
        connector(&drm, "card1-DP-3", "connected", Some("i2c-3"));
        std::fs::create_dir_all(drm.join("card1-DP-3/i2c-8")).unwrap();
        connector(&drm, "card1-DP-4", "connected", None);
        connector(&drm, "card1-Writeback-1", "connected", None);
        std::fs::create_dir_all(drm.join("card1")).unwrap();
        let dev = PathBuf::from("/dev");
        assert_eq!(
            find(&drm, &dev),
            [
                Found {
                    connector: "DP-1".to_owned(),
                    devices: vec![dev.join("i2c-5")],
                },
                Found {
                    connector: "DP-2".to_owned(),
                    devices: vec![dev.join("i2c-9")],
                },
                Found {
                    connector: "DP-3".to_owned(),
                    devices: vec![dev.join("i2c-3"), dev.join("i2c-8")],
                },
            ]
        );
    }

    struct DeadBus(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl Channel for DeadBus {
        fn send(&mut self, _bytes: &[u8]) -> io::Result<()> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(io::Error::other("no device at 0x37"))
        }

        fn receive(&mut self, _bytes: &mut [u8]) -> io::Result<()> {
            Err(io::Error::other("no device at 0x37"))
        }
    }

    enum MockBus {
        Dead(DeadBus),
        Display(Display),
    }

    impl Channel for MockBus {
        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            match self {
                Self::Dead(bus) => bus.send(bytes),
                Self::Display(display) => display.send(bytes),
            }
        }

        fn receive(&mut self, bytes: &mut [u8]) -> io::Result<()> {
            match self {
                Self::Dead(bus) => bus.receive(bytes),
                Self::Display(display) => display.receive(bytes),
            }
        }
    }

    #[test]
    fn try_channels_moves_past_dead_bus_after_one_attempt() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let channels = vec![
            MockBus::Dead(DeadBus(std::sync::Arc::clone(&attempts))),
            MockBus::Display(Display::new(65)),
        ];
        let (winner, value) = try_channels(channels, brightness_once).unwrap();
        assert_eq!(value, (65, 100));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(matches!(winner, MockBus::Display(_)));

        attempts.store(0, std::sync::atomic::Ordering::Relaxed);
        let channels = vec![
            MockBus::Dead(DeadBus(std::sync::Arc::clone(&attempts))),
            MockBus::Display(Display::new(65)),
        ];
        let (mut winner, ()) = try_channels(channels, |bus| set_brightness_once(bus, 80)).unwrap();
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(brightness(&mut winner).unwrap(), (80, 100));
    }

    #[test]
    fn try_channels_retries_when_working_bus_is_briefly_busy() {
        let mut display = Display::new(50);
        display.busy = 1;
        let channels = vec![
            MockBus::Dead(DeadBus(std::sync::Arc::new(
                std::sync::atomic::AtomicUsize::new(0),
            ))),
            MockBus::Display(display),
        ];
        let (_, value) = try_channels(channels, brightness_once).unwrap();
        assert_eq!(value, (50, 100));
    }

    #[test]
    fn try_channels_stops_immediately_on_unsupported() {
        let mut unsupported = Display::new(40);
        unsupported.unsupported = true;
        let channels = vec![
            MockBus::Display(unsupported),
            MockBus::Display(Display::new(80)),
        ];
        let error = try_channels(channels, brightness_once).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }
}
