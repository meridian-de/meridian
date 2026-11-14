//! A call's sound, followed in `PipeWire` on a thread of its own while
//! there is a call: whether it plays from the speaker, and whether the
//! microphone is kept from it.
//!
//! Which call profile a sound card is in is the sound server's to pick as
//! a call starts, holds and resumes; the speaker is asked for by moving
//! the card to its call profile with a speaker output, without keeping
//! that as the card's choice, and asked for again whenever the card comes
//! back to another call profile during the call. The call's speech goes
//! from the microphone to the modem without passing through the sound
//! server, so muting it mutes the input route of the card's call profile,
//! the card's own switch, as the sound server's mute of that source does.

use std::{
    cell::RefCell,
    collections::HashMap,
    io::Cursor,
    rc::{Rc, Weak},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use pipewire::{
    context::ContextRc,
    device::{Device, DeviceChangeMask, DeviceListener},
    main_loop::MainLoopRc,
    registry::{GlobalObject, RegistryRc},
    spa::{
        param::{ParamInfoFlags, ParamType},
        pod::{
            Object, Pod, Property, PropertyFlags, Value, ValueArray, deserialize::PodDeserializer,
            serialize::PodSerializer,
        },
        sys as spa,
        utils::dict::DictRef,
    },
    types::ObjectType,
};

const CALL_PROFILE: &str = "Voice Call";
const NOT_SPEAKERS: [&str; 4] = ["earpiece", "handset", "headset", "headphones"];
const ASK_AGAIN: Duration = Duration::from_secs(1);
const FOLLOWED: [ParamType; 4] = [
    ParamType::EnumProfile,
    ParamType::EnumRoute,
    ParamType::Profile,
    ParamType::Route,
];

/// What the thread is asked.
#[derive(Debug)]
pub enum Asked {
    /// Whether the call plays from the speaker.
    Speaker(bool),
    /// Whether the microphone is kept from the call.
    Muted(bool),
}

/// Whether the call can play from the speaker now, and does, and whether
/// the microphone can be muted, and is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Now {
    pub can_speak: bool,
    pub speaker: bool,
    pub can_mute: bool,
    pub muted: bool,
}

/// What the thread tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    Now(Now),
    /// The sound server cannot be reached: nothing more is heard.
    Lost(String),
}

/// The thread, for as long as it is kept.
pub struct Sound {
    asks: pipewire::channel::Sender<Option<Asked>>,
    thread: Option<JoinHandle<()>>,
}

impl Sound {
    /// Starts following the call's sound, telling `told` what is heard.
    pub fn start(told: async_channel::Sender<Heard>) -> Self {
        let (asks, asked) = pipewire::channel::channel();
        let thread = thread::Builder::new()
            .name("call sound".to_owned())
            .spawn(move || {
                if let Err(error) = run(&told, asked) {
                    tracing::warn!("cannot follow the call's sound: {error}");
                    let _ = told.try_send(Heard::Lost(error.to_string()));
                }
            })
            .inspect_err(|error| tracing::warn!("cannot follow the call's sound: {error}"))
            .ok();
        Self { asks, thread }
    }

    pub fn ask(&self, asked: Asked) {
        let _ = self.asks.send(Some(asked));
    }
}

