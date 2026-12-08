//! The icons of canvases that do not show yet, asked for as their commits
//! make them, so that they are drawn by the time the canvas shows; and the
//! commit that shows one held back until all it shows are, and the fonts
//! its text is set in are read, as a window's first frame is held until
//! drawn, so that nothing pops in after it.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use meridian_canvas::{Decoder, Edit, NodeData, NodeId, Text, Tree};
use wayland_server::{Client, Resource, protocol::wl_surface::WlSurface};

use super::{Content, Edits, Shared, Step, icon_pixels, kept};
use crate::{
    compositor::{Blocker, BlockerState, SurfaceData, add_blocker, with_states},
    geometry::Size,
    render::canvas::model::Drawn,
    scales::fractional,
    state::State,
};

type Wanted = (Vec<String>, meridian_renderer::icon::Drawing);

/// A commit held back until the icons it shows are drawn and the fonts
/// its text is set in are read.
pub struct Unready {
    surface: WlSurface,
    client: Client,
    icons: Vec<Wanted>,
    fonts: Vec<u32>,
    resources: Arc<Shared>,
    drawn: Arc<AtomicBool>,
}

impl std::fmt::Debug for Unready {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Unready")
            .field("surface", &self.surface)
            .field("icons", &self.icons)
            .field("fonts", &self.fonts)
            .finish_non_exhaustive()
    }
}

struct Coming(Arc<AtomicBool>);

