//! PipeWire's sound outputs, their volumes and the defaults WirePlumber
//! chose, followed as they change and set as asked; whether apps are
//! playing or recording sound, filming or sharing the screen.
//!
//! Volumes are read and set the way WirePlumber's mixer does: on the route
//! of the device behind a node when it has one, so that it is saved with
//! the device, otherwise on the node itself, and on a cubic scale, so that
//! the middle of a slider sounds half as loud.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use meridian_pipewire::{Profile, object_of, property, readable, with_pod};
use pipewire::{
    client::{Client, ClientChangeMask, ClientListener},
    context::ContextRc,
    core::{CoreRc, PW_ID_CORE},
    device::{Device, DeviceChangeMask, DeviceListener},
    metadata::{Metadata, MetadataListener},
    node::{Node, NodeChangeMask, NodeListener},
    properties::PropertiesBox,
    registry::{GlobalObject, RegistryRc},
    spa::{
        param::ParamType,
        pod::{Object, Value, ValueArray},
        sys as spa,
        utils::dict::DictRef,
    },
    stream::{StreamRc, StreamWeak},
    types::ObjectType,
};
use rustix::io::Errno;

const SINK: &str = "Audio/Sink";
const SOURCE: &str = "Audio/Source";
const DUPLEX: &str = "Audio/Duplex";
const DEFAULT_SINK: &str = "default.audio.sink";
const DEFAULT_SOURCE: &str = "default.audio.source";
const CONFIGURED_SINK: &str = "default.configured.audio.sink";
const CONFIGURED_SOURCE: &str = "default.configured.audio.source";
const TARGET: &str = "target.object";
const PLAYING: &str = "Stream/Output/Audio";
const RECORDING: &str = "Stream/Input/Audio";
const VIDEO_SOURCE: &str = "Video/Source";
const SCREENCAST: &str = "meridian-screencast";
const UNKNOWN_APP: &str = "Unknown";

/// A sound output or input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub name: String,
    pub description: String,
}

/// An app playing or recording sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    /// Its node's.
    pub id: u32,
    pub app: String,
    /// An icon name, or none.
    pub icon: String,
    /// What its desktop entry may be named by: the sandbox's app id, the
    /// one it gives itself, or its program's name; or none.
    pub app_id: String,
    /// On the cubic scale.
    pub volume: f64,
    pub muted: bool,
    /// The output or input it was sent to, by name, or none to follow the
    /// default one.
    pub target: String,
}

/// What the top bar and Settings show of the sound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sound {
    /// By description.
    pub outputs: Vec<Output>,
    pub default_output: Option<String>,
    /// Of the default output, on the cubic scale.
    pub volume: f64,
    pub muted: bool,
    /// Of the default output, when it has a left and a right.
    pub balance: Option<f64>,
    /// The speakers of the default output, by [`POSITIONS`] name.
    pub channels: Vec<String>,
    /// By description.
    pub inputs: Vec<Output>,
    pub default_input: Option<String>,
    /// Of the default input, on the cubic scale.
    pub input_volume: f64,
    /// Whether the default input is muted, when there is one.
    pub input_muted: Option<bool>,
    /// Playing, by app.
    pub streams: Vec<Stream>,
    /// Recording what an input hears, by app.
    pub recording_streams: Vec<Stream>,
    /// Of the device behind the default output and the one behind the
    /// default input.
    pub output_profiles: Profiles,
    pub input_profiles: Profiles,
}

/// The profiles a device can be put in, by priority, and the one it is in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profiles {
    /// By index and description.
    pub choices: Vec<(i32, String)>,
    pub current: Option<i32>,
}

/// What the top bar shows of apps watching and listening.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Watched {
    /// The apps recording sound, by name.
    pub recording: Vec<String>,
    pub filming: bool,
    pub sharing_screen: bool,
}

/// The PipeWire connection. Dropping it disconnects.
pub struct Mixer {
    graph: Rc<RefCell<Graph>>,
    core: Core,
    _registry: RegistryRc,
    _listeners: (pipewire::core::Listener, pipewire::registry::Listener),
}

impl Mixer {
    /// Connects, calling `changed` whenever what [`Mixer::sound`] tells
    /// may have changed, and `lost` once PipeWire goes away. Both are
    /// called from an idle source, never from within the mixer's own calls.
    pub fn connect(
        context: &ContextRc,
        changed: impl Fn() + 'static,
        lost: impl Fn() + 'static,
    ) -> Result<Self, pipewire::Error> {
        let core = Core {
            core: context.connect_rc(None)?,
            made: Rc::default(),
        };
        let registry = core.core.get_registry_rc()?;
        let graph = Rc::new(RefCell::new(Graph {
            changed: Notice::new(changed),
            made: Rc::clone(&core.made),
            ..Graph::default()
        }));
        let lost = Notice::new(lost);
        let core_listener = core
            .core
            .add_listener_local()
            .error(move |id, _seq, res, message| {
                if id == PW_ID_CORE && res == -Errno::PIPE.raw_os_error() {
                    tracing::warn!("PipeWire went away: {message}");
                    lost.post();
                }
            })
            .register();
        let registry_listener = {
            let weak = Rc::downgrade(&graph);
            let bound = registry.clone();
            let removed = Rc::downgrade(&graph);
            registry
                .add_listener_local()
                .global(move |global| {
                    if let Some(graph) = weak.upgrade() {
                        adopt(&graph, &bound, global);
                    }
                })
                .global_remove(move |id| {
                    if let Some(graph) = removed.upgrade() {
                        graph.borrow_mut().forget(id);
                    }
                })
                .register()
        };
        Ok(Self {
            graph,
            core,
            _registry: registry,
            _listeners: (core_listener, registry_listener),
        })
    }

