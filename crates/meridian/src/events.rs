//! What subscribers hear of as it changes: windows, workspaces, displays,
//! layer surfaces, the overview and the lock, each held as last told and
//! compared after every frame, for the kinds anyone hears.

use std::collections::HashMap;

use crate::{
    control::{
        Event, LayerChange, LayerInfo, OutputChange, OutputInfo, WindowChange, WindowInfo,
        WorkspaceInfo,
    },
    state::State,
    window::WindowId,
};

#[derive(Debug, Default)]
pub(crate) struct Told {
    windows: Option<HashMap<WindowId, WindowInfo>>,
    workspaces: Option<Vec<WorkspaceInfo>>,
    outputs: Option<Vec<OutputInfo>>,
    layers: Option<Vec<LayerInfo>>,
    overview: Option<bool>,
    locked: Option<bool>,
    tablet: Option<(bool, bool)>,
    on_screen_keyboard: Option<bool>,
}

fn state_of(window: &WindowInfo) -> [bool; 6] {
    [
        window.maximized,
        window.minimized,
        window.fullscreen,
        window.above,
        window.sticky,
        window.attention,
    ]
}

fn settled(output: &OutputInfo) -> OutputInfo {
    OutputInfo {
        pointer: false,
        pointer_at: None,
        warmth: 0,
        ..output.clone()
    }
}

fn identity(layer: &LayerInfo) -> (&str, &str, &str) {
    (&layer.namespace, &layer.layer, &layer.output)
}

impl State {
    fn hears(&self, kind: &str) -> bool {
        self.subscribers
            .iter()
            .any(|subscriber| subscriber.wants(kind))
    }

    pub(crate) fn tell_changes(&mut self) {
        if self.subscribers.is_empty() {
            self.told = Told::default();
            return;
        }
        let mut events = Vec::new();
        self.tell_windows(&mut events);
        self.tell_workspaces(&mut events);
        self.tell_outputs_changed(&mut events);
        self.tell_layers(&mut events);
        let overview = self.hears("overview").then(|| self.overview_active());
        if let (Some(before), Some(open)) = (self.told.overview, overview)
            && before != open
        {
            events.push(Event::Overview { open });
        }
        self.told.overview = overview;
        let locked = self.hears("lock").then(|| self.locked());
        if let (Some(before), Some(locked)) = (self.told.locked, locked)
            && before != locked
        {
            events.push(Event::Lock { locked });
        }
        self.told.locked = locked;
        let tablet = self
            .hears("tablet")
            .then(|| (self.tablet_mode(), self.tablet_device()));
        if let (Some(before), Some((on, device))) = (self.told.tablet, tablet)
            && before != (on, device)
        {
            events.push(Event::Tablet { on, device });
        }
        self.told.tablet = tablet;
        let keyboard = self
            .hears("on-screen-keyboard")
            .then(|| self.shell.on_screen_keyboard.up());
        if let (Some(before), Some(shown)) = (self.told.on_screen_keyboard, keyboard)
            && before != shown
        {
            events.push(Event::OnScreenKeyboard { shown });
        }
        self.told.on_screen_keyboard = keyboard;
        for event in &events {
            self.subscribers
                .retain_mut(|subscriber| subscriber.tell(event));
        }
    }

    fn tell_windows(&mut self, events: &mut Vec<Event>) {
        if !self.hears("window") {
            self.told.windows = None;
            return;
        }
        let dragging = self
            .seat
            .get_pointer()
            .is_some_and(|pointer| pointer.is_grabbed());
        let mut now: HashMap<WindowId, WindowInfo> = self
            .windows_info(None)
            .into_iter()
            .map(|window| (window.id, window))
            .collect();
        if let Some(told) = &self.told.windows {
            for (id, window) in &mut now {
                let Some(before) = told.get(id) else {
                    continue;
                };
                let tell = |change| Event::Window {
                    change,
                    window: Box::new(window.clone()),
                };
                if state_of(before) != state_of(window) {
                    events.push(tell(WindowChange::State));
                }
                if before.workspace != window.workspace {
                    events.push(tell(WindowChange::Workspace));
                }
                if before.frame() != window.frame() {
                    if dragging {
                        (window.x, window.y) = (before.x, before.y);
                        (window.width, window.height) = (before.width, before.height);
                    } else {
                        events.push(tell(WindowChange::Frame));
                    }
                }
            }
        }
        self.told.windows = Some(now);
    }

