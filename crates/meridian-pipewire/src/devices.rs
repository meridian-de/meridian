//! PipeWire audio device and camera node enumeration.

use std::{
    cell::{Cell, RefCell},
    os::fd::OwnedFd,
    rc::Rc,
    sync::mpsc,
    thread,
    time::Duration,
};

use pipewire::{
    context::ContextRc,
    main_loop::MainLoopRc,
    metadata::{Metadata, MetadataListener},
    types::ObjectType,
};

use crate::PipeWireError;

/// Bounded wait for the PipeWire registry enumeration sync roundtrip.
const ENUM_TIMEOUT: Duration = Duration::from_secs(2);

/// Direction of an audio endpoint device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioDeviceKind {
    Input,
    Output,
}

/// An audio input or output node advertised by PipeWire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: u32,
    pub serial: String,
    pub name: String,
    pub description: String,
    pub kind: AudioDeviceKind,
    pub is_default: bool,
}

/// A camera (`Video/Source`) node advertised by PipeWire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    pub id: u32,
    pub serial: String,
    pub name: String,
    pub description: String,
}

/// Lists available PipeWire audio input and output devices, marking current defaults.
///
/// # Errors
/// When connecting to PipeWire fails or the enumeration thread cannot start.
pub fn list_audio_devices() -> Result<Vec<AudioDevice>, PipeWireError> {
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("meridian-pw-enum-audio".to_owned())
        .spawn(move || {
            let _ = tx.send(enumerate_audio_inner());
        })?;
    let result = rx
        .recv_timeout(ENUM_TIMEOUT)
        .map_err(|_| PipeWireError::Timeout)?;
    let _ = handle.join();
    result
}

/// Lists available PipeWire camera (`Video/Source`) nodes.
///
/// When `portal_fd` is provided (from `org.freedesktop.portal.Camera::OpenPipeWireRemote`),
/// enumerates over that portal connection; otherwise connects to the default PipeWire daemon.
///
/// # Errors
/// When connecting to PipeWire fails or the enumeration thread cannot start.
pub fn list_cameras(portal_fd: Option<OwnedFd>) -> Result<Vec<CameraDevice>, PipeWireError> {
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("meridian-pw-enum-cam".to_owned())
        .spawn(move || {
            let _ = tx.send(enumerate_cameras_inner(portal_fd));
        })?;
    let result = rx
        .recv_timeout(ENUM_TIMEOUT)
        .map_err(|_| PipeWireError::Timeout)?;
    let _ = handle.join();
    result
}

#[derive(Default)]
struct AudioEnumState {
    devices: Vec<AudioDevice>,
    default_sink: Option<String>,
    default_source: Option<String>,
    meta_handles: Vec<(Metadata, MetadataListener)>,
}

fn handle_audio_global(
    registry: &pipewire::registry::RegistryRc,
    global: &pipewire::registry::GlobalObject<&pipewire::spa::utils::dict::DictRef>,
    state: &Rc<RefCell<AudioEnumState>>,
) {
    let Some(props) = global.props else {
        return;
    };
    if global.type_ == ObjectType::Metadata
        && props.get("metadata.name") == Some("default")
        && let Ok(meta) = registry.bind::<Metadata, _>(global)
    {
        let meta_state = Rc::clone(state);
        let listener = meta
            .add_listener_local()
            .property(move |_subject, key, _ty, value| {
                let Some(value) = value else { return 0 };
                if let Some(name) = parse_default_node_name(value) {
                    let mut guard = meta_state.borrow_mut();
                    match key {
                        Some("default.audio.sink") => guard.default_sink = Some(name),
                        Some("default.audio.source") => guard.default_source = Some(name),
                        _ => {}
                    }
                }
                0
            })
            .register();
        state.borrow_mut().meta_handles.push((meta, listener));
        return;
    }
    if global.type_ != ObjectType::Node {
        return;
    }
    let kind = match props.get("media.class") {
        Some("Audio/Source" | "Audio/Source/Virtual") => AudioDeviceKind::Input,
        Some("Audio/Sink" | "Audio/Sink/Virtual") => AudioDeviceKind::Output,
        _ => return,
    };
    let Some(name) = props.get("node.name") else {
        return;
    };
    if name.starts_with("meridian-aec-") {
        return;
    }
    let description = props
        .get("node.description")
        .or_else(|| props.get("node.nick"))
        .unwrap_or(name)
        .to_owned();
    let serial = props
        .get("object.serial")
        .map_or_else(|| global.id.to_string(), str::to_owned);
    state.borrow_mut().devices.push(AudioDevice {
        id: global.id,
        serial,
        name: name.to_owned(),
        description,
        kind,
        is_default: false,
    });
}