    pub fn sound(&self) -> Sound {
        self.graph.borrow().sound()
    }

    pub fn watched(&self) -> Watched {
        self.graph.borrow().watched()
    }

    /// The connection, for streams of the daemon's own.
    pub fn core(&self) -> &Core {
        &self.core
    }

    /// Whether an app is playing sound, the desktop's own sounds aside.
    pub fn playing(&self) -> bool {
        let graph = self.graph.borrow();
        graph.nodes.iter().any(|(&id, node)| {
            node.running
                && node.facts.media_class == PLAYING
                && !graph.own(id)
                && node.facts.link_group.is_none()
        })
    }

    /// Sets the default output's volume and whether it is muted.
    pub fn set_volume(&self, volume: f64, muted: bool) {
        let graph = self.graph.borrow();
        if let Some(id) = graph.default_node(SINK) {
            graph.set_volume(id, Some(volume), muted);
        }
    }

    /// Mutes the default output or lets it be heard, its volume left as it
    /// is by then.
    pub fn set_muted(&self, muted: bool) {
        let graph = self.graph.borrow();
        if let Some(id) = graph.default_node(SINK) {
            graph.set_volume(id, None, muted);
        }
    }

    pub fn set_balance(&self, balance: f64) {
        let graph = self.graph.borrow();
        if let Some(id) = graph.default_node(SINK) {
            graph.set_balance(id, balance);
        }
    }

    /// Puts the device behind the default output in the profile `index`.
    pub fn set_output_profile(&self, index: i32) {
        self.graph.borrow().set_profile(SINK, index);
    }

    pub fn set_input_profile(&self, index: i32) {
        self.graph.borrow().set_profile(SOURCE, index);
    }

    pub fn set_input_muted(&self, muted: bool) {
        let graph = self.graph.borrow();
        if let Some(id) = graph.default_node(SOURCE) {
            graph.set_volume(id, None, muted);
        }
    }

    /// Sets the default input's volume and whether it is muted.
    pub fn set_input_volume(&self, volume: f64, muted: bool) {
        let graph = self.graph.borrow();
        if let Some(id) = graph.default_node(SOURCE) {
            graph.set_volume(id, Some(volume), muted);
        }
    }

    /// Sets the volume of the stream with the node `id`, and whether it is
    /// muted, leaving the volume be for none.
    pub fn set_stream_volume(&self, id: u32, volume: Option<f64>, muted: bool) {
        let graph = self.graph.borrow();
        if graph.stream_class(id).is_some() {
            graph.set_volume(id, volume, muted);
        }
    }

    /// Sends the stream with the node `id` to the output or input named
    /// `name`, or back to following the default one for none. WirePlumber
    /// keeps the choice for the app, as other mixers' choices.
    pub fn set_stream_target(&self, id: u32, name: &str) {
        let graph = self.graph.borrow();
        let Some((metadata, _)) = &graph.metadata else {
            return;
        };
        let Some(class) = graph.stream_class(id) else {
            return;
        };
        if name.is_empty() {
            metadata.set_property(id, TARGET, None, None);
            return;
        }
        let endpoint = if class == PLAYING { SINK } else { SOURCE };
        if let Some(serial) = graph
            .named(name, endpoint)
            .and_then(|target| graph.nodes[&target].facts.serial.as_deref())
        {
            metadata.set_property(id, TARGET, Some("Spa:Id"), Some(serial));
        }
    }

    pub fn set_default_output(&self, name: &str) {
        self.set_default(CONFIGURED_SINK, name);
    }

    pub fn set_default_input(&self, name: &str) {
        self.set_default(CONFIGURED_SOURCE, name);
    }

    fn set_default(&self, key: &str, name: &str) {
        if let Some((metadata, _)) = &self.graph.borrow().metadata {
            let value = serde_json::json!({ "name": name }).to_string();
            metadata.set_property(0, key, Some("Spa:String:JSON"), Some(&value));
        }
    }
}

/// The PipeWire connection, for streams of the daemon's own.
#[derive(Clone)]
pub struct Core {
    core: CoreRc,
    made: Rc<RefCell<Vec<StreamWeak>>>,
}

impl Core {
    /// A stream of the daemon's own, never one of an app's.
    pub fn stream(
        &self,
        name: &str,
        properties: PropertiesBox,
    ) -> Result<StreamRc, pipewire::Error> {
        let stream = StreamRc::new(self.core.clone(), name, properties)?;
        let mut made = self.made.borrow_mut();
        made.retain(|made| made.upgrade().is_some());
        made.push(stream.downgrade());
        Ok(stream)
    }
}

struct Notice {
    callback: Rc<dyn Fn()>,
    posted: Rc<Cell<bool>>,
}

impl Notice {
    fn new(callback: impl Fn() + 'static) -> Self {
        Self {
            callback: Rc::new(callback),
            posted: Rc::default(),
        }
    }

    fn post(&self) {
        if self.posted.replace(true) {
            return;
        }
        let callback = Rc::clone(&self.callback);
        let posted = Rc::clone(&self.posted);
        meridian_loop::idle(move || {
            posted.set(false);
            callback();
        });
    }
}

