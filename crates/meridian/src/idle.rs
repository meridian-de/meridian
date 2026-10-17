//! ext-idle-notify: clients told when the seat has gone unused for as long
//! as they asked, and when it is used again. A surface on screen holding
//! idle off over idle-inhibit keeps it from coming, unless a client asked
//! about input alone.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use smithay::{
    desktop::{WindowSurfaceType, find_popup_root_surface, layer_map_for_output},
    reexports::{
        wayland_protocols::{
            ext::idle_notify::v1::server::{
                ext_idle_notification_v1::{self, ExtIdleNotificationV1},
                ext_idle_notifier_v1::{self, ExtIdleNotifierV1},
            },
            wp::idle_inhibit::zv1::server::{
                zwp_idle_inhibit_manager_v1::{self, ZwpIdleInhibitManagerV1},
                zwp_idle_inhibitor_v1::{self, ZwpIdleInhibitorV1},
            },
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    wayland::{Dispatch2, GlobalDispatch2, compositor::get_parent},
};

use crate::{layers::has_buffer, security::unsandboxed, state::State};

const VERSION: u32 = 2;
const INHIBIT_VERSION: u32 = 1;

#[derive(Debug)]
pub struct Idle {
    notifications: Vec<ExtIdleNotificationV1>,
    inhibitors: Vec<ZwpIdleInhibitorV1>,
    used: Instant,
    held: Option<Instant>,
}

impl Idle {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ExtIdleNotifierV1, _>(VERSION, NotifierGlobal);
        display.create_global::<State, ZwpIdleInhibitManagerV1, _>(INHIBIT_VERSION, Inhibitors);
        Self {
            notifications: Vec::new(),
            inhibitors: Vec::new(),
            used: Instant::now(),
            held: None,
        }
    }
}

#[derive(Debug)]
struct Watch {
    timeout: Duration,
    input_only: bool,
    asked: Instant,
    idle: AtomicBool,
}

impl State {
    pub(crate) fn seat_used(&mut self) {
        self.wake_outputs();
        self.idle.used = Instant::now();
        self.shell.performance.input_seen(self.idle.used);
        self.tell_idle();
        self.frame_early(true);
    }

    pub(crate) fn tell_idle(&mut self) {
        let now = Instant::now();
        if self
            .idle
            .inhibitors
            .iter()
            .filter_map(|inhibitor| inhibitor.data::<Inhibitor>())
            .any(|inhibitor| inhibitor.0.is_alive() && self.on_screen(&inhibitor.0))
        {
            self.idle.held = Some(now);
        }
        let Idle { used, held, .. } = self.idle;
        for notification in &self.idle.notifications {
            let Some(watch) = notification.data::<Watch>() else {
                continue;
            };
            let since = match held {
                Some(held) if !watch.input_only => used.max(held),
                _ => used,
            }
            .max(watch.asked);
            let idle = now.duration_since(since) >= watch.timeout;
            if watch.idle.swap(idle, Ordering::Relaxed) != idle {
                if idle {
                    notification.idled();
                } else {
                    notification.resumed();
                }
            }
        }
    }

    pub(crate) fn next_idle(&self) -> Option<Instant> {
        let Idle { used, held, .. } = self.idle;
        self.idle
            .notifications
            .iter()
            .filter_map(|notification| notification.data::<Watch>())
            .filter(|watch| !watch.idle.load(Ordering::Relaxed))
            .map(|watch| {
                let since = match held {
                    Some(held) if !watch.input_only => used.max(held),
                    _ => used,
                }
                .max(watch.asked);
                since + watch.timeout
            })
            .min()
    }

    fn on_screen(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        loop {
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            // A popup is as shown as what it hangs off.
            match self.popups.find_popup(&root) {
                Some(popup) => match find_popup_root_surface(&popup) {
                    Ok(parent) => root = parent,
                    Err(_) => return false,
                },
                None => break,
            }
        }
        if let Some(locked) = &self.shell.locked {
            return self
                .shell
                .outputs
                .iter()
                .any(|output| locked.surface_on(output) == Some(&root));
        }
        self.shell
            .window_by_surface(&root)
            .is_some_and(|window| self.shell.shows(window))
            || self.shell.outputs.iter().any(|output| {
                layer_map_for_output(output)
                    .layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                    .is_some_and(|layer| has_buffer(layer.wl_surface()))
            })
    }
}

#[derive(Debug)]
struct Inhibitors;

impl GlobalDispatch2<ZwpIdleInhibitManagerV1, State> for Inhibitors {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpIdleInhibitManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Inhibitors);
    }
}

impl Dispatch2<ZwpIdleInhibitManagerV1, State> for Inhibitors {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpIdleInhibitManagerV1,
        request: zwp_idle_inhibit_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_idle_inhibit_manager_v1::Request::CreateInhibitor { id, surface } = request {
            let inhibitor = data_init.init(id, Inhibitor(surface));
            state.idle.inhibitors.push(inhibitor);
            state.tell_idle();
        }
    }
}

#[derive(Debug)]
struct Inhibitor(WlSurface);

impl Dispatch2<ZwpIdleInhibitorV1, State> for Inhibitor {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpIdleInhibitorV1,
        _request: zwp_idle_inhibitor_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpIdleInhibitorV1) {
        state
            .idle
            .inhibitors
            .retain(|inhibitor| inhibitor != resource);
    }
}

#[derive(Debug)]
struct NotifierGlobal;

impl GlobalDispatch2<ExtIdleNotifierV1, State> for NotifierGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtIdleNotifierV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Notifier);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Notifier;

impl Dispatch2<ExtIdleNotifierV1, State> for Notifier {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ExtIdleNotifierV1,
        request: ext_idle_notifier_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let (id, timeout, input_only) = match request {
            ext_idle_notifier_v1::Request::GetIdleNotification { id, timeout, .. } => {
                (id, timeout, false)
            }
            ext_idle_notifier_v1::Request::GetInputIdleNotification { id, timeout, .. } => {
                (id, timeout, true)
            }
            _ => return,
        };
        let notification = data_init.init(
            id,
            Watch {
                timeout: Duration::from_millis(timeout.into()),
                input_only,
                asked: Instant::now(),
                idle: AtomicBool::new(false),
            },
        );
        state.idle.notifications.push(notification);
        state.tell_idle();
    }
}

impl Dispatch2<ExtIdleNotificationV1, State> for Watch {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ExtIdleNotificationV1,
        _request: ext_idle_notification_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtIdleNotificationV1) {
        state
            .idle
            .notifications
            .retain(|notification| notification != resource);
    }
}
