//! Smithay's protocol callbacks, handed on to the shell.

use std::{cell::RefCell, collections::VecDeque, time::Instant};

use smithay::{
    reexports::wayland_server::{
        Client, Resource,
        protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
    },
    utils::Rectangle,
    wayland::{
        buffer::BufferHandler,
        compositor::{
            BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
            SurfaceAttributes, TraversalAction, add_pre_commit_hook, get_parent,
            is_sync_subsurface, with_states, with_surface_tree_downward,
        },
        output::OutputHandler,
    },
};

use crate::{
    animation::{Kind, Pose},
    blackout::program,
    dmabuf::dmabuf_of,
    glass::glass_of,
    scene,
    state::{ClientState, Leaving, State},
};

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("every client has its state")
            .compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        Self::wait_for_buffers_drawn(surface);
        Self::time_commits(surface);
        if self.backend.logs_pacing() {
            note_sent(surface);
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        let drew = brings_buffer(surface);
        // A synced subsurface's state is taken with its parent's commit,
        // where the walk from the window finds it.
        if drew && self.backend.logs_pacing() && !is_sync_subsurface(surface) {
            self.log_buffers(surface);
        }
        let client_scale = surface.client().map_or(1.0, |client| {
            self.client_compositor_state(&client).client_scale()
        });
        scene::committed(surface, client_scale);
        Self::lock_surface_committed(surface);
        if let Some(icon) = self
            .shell
            .drag_icon
            .as_mut()
            .filter(|icon| icon.surface == *surface)
        {
            let moved = with_states(surface, |states| {
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer_delta
                    .take()
            });
            icon.offset += moved.unwrap_or_default();
        }
        crate::seat::cursor::committed(surface, client_scale);
        self.constraints_committed(surface);
        self.method_popup_committed(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if drew
                && let Some(window) = self
                    .shell
                    .windows
                    .iter_mut()
                    .find(|window| window.wl_surface() == &root)
            {
                window.frames += 1;
            }
            if !self.layer_committed(&root) {
                self.toplevel_committed(&root);
            }
        }
        self.popup_committed(surface);
        self.note_commit();
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl OutputHandler for State {}

impl State {
    pub(crate) fn play_drag_icon_leaving(&mut self) {
        let Some(icon) = self.shell.drag_icon.take() else {
            return;
        };
        if !self.shell.desktop.animations.enabled || self.locked() {
            return;
        }
        let pointer = self
            .shell
            .drag_finger
            .map_or(self.shell.pointer, |(_, at)| at);
        let origin = (pointer + icon.offset.to_f64()).to_i32_round();
        let Some(snapshot) =
            self.backend
                .gpu_mut()
                .surface_snapshot(&self.shell, &icon.surface, origin)
        else {
            return;
        };
        let from = snapshot.pose();
        let (kind, to) = match icon.home {
            Some(home) => (
                Kind::Return,
                Pose {
                    frame: Rectangle::new(from.frame.loc + (home - pointer), from.frame.size),
                    alpha: 0.0,
                    ..from
                },
            ),
            None => (Kind::Close, Pose { alpha: 0.0, ..from }),
        };
        let glass = glass_of(&icon.surface).map(|glass| {
            let drawn = scene::bbox(&icon.surface, origin);
            (glass, origin - drawn.loc)
        });
        if let Some(motion) = self.shell.motion(kind, from, Some(to)) {
            self.shell.leaving.push(Leaving {
                snapshot,
                motion,
                glass,
                over: None,
            });
        }
    }
}

smithay::delegate_dispatch2!(State);

impl State {
    fn log_buffers(&mut self, surface: &WlSurface) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        // Only the states are read during the walk, which holds each
        // surface's lock: asking a surface for its parent there deadlocks.
        let mut brought = Vec::new();
        with_surface_tree_downward(
            surface,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, states, ()| {
                if let Some(BufferAssignment::NewBuffer(buffer)) = &states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer
                {
                    let size = crate::buffers::dimensions(buffer).unwrap_or_default();
                    let kind = if dmabuf_of(buffer).is_some() {
                        "dmabuf"
                    } else if crate::single_pixel::pixel_of(buffer).is_some() {
                        "pixel"
                    } else {
                        "shm"
                    };
                    let sent = states
                        .data_map
                        .get::<Sent>()
                        .and_then(|sent| sent.0.borrow_mut().pop_front());
                    brought.push((surface.clone(), size, kind, sent));
                }
            },
            |_, _, ()| true,
        );
        let window = root.id().protocol_id();
        for (surface, size, kind, sent) in brought {
            let id = surface.id().protocol_id();
            let program = with_states(&surface, |states| {
                states.data_map.insert_if_missing(|| {
                    Program(
                        surface
                            .client()
                            .and_then(|client| client.get_credentials(&self.display).ok())
                            .and_then(|credentials| program(credentials.pid))
                            .unwrap_or_else(|| "-".to_owned()),
                    )
                });
                states
                    .data_map
                    .get::<Program>()
                    .map_or_else(String::new, |program| program.0.clone())
            });
            let role = match (get_parent(&surface).is_some(), is_sync_subsurface(&surface)) {
                (false, _) => "root",
                (true, true) => "sync",
                (true, false) => "desync",
            };
            let waited = sent.map_or_else(
                || "-".to_owned(),
                |sent| format!("{:.3}", sent.elapsed().as_secs_f64() * 1000.0),
            );
            self.backend.log_event(
                "commit",
                format_args!(
                    "window={window} surface={id} role={role} size={}x{} buffer={kind} program={program} waited={waited}",
                    size.w, size.h
                ),
            );
        }
    }
}

struct Program(String);

#[derive(Default)]
struct Sent(RefCell<VecDeque<Instant>>);

/// Commits held back that are noted at most: those of a subsurface whose
/// state waits for its parent's commit pile up past them.
const SENT_KEPT: usize = 8;

fn note_sent(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |_, _, surface| {
        with_states(surface, |states| {
            let brings = matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            );
            if brings {
                states.data_map.insert_if_missing(Sent::default);
                if let Some(sent) = states.data_map.get::<Sent>() {
                    let mut sent = sent.0.borrow_mut();
                    if sent.len() == SENT_KEPT {
                        sent.pop_front();
                    }
                    sent.push_back(Instant::now());
                }
            }
        });
    });
}

fn brings_buffer(surface: &WlSurface) -> bool {
    let mut brings = false;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            brings |= matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            );
        },
        |_, _, ()| true,
    );
    brings
}