impl Default for Notice {
    fn default() -> Self {
        Self::new(|| {})
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Volume {
    muted: bool,
    channels: Vec<f32>,
    positions: Vec<u32>,
}

impl Volume {
    fn from_props(object: &Object) -> Option<Self> {
        let mut muted = None;
        let mut channels = None;
        let mut positions = Vec::new();
        for property in &object.properties {
            match (property.key, &property.value) {
                (spa::SPA_PROP_mute, Value::Bool(value)) => muted = Some(*value),
                (spa::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(values))) => {
                    channels = Some(values.clone());
                }
                (spa::SPA_PROP_channelMap, Value::ValueArray(ValueArray::Id(ids))) => {
                    positions = ids.iter().map(|id| id.0).collect();
                }
                _ => {}
            }
        }
        Some(Self {
            muted: muted?,
            channels: channels?,
            positions,
        })
    }

    fn levels(&self) -> impl Iterator<Item = f64> + '_ {
        self.channels
            .iter()
            .map(|&linear| f64::from(linear.max(0.0)).cbrt())
    }

    fn level(&self) -> f64 {
        self.levels().fold(0.0, f64::max)
    }

    fn side_level(&self, side: Side) -> Option<f64> {
        self.levels()
            .zip(&self.positions)
            .filter(|&(_, &position)| Side::of(position) == Some(side))
            .map(|(level, _)| level)
            .reduce(f64::max)
    }

    fn balance(&self) -> Option<f64> {
        let left = self.side_level(Side::Left)?;
        let right = self.side_level(Side::Right)?;
        Some(if left.max(right) <= 0.0 {
            0.0
        } else if left >= right {
            right / left - 1.0
        } else {
            1.0 - left / right
        })
    }

    fn at_level(&self, level: f64) -> Vec<f32> {
        let loudest = self.level();
        self.levels()
            .map(|channel| {
                let scaled = if loudest > 0.0 {
                    channel / loudest * level
                } else {
                    level
                };
                scaled.max(0.0).powi(3) as f32
            })
            .collect()
    }

