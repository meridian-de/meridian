//! Surfaces' commits, handed on to the shell.

use std::{collections::VecDeque, sync::Mutex, time::Instant};

use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    animation::{Kind, Pose},
    blackout::program,
    compositor::{
        BufferAssignment, SurfaceAttributes, TraversalAction, add_pre_commit_hook, get_parent,
        is_sync_subsurface, with_states, with_surface_tree_downward,
    },
    dmabuf::dmabuf_of,
    geometry::{Buffer, Rectangle, Size},
    glass::pictured_glass,
    scene,
    state::{Leaving, State},
};

impl State {
    pub(crate) fn new_surface(&mut self, surface: &WlSurface) {
        Self::wait_for_buffers_drawn(surface);
        Self::read_buffers_ahead(surface);
        Self::time_commits(surface);
        if self.backend.logs_pacing() {
            note_sent(surface);
        }
    }

    pub(crate) fn surface_committed(&mut self, surface: &WlSurface) {
        let drew = brings_buffer(surface);
        // Capture any deferred reshape snapshot before `scene::committed`
        // replaces the surface's previous buffer or canvas state.
        if drew && !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(id) = self
                .shell
                .windows
                .iter()
                .find(|window| window.wl_surface() == &root && window.pending_reshape.is_some())
                .map(|window| window.id)
            {
                self.take_pending_reshape(id);
            }
        }
        // A synced subsurface's state is taken with its parent's commit,
        // where the walk from the window finds it.
        let brought = (drew && self.backend.logs_pacing() && !is_sync_subsurface(surface))
            .then(|| brought(surface));
        let client_scale = crate::compositor::client_scale_of(surface);
        scene::committed(surface, client_scale, self.shell.desktop.animations);
        if let Some(brought) = brought {
            self.log_brought(surface, brought);
        }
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
        if drew && let Some(client) = surface.client() {
            self.theme_fade_heard(&client.id());
        }
        self.note_commit();
    }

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
        let glass = pictured_glass(&icon.surface).map(|glass| {
            let drawn = scene::bbox(&icon.surface, origin);
            (glass, origin - drawn.loc)
        });
        if let Some(motion) = self.shell.motion(kind, from, Some(to)) {
            self.shell.leaving.push(Leaving {
                snapshot,
                motion,
                glass,
                over: None,
                menu_of: None,
            });
        }
    }
}

enum Brought {
    Buffer(Size<i32, Buffer>, &'static str),
    Canvas,
}

fn brought(surface: &WlSurface) -> Vec<(WlSurface, Brought, Option<Instant>)> {
    // Only the states are read during the walk, which holds each
    // surface's lock: asking a surface for its parent there deadlocks.
    let mut brought = Vec::new();
    with_surface_tree_downward(
        surface,
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |surface, states, ()| {
            let what = if let Some(BufferAssignment::NewBuffer(buffer)) = &states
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
                Brought::Buffer(size, kind)
            } else if crate::canvas::brings_edits(states) {
                Brought::Canvas
            } else {
                return;
            };
            let sent = states
                .data_map
                .get::<Sent>()
                .and_then(|sent| sent.0.lock().expect("a surface's sent commits").pop_front());
            brought.push((surface.clone(), what, sent));
        },
        |_, _, ()| true,
    );
    brought
}

impl State {
    fn log_brought(
        &mut self,
        surface: &WlSurface,
        brought: Vec<(WlSurface, Brought, Option<Instant>)>,
    ) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let window = root.id().protocol_id();
        for (surface, what, sent) in brought {
            let id = surface.id().protocol_id();
            let (program, canvas) = with_states(&surface, |states| {
                states.data_map.insert_if_missing(|| {
                    Program(
                        surface
                            .client()
                            .and_then(|client| client.get_credentials(&self.display).ok())
                            .and_then(|credentials| program(credentials.pid))
                            .unwrap_or_else(|| "-".to_owned()),
                    )
                });
                let program = states
                    .data_map
                    .get::<Program>()
                    .map_or_else(String::new, |program| program.0.clone());
                (program, crate::canvas::shown_size(states))
            });
            let (size, kind) = match what {
                Brought::Buffer(size, kind) => ((size.w, size.h), kind),
                Brought::Canvas => (canvas.map_or((0, 0), |size| (size.w, size.h)), "canvas"),
            };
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
                    size.0, size.1
                ),
            );
        }
    }
}

struct Program(String);

#[derive(Default)]
struct Sent(Mutex<VecDeque<Instant>>);

/// Commits held back that are noted at most: those of a subsurface whose
/// state waits for its parent's commit pile up past them.
const SENT_KEPT: usize = 8;

fn note_sent(surface: &WlSurface) {
    add_pre_commit_hook(surface, |_, surface| {
        with_states(surface, |states| {
            let brings = matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            ) || crate::canvas::pending_edits(states);
            if brings {
                states.data_map.insert_if_missing(Sent::default);
                if let Some(sent) = states.data_map.get::<Sent>() {
                    let mut sent = sent.0.lock().expect("a surface's sent commits");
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
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            brings |= matches!(
                states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer,
                Some(BufferAssignment::NewBuffer(_))
            ) || crate::canvas::brings_edits(states);
        },
        |_, _, ()| true,
    );
    brings
}