impl Drop for Sound {
    /// Unmutes the microphone, which the call's end would otherwise leave
    /// muted for what uses it next, and ends the thread.
    fn drop(&mut self) {
        let _ = self.asks.send(Some(Asked::Muted(false)));
        let _ = self.asks.send(None);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    told: &async_channel::Sender<Heard>,
    asked: pipewire::channel::Receiver<Option<Asked>>,
) -> Result<(), pipewire::Error> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let sound = Rc::new(RefCell::new(Calls {
        told: told.clone(),
        cards: HashMap::new(),
        speaker: false,
        muted: false,
        asked_card: None,
        heard: None,
    }));
    let _registry = {
        let (added, removed) = (Rc::downgrade(&sound), Rc::downgrade(&sound));
        let bound = registry.clone();
        registry
            .add_listener_local()
            .global(move |global| {
                if let Some(sound) = added.upgrade() {
                    adopt(&sound, &bound, global);
                }
            })
            .global_remove(move |id| {
                if let Some(sound) = removed.upgrade() {
                    sound.borrow_mut().forget(id);
                }
            })
            .register()
    };
    let quitting = main_loop.clone();
    let asking = Rc::downgrade(&sound);
    // The last unmute is sent before the core goes, so that it reaches the
    // card: the sync's answer ends the loop.
    let syncing = core.clone();
    let pending = Rc::new(RefCell::new(None));
    let waited = Rc::clone(&pending);
    let _done = core
        .add_listener_local()
        .done(move |_, seq| {
            if *waited.borrow() == Some(seq) {
                quitting.quit();
            }
        })
        .register();
    let _asked = asked.attach(main_loop.loop_(), move |asked| match asked {
        None => {
            if let Ok(seq) = syncing.sync(0) {
                pending.replace(Some(seq));
            }
        }
        Some(asked) => {
            if let Some(sound) = asking.upgrade() {
                sound.borrow_mut().ask(&asked);
            }
        }
    });
    main_loop.run();
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
struct Profile {
    index: i32,
    name: String,
    priority: i32,
    available: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Route {
    name: String,
    output: bool,
    kind: Option<String>,
    profiles: Vec<i32>,
}

impl Route {
    fn named_speaker(&self) -> bool {
        let device = self.name.strip_prefix("[Out] ").unwrap_or(&self.name);
        matches!(device, "Speakerphone" | "Speaker") || self.kind.as_deref() == Some("speaker")
    }