    fn balanced(&self, balance: f64) -> Vec<f32> {
        let balance = balance.clamp(-1.0, 1.0);
        let loudest = self.level();
        let wanted = |side| match side {
            Side::Left => loudest * (1.0 - balance.max(0.0)),
            Side::Right => loudest * (1.0 + balance.min(0.0)),
        };
        let mut levels: Vec<f64> = self.levels().collect();
        for side in [Side::Left, Side::Right] {
            let had = self.side_level(side).unwrap_or_default();
            for (level, &position) in levels.iter_mut().zip(&self.positions) {
                if Side::of(position) == Some(side) {
                    *level = if had > 0.0 {
                        *level / had * wanted(side)
                    } else {
                        wanted(side)
                    };
                }
            }
        }
        levels
            .into_iter()
            .map(|level| level.max(0.0).powi(3) as f32)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

impl Side {
    fn of(position: u32) -> Option<Self> {
        match position {
            spa::SPA_AUDIO_CHANNEL_FL
            | spa::SPA_AUDIO_CHANNEL_RL
            | spa::SPA_AUDIO_CHANNEL_SL
            | spa::SPA_AUDIO_CHANNEL_FLC
            | spa::SPA_AUDIO_CHANNEL_RLC
            | spa::SPA_AUDIO_CHANNEL_FLW
            | spa::SPA_AUDIO_CHANNEL_TFL
            | spa::SPA_AUDIO_CHANNEL_TRL => Some(Self::Left),
            spa::SPA_AUDIO_CHANNEL_FR
            | spa::SPA_AUDIO_CHANNEL_RR
            | spa::SPA_AUDIO_CHANNEL_SR
            | spa::SPA_AUDIO_CHANNEL_FRC
            | spa::SPA_AUDIO_CHANNEL_RRC
            | spa::SPA_AUDIO_CHANNEL_FRW
            | spa::SPA_AUDIO_CHANNEL_TFR
            | spa::SPA_AUDIO_CHANNEL_TRR => Some(Self::Right),
            _ => None,
        }
    }
}

/// The speakers a channel can be named after, as PipeWire names them.
pub const POSITIONS: [(&str, u32); 9] = [
    ("FL", spa::SPA_AUDIO_CHANNEL_FL),
    ("FR", spa::SPA_AUDIO_CHANNEL_FR),
    ("FC", spa::SPA_AUDIO_CHANNEL_FC),
    ("LFE", spa::SPA_AUDIO_CHANNEL_LFE),
    ("RL", spa::SPA_AUDIO_CHANNEL_RL),
    ("RR", spa::SPA_AUDIO_CHANNEL_RR),
    ("RC", spa::SPA_AUDIO_CHANNEL_RC),
    ("SL", spa::SPA_AUDIO_CHANNEL_SL),
    ("SR", spa::SPA_AUDIO_CHANNEL_SR),
];

#[derive(Debug)]
struct Route {
    index: i32,
    device: i32,
    volume: Volume,
}

impl Route {
    fn from_param(object: &Object) -> Option<Self> {
        let mut index = None;
        let mut device = None;
        let mut volume = None;
        for property in &object.properties {
            match (property.key, &property.value) {
                (spa::SPA_PARAM_ROUTE_index, Value::Int(value)) => index = Some(*value),
                (spa::SPA_PARAM_ROUTE_device, Value::Int(value)) => device = Some(*value),
                (spa::SPA_PARAM_ROUTE_props, Value::Object(props)) => {
                    volume = Volume::from_props(props);
                }
                _ => {}
            }
        }
        Some(Self {
            index: index?,
            device: device?,
            volume: volume?,
        })
    }
}

#[derive(Debug, Default)]
struct NodeFacts {
    name: Option<String>,
    serial: Option<String>,
    description: Option<String>,
    media_class: String,
    device: Option<u32>,
    profile_device: Option<i32>,
    app: Option<String>,
    app_icon: Option<String>,
    app_id: Option<String>,
    client: Option<u32>,
    device_api: Option<String>,
    link_group: Option<String>,
}

struct NodeEntry {
    proxy: Node,
    _listener: NodeListener,
    facts: NodeFacts,
    volume: Option<Volume>,
    running: bool,
}

struct ClientEntry {
    _proxy: Client,
    _listener: ClientListener,
    app_id: Option<String>,
    sandboxed: Option<String>,
}

#[derive(Default)]
struct DeviceParams {
    routes: Vec<Route>,
    route_seq: Option<i32>,
    profiles: Vec<Profile>,
    profile_seq: Option<i32>,
    profile: Option<i32>,
    next_seq: i32,
}

impl DeviceParams {
    fn next_seq(&mut self) -> i32 {
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.next_seq == 0 {
            self.next_seq = 1;
        }
        self.next_seq
    }

    fn prepare_enum(&mut self, kind: ParamType) -> (i32, bool) {
        let seq = self.next_seq();
        let cleared = match kind {
            ParamType::Route => {
                let had = !self.routes.is_empty();
                self.routes.clear();
                self.route_seq = None;
                had
            }
            ParamType::EnumProfile => {
                let had = !self.profiles.is_empty();
                self.profiles.clear();
                self.profile_seq = None;
                had
            }
            _ => false,
        };
        (seq, cleared)
    }

    fn apply_route(&mut self, seq: i32, route: Route) {
        if self.route_seq != Some(seq) {
            self.routes.clear();
            self.route_seq = Some(seq);
        }
        self.routes.retain(|kept| kept.device != route.device);
        self.routes.push(route);
    }

    fn apply_profile_choice(&mut self, seq: i32, profile: Profile) {
        if self.profile_seq != Some(seq) {
            self.profiles.clear();
            self.profile_seq = Some(seq);
        }
        self.profiles.retain(|kept| kept.index != profile.index);
        self.profiles.push(profile);
    }
}

struct DeviceEntry {
    proxy: Device,
    _listener: DeviceListener,
    params: DeviceParams,
}

impl DeviceEntry {
    fn profiles(&self) -> Profiles {
        offered(&self.params.profiles, self.params.profile)
    }
}

fn offered(profiles: &[Profile], current: Option<i32>) -> Profiles {
    let mut choices: Vec<&Profile> = profiles
        .iter()
        .filter(|profile| {
            current == Some(profile.index) || (profile.available && profile.name != "off")
        })
        .collect();
    choices.sort_by_key(|profile| (std::cmp::Reverse(profile.priority), profile.index));
    Profiles {
        choices: choices
            .into_iter()
            .map(|profile| (profile.index, profile.description.clone()))
            .collect(),
        current,
    }
}

#[derive(Default)]
struct Graph {
    nodes: HashMap<u32, NodeEntry>,
    devices: HashMap<u32, DeviceEntry>,
    clients: HashMap<u32, ClientEntry>,
    links: HashMap<u32, (u32, u32)>,
    made: Rc<RefCell<Vec<StreamWeak>>>,
    metadata: Option<(Metadata, MetadataListener)>,
    metadata_id: Option<u32>,
    default_sink: Option<String>,
    default_source: Option<String>,
    targets: HashMap<u32, String>,
    changed: Notice,
}

enum Target<'a> {
    Node(&'a Node),
    Route(&'a Device, &'a Route),
}

impl Graph {
    fn forget(&mut self, id: u32) {
        let known = self.nodes.remove(&id).is_some()
            || self.devices.remove(&id).is_some()
            || self.clients.remove(&id).is_some()
            || self.links.remove(&id).is_some();
        if self.metadata_id == Some(id) {
            self.metadata = None;
            self.metadata_id = None;
            self.default_sink = None;
            self.default_source = None;
            self.targets.clear();
        } else if !known {
            return;
        }
        self.changed.post();
    }

    fn named(&self, name: &str, class: &str) -> Option<u32> {
        self.nodes
            .iter()
            .find(|(_, node)| {
                node.facts.name.as_deref() == Some(name)
                    && node.facts.media_class.starts_with(class)
            })
            .map(|(&id, _)| id)
    }

    fn default_node(&self, class: &str) -> Option<u32> {
        let name = match class {
            SINK => self.default_sink.as_deref(),
            _ => self.default_source.as_deref(),
        }?;
        self.named(name, class)
    }

    fn volume(&self, id: u32) -> Option<(Target<'_>, Volume)> {
        let node = self.nodes.get(&id)?;
        let route = node.facts.device.zip(node.facts.profile_device).and_then(
            |(device, profile_device)| {
                let device = self.devices.get(&device)?;
                let route = device
                    .params
                    .routes
                    .iter()
                    .find(|route| route.device == profile_device)?;
                Some((Target::Route(&device.proxy, route), route.volume.clone()))
            },
        );
        let (target, mut volume) =
            route.or_else(|| Some((Target::Node(&node.proxy), node.volume.clone()?)))?;
        if volume.positions.is_empty()
            && let Some(own) = &node.volume
        {
            volume.positions.clone_from(&own.positions);
        }
        Some((target, volume))
    }

    fn endpoints(&self, class: &str) -> Vec<Output> {
        let mut endpoints: Vec<Output> = self
            .nodes
            .values()
            .filter(|node| node.facts.media_class.starts_with(class))
            .filter_map(|node| {
                let name = node.facts.name.clone()?;
                let description = node
                    .facts
                    .description
                    .clone()
                    .unwrap_or_else(|| name.clone());
                Some(Output { name, description })
            })
            .collect();
        endpoints.sort_by(|a, b| a.description.cmp(&b.description));
        endpoints
    }

    fn stream_class(&self, id: u32) -> Option<&'static str> {
        let node = self.nodes.get(&id)?;
        if self.own(id) {
            return None;
        }
        if self.hears_input(id) && !self.recorded_further(id) {
            return Some(RECORDING);
        }
        (node.facts.media_class == PLAYING && node.facts.link_group.is_none()).then_some(PLAYING)
    }

    fn own(&self, id: u32) -> bool {
        self.made
            .borrow()
            .iter()
            .filter_map(StreamWeak::upgrade)
            .any(|stream| stream.node_id() == id)
    }

    fn hears_input(&self, id: u32) -> bool {
        self.links.values().any(|&(output, input)| {
            input == id
                && output != id
                && self
                    .nodes
                    .get(&output)
                    .is_some_and(|node| is_audio_input(&node.facts.media_class))
        })
    }

    fn readers(&self, group: &str, id: u32) -> Vec<u32> {
        let source = |node: u32| {
            self.nodes.get(&node).is_some_and(|node| {
                node.facts.link_group.as_deref() == Some(group)
                    && is_audio_input(&node.facts.media_class)
            })
        };
        self.links
            .values()
            .filter(|&&(output, _)| source(output))
            .map(|&(_, reader)| reader)
            .filter(|&reader| reader != id && !self.own(reader))
            .filter(|reader| self.nodes.get(reader).is_some_and(|node| node.running))
            .collect()
    }

    fn recorded_further(&self, id: u32) -> bool {
        let mut seen = vec![id];
        let mut next = vec![id];
        while let Some(node) = next.pop() {
            let Some(group) = self
                .nodes
                .get(&node)
                .and_then(|node| node.facts.link_group.clone())
            else {
                continue;
            };
            for reader in self.readers(&group, node) {
                if seen.contains(&reader) {
                    continue;
                }
                let further = self.nodes[&reader].facts.link_group.as_deref();
                if further.is_none_or(|further| self.readers(further, reader).is_empty()) {
                    return true;
                }
                seen.push(reader);
                next.push(reader);
            }
        }
        false
    }

    fn target_name(&self, value: &str) -> Option<String> {
        self.nodes
            .values()
            .find(|node| {
                node.facts.serial.as_deref() == Some(value)
                    || node.facts.name.as_deref() == Some(value)
            })
            .and_then(|node| node.facts.name.clone())
    }

    fn streams(&self, class: &str) -> Vec<Stream> {
        let mut streams: Vec<Stream> = self
            .nodes
            .iter()
            .filter(|&(&id, _)| self.stream_class(id) == Some(class))
            .filter_map(|(&id, node)| {
                let (_, volume) = self.volume(id)?;
                let client = node
                    .facts
                    .client
                    .and_then(|client| self.clients.get(&client));
                Some(Stream {
                    id,
                    app: node
                        .facts
                        .app
                        .clone()
                        .or_else(|| node.facts.description.clone())
                        .or_else(|| node.facts.name.clone())?,
                    icon: node.facts.app_icon.clone().unwrap_or_default(),
                    app_id: client
                        .and_then(|client| client.sandboxed.clone())
                        .or_else(|| node.facts.app_id.clone())
                        .or_else(|| client?.app_id.clone())
                        .unwrap_or_default(),
                    volume: volume.level(),
                    muted: volume.muted,
                    target: self
                        .targets
                        .get(&id)
                        .and_then(|value| self.target_name(value))
                        .unwrap_or_default(),
                })
            })
            .collect();
        streams.sort_by(|a, b| a.app.cmp(&b.app).then(a.id.cmp(&b.id)));
        streams
    }

    fn default_device(&self, class: &str) -> Option<&DeviceEntry> {
        let node = &self.nodes[&self.default_node(class)?];
        self.devices.get(&node.facts.device?)
    }

    fn set_profile(&self, class: &str, index: i32) {
        let Some(device) = self.default_device(class) else {
            return;
        };
        let profile = Object {
            type_: spa::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::SPA_PARAM_Profile,
            properties: vec![
                property(spa::SPA_PARAM_PROFILE_index, Value::Int(index)),
                property(spa::SPA_PARAM_PROFILE_save, Value::Bool(true)),
            ],
        };
        with_pod(profile, |pod| {
            device.proxy.set_param(ParamType::Profile, 0, pod);
        });
    }

    fn sound(&self) -> Sound {
        let mut sound = Sound {
            outputs: self.endpoints(SINK),
            inputs: self.endpoints(SOURCE),
            streams: self.streams(PLAYING),
            recording_streams: self.streams(RECORDING),
            output_profiles: self
                .default_device(SINK)
                .map(DeviceEntry::profiles)
                .unwrap_or_default(),
            input_profiles: self
                .default_device(SOURCE)
                .map(DeviceEntry::profiles)
                .unwrap_or_default(),
            ..Sound::default()
        };
        if let Some(id) = self.default_node(SINK) {
            sound.default_output.clone_from(&self.nodes[&id].facts.name);
            if let Some((_, volume)) = self.volume(id) {
                sound.volume = volume.level();
                sound.muted = volume.muted;
                sound.balance = volume.balance();
                sound.channels = volume
                    .positions
                    .iter()
                    .filter_map(|&position| {
                        POSITIONS
                            .iter()
                            .find(|(_, known)| *known == position)
                            .map(|(name, _)| (*name).to_owned())
                    })
                    .collect();
            }
        }
        if let Some(id) = self.default_node(SOURCE) {
            sound.default_input.clone_from(&self.nodes[&id].facts.name);
            if let Some((_, volume)) = self.volume(id) {
                sound.input_volume = volume.level();
                sound.input_muted = Some(volume.muted);
            }
        }
        sound
    }

    fn watched(&self) -> Watched {
        let running = || self.nodes.values().filter(|node| node.running);
        let mut recording: Vec<String> = self
            .nodes
            .iter()
            .filter(|&(&id, node)| node.running && self.stream_class(id) == Some(RECORDING))
            .map(|(_, node)| {
                let client = node
                    .facts
                    .client
                    .and_then(|client| self.clients.get(&client));
                recording_label(
                    client.and_then(|client| client.sandboxed.as_deref()),
                    &node.facts,
                    client.and_then(|client| client.app_id.as_deref()),
                )
            })
            .collect();
        recording.sort();
        recording.dedup();
        let video = || running().filter(|node| node.facts.media_class == VIDEO_SOURCE);
        Watched {
            recording,
            filming: video().any(|node| node.facts.device_api.is_some()),
            sharing_screen: video().any(|node| node.facts.name.as_deref() == Some(SCREENCAST)),
        }
    }

    fn set_volume(&self, id: u32, level: Option<f64>, muted: bool) {
        self.set_channels(
            id,
            |volume| level.map(|level| volume.at_level(level)),
            muted,
        );
    }

    fn set_balance(&self, id: u32, balance: f64) {
        let Some((_, volume)) = self.volume(id) else {
            return;
        };
        if volume.balance().is_some() {
            self.set_channels(id, |volume| Some(volume.balanced(balance)), volume.muted);
        }
    }

    fn set_channels(
        &self,
        id: u32,
        channels: impl FnOnce(&Volume) -> Option<Vec<f32>>,
        muted: bool,
    ) {
        let Some((target, volume)) = self.volume(id) else {
            return;
        };
        let mut properties = vec![property(spa::SPA_PROP_mute, Value::Bool(muted))];
        if let Some(channels) = channels(&volume) {
            properties.push(property(
                spa::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(channels)),
            ));
        }
        let props = Object {
            type_: spa::SPA_TYPE_OBJECT_Props,
            id: spa::SPA_PARAM_Props,
            properties,
        };
        match target {
            Target::Node(node) => {
                with_pod(props, |pod| node.set_param(ParamType::Props, 0, pod));
            }
            Target::Route(device, route) => {
                let route = Object {
                    type_: spa::SPA_TYPE_OBJECT_ParamRoute,
                    id: spa::SPA_PARAM_Route,
                    properties: vec![
                        property(spa::SPA_PARAM_ROUTE_index, Value::Int(route.index)),
                        property(spa::SPA_PARAM_ROUTE_device, Value::Int(route.device)),
                        property(spa::SPA_PARAM_ROUTE_props, Value::Object(props)),
                        property(spa::SPA_PARAM_ROUTE_save, Value::Bool(true)),
                    ],
                };
                with_pod(route, |pod| device.set_param(ParamType::Route, 0, pod));
            }
        }
    }
}