fn enumerate_audio_inner() -> Result<Vec<AudioDevice>, PipeWireError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let state = Rc::new(RefCell::new(AudioEnumState::default()));
    let state_reg = Rc::clone(&state);
    let reg_for_bind = registry.clone();

    let _reg_listener = registry
        .add_listener_local()
        .global(move |global| handle_audio_global(&reg_for_bind, global, &state_reg))
        .register();

    // Two sync roundtrips: the first discovers Registry globals (including
    // `default` Metadata), the second drains Metadata property events.
    let phase = Rc::new(Cell::new(0u8));
    let completed = Rc::new(Cell::new(false));
    let phase_cb = Rc::clone(&phase);
    let done_cb = Rc::clone(&completed);
    let core_cb = core.clone();
    let loop_quit = main_loop.clone();
    let sync_seq = Rc::new(Cell::new(core.sync(0)?));
    let sync_cb = Rc::clone(&sync_seq);

    let _core_listener = core
        .add_listener_local()
        .done(move |_id, seq| {
            if seq == sync_cb.get() {
                if phase_cb.get() == 0 {
                    phase_cb.set(1);
                    if let Ok(next) = core_cb.sync(0) {
                        sync_cb.set(next);
                        return;
                    }
                }
                done_cb.set(true);
                loop_quit.quit();
            }
        })
        .register();

    let timeout_loop = main_loop.clone();
    let timer = main_loop.loop_().add_timer(move |_| timeout_loop.quit());
    let _ = timer.update_timer(Some(Duration::from_millis(800)), None);

    main_loop.run();

    let mut guard = state.borrow_mut();
    guard.meta_handles.clear();
    if !completed.get() {
        return Err(PipeWireError::Timeout);
    }
    let def_sink = guard.default_sink.clone();
    let def_src = guard.default_source.clone();
    let mut out = guard.devices.clone();
    for dev in &mut out {
        dev.is_default = match dev.kind {
            AudioDeviceKind::Output => def_sink.as_deref() == Some(dev.name.as_str()),
            AudioDeviceKind::Input => def_src.as_deref() == Some(dev.name.as_str()),
        };
    }
    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then(a.description.cmp(&b.description))
    });
    Ok(out)
}

fn enumerate_cameras_inner(portal_fd: Option<OwnedFd>) -> Result<Vec<CameraDevice>, PipeWireError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = match portal_fd {
        Some(fd) => context.connect_fd_rc(fd, None)?,
        None => context.connect_rc(None)?,
    };
    let registry = core.get_registry_rc()?;

    let cameras: Rc<RefCell<Vec<CameraDevice>>> = Rc::new(RefCell::new(Vec::new()));
    let cams_ref = Rc::clone(&cameras);
    let _reg_listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != ObjectType::Node {
                return;
            }
            let Some(props) = global.props else {
                return;
            };
            let Some(class) = props.get("media.class") else {
                return;
            };
            if class != "Video/Source" {
                return;
            }
            let Some(name) = props.get("node.name") else {
                return;
            };
            let description = props
                .get("node.description")
                .or_else(|| props.get("node.nick"))
                .unwrap_or(name)
                .to_owned();
            let serial = props
                .get("object.serial")
                .map_or_else(|| global.id.to_string(), str::to_owned);
            cams_ref.borrow_mut().push(CameraDevice {
                id: global.id,
                serial,
                name: name.to_owned(),
                description,
            });
        })
        .register();

    let sync_seq = core.sync(0)?;
    let completed = Rc::new(Cell::new(false));
    let done_cb = Rc::clone(&completed);
    let loop_quit = main_loop.clone();
    let _core_listener = core
        .add_listener_local()
        .done(move |_id, seq| {
            if seq == sync_seq {
                done_cb.set(true);
                loop_quit.quit();
            }
        })
        .register();

    let timeout_loop = main_loop.clone();
    let timer = main_loop.loop_().add_timer(move |_| timeout_loop.quit());
    let _ = timer.update_timer(Some(Duration::from_millis(800)), None);

    main_loop.run();
    if !completed.get() {
        return Err(PipeWireError::Timeout);
    }

    let mut out = cameras.borrow().clone();
    out.sort_by(|a, b| a.description.cmp(&b.description));
    Ok(out)
}

fn parse_default_node_name(json: &str) -> Option<String> {
    let mut rest = json.trim_start().strip_prefix('{')?;
    loop {
        rest = rest.trim_start();
        if rest.starts_with('}') {
            return None;
        }
        let (key, after_key) = parse_json_string(rest)?;
        rest = after_key.trim_start().strip_prefix(':')?.trim_start();
        if key == "name" {
            let (value, _) = parse_json_string(rest)?;
            return Some(value);
        }
        rest = skip_json_value(rest)?.trim_start();
        if let Some(next) = rest.strip_prefix(',') {
            rest = next;
        } else {
            return None;
        }
    }
}

fn parse_json_string(input: &str) -> Option<(String, &str)> {
    let rest = input.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, &rest[idx + 1..])),
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    '"' | '\\' | '/' => out.push(escaped),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn skip_json_value(input: &str) -> Option<&str> {
    let s = input.trim_start();
    if s.starts_with('"') {
        let (_, rest) = parse_json_string(s)?;
        return Some(rest);
    }
    if s.starts_with('{') || s.starts_with('[') {
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        for (idx, ch) in s.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' | '[' => depth += 1,
                '}' | ']' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(&s[idx + 1..]);
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    let end = s
        .find(|c: char| matches!(c, ',' | '}' | ']') || c.is_whitespace())
        .unwrap_or(s.len());
    (end > 0).then_some(&s[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pipewire_default_metadata_json() {
        assert_eq!(
            parse_default_node_name(r#"{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}"#),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo".to_owned())
        );
        assert_eq!(
            parse_default_node_name(r#"{"note":"fake \"name\":\"wrong\"","name":"real-sink"}"#),
            Some("real-sink".to_owned())
        );
        assert_eq!(parse_default_node_name("{}"), None);
    }
}