    fn held_or_worn(&self) -> bool {
        self.kind
            .as_deref()
            .is_some_and(|kind| NOT_SPEAKERS.contains(&kind))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InUse {
    index: i32,
    device: i32,
    output: bool,
    muted: bool,
}

fn call_profiles(profiles: &[Profile], routes: &[Route]) -> Option<(i32, i32)> {
    let calls = || {
        profiles
            .iter()
            .filter(|profile| profile.available && profile.name.starts_with(CALL_PROFILE))
    };
    let outputs = |profile: &Profile| -> Vec<&Route> {
        routes
            .iter()
            .filter(|route| route.output && route.profiles.contains(&profile.index))
            .collect()
    };
    let first = |found: &mut dyn Iterator<Item = &Profile>| {
        found
            .max_by_key(|profile| profile.priority)
            .map(|profile| profile.index)
    };
    let speaker = first(
        &mut calls().filter(|profile| outputs(profile).iter().any(|route| route.named_speaker())),
    )
    .or_else(|| {
        first(&mut calls().filter(|profile| {
            let outputs = outputs(profile);
            !outputs.is_empty() && !outputs.iter().any(|route| route.held_or_worn())
        }))
    })?;
    let other = first(&mut calls().filter(|profile| profile.index != speaker))?;
    Some((speaker, other))
}

struct Card {
    proxy: Device,
    _listener: DeviceListener,
    profiles: Vec<Profile>,
    routes: Vec<(i32, Route)>,
    current: Option<i32>,
    in_use: Vec<InUse>,
    serials: [Option<bool>; 4],
}

impl Card {
    fn in_call(&self) -> bool {
        self.current.is_some_and(|current| {
            self.profiles.iter().any(|profile| {
                profile.index == current
                    && profile.available
                    && profile.name.starts_with(CALL_PROFILE)
            })
        })
    }

    fn speaker_profiles(&self) -> Option<(i32, i32)> {
        if !self.in_call() {
            return None;
        }
        let routes: Vec<Route> = self.routes.iter().map(|(_, route)| route.clone()).collect();
        call_profiles(&self.profiles, &routes)
    }

    fn input(&self) -> Option<InUse> {
        self.in_use.iter().copied().find(|route| !route.output)
    }

    fn choose(&self, index: i32) {
        let profile = Object {
            type_: spa::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::SPA_PARAM_Profile,
            properties: vec![
                property(spa::SPA_PARAM_PROFILE_index, Value::Int(index)),
                // The call's choice, not the card's to keep.
                property(spa::SPA_PARAM_PROFILE_save, Value::Bool(false)),
            ],
        };
        self.set(ParamType::Profile, &profile);
    }

    fn mute(&self, route: InUse, muted: bool) {
        self.set(ParamType::Route, &muting(route, muted));
    }

    fn set(&self, kind: ParamType, object: &Object) {
        if let Some(pod) = serialized(&Value::Object(object.clone()))
            && let Some(pod) = Pod::from_bytes(&pod)
        {
            self.proxy.set_param(kind, 0, pod);
        }
    }
}

fn muting(route: InUse, muted: bool) -> Object {
    Object {
        type_: spa::SPA_TYPE_OBJECT_ParamRoute,
        id: spa::SPA_PARAM_Route,
        properties: vec![
            property(spa::SPA_PARAM_ROUTE_index, Value::Int(route.index)),
            property(spa::SPA_PARAM_ROUTE_device, Value::Int(route.device)),
            property(
                spa::SPA_PARAM_ROUTE_props,
                Value::Object(Object {
                    type_: spa::SPA_TYPE_OBJECT_Props,
                    id: spa::SPA_PARAM_Route,
                    properties: vec![property(spa::SPA_PROP_mute, Value::Bool(muted))],
                }),
            ),
            property(spa::SPA_PARAM_ROUTE_save, Value::Bool(false)),
        ],
    }
}

struct Calls {
    told: async_channel::Sender<Heard>,
    cards: HashMap<u32, Card>,
    speaker: bool,
    muted: bool,
    asked_card: Option<(u32, i32, Instant)>,
    heard: Option<Heard>,
}

impl Calls {
    fn ask(&mut self, asked: &Asked) {
        match *asked {
            Asked::Speaker(on) => {
                self.speaker = on;
                self.asked_card = None;
            }
            Asked::Muted(muted) => self.muted = muted,
        }
        self.settle();
    }

    fn settle(&mut self) {
        let mut heard = Now::default();
        let now = Instant::now();
        let mut asked = None;
        for (&id, card) in &self.cards {
            if !card.in_call() {
                continue;
            }
            if let Some(input) = card.input() {
                (heard.can_mute, heard.muted) = (true, input.muted);
                if input.muted != self.muted {
                    card.mute(input, self.muted);
                }
            }
            let Some((on_speaker, other)) = card.speaker_profiles() else {
                continue;
            };
            let on = card.current == Some(on_speaker);
            (heard.can_speak, heard.speaker) = (true, on);
            let wanted = match (self.speaker, on) {
                (true, false) => on_speaker,
                (false, true) => other,
                _ => continue,
            };
            let just_asked = self.asked_card.is_some_and(|(card, index, at)| {
                card == id && index == wanted && now.duration_since(at) < ASK_AGAIN
            });
            if !just_asked {
                card.choose(wanted);
                asked = Some((id, wanted, now));
            }
        }
        if asked.is_some() {
            self.asked_card = asked;
        }
        let heard = Heard::Now(heard);
        if self.heard.as_ref() != Some(&heard) {
            self.heard = Some(heard.clone());
            let _ = self.told.try_send(heard);
        }
    }

    fn forget(&mut self, id: u32) {
        if self.cards.remove(&id).is_some() {
            self.settle();
        }
    }
}

fn adopt(sound: &Rc<RefCell<Calls>>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
    let class = global.props.and_then(|props| props.get("media.class"));
    if global.type_ != ObjectType::Device || class != Some("Audio/Device") {
        return;
    }
    let Ok(proxy) = registry.bind::<Device, _>(global) else {
        return;
    };
    let listener = follow_card(&proxy, global.id, Rc::downgrade(sound));
    sound.borrow_mut().cards.insert(
        global.id,
        Card {
            proxy,
            _listener: listener,
            profiles: Vec::new(),
            routes: Vec::new(),
            current: None,
            in_use: Vec::new(),
            serials: [None; 4],
        },
    );
}

fn follow_card(proxy: &Device, id: u32, sound: Weak<RefCell<Calls>>) -> DeviceListener {
    let informed = sound.clone();
    proxy
        .add_listener_local()
        .info(move |info| {
            if !info.change_mask().contains(DeviceChangeMask::PARAMS) {
                return;
            }
            let Some(sound) = informed.upgrade() else {
                return;
            };
            let mut sound = sound.borrow_mut();
            let Some(card) = sound.cards.get_mut(&id) else {
                return;
            };
            for (at, kind) in FOLLOWED.into_iter().enumerate() {
                let Some(param) = info.params().iter().find(|param| {
                    param.id() == kind && param.flags().contains(ParamInfoFlags::READ)
                }) else {
                    continue;
                };
                // Read again only what changed, so that a route's volume
                // changing does not have the card's profiles listed anew.
                let serial = param.flags().contains(ParamInfoFlags::SERIAL);
                if card.serials[at] == Some(serial) {
                    continue;
                }
                card.serials[at] = Some(serial);
                match kind {
                    ParamType::EnumProfile => card.profiles.clear(),
                    ParamType::EnumRoute => card.routes.clear(),
                    ParamType::Route => card.in_use.clear(),
                    _ => {}
                }
                card.proxy.enum_params(0, Some(kind), 0, u32::MAX);
            }
        })
        .param(move |_seq, kind, _index, _next, pod| {
            let Some(object) = object_of(pod) else {
                return;
            };
            let Some(sound) = sound.upgrade() else {
                return;
            };
            let mut sound = sound.borrow_mut();
            let Some(card) = sound.cards.get_mut(&id) else {
                return;
            };
            match kind {
                ParamType::EnumProfile => {
                    if let Some(profile) = profile_of(&object) {
                        card.profiles.retain(|kept| kept.index != profile.index);
                        card.profiles.push(profile);
                    }
                }
                ParamType::EnumRoute => {
                    if let Some((index, route)) = route_of(&object) {
                        card.routes.retain(|(kept, _)| *kept != index);
                        card.routes.push((index, route));
                    }
                }
                ParamType::Profile => card.current = current_profile(&object),
                ParamType::Route => {
                    if let Some(route) = in_use_of(&object) {
                        card.in_use.retain(|kept| kept.device != route.device);
                        card.in_use.push(route);
                    }
                }
                _ => return,
            }
            sound.settle();
        })
        .register()
}

fn profile_of(object: &Object) -> Option<Profile> {
    let (mut index, mut name, mut priority, mut available) = (None, None, 0, true);
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa::SPA_PARAM_PROFILE_index, Value::Int(value)) => index = Some(*value),
            (spa::SPA_PARAM_PROFILE_name, Value::String(value)) => name = Some(value.clone()),
            (spa::SPA_PARAM_PROFILE_priority, Value::Int(value)) => priority = *value,
            (spa::SPA_PARAM_PROFILE_available, Value::Id(value)) => {
                available = value.0 != spa::SPA_PARAM_AVAILABILITY_no;
            }
            _ => {}
        }
    }
    Some(Profile {
        index: index?,
        name: name?,
        priority,
        available,
    })
}

fn current_profile(object: &Object) -> Option<i32> {
    object
        .properties
        .iter()
        .find_map(|property| match (property.key, &property.value) {
            (spa::SPA_PARAM_PROFILE_index, Value::Int(value)) => Some(*value),
            _ => None,
        })
}

fn route_of(object: &Object) -> Option<(i32, Route)> {
    let (mut index, mut name, mut output, mut kind, mut profiles) =
        (None, None, false, None, Vec::new());
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa::SPA_PARAM_ROUTE_index, Value::Int(value)) => index = Some(*value),
            (spa::SPA_PARAM_ROUTE_name, Value::String(value)) => name = Some(value.clone()),
            (spa::SPA_PARAM_ROUTE_direction, Value::Id(value)) => {
                output = value.0 == spa::SPA_DIRECTION_OUTPUT;
            }
            (spa::SPA_PARAM_ROUTE_info, Value::Struct(info)) => kind = port_type(info),
            (spa::SPA_PARAM_ROUTE_profiles, Value::ValueArray(ValueArray::Int(listed))) => {
                profiles.clone_from(listed);
            }
            _ => {}
        }
    }
    Some((
        index?,
        Route {
            name: name?,
            output,
            kind,
            profiles,
        },
    ))
}