fn is_audio_input(media_class: &str) -> bool {
    media_class.starts_with(SOURCE) || media_class.starts_with(DUPLEX)
}

fn recording_label(
    sandboxed: Option<&str>,
    facts: &NodeFacts,
    client_app_id: Option<&str>,
) -> String {
    [
        sandboxed,
        facts.app.as_deref(),
        facts.name.as_deref(),
        facts.description.as_deref(),
        facts.app_id.as_deref(),
        client_app_id,
    ]
    .into_iter()
    .flatten()
    .find(|label| !label.is_empty())
    .unwrap_or(UNKNOWN_APP)
    .to_owned()
}

fn app_id(props: Option<&DictRef>) -> Option<String> {
    [
        "pipewire.access.portal.app_id",
        "application.id",
        "application.process.binary",
    ]
    .into_iter()
    .find_map(|key| prop(props, key))
    .map(str::to_owned)
}

fn prop<'a>(props: Option<&'a DictRef>, key: &str) -> Option<&'a str> {
    props?.get(key)
}

fn adopt(graph: &Rc<RefCell<Graph>>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
    let props = global.props;
    match global.type_ {
        ObjectType::Node => {
            let Ok(proxy) = registry.bind::<Node, _>(global) else {
                return;
            };
            let listener = follow_node(&proxy, global.id, Rc::downgrade(graph));
            graph.borrow_mut().nodes.insert(
                global.id,
                NodeEntry {
                    proxy,
                    _listener: listener,
                    facts: NodeFacts::default(),
                    volume: None,
                    running: false,
                },
            );
        }
        ObjectType::Device if prop(props, "media.class") == Some("Audio/Device") => {
            let Ok(proxy) = registry.bind::<Device, _>(global) else {
                return;
            };
            let listener = follow_device(&proxy, global.id, Rc::downgrade(graph));
            graph.borrow_mut().devices.insert(
                global.id,
                DeviceEntry {
                    proxy,
                    _listener: listener,
                    params: DeviceParams::default(),
                },
            );
        }
        ObjectType::Client => {
            let Ok(proxy) = registry.bind::<Client, _>(global) else {
                return;
            };
            let listener = follow_client(&proxy, global.id, Rc::downgrade(graph));
            graph.borrow_mut().clients.insert(
                global.id,
                ClientEntry {
                    _proxy: proxy,
                    _listener: listener,
                    app_id: None,
                    sandboxed: None,
                },
            );
        }
        ObjectType::Link => {
            let node = |key| prop(props, key).and_then(|id| id.parse().ok());
            if let Some(link) = node("link.output.node").zip(node("link.input.node")) {
                let mut graph = graph.borrow_mut();
                graph.links.insert(global.id, link);
                graph.changed.post();
            }
        }
        ObjectType::Metadata if prop(props, "metadata.name") == Some("default") => {
            let Ok(proxy) = registry.bind::<Metadata, _>(global) else {
                return;
            };
            let listener = follow_defaults(&proxy, Rc::downgrade(graph));
            let mut graph = graph.borrow_mut();
            graph.metadata = Some((proxy, listener));
            graph.metadata_id = Some(global.id);
        }
        _ => {}
    }
}