    fn tell_workspaces(&mut self, events: &mut Vec<Event>) {
        if !self.hears("workspace") {
            self.told.workspaces = None;
            return;
        }
        let now = self.workspace_list();
        if let Some(told) = &self.told.workspaces {
            for row in &now {
                let same = told.iter().any(|before| {
                    (&before.output, before.count, before.active)
                        == (&row.output, row.count, row.active)
                });
                if !same {
                    events.push(Event::Workspace {
                        workspace: row.clone(),
                    });
                }
            }
        }
        self.told.workspaces = Some(now);
    }

    fn tell_outputs_changed(&mut self, events: &mut Vec<Event>) {
        if !self.hears("output") {
            self.told.outputs = None;
            return;
        }
        let now = self.outputs_info();
        if let Some(told) = &self.told.outputs {
            let tell = |change, output: &OutputInfo| Event::Output {
                change,
                output: Box::new(output.clone()),
            };
            for output in &now {
                match told.iter().find(|before| before.name == output.name) {
                    None => events.push(tell(OutputChange::Added, output)),
                    Some(before) if settled(before) != settled(output) => {
                        events.push(tell(OutputChange::Changed, output));
                    }
                    Some(_) => {}
                }
            }
            for before in told {
                if !now.iter().any(|output| output.name == before.name) {
                    events.push(tell(OutputChange::Removed, before));
                }
            }
        }
        self.told.outputs = Some(now);
    }

    fn tell_layers(&mut self, events: &mut Vec<Event>) {
        if !self.hears("layer") {
            self.told.layers = None;
            return;
        }
        let now = self.layers_info();
        if let Some(told) = &self.told.layers {
            let tell = |change, layer: &LayerInfo| Event::Layer {
                change,
                layer: layer.clone(),
            };
            for layer in &now {
                if !told
                    .iter()
                    .any(|before| identity(before) == identity(layer))
                {
                    events.push(tell(LayerChange::Mapped, layer));
                }
            }
            for before in told {
                if !now.iter().any(|layer| identity(layer) == identity(before)) {
                    events.push(tell(LayerChange::Unmapped, before));
                }
            }
        }
        self.told.layers = Some(now);
    }

    pub(crate) fn events_of_now(&mut self) -> Vec<Event> {
        let windows = self
            .windows_info(None)
            .into_iter()
            .map(|window| Event::Window {
                change: WindowChange::Open,
                window: Box::new(window),
            });
        let workspaces = self
            .workspace_list()
            .into_iter()
            .map(|workspace| Event::Workspace { workspace });
        let outputs = self.outputs_info().into_iter().map(|output| Event::Output {
            change: OutputChange::Added,
            output: Box::new(output),
        });
        let layers = self.layers_info().into_iter().map(|layer| Event::Layer {
            change: LayerChange::Mapped,
            layer,
        });
        let mut events: Vec<Event> = windows
            .chain(workspaces)
            .chain(outputs)
            .chain(layers)
            .collect();
        let (layouts, active) = self.keyboard_layouts_now();
        events.extend([
            Event::KeyboardLayout {
                short: self.shell.desktop.input.layout.short_names(&layouts),
                layouts,
                active,
            },
            Event::Overview {
                open: self.overview_active(),
            },
            Event::Lock {
                locked: self.locked(),
            },
            Event::Tablet {
                on: self.tablet_mode(),
                device: self.tablet_device(),
            },
            Event::OnScreenKeyboard {
                shown: self.shell.on_screen_keyboard.up(),
            },
        ]);
        events
    }
}