impl Blocker for Coming {
    fn state(&self) -> BlockerState {
        if self.0.load(Ordering::Acquire) {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }
}

struct Asking {
    made: Vec<Wanted>,
    shown: Option<Shown>,
    resources: Arc<Shared>,
}

struct Shown {
    icons: Vec<Wanted>,
    fonts: Vec<u32>,
}

#[derive(Clone)]
enum Needs {
    Icon(Wanted),
    Font(u32),
}

struct PendingNeeds {
    made: HashMap<NodeId, Option<Needs>>,
    fresh: bool,
    ended: bool,
    root_set: bool,
    root: Option<NodeId>,
    size: Option<(u32, u32)>,
    resources: Option<Arc<Shared>>,
}

fn node_needs(data: &NodeData, scale: f64) -> Option<Needs> {
    match data {
        NodeData::Icon(icon) => {
            let size = (
                f64::from(icon.rect.width) * scale,
                f64::from(icon.rect.height) * scale,
            );
            Some(Needs::Icon((
                icon.names.clone(),
                icon_pixels(Size::from(size), scale),
            )))
        }
        NodeData::Text(Text { font, .. }) => Some(Needs::Font(font.0)),
        _ => None,
    }
}

fn scan_pending_edits(steps: &[Step], scale: f64, resources: Option<Arc<Shared>>) -> PendingNeeds {
    let mut pending = PendingNeeds {
        made: HashMap::new(),
        fresh: false,
        ended: false,
        root_set: false,
        root: None,
        size: None,
        resources,
    };
    for step in steps {
        match step {
            Step::Start {
                resources: started, ..
            } => {
                pending.fresh = true;
                pending.ended = false;
                pending.made.clear();
                pending.root_set = true;
                pending.root = None;
                pending.size = Some((0, 0));
                pending.resources = Some(Arc::clone(started));
            }
            Step::End => pending.ended = true,
            Step::Round(_)
            | Step::Gauge(_)
            | Step::Tint(_)
            | Step::Damage { .. }
            | Step::Present { .. } => {}
            Step::Bytes(bytes) => {
                // One that cannot be read ends the client as it is applied.
                for edit in Decoder::new(bytes).map_while(Result::ok) {
                    match edit {
                        Edit::Root(id) => {
                            pending.root_set = true;
                            pending.root = id;
                        }
                        Edit::Size { width, height } => pending.size = Some((width, height)),
                        Edit::Node { id, node } => {
                            pending.made.insert(id, node_needs(&node, scale));
                        }
                        Edit::Destroy(id) => {
                            pending.made.insert(id, None);
                        }
                        Edit::Children { .. } | Edit::Animate(_) => {}
                    }
                }
            }
        }
    }
    pending
}

fn collect_shown(
    tree: Option<&Tree<Drawn>>,
    made: &HashMap<NodeId, Option<Needs>>,
    scale: f64,
) -> Shown {
    let mut all: HashMap<NodeId, Needs> = tree
        .map(|tree: &Tree<Drawn>| {
            tree.nodes()
                .filter_map(|(id, node)| Some((id, node_needs(&node.data, scale)?)))
                .collect()
        })
        .unwrap_or_default();
    for (id, needed) in made {
        match needed {
            Some(needed) => all.insert(*id, needed.clone()),
            None => all.remove(id),
        };
    }
    let mut shown = Shown {
        icons: Vec::new(),
        fonts: Vec::new(),
    };
    for needed in all.into_values() {
        match needed {
            Needs::Icon(icon) => shown.icons.push(icon),
            Needs::Font(font) if !shown.fonts.contains(&font) => shown.fonts.push(font),
            Needs::Font(_) => {}
        }
    }
    shown
}

fn asking(states: &SurfaceData, likeliest: Option<f64>) -> Option<Asking> {
    let canvas = kept(states).borrow();
    if canvas
        .as_ref()
        .is_some_and(|canvas| matches!(canvas.model.content(), Content::Shown(_)))
    {
        return None;
    }
    let scale = fractional::preferred(states).or(likeliest)?;
    let initial = canvas.as_ref().map(|canvas| Arc::clone(&canvas.resources));
    let pending = scan_pending_edits(
        &states.cached_state.get::<Edits>().pending().0,
        scale,
        initial,
    );
    let tree = match canvas.as_ref() {
        _ if pending.fresh => None,
        Some(canvas) => Some(&canvas.model.tree),
        None => return None,
    };
    let root = if pending.root_set {
        pending.root
    } else {
        tree.and_then(Tree::root)
    };
    let (width, height) = pending
        .size
        .unwrap_or_else(|| tree.map_or((0, 0), Tree::size));
    let showing = !pending.ended && root.is_some() && width > 0 && height > 0;
    let shown = showing.then(|| collect_shown(tree, &pending.made, scale));
    Some(Asking {
        made: pending
            .made
            .into_values()
            .filter_map(|needed| match needed {
                Some(Needs::Icon(icon)) => Some(icon),
                _ => None,
            })
            .collect(),
        shown,
        resources: pending.resources?,
    })
}

pub(super) fn ask_for_icons_and_fonts(state: &mut State, surface: &WlSurface) {
    // Before it shows anywhere, the output with the pointer is the
    // likeliest.
    let likeliest = state
        .output_of(state.shell.pointer)
        .map(crate::outputs::Output::current_scale);
    let Some(asking) = with_states(surface, |states| asking(states, likeliest)) else {
        return;
    };
    let theme = &state.shell.desktop.look.icon_theme;
    let icons = &state.backend.gpu().assets.theme_icons;
    for (names, pixels) in &asking.made {
        icons.want(theme, names, *pixels);
    }
    let Some(shown) = asking.shown else {
        return;
    };
    let coming: Vec<Wanted> = shown
        .icons
        .into_iter()
        .filter(|(names, pixels)| !icons.want(theme, names, *pixels))
        .collect();
    let reading: Vec<u32> = {
        let resources = asking.resources.get().borrow();
        shown
            .fonts
            .into_iter()
            .filter(|&font| resources.reading_font(font))
            .collect()
    };
    if coming.is_empty() && reading.is_empty() {
        return;
    }
    let Some(client) = surface.client() else {
        return;
    };
    let id = surface.id().protocol_id();
    state.backend.log_event(
        "held",
        format_args!(
            "surface={id} icons={} fonts={}",
            coming.len(),
            reading.len()
        ),
    );
    let drawn = Arc::new(AtomicBool::new(false));
    add_blocker(surface, Coming(Arc::clone(&drawn)));
    state.shell.unready_canvases.push(Unready {
        surface: surface.clone(),
        client,
        icons: coming,
        fonts: reading,
        resources: asking.resources,
        drawn,
    });
}

impl State {
    pub(crate) fn show_canvases_drawn(&mut self) {
        let theme = &self.shell.desktop.look.icon_theme;
        let icons = &self.backend.gpu().assets.theme_icons;
        let mut ready = Vec::new();
        self.shell.unready_canvases.retain(|unready| {
            let drawn = !unready.surface.is_alive()
                || (unready
                    .icons
                    .iter()
                    .all(|(names, pixels)| icons.want(theme, names, *pixels))
                    && {
                        let resources = unready.resources.get().borrow();
                        !unready
                            .fonts
                            .iter()
                            .any(|&font| resources.reading_font(font))
                    });
            if drawn {
                unready.drawn.store(true, Ordering::Release);
                ready.push((unready.surface.id().protocol_id(), unready.client.clone()));
            }
            !drawn
        });
        for (id, client) in ready {
            self.backend
                .log_event("icons", format_args!("surface={id}"));
            crate::compositor::blocker_cleared(self, &client);
        }
    }
}