fn follow_node(proxy: &Node, id: u32, graph: Weak<RefCell<Graph>>) -> NodeListener {
    let params = graph.clone();
    proxy
        .add_listener_local()
        .info(move |info| {
            let Some(graph) = graph.upgrade() else {
                return;
            };
            let mut graph = graph.borrow_mut();
            let Some(node) = graph.nodes.get_mut(&id) else {
                return;
            };
            // Read raw: NodeInfoRef::state panics on an error without a
            // message.
            let running = info.as_raw().state == pipewire::sys::pw_node_state_PW_NODE_STATE_RUNNING;
            if node.running != running {
                node.running = running;
                graph.changed.post();
            }
            if info.change_mask().contains(NodeChangeMask::PARAMS)
                && readable(info.params(), ParamType::Props)
                && let Some(node) = graph.nodes.get(&id)
            {
                node.proxy
                    .enum_params(0, Some(ParamType::Props), 0, u32::MAX);
            }
            // Other changes come without the properties.
            if !info.change_mask().contains(NodeChangeMask::PROPS) {
                return;
            }
            let Some(node) = graph.nodes.get_mut(&id) else {
                return;
            };
            let props = info.props();
            let facts = NodeFacts {
                name: prop(props, "node.name").map(str::to_owned),
                serial: prop(props, "object.serial").map(str::to_owned),
                description: prop(props, "node.description").map(str::to_owned),
                media_class: prop(props, "media.class").unwrap_or_default().to_owned(),
                device: prop(props, "device.id").and_then(|id| id.parse().ok()),
                profile_device: prop(props, "card.profile.device").and_then(|id| id.parse().ok()),
                app: prop(props, "application.name").map(str::to_owned),
                app_icon: prop(props, "application.icon-name").map(str::to_owned),
                app_id: app_id(props),
                client: prop(props, "client.id").and_then(|id| id.parse().ok()),
                device_api: prop(props, "device.api").map(str::to_owned),
                link_group: prop(props, "node.link-group").map(str::to_owned),
            };
            node.facts = facts;
            graph.changed.post();
        })
        .param(move |_seq, kind, _index, _next, pod| {
            if kind != ParamType::Props {
                return;
            }
            let Some(volume) = object_of(pod).as_ref().and_then(Volume::from_props) else {
                return;
            };
            let Some(graph) = params.upgrade() else {
                return;
            };
            let mut graph = graph.borrow_mut();
            if let Some(node) = graph.nodes.get_mut(&id)
                && node.volume.as_ref() != Some(&volume)
            {
                node.volume = Some(volume);
                graph.changed.post();
            }
        })
        .register()
}