fn in_use_of(object: &Object) -> Option<InUse> {
    let (mut index, mut device, mut output, mut muted) = (None, None, false, false);
    for property in &object.properties {
        match (property.key, &property.value) {
            (spa::SPA_PARAM_ROUTE_index, Value::Int(value)) => index = Some(*value),
            (spa::SPA_PARAM_ROUTE_device, Value::Int(value)) => device = Some(*value),
            (spa::SPA_PARAM_ROUTE_direction, Value::Id(value)) => {
                output = value.0 == spa::SPA_DIRECTION_OUTPUT;
            }
            (spa::SPA_PARAM_ROUTE_props, Value::Object(props)) => {
                muted = props.properties.iter().any(|property| {
                    property.key == spa::SPA_PROP_mute && property.value == Value::Bool(true)
                });
            }
            _ => {}
        }
    }
    Some(InUse {
        index: index?,
        device: device?,
        output,
        muted,
    })
}

fn port_type(info: &[Value]) -> Option<String> {
    info.iter()
        .skip(1)
        .collect::<Vec<_>>()
        .chunks(2)
        .find_map(|pair| match pair {
            [Value::String(key), Value::String(value)] if key == "port.type" => Some(value.clone()),
            _ => None,
        })
}

fn property(key: u32, value: Value) -> Property {
    Property {
        key,
        flags: PropertyFlags::empty(),
        value,
    }
}

