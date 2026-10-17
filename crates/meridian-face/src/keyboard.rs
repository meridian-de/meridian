//! The keyboard as the lock and login screens show it: the layouts meridian
//! has, to switch between beside the password, whether Caps Lock is on, and
//! the on-screen keys.

use std::{
    cell::{Cell, RefCell},
    io::{BufRead, BufReader, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    rc::Rc,
};

use adw::prelude::*;

const FOLLOW: &[u8] = b"event\x1f--state\x1fkeyboard-layout\x1fon-screen-keyboard\n";

#[derive(Debug, Default)]
pub struct Layouts {
    pub names: Vec<String>,
    pub short: Vec<String>,
    /// The one in use, counted from 1.
    pub active: usize,
}

/// The on-screen keys: whether they are up, whether there are any to bring
/// up, and the display and height they take from the bottom of.
#[derive(Debug, Default)]
pub struct Keys {
    pub shown: bool,
    pub available: bool,
    pub output: Option<String>,
    pub height: i32,
}

pub struct Keyboard {
    layouts: RefCell<Layouts>,
    keys: RefCell<Keys>,
    caps_lock: Cell<bool>,
    subscription: RefCell<Option<UnixStream>>,
    heard: RefCell<Option<glib::JoinHandle<()>>>,
    device: Option<gtk::gdk::Device>,
    caps_lock_followed: RefCell<Option<glib::SignalHandlerId>>,
}

impl Keyboard {
    /// Follows the keyboard, calling `changed` as anything about it does.
    pub fn follow(changed: impl Fn() + 'static) -> Rc<Self> {
        let device = gtk::gdk::Display::default()
            .and_then(|display| display.default_seat())
            .and_then(|seat| seat.keyboard());
        let keyboard = Rc::new(Self {
            layouts: RefCell::default(),
            keys: RefCell::default(),
            caps_lock: Cell::new(device.as_ref().is_some_and(DeviceExt::is_caps_locked)),
            subscription: RefCell::default(),
            heard: RefCell::default(),
            device,
            caps_lock_followed: RefCell::default(),
        });
        let changed = Rc::new(changed);
        if let Some(device) = &keyboard.device {
            let (weak, changed) = (Rc::downgrade(&keyboard), Rc::clone(&changed));
            let handler = device.connect_caps_lock_state_notify(move |device| {
                if let Some(keyboard) = weak.upgrade() {
                    keyboard.caps_lock.set(device.is_caps_locked());
                    changed();
                }
            });
            keyboard.caps_lock_followed.replace(Some(handler));
        }
        let weak = Rc::downgrade(&keyboard);
        keyboard
            .heard
            .replace(Some(glib::spawn_future_local(async move {
                let Some(socket) = std::env::var_os("MERIDIAN_SOCKET") else {
                    tracing::warn!("MERIDIAN_SOCKET is not set, so no keyboard layouts");
                    return;
                };
                let subscribed = gio::spawn_blocking(move || {
                    let mut stream = UnixStream::connect(&socket)?;
                    stream.write_all(FOLLOW)?;
                    let kept = stream.try_clone()?;
                    let mut reader = BufReader::new(stream);
                    let mut answer = String::new();
                    reader.read_line(&mut answer)?;
                    Ok::<_, std::io::Error>((reader, kept))
                })
                .await;
                let mut reader = match subscribed {
                    Ok(Ok((reader, kept))) => {
                        let Some(keyboard) = weak.upgrade() else {
                            return;
                        };
                        keyboard.subscription.replace(Some(kept));
                        reader
                    }
                    Ok(Err(error)) => {
                        tracing::warn!("cannot hear meridian's keyboard layouts: {error}");
                        return;
                    }
                    Err(_) => return,
                };
                loop {
                    let read = gio::spawn_blocking(move || {
                        let mut line = String::new();
                        let read = reader.read_line(&mut line);
                        (reader, read.map(|length| (length, line)))
                    })
                    .await;
                    let Ok((back, Ok((length, line)))) = read else {
                        return;
                    };
                    let Some(keyboard) = weak.upgrade() else {
                        return;
                    };
                    if length == 0 {
                        return;
                    }
                    reader = back;
                    let Ok(told) = serde_json::from_str::<serde_json::Value>(&line) else {
                        continue;
                    };
                    if told["event"] == "keyboard-layout" {
                        keyboard.layouts.replace(layouts(&told));
                        changed();
                    } else if told["event"] == "on-screen-keyboard" {
                        keyboard.keys.replace(keys(&told));
                        changed();
                    }
                }
            })));
        keyboard
    }

    pub fn layouts(&self) -> std::cell::Ref<'_, Layouts> {
        self.layouts.borrow()
    }

    pub fn caps_lock(&self) -> bool {
        self.caps_lock.get()
    }

    pub fn keys(&self) -> std::cell::Ref<'_, Keys> {
        self.keys.borrow()
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        if let (Some(device), Some(handler)) = (&self.device, self.caps_lock_followed.take()) {
            device.disconnect(handler);
        }
        if let Some(subscription) = self.subscription.take() {
            let _ = subscription.shutdown(Shutdown::Both);
        }
        if let Some(heard) = self.heard.take() {
            heard.abort();
        }
    }
}

/// Asks meridian to type in the layout numbered `number`, from 1.
pub fn switch_layout(number: usize) {
    tell_meridian(&format!("keyboard-layout {number}"));
}

/// Tells meridian to do what `command` says, as a line of its control
/// socket's words.
pub fn tell_meridian(command: &str) {
    let Some(socket) = std::env::var_os("MERIDIAN_SOCKET") else {
        tracing::warn!("MERIDIAN_SOCKET is not set, so meridian cannot be told {command}");
        return;
    };
    let command = command.to_owned();
    glib::spawn_future_local(async move {
        let line = format!("{command}\n");
        let sent = gio::spawn_blocking(move || {
            UnixStream::connect(&socket).and_then(|mut stream| stream.write_all(line.as_bytes()))
        })
        .await;
        if let Ok(Err(error)) = sent {
            tracing::warn!("meridian was not told {command}: {error}");
        }
    });
}

fn layouts(told: &serde_json::Value) -> Layouts {
    let strings = |key: &str| -> Vec<String> {
        told[key]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    Layouts {
        names: strings("layouts"),
        short: strings("short"),
        active: told["active"]
            .as_u64()
            .and_then(|active| usize::try_from(active).ok())
            .unwrap_or(1),
    }
}

fn keys(told: &serde_json::Value) -> Keys {
    Keys {
        shown: told["shown"].as_bool().unwrap_or(false),
        available: told["available"].as_bool().unwrap_or(false),
        output: told["output"].as_str().map(str::to_owned),
        height: told["height"]
            .as_i64()
            .and_then(|height| i32::try_from(height).ok())
            .unwrap_or(0),
    }
}