fn follow_client(proxy: &Client, id: u32, graph: Weak<RefCell<Graph>>) -> ClientListener {
    proxy
        .add_listener_local()
        .info(move |info| {
            if !info.change_mask().contains(ClientChangeMask::PROPS) {
                return;
            }
            let Some(graph) = graph.upgrade() else {
                return;
            };
            let mut graph = graph.borrow_mut();
            if let Some(client) = graph.clients.get_mut(&id) {
                let props = info.props();
                client.app_id = app_id(props);
                // Only PipeWire sets this; any client can give itself the
                // app id.
                let sandboxed = prop(props, "pipewire.sec.flatpak") == Some("true");
                client.sandboxed = sandboxed
                    .then(|| prop(props, "pipewire.access.portal.app_id"))
                    .flatten()
                    .map(str::to_owned);
                graph.changed.post();
            }
        })
        .register()
}

fn follow_device(proxy: &Device, id: u32, graph: Weak<RefCell<Graph>>) -> DeviceListener {
    let informed = graph.clone();
    proxy
        .add_listener_local()
        .info(move |info| {
            if !info.change_mask().contains(DeviceChangeMask::PARAMS) {
                return;
            }
            let Some(graph) = informed.upgrade() else {
                return;
            };
            let mut graph = graph.borrow_mut();
            let Some(device) = graph.devices.get_mut(&id) else {
                return;
            };
            let mut cleared = false;
            for kind in [ParamType::Route, ParamType::EnumProfile, ParamType::Profile] {
                if readable(info.params(), kind) {
                    let (seq, emptied) = device.params.prepare_enum(kind);
                    cleared |= emptied;
                    device.proxy.enum_params(seq, Some(kind), 0, u32::MAX);
                }
            }
            if cleared {
                graph.changed.post();
            }
        })
        .param(move |seq, kind, _index, _next, pod| {
            let Some(object) = object_of(pod) else {
                return;
            };
            let Some(graph) = graph.upgrade() else {
                return;
            };
            let mut graph = graph.borrow_mut();
            let Some(device) = graph.devices.get_mut(&id) else {
                return;
            };
            match kind {
                ParamType::Route => {
                    let Some(route) = Route::from_param(&object) else {
                        return;
                    };
                    device.params.apply_route(seq, route);
                }
                ParamType::EnumProfile => {
                    let Some(profile) = Profile::from_param(&object) else {
                        return;
                    };
                    device.params.apply_profile_choice(seq, profile);
                }
                ParamType::Profile => device.params.profile = Profile::current(&object),
                _ => return,
            }
            graph.changed.post();
        })
        .register()
}