fn serialized(value: &Value) -> Option<Vec<u8>> {
    PodSerializer::serialize(Cursor::new(Vec::new()), value)
        .map(|(bytes, _)| bytes.into_inner())
        .ok()
}

fn object_of(pod: Option<&Pod>) -> Option<Object> {
    match PodDeserializer::deserialize_any_from(pod?.as_bytes()) {
        Ok((_, Value::Object(object))) => Some(object),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(index: i32, name: &str, priority: i32) -> Profile {
        Profile {
            index,
            name: name.to_owned(),
            priority,
            available: true,
        }
    }

    fn output(name: &str, kind: &str, profiles: &[i32]) -> Route {
        Route {
            name: name.to_owned(),
            output: true,
            kind: Some(kind.to_owned()),
            profiles: profiles.to_vec(),
        }
    }

    fn phone() -> (Vec<Profile>, Vec<Route>) {
        (
            vec![
                profile(1, "HiFi", 8200),
                profile(2, "Voice Call (Call, Earpiece, Mic)", 4250),
                profile(3, "Voice Call (Call, Mic, Speakerphone)", 4200),
            ],
            vec![
                output("[Out] Speakerphone", "unknown", &[3]),
                output("[Out] Earpiece", "earpiece", &[2]),
                output("[Out] Speaker", "speaker", &[1]),
                Route {
                    name: "[In] Mic".to_owned(),
                    output: false,
                    kind: Some("mic".to_owned()),
                    profiles: vec![1, 2, 3],
                },
            ],
        )
    }

    #[test]
    fn the_speaker_is_the_call_profile_with_a_speaker_output() {
        let (profiles, routes) = phone();
        assert_eq!(call_profiles(&profiles, &routes), Some((3, 2)));
    }

    #[test]
    fn a_call_profile_for_a_headset_is_not_taken_for_the_speaker() {
        let (mut profiles, mut routes) = phone();
        profiles.push(profile(4, "Voice Call (Call, Headset)", 4300));
        routes.push(output("[Out] Headset", "headset", &[4]));
        assert_eq!(call_profiles(&profiles, &routes), Some((3, 4)));
        // Named by nothing, the speaker is the output not held or worn.
        for route in &mut routes {
            if route.name == "[Out] Speakerphone" {
                route.name = "[Out] Loud".to_owned();
            }
        }
        assert_eq!(call_profiles(&profiles, &routes), Some((3, 4)));
    }

    #[test]
    fn a_card_with_one_call_profile_has_no_speaker_to_go_to() {
        let (profiles, routes) = phone();
        assert_eq!(call_profiles(&profiles[..2], &routes), None);
    }

    #[test]
    fn a_routes_port_type_is_read_from_its_info() {
        let info = [
            Value::Int(2),
            Value::String("port.type".to_owned()),
            Value::String("earpiece".to_owned()),
            Value::String("device.icon_name".to_owned()),
            Value::String("audio-speakers".to_owned()),
        ];
        assert_eq!(port_type(&info).as_deref(), Some("earpiece"));
    }

    #[test]
    fn muting_a_route_is_read_back_as_the_route_muted() {
        let route = InUse {
            index: 4,
            device: 1,
            output: false,
            muted: false,
        };
        let mut muted = muting(route, true);
        muted.properties.push(property(
            spa::SPA_PARAM_ROUTE_direction,
            Value::Id(pipewire::spa::utils::Id(spa::SPA_DIRECTION_INPUT)),
        ));
        let bytes = serialized(&Value::Object(muted)).unwrap();
        let read = object_of(Pod::from_bytes(&bytes)).unwrap();
        assert_eq!(
            in_use_of(&read),
            Some(InUse {
                muted: true,
                ..route
            })
        );
        let unmuted = muting(route, false);
        assert_eq!(in_use_of(&unmuted).map(|route| route.muted), Some(false));
    }
}