fn follow_defaults(proxy: &Metadata, graph: Weak<RefCell<Graph>>) -> MetadataListener {
    proxy
        .add_listener_local()
        .property(move |subject, key, _type, value| {
            let Some(graph) = graph.upgrade() else {
                return 0;
            };
            if subject != 0 {
                let mut graph = graph.borrow_mut();
                match (key, value) {
                    (Some(TARGET), Some(value)) => {
                        graph.targets.insert(subject, value.to_owned());
                    }
                    (Some(TARGET) | None, _) => {
                        graph.targets.remove(&subject);
                    }
                    _ => return 0,
                }
                graph.changed.post();
                return 0;
            }
            let name = value.and_then(|value| {
                let value: serde_json::Value = serde_json::from_str(value).ok()?;
                Some(value.get("name")?.as_str()?.to_owned())
            });
            let mut graph = graph.borrow_mut();
            match key {
                Some(DEFAULT_SINK) => graph.default_sink = name,
                Some(DEFAULT_SOURCE) => graph.default_source = name,
                Some(_) => return 0,
                None => {
                    graph.default_sink = None;
                    graph.default_source = None;
                }
            }
            graph.changed.post();
            0
        })
        .register()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(index: i32, name: &str, priority: i32, available: u32) -> Object {
        Object {
            type_: spa::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::SPA_PARAM_EnumProfile,
            properties: vec![
                property(spa::SPA_PARAM_PROFILE_index, Value::Int(index)),
                property(spa::SPA_PARAM_PROFILE_name, Value::String(name.to_owned())),
                property(
                    spa::SPA_PARAM_PROFILE_description,
                    Value::String(format!("The {name}")),
                ),
                property(spa::SPA_PARAM_PROFILE_priority, Value::Int(priority)),
                property(
                    spa::SPA_PARAM_PROFILE_available,
                    Value::Id(pipewire::spa::utils::Id(available)),
                ),
            ],
        }
    }

    #[test]
    fn the_profiles_offered_leave_out_off_and_the_unplugged_but_not_the_current() {
        let profiles: Vec<Profile> = [
            profile(0, "off", 0, spa::SPA_PARAM_AVAILABILITY_yes),
            profile(1, "analog", 100, spa::SPA_PARAM_AVAILABILITY_unknown),
            profile(2, "hdmi", 200, spa::SPA_PARAM_AVAILABILITY_yes),
            profile(3, "headset", 300, spa::SPA_PARAM_AVAILABILITY_no),
            profile(4, "surround", 50, spa::SPA_PARAM_AVAILABILITY_no),
        ]
        .iter()
        .filter_map(Profile::from_param)
        .collect();
        assert_eq!(profiles.len(), 5);
        let descriptions = |current| -> Vec<String> {
            offered(&profiles, current)
                .choices
                .into_iter()
                .map(|(_, description)| description)
                .collect()
        };
        assert_eq!(descriptions(Some(2)), ["The hdmi", "The analog"]);
        assert_eq!(
            descriptions(Some(4)),
            ["The hdmi", "The analog", "The surround"]
        );
    }

    #[test]
    fn recording_label_falls_back_to_non_empty_placeholder_when_names_are_missing() {
        let empty = NodeFacts::default();
        assert_eq!(recording_label(None, &empty, None), UNKNOWN_APP);
        let blanks = NodeFacts {
            app: Some(String::new()),
            name: Some(String::new()),
            description: Some(String::new()),
            app_id: Some(String::new()),
            ..NodeFacts::default()
        };
        assert_eq!(recording_label(Some(""), &blanks, Some("")), UNKNOWN_APP);
        assert_eq!(
            recording_label(Some("org.example.App"), &blanks, Some("binary")),
            "org.example.App"
        );
        assert_eq!(recording_label(None, &blanks, Some("binary")), "binary");
    }

    #[test]
    fn audio_input_matches_source_and_duplex_classes() {
        assert!(is_audio_input("Audio/Source"));
        assert!(is_audio_input("Audio/Source/Virtual"));
        assert!(is_audio_input("Audio/Duplex"));
        assert!(!is_audio_input("Audio/Sink"));
        assert!(!is_audio_input("Stream/Output/Audio"));
        assert!(!is_audio_input(""));
    }

    fn test_route(index: i32, device: i32) -> Route {
        Route {
            index,
            device,
            volume: Volume {
                muted: false,
                channels: vec![1.0],
                positions: Vec::new(),
            },
        }
    }

    #[test]
    fn device_routes_drop_stale_entries_on_reenumeration_and_seq_change() {
        let mut params = DeviceParams::default();
        let (seq1, cleared) = params.prepare_enum(ParamType::Route);
        assert!(!cleared);
        params.apply_route(seq1, test_route(0, 0));
        params.apply_route(seq1, test_route(1, 1));
        assert_eq!(
            params.routes.iter().map(|r| r.device).collect::<Vec<_>>(),
            [0, 1]
        );

        let (seq2, cleared) = params.prepare_enum(ParamType::Route);
        assert!(cleared);
        assert!(params.routes.is_empty());
        params.apply_route(seq2, test_route(2, 2));
        assert_eq!(
            params.routes.iter().map(|r| r.device).collect::<Vec<_>>(),
            [2]
        );

        let (seq3, _) = params.prepare_enum(ParamType::Route);
        let (seq4, _) = params.prepare_enum(ParamType::Route);
        assert_ne!(seq3, seq4);
        params.apply_route(seq3, test_route(2, 2));
        params.apply_route(seq4, test_route(3, 3));
        assert_eq!(
            params.routes.iter().map(|r| r.device).collect::<Vec<_>>(),
            [3]
        );
    }
}
