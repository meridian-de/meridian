//! What an output shows, as scene elements, topmost first.

pub mod glass;
pub mod lamp;
pub mod loupe;
pub mod receded;
pub mod shadow;
pub mod snapshot;
pub mod stream;
pub mod titlebar;
pub mod wallpaper;

pub use meridian_renderer::{OutputElement, canvas, face, icon, raster, rounded, target, text};

use std::{ops::Range, time::Instant};

use meridian_vulkan::{Renderer, Texture};
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use self::{
    rounded::{Radii, RoundedRect, rounded_surface, shaped},
    shadow::{Cast, Shadows, SliceIds},
    target::Target,
    titlebar::ICON_SIZE,
    wallpaper::Uploaded,
};
use crate::{
    animation::Pose,
    color::{Conversion, management::SurfaceColor},
    compositor::{TraversalAction, with_surface_tree_downward},
    cursor::{self, Cursor},
    curtain::Curtain,
    geometry::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    glass::CardGlass,
    idle_dim::IdleDim,
    layers::{BELOW, Layer, LayerSurface, layer_geometry, map_of, stacked, top_menu_open},
    lock::Locked,
    mobile::handle::{self, Handle},
    on_screen_keyboard,
    outputs::Output,
    overview::{self, CardShown, Overview, WorkspaceThumbnail},
    performance, rotation,
    scene::{self, Draw, Element, Id, Pixels, Sampled},
    settings::{BACKDROP, Look, WindowBorder},
    shell::output_area,
    snap_layouts::{self, SnapLayouts},
    state::{Closing, DragIcon, Shell},
    switcher::{self, Switcher},
    theme_fade::{self, ThemeFade},
    tiling::Snapping,
    typeset::{Text, Typesetter},
    window::{CORNER_RADIUS, Window, WindowId},
    workspaces::{Row, SCRATCHPAD, WorkspaceId},
    xdg::popups_of,
};

const DIM: f32 = 0.3;
const SNAP_PREVIEW: f32 = 0.35;
const EVERYWHERE: i32 = 1 << 28;

/// What drawing windows takes besides the renderer: what is kept on the
/// GPU from frame to frame.
#[derive(Debug, Default)]
pub struct Assets {
    pub shadows: Shadows,
    pub wallpaper: Uploaded,
    pub glyphs: text::Glyphs,
    /// The icons canvases draw.
    pub theme_icons: icon::Icons,
    /// What glyphs and shapes are rasterized with.
    pub raster: std::cell::RefCell<raster::Rasterizer>,
}

#[derive(Debug, Clone, Copy)]
struct Place {
    origin: Point<i32, Logical>,
    scale: Scale<f64>,
    area: Option<Rectangle<i32, Physical>>,
}

impl Place {
    fn of(output: &Output) -> Self {
        Self {
            origin: output.current_location(),
            scale: Scale::from(output.current_scale()),
            area: output.current_mode().map(|mode| {
                Rectangle::from_size(output.current_transform().transform_size(mode.size))
            }),
        }
    }

    fn physical(&self, point: Point<f64, Logical>) -> Point<f64, Physical> {
        (point - self.origin.to_f64()).to_physical(self.scale)
    }

    fn physical_rect(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Physical> {
        Rectangle::new(self.physical(rect.loc), rect.size.to_physical(self.scale))
    }
}

/// The pixels a rectangle covers, each edge rounded to the nearest: two
/// rectangles that meet still do once both are.
pub fn edges(rect: Rectangle<f64, Physical>) -> Rectangle<i32, Physical> {
    let loc = rect.loc.to_i32_round();
    let end = (rect.loc + rect.size.to_point()).to_i32_round();
    Rectangle::new(loc, (end - loc).to_size())
}

fn room_below(
    window: &Window,
    pose: Pose,
    framing: &Framing,
    now: Instant,
) -> Option<(Rectangle<f64, Logical>, [f32; 4], Radii)> {
    let color = window
        .bottom_color
        .filter(|_| window.held_filling)?
        .value(now);
    let output = window.filling()?;
    let strip = handle::room(output);
    let frame = window.frame();
    let whole = output_area(output);
    let room = whole.loc.y + whole.size.h - (frame.loc.y + frame.size.h);
    if room <= 0 || room > strip {
        return None;
    }
    let stretch = pose.frame.size.h / f64::from(frame.size.h.max(1));
    let height = f64::from(room) * stretch * pose.room;
    if height <= 0.0 {
        return None;
    }
    let radius = framing.radius();
    let area = Rectangle::new(
        (pose.frame.loc.x, pose.frame.loc.y + pose.frame.size.h).into(),
        (pose.frame.size.w, height).into(),
    );
    let radii = Radii {
        bottom_left: radius,
        bottom_right: radius,
        ..Radii::default()
    };
    Some((area, color, radii))
}

/// All of a texture, as it is.
pub fn whole(texture: &Texture) -> Sampled<Texture> {
    let (width, height) = texture.size();
    Sampled {
        image: texture.clone(),
        src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
        transform: Transform::Normal,
        content: None,
    }
}

/// What an output shows, topmost first: which of it is the cursor, where
/// the wallpaper starts, and where each window drawn starts.
#[derive(Debug, Default)]
pub struct Painted {
    pub elements: Vec<OutputElement>,
    pub cursor: Range<usize>,
    pub wallpaper: usize,
    /// Home on a Mobile display, while an app covers part of it.
    pub home: Option<receded::Receding>,
}

impl Painted {
    /// The elements but the cursor's.
    pub fn without_cursor(&self) -> Vec<OutputElement> {
        let mut elements = self.elements[..self.cursor.start].to_vec();
        elements.extend_from_slice(&self.elements[self.cursor.end..]);
        elements
    }
}

/// The ids a card Meridian draws itself is drawn by: its fill, which its
/// glass goes under, its rim, and its shadow.
#[derive(Debug)]
pub struct CardIds {
    pub fill: Id,
    pub rim: Id,
    pub shadow: SliceIds,
}

impl CardIds {
    pub fn new() -> Self {
        Self {
            fill: Id::new(),
            rim: Id::new(),
            shadow: std::array::from_fn(|_| Id::new()),
        }
    }
}

impl Default for CardIds {
    fn default() -> Self {
        Self::new()
    }
}

/// What an output shows, the cursor too when `cursor`.
#[expect(
    clippy::too_many_lines,
    reason = "the layers of an output, bottom to top, in the order they stack"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output, what it shows and what it is drawn in"
)]
pub fn output_elements(
    renderer: &mut Renderer,
    assets: &Assets,
    output: &Output,
    target: &Target,
    shell: &mut Shell,
    now: Instant,
    cursor: bool,
    blackout: Option<&[WindowId]>,
) -> Painted {
    let dimmed: Vec<f32> = shell
        .windows
        .iter()
        .map(|window| window.dimmed.value(now) as f32)
        .collect();
    let windows_ids: Vec<WindowId> = shell.windows.iter().map(|window| window.id).collect();
    let place = Place::of(output);
    assets.glyphs.prepare(shell.desktop.look.hinting);
    assets.theme_icons.prepare(&shell.desktop.look.icon_theme);
    let mut painter = Painter::new(
        renderer,
        assets,
        (&shell.desktop.look, &shell.typesetter),
        target,
        place,
        now,
    );
    painter.blackout = blackout;
    painter.drives = meridian_canvas::Drives {
        control_center: shell.center_shown(output, now) as f32,
        center_slid: shell.center_slid(output, now) as f32,
        center_opaque: shell.center_opaque() as f32,
    };
    painter.curtain(output, shell.curtain.as_ref());
    painter.idle_dim(output, shell.idle_dim.as_ref());
    let cursor_start = painter.elements.len();
    if cursor {
        painter.cursor(&shell.cursor, shell.pointer);
    }
    let cursor = cursor_start..painter.elements.len();
    painter.performance(
        output,
        shell.performance.panel.as_ref(),
        shell.desktop.glass,
    );
    painter.theme_fade(output, shell.theme_fade.as_ref());
    let shows_session = shell.stream_display.as_ref() == Some(output);
    let lock = shell
        .locked
        .as_ref()
        .filter(|locked| !(locked.monitors_only() && shows_session));
    if lock.is_some() {
        painter.keyboard_over_lock(output, shell);
    }
    if painter.lock(output, lock) {
        return Painted {
            wallpaper: painter.elements.len(),
            elements: painter.finished(),
            cursor,
            home: None,
        };
    }
    if let Some(icon) = &shell.drag_icon {
        painter.drag_icon(icon, shell.drag_finger.map_or(shell.pointer, |(_, at)| at));
    }
    for placed in shell.method_popups() {
        painter.method_popup(&placed.popup.surface, placed.place.loc);
    }
    if shell.overview.is_none() {
        for menu in shell.x11_menus.iter().rev() {
            if let Some(surface) = menu.wl_surface() {
                painter.method_popup(&surface, menu.last_configure().loc);
            }
        }
    }
    // A window's menu goes right over it, under what is over the window.
    let leaving = &shell.leaving;
    let leaving_over = |painter: &mut Painter, window: Option<WindowId>| {
        let kept_out = |over: Option<WindowId>| {
            painter
                .blackout
                .is_some_and(|out| over.is_some_and(|over| out.contains(&over)))
        };
        if kept_out(window) {
            return;
        }
        for leaving in leaving
            .iter()
            .rev()
            .filter(|leaving| leaving.over == window)
        {
            let pose = leaving.motion.pose(painter.now, leaving.snapshot.pose());
            let element = leaving.snapshot.element(painter.place, pose);
            painter.picture(element);
        }
    };
    leaving_over(&mut painter, None);
    for switcher in [&shell.switcher, &shell.switcher_leaving] {
        painter.switcher(output, switcher.as_ref(), shell.desktop.glass);
    }
    for layouts in [&shell.snap_layouts, &shell.snap_layouts_leaving] {
        painter.snap_layouts(output, layouts.as_ref(), shell.desktop.glass);
    }
    if shell.desktop_shows(output) {
        painter.desktop_menus(output, shell);
    }
    painter.rotate_button(output, shell);
    painter.gesture_handle(output, shell);
    painter.layers(output, shell.layers_above(output), shell);
    // Under the scratchpad's glass, out of reach while it is called up.
    let before = painter.elements.len();
    painter.layers(output, shell.layers_under_scratchpad(output), shell);
    let mut under_glass: Vec<OutputElement> = painter.elements.drain(before..).collect();
    let bounds = shell
        .outputs
        .iter()
        .map(output_area)
        .reduce(Rectangle::merge)
        .unwrap_or_default();
    let (gone, windows, workspaces) = (&shell.closing, &mut shell.windows, &shell.workspaces);
    let launches = &shell.launches;
    // A launch's card covers the windows until a window takes it over.
    for card in launches
        .cards
        .iter()
        .filter(|card| card.taken.is_none() && card.output == output.name())
    {
        painter.launch_card(card);
    }
    let snapping = shell.snapping.as_ref();
    let overview = shell.overview.as_ref();
    let selected = overview.and_then(|overview| {
        let id = overview.selected().filter(|&id| overview.lifts(id))?;
        let window = windows.iter().find(|window| window.id == id)?;
        let pose = overview.pose(id, now, window.pose(now))?;
        Some((id, pose, f64::from(window.frame().size.w)))
    });
    let streams = &shell.streams;
    let is_stream = |id: WindowId| {
        windows_ids.contains(&id)
            && windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| streams.of_surface(window.wl_surface()).is_some())
    };
    if let (Some(overview), Some((id, pose, _))) = (overview, selected)
        && !is_stream(id)
    {
        painter.overview_title(overview, pose);
    }
    // Topmost first, so each goes right after the window it stays under.
    let closings_under = |painter: &mut Painter, above: Option<WindowId>| {
        let stays = |closing: &&Closing| match closing.under {
            Some(id) if windows_ids.contains(&id) => Some(id) == above,
            _ => above.is_none(),
        };
        let blackout = painter.blackout.is_some();
        let shown = |closing: &&Closing| !blackout || !closing.kept_out;
        for closing in gone.iter().rev().filter(stays).filter(shown) {
            let pose = closing.motion.pose(painter.now, closing.snapshot.pose());
            let element = closing.snapshot.element(painter.place, pose);
            painter.picture(element);
        }
    };
    closings_under(&mut painter, None);
    // Minimizing, windows go over the ones left shown, which the focus
    // passing to them raised; a window dragged in the overview, or going
    // into a workspace's picture, goes over them all, and the one selected
    // there over the rest, its highlight right under it.
    let above = |id| overview.is_some_and(|overview| overview.above(id, now));
    let lifted = |id| selected.is_some_and(|(selected, _, _)| selected == id);
    // The scratchpad's windows go over the rest, glass between.
    let scratch = |window: &Window| window.workspace == SCRATCHPAD;
    let mut scratchpad = workspaces
        .scratchpad_shown(&output.name(), now)
        .map(|alpha| (&shell.scratchpad.pane, alpha));
    let glass = shell.desktop.glass;
    let mut order: Vec<_> = windows.iter_mut().zip(dimmed).rev().collect();
    order.sort_by_key(|(window, _)| {
        (
            !above(window.id),
            !lifted(window.id),
            !scratch(window),
            !window.minimized,
        )
    });
    for (window, dimmed) in order {
        if !scratch(window)
            && let Some(pane) = scratchpad.take()
        {
            painter.glass_across(output, pane, glass);
            painter.elements.append(&mut under_glass);
        }
        leaving_over(&mut painter, Some(window.id));
        let spread = overview.and_then(|open| open.pose(window.id, now, window.pose(now)));
        let offset = workspaces.window_offset(window, output, now);
        let stream = streams.of_surface(window.wl_surface());
        if let (Some(pose), Some(overview)) = (spread, overview) {
            let selected = selected.filter(|_| lifted(window.id) && stream.is_none());
            if pose.frame.overlaps(output_area(output).to_f64()) {
                if let Some(stream) = stream {
                    let shown = workspaces.is_active(window.workspace);
                    painter.spread_stream(stream, window, pose, overview, shown);
                }
                // A desktop card holds several windows, each round as it is.
                painter.card = overview
                    .cards(output, now)
                    .into_iter()
                    .filter(|_| overview.switcher(output))
                    .find(|card| card.workspace == window.workspace)
                    .map(|card| (card.frame, card.radius));
                painter.spread_window(window, pose, dimmed, overview, selected);
                painter.rounded = None;
                painter.card = None;
            }
        } else if let Some(offset) = offset.filter(|_| window.drawn()) {
            let opacity = workspaces.window_opacity(window, now);
            if let Some(stream) = stream {
                let mut pose = window.pose(now);
                pose.frame.loc.x += offset;
                let accent = painter.accent();
                painter.stream_lost(stream, (pose.frame, 0.0, 1.0), accent, opacity);
            }
            painter.window_on_workspace(window, dimmed, output, offset, opacity);
        }
        if let Some(snapping) = snapping.filter(|snapping| snapping.window == window.id) {
            painter.snap_preview(snapping, glass);
        }
        if let Some(card) = launches.of_window(window.id) {
            painter.launch_card(card);
        }
        closings_under(&mut painter, Some(window.id));
    }
    if let Some(pane) = scratchpad {
        painter.glass_across(output, pane, glass);
        painter.elements.append(&mut under_glass);
    }
    if let Some(overview) = overview {
        if let Some((workspace, card, shown)) = overview.asking(output, now)
            && let Some(stream) = streams.of_workspace(workspace)
            && let Some(question) = &stream.question
        {
            let alpha = shown * overview.content(now) as f32;
            painter.stream_question(stream, (question, question.places(card)), alpha);
        }
        let ringed = [
            workspaces.row(&output.name()).map(Row::active),
            overview.drop_target(shell.pointer, now),
        ];
        painter.overview_backdrop(output, overview, shell, bounds, &ringed);
    }
    // In the overview they are in the cards, which shrink with them; behind
    // a Mobile display's app switcher, home recedes as it opens.
    let home = painter.elements.len();
    let mut covered = None;
    // Home recedes as far as the finger has the switcher open; it darkens
    // under the cards only once they show, not while the finger moves on.
    let switcher = overview
        .filter(|overview| overview.switcher(output))
        .map(|overview| (overview.progress(now), overview.others(now)));
    let glass = shell.desktop.glass;
    if switcher.is_some() || overview.is_none_or(|overview| overview.cards(output, now).is_empty())
    {
        // Home recedes as an app grows over it or shrinks back into it; with
        // glass on it stays, the glass across the display coming over it.
        // From home, the apps in the switcher's cards are not over it.
        let (share, hidden) = if overview.is_some_and(|overview| overview.opened_from_home(output))
        {
            (0.0, false)
        } else {
            shell.home_covered(output, now)
        };
        #[expect(clippy::cast_possible_truncation, reason = "an opacity")]
        let share = share.max(switcher.map_or(0.0, |(open, _)| open)) as f32;
        covered = (share > 0.0 && (!hidden || switcher.is_some())).then_some(share);
        if let Some(covered) = covered.filter(|_| glass) {
            painter.glass_across(output, (&shell.home_glass, covered), true);
        }
        painter.layers(output, &BELOW, shell);
    }
    let wallpaper = painter.elements.len();
    let receding = covered.filter(|_| !glass).map(|covered| {
        let under_app = receded::DARKEN * covered;
        #[expect(clippy::cast_possible_truncation, reason = "an opacity")]
        let under_cards =
            receded::BEHIND_SWITCHER * switcher.map_or(0.0, |(open, others)| open * others) as f32;
        receded::Receding {
            first: painter
                .elements
                .get(home)
                .filter(|_| home < wallpaper)
                .map(|first| first.id),
            covered,
            dark: under_app.max(under_cards),
        }
    });
    painter.wallpaper(output, shell, bounds);
    Painted {
        elements: painter.finished(),
        cursor,
        wallpaper,
        home: receding,
    }
}

/// The pointer's image as `output_elements` paints it over `output` at
/// `now`, and nothing else.
pub fn cursor_elements(
    renderer: &mut Renderer,
    assets: &Assets,
    output: &Output,
    target: &Target,
    shell: &Shell,
    now: Instant,
) -> Painted {
    let mut painter = Painter::new(
        renderer,
        assets,
        (&shell.desktop.look, &shell.typesetter),
        target,
        Place::of(output),
        now,
    );
    painter.cursor(&shell.cursor, shell.pointer);
    let elements = painter.finished();
    Painted {
        cursor: 0..elements.len(),
        wallpaper: elements.len(),
        elements,
        home: None,
    }
}

/// The pointer's image by itself, its top left corner at the origin.
pub struct CursorImage {
    pub elements: Vec<OutputElement>,
    /// Where the image is around the pointer, which is at the origin.
    pub area: Rectangle<i32, Physical>,
}

/// The pointer's image at `scale`. None while it is hidden.
pub fn cursor_image(
    renderer: &mut Renderer,
    assets: &Assets,
    shell: &Shell,
    scale: f64,
    now: Instant,
) -> Option<CursorImage> {
    let place = Place {
        origin: Point::default(),
        scale: Scale::from(scale),
        area: None,
    };
    let mut painter = Painter::new(
        renderer,
        assets,
        (&shell.desktop.look, &shell.typesetter),
        &Target::SDR,
        place,
        now,
    );
    painter.cursor(&shell.cursor, Point::default());
    let area = painter
        .elements
        .iter()
        .map(|element| element.geometry)
        .reduce(Rectangle::merge)?;
    let elements = painter
        .elements
        .into_iter()
        .map(|element| element.moved(Point::default() - area.loc))
        .collect();
    Some(CursorImage { elements, area })
}

struct Painter<'a> {
    renderer: &'a mut Renderer,
    assets: &'a Assets,
    look: &'a Look,
    typesetter: &'a Typesetter,
    place: Place,
    target: &'a Target,
    now: Instant,
    elements: Vec<OutputElement>,
    blackout: Option<&'a [WindowId]>,
    rounded: Option<f64>,
    drives: meridian_canvas::Drives,
    card: Option<(Rectangle<f64, Logical>, f64)>,
}

#[derive(Debug, Clone, Copy)]
struct Posing {
    origin: Point<f64, Physical>,
    stretch: Scale<f64>,
    moved: Point<f64, Physical>,
    within: Option<Rectangle<i32, Physical>>,
}

impl Default for Posing {
    fn default() -> Self {
        Self {
            origin: Point::default(),
            stretch: Scale::from(1.0),
            moved: Point::default(),
            within: None,
        }
    }
}

impl Posing {
    fn in_place(&self) -> bool {
        self.moved == Point::default() && self.stretch == Scale::from(1.0)
    }
}

const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const SCRATCHPAD_DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.4];

struct Covered {
    workspace: WorkspaceId,
    frame: Rectangle<i32, Logical>,
    id: Id,
}

struct Framing {
    pose: Pose,
    decor: f64,
    titlebar: f64,
    content: Rectangle<f64, Logical>,
    real_content: Rectangle<i32, Logical>,
    surface_offset: Point<i32, Logical>,
    corners: i32,
    card: Option<f64>,
    under_room: bool,
    over_room: bool,
}

impl Framing {
    fn new(window: &Window, pose: Pose) -> Self {
        let real = window.frame();
        let scale = |shown: f64, real: i32| {
            if real > 0 {
                shown / f64::from(real)
            } else {
                1.0
            }
        };
        let decor = scale(pose.frame.size.w, real.size.w);
        // As tall a share of the frame as at rest, as in a picture of it.
        let titlebar = f64::from(window.titlebar_height()) * scale(pose.frame.size.h, real.size.h);
        let geometry = window.geometry();
        Self {
            pose,
            decor,
            titlebar,
            content: Rectangle::new(
                pose.frame.loc + Point::from((0.0, titlebar)),
                (pose.frame.size.w, pose.frame.size.h - titlebar).into(),
            ),
            real_content: Rectangle::new(window.content_origin(), geometry.size),
            surface_offset: Point::default() - geometry.loc,
            corners: window.corner_radius(),
            card: None,
            under_room: false,
            over_room: false,
        }
    }

    fn radius(&self) -> f64 {
        self.card
            .unwrap_or_else(|| f64::from(self.corners) * self.decor * self.pose.round)
    }
}

impl<'a> Painter<'a> {
    fn new(
        renderer: &'a mut Renderer,
        assets: &'a Assets,
        (look, typesetter): (&'a Look, &'a Typesetter),
        target: &'a Target,
        place: Place,
        now: Instant,
    ) -> Self {
        Self {
            renderer,
            assets,
            look,
            typesetter,
            place,
            target,
            now,
            elements: Vec::new(),
            blackout: None,
            rounded: None,
            drives: meridian_canvas::Drives::default(),
            card: None,
        }
    }

    fn shape(&mut self, mut rect: RoundedRect) {
        rect.recolor(|color| self.target.color(color));
        self.elements.push(rect.element(self.place.scale));
    }

    fn picture(&mut self, mut element: OutputElement) {
        if let Draw::Texture(sampled) = element.draw {
            element.draw = shaped(sampled, element.geometry, None, self.target.sdr);
        }
        self.elements.push(element);
    }

    fn texture(&mut self, id: Id, frame: Rectangle<f64, Logical>, texture: &Texture, alpha: f32) {
        let mut element = Element::new(
            id,
            edges(self.place.physical_rect(frame)),
            Draw::Texture(whole(texture)),
        );
        element.alpha = alpha;
        self.picture(element);
    }

    fn rounded_texture(
        &mut self,
        id: Id,
        frame: Rectangle<f64, Logical>,
        texture: &Texture,
        (radius, opaque): (f64, bool),
        alpha: f32,
    ) {
        let shape = self.place.physical_rect(frame);
        let dst = edges(shape);
        let radii = Radii::all(radius).scaled(self.place.scale.x);
        let mut element = Element::new(
            id,
            dst,
            shaped(whole(texture), dst, Some((shape, radii)), self.target.sdr),
        );
        element.alpha = alpha;
        if opaque && alpha >= 1.0 {
            element.opaque = within_corners(shape, radii.top_left);
        }
        self.elements.push(element);
    }

    fn pixels(
        &mut self,
        pixels: &Pixels,
        at: Point<f64, Logical>,
        size: Option<Size<f64, Logical>>,
        alpha: f32,
    ) {
        let texture = match pixels.texture(self.renderer) {
            Ok(texture) => texture,
            Err(error) => {
                tracing::warn!("a picture cannot be drawn: {error}");
                return;
            }
        };
        let size = size.unwrap_or_else(|| pixels.logical_size().to_f64());
        let mut element = Element::new(
            pixels.id(),
            edges(self.place.physical_rect(Rectangle::new(at, size))),
            Draw::Texture(whole(&texture)),
        );
        element.alpha = alpha;
        self.picture(element);
    }

    fn text(
        &mut self,
        text: &Text,
        at: Point<f64, Logical>,
        stretch: (f64, f64),
        color: [f32; 4],
        alpha: f32,
    ) {
        let bounds = self.place.area.unwrap_or_else(|| {
            Rectangle::new(
                (-EVERYWHERE, -EVERYWHERE).into(),
                (2 * EVERYWHERE, 2 * EVERYWHERE).into(),
            )
        });
        let across = self.place.scale.x * stretch.0;
        let down = self.place.scale.y * stretch.1;
        let mut placed = Vec::new();
        for run in &text.runs {
            let glyphs = text::Run {
                foreground: straight(color),
                face: &run.face,
                ppem: run.size * down,
                stretch: across / down,
            };
            let pens = run.glyphs.iter().map(|glyph| {
                let pen = Point::from((
                    f64::from(glyph.x) * stretch.0,
                    f64::from(glyph.y) * stretch.1,
                ));
                (glyph.id, self.place.physical(at + pen))
            });
            match self
                .assets
                .glyphs
                .place(self.renderer, glyphs, pens, bounds)
            {
                Ok((more, _)) => placed.extend(more),
                Err(error) => tracing::warn!("cannot place a title's glyphs: {error}"),
            }
        }
        let color = self.target.color(color);
        let mut pieces = text.pieces.borrow_mut();
        let first = self.elements.len();
        text::drawn(&placed, color, &mut pieces, &mut self.elements);
        for element in &mut self.elements[first..] {
            element.alpha *= alpha;
        }
    }

    fn finished(self) -> Vec<OutputElement> {
        let assets = self.assets;
        if let Err(error) = assets
            .glyphs
            .flush(self.renderer, &mut assets.raster.borrow_mut())
        {
            tracing::warn!("cannot rasterize the glyphs of titles: {error}");
        }
        self.elements
    }

    fn icon(
        &mut self,
        id: Id,
        texture: Texture,
        area: Rectangle<f64, Logical>,
        color: [f32; 4],
        alpha: f32,
    ) {
        let color = self.target.color(color);
        self.elements.push(titlebar::icon(
            id,
            texture,
            (area, self.place.scale),
            color,
            alpha,
        ));
    }

    fn solid(&mut self, id: Id, area: Rectangle<i32, Physical>, color: [f32; 4]) {
        self.elements.push(Element::new(
            id,
            area,
            Draw::Solid(self.target.color(color)),
        ));
    }

    fn surface_tree(&mut self, surface: &WlSurface, origin: Point<f64, Physical>, alpha: f32) {
        self.posed_surface_tree(surface, origin, alpha, Posing::default());
    }

    fn posed_surface_tree(
        &mut self,
        surface: &WlSurface,
        origin: Point<f64, Physical>,
        alpha: f32,
        posing: Posing,
    ) {
        let elements = self.tree(surface, origin, alpha, posing);
        let conversions = conversions(surface, self.target);
        self.elements
            .extend(elements.into_iter().map(|mut element| {
                if let Some(within) = posing.within {
                    element.clip_to(within);
                }
                let conversion = conversions
                    .iter()
                    .find(|(id, _)| *id == element.id)
                    .map(|&(_, conversion)| conversion);
                match (element.draw, conversion) {
                    (Draw::Texture(sampled), Some(conversion)) => {
                        element.draw = shaped(sampled, element.geometry, None, Some(conversion));
                    }
                    (Draw::Solid(color), Some(conversion)) => {
                        element.draw = Draw::Solid(conversion.apply(color));
                    }
                    (draw, _) => element.draw = draw,
                }
                element
            }));
    }

    fn tree(
        &mut self,
        surface: &WlSurface,
        origin: Point<f64, Physical>,
        alpha: f32,
        posing: Posing,
    ) -> Vec<OutputElement> {
        self.shaped_tree(surface, origin, alpha, posing, None)
    }

    fn shaped_tree(
        &mut self,
        surface: &WlSurface,
        origin: Point<f64, Physical>,
        alpha: f32,
        posing: Posing,
        shape: Option<(Rectangle<f64, Physical>, Radii)>,
    ) -> Vec<OutputElement> {
        let Posing {
            origin: from,
            stretch,
            moved,
            ..
        } = posing;
        let at = Point::from((
            moved.x + from.x + (origin.x - from.x) * stretch.x,
            moved.y + from.y + (origin.y - from.y) * stretch.y,
        ));
        let scale = Scale::from((
            self.place.scale.x * stretch.x,
            self.place.scale.y * stretch.y,
        ));
        let painting = canvas::Painting {
            now: self.now,
            target: self.target,
            area: self.place.area,
            glyphs: &self.assets.glyphs,
            icons: &self.assets.theme_icons,
            raster: &self.assets.raster,
            shape,
            stretch,
            drives: self.drives,
            display: true,
        };
        scene::surface_elements(self.renderer, surface, at, scale, alpha, painting)
    }

    fn window_on_workspace(
        &mut self,
        window: &mut Window,
        dimmed: f32,
        output: &Output,
        offset: f64,
        opacity: f32,
    ) {
        let mut pose = window.pose(self.now);
        pose.frame.loc.x += offset;
        pose.alpha *= opacity;
        let start = self.elements.len();
        self.window(window, pose, dimmed);
        if offset == 0.0 {
            return;
        }
        let area = output_area(output).to_f64();
        let slid = Rectangle::new(area.loc + Point::from((offset, 0.0)), area.size);
        let bounds = edges(self.place.physical_rect(slid));
        let drawn = self.elements.split_off(start);
        self.elements
            .extend(drawn.into_iter().map(|element| element.clipped(bounds)));
    }

    fn window(&mut self, window: &mut Window, pose: Pose, dimmed: f32) {
        let pose = Pose {
            alpha: pose.alpha * window.opacity,
            ..pose
        };
        if self.blackout.is_some_and(|out| out.contains(&window.id)) {
            self.blacked_out(window, pose);
            return;
        }
        let bent = window.motion.and_then(|motion| motion.bent(self.now));
        if let (Some(lamp), Some(along)) = (&window.lamp, bent) {
            let bands = lamp.elements(self.place, along, self.now, self.target.sdr);
            self.elements.extend(bands);
            return;
        }
        let reshaping = window.motion.and_then(|motion| motion.reshaping(self.now));
        if let (Some(before), Some(share)) = (&window.reshaped, reshaping) {
            self.picture(before.element(self.place, pose, share as f32));
        }
        let mut framing = Framing::new(window, pose);
        framing.card = self.card.map(|(_, radius)| radius);
        let room = self.room_above(window, pose, &framing);
        let below = room_below(window, pose, &framing, self.now);
        // In a card the room is all of the card, round as it is.
        framing.under_room = room.is_some() && self.card.is_none();
        framing.over_room = below.is_some();
        if dimmed > 0.0 {
            self.dim(window, &framing, dimmed);
        }
        self.surfaces(window, &framing);
        for (id, room) in [(window.ids.room, room), (window.ids.room_below, below)] {
            if let Some((area, color, radii)) = room {
                let area = Rectangle::new(area.loc - self.place.origin.to_f64(), area.size);
                self.shape(RoundedRect::new(id, area, color, radii, pose.alpha));
            }
        }
        // One drawn as a card casts none, as cards do; nor one filling a
        // card, whose shadow would be of its own corners, not the card's.
        if window.gets_shadow() && pose.round > 0.0 && self.rounded.is_none() {
            self.border(window, &framing);
            if self.card.is_none() {
                self.shadow(window, &framing);
            }
        }
    }

    /// The room above a window held filling a Mobile display, under the
    /// bar, as it shows with the window in `pose`, the color along the
    /// window's top it is drawn in, and how round: from the display's top
    /// down to the window, stretched with it; in the overview all of its
    /// card, so that nothing behind the card shows round the window.
    fn room_above(
        &self,
        window: &Window,
        pose: Pose,
        framing: &Framing,
    ) -> Option<(Rectangle<f64, Logical>, [f32; 4], Radii)> {
        let color = window.top_color.filter(|_| window.held_filling)?;
        let frame = window.frame();
        let room = f64::from(frame.loc.y - self.place.origin.y);
        if room <= 0.0 {
            return None;
        }
        if let Some((card, radius)) = self.card {
            return Some((card, color, Radii::all(radius)));
        }
        let stretch = pose.frame.size.h / f64::from(frame.size.h.max(1));
        let height = room * stretch * pose.room;
        if height <= 0.0 {
            return None;
        }
        let radius = framing.radius();
        let area = Rectangle::new(
            (pose.frame.loc.x, pose.frame.loc.y - height).into(),
            (pose.frame.size.w, height).into(),
        );
        let radii = Radii {
            top_left: radius,
            top_right: radius,
            ..Radii::default()
        };
        Some((area, color, radii))
    }

    fn rotate_button(&mut self, output: &Output, shell: &Shell) {
        let Some(area) = shell.rotate_button.shown(output, self.now) else {
            return;
        };
        let button = &shell.rotate_button;
        let pixels = (rotation::ICON * self.place.scale.x).ceil() as u32;
        if let Some(icon) = self
            .assets
            .theme_icons
            .icon(&[rotation::ICON_NAME], (pixels, pixels))
        {
            let inset = (rotation::SIZE - rotation::ICON) / 2.0;
            let at = area.loc - self.place.origin.to_f64() + Point::from((inset, inset));
            let ink = CardGlass::for_look(self.look).ink;
            self.icon(
                button.icon,
                icon.texture,
                Rectangle::new(at, (rotation::ICON, rotation::ICON).into()),
                ink,
                1.0,
            );
        }
        self.card(
            &button.ids,
            area,
            rotation::SIZE / 2.0,
            1.0,
            shell.desktop.glass,
        );
    }

    fn gesture_handle(&mut self, output: &Output, shell: &Shell) {
        let Some(handle) = shell.desktop.behaviour.gesture_handle else {
            return;
        };
        if !shell.handle_shows(output, self.now) {
            return;
        }
        let area = Handle::area(output, f64::from(handle.width));
        let area = Rectangle::new(area.loc - self.place.origin.to_f64(), area.size);
        self.shape(RoundedRect::new(
            shell.handle.id,
            area,
            shell.handle.color(self.now),
            Radii::all(handle::HEIGHT / 2.0),
            1.0,
        ));
    }

    fn border(&mut self, window: &Window, framing: &Framing) {
        let Some(border) = self.look.border else {
            return;
        };
        let width = f64::from(border.width) * framing.decor;
        let frame = framing.pose.frame;
        let area = Rectangle::new(
            frame.loc - self.place.origin.to_f64() - Point::from((width, width)),
            frame.size + Size::from((2.0 * width, 2.0 * width)),
        );
        let radii = Radii::all(framing.radius() + width);
        // Its inside runs a pixel under the window's edge: met edge to edge,
        // what lies behind would show between their smoothed curves.
        let tucked = 1.0 / self.place.scale.x;
        let alpha = framing.pose.alpha * framing.pose.round as f32;
        let looks = match border.colors {
            None => [
                (WindowBorder::neutral(self.look.dark), 1.0),
                (WindowBorder::neutral(self.look.dark), 0.0),
            ],
            Some([focused, others]) => {
                let in_use = window.in_use.value(self.now) as f32;
                [(focused, in_use), (others, 1.0 - in_use)]
            }
        };
        for ((gradient, share), id) in looks.into_iter().zip(window.ids.border) {
            if share <= 0.0 {
                continue;
            }
            self.shape(
                RoundedRect::new(id, area, gradient.start, radii, alpha * share)
                    .shaded_along(gradient.end, gradient.angle)
                    .hollowed([width + tucked; 4]),
            );
        }
    }

    fn glass_across(&mut self, output: &Output, (pane, alpha): (&Id, f32), glass: bool) {
        let area = Rectangle::from_size(output_area(output).size.to_f64());
        let tint = if glass {
            CardGlass::for_look(self.look).backdrop
        } else {
            SCRATCHPAD_DIM
        };
        self.shape(RoundedRect::new(*pane, area, tint, Radii::default(), alpha));
    }

    fn darken(&mut self, output: &Output, id: Id, alpha: f32) {
        let area = Rectangle::from_size(output_area(output).size.to_f64());
        self.shape(RoundedRect::new(id, area, BLACK, Radii::default(), alpha));
    }

    fn blacked_out(&mut self, window: &Window, pose: Pose) {
        let framing = Framing::new(window, pose);
        self.shape(RoundedRect::new(
            window.ids.blackout,
            Rectangle::new(pose.frame.loc - self.place.origin.to_f64(), pose.frame.size),
            BLACK,
            Radii::all(framing.radius()),
            pose.alpha,
        ));
        if window.gets_shadow() && pose.round > 0.0 {
            self.border(window, &framing);
            self.shadow(window, &framing);
        }
    }

    fn shadow(&mut self, window: &Window, framing: &Framing) {
        let alpha = framing.pose.alpha * framing.pose.round as f32;
        let in_use = window.in_use.value(self.now) as f32;
        let looks = [(true, in_use), (false, 1.0 - in_use)];
        for (active, share) in looks.into_iter().filter(|&(_, share)| share > 0.0) {
            let pieces = self.assets.shadows.elements(
                self.renderer,
                &window.ids.shadow[usize::from(active)],
                Cast::Window {
                    active,
                    radius: framing.corners,
                },
                framing.pose.frame,
                framing.decor,
                (self.place.origin, self.place.scale),
                alpha * share,
            );
            for piece in pieces {
                self.picture(piece);
            }
        }
    }

    fn dim(&mut self, window: &Window, framing: &Framing, dimmed: f32) {
        let frame = framing.pose.frame;
        self.shape(RoundedRect::new(
            window.ids.dim,
            Rectangle::new(frame.loc - self.place.origin.to_f64(), frame.size),
            [0.0, 0.0, 0.0, DIM],
            Radii::all(framing.radius()),
            framing.pose.alpha * dimmed,
        ));
    }

    fn snap_preview(&mut self, snapping: &Snapping, glass: bool) {
        let preview = snapping.preview(self.now);
        let area = Rectangle::new(preview.loc - self.place.origin.to_f64(), preview.size);
        let radii = Radii::all(f64::from(CORNER_RADIUS));
        let opacity = snapping.opacity(self.now) as f32;
        if glass {
            self.card_shadow(&snapping.shadow_ids, preview, CORNER_RADIUS, opacity);
            let card = CardGlass::for_look(self.look);
            self.glass_pane(
                (&snapping.id, &snapping.rim_id),
                area,
                radii,
                card.tint,
                opacity,
            );
            return;
        }
        let [r, g, b, _] = meridian_accent::rgba(self.look.accent);
        let alpha = SNAP_PREVIEW;
        self.shape(RoundedRect::new(
            snapping.id,
            area,
            [r * alpha, g * alpha, b * alpha, alpha],
            radii,
            opacity,
        ));
    }

    fn switcher_thumbnails(&mut self, switcher: &Switcher, alpha: f32) {
        let origin = self.place.origin.to_f64();
        for thumbnail in &switcher.thumbnails {
            let Some(texture) = &thumbnail.texture else {
                continue;
            };
            if self
                .blackout
                .is_some_and(|out| out.contains(&thumbnail.window))
            {
                self.shape(RoundedRect::new(
                    thumbnail.element,
                    Rectangle::new(thumbnail.frame.loc - origin, thumbnail.frame.size),
                    BLACK,
                    Radii::default(),
                    alpha,
                ));
                continue;
            }
            self.texture(thumbnail.element, thumbnail.frame, texture, alpha);
        }
    }

    fn switcher(&mut self, output: &Output, switcher: Option<&Switcher>, glass: bool) {
        let Some(switcher) = switcher.filter(|switcher| &switcher.output == output) else {
            return;
        };
        let alpha = switcher.alpha(self.now);
        if alpha <= 0.0 {
            return;
        }
        let origin = self.place.origin.to_f64();
        if let Some(title) = &switcher.title {
            let text = title.size.to_f64()
                - Size::from((2.0 * overview::TITLE_PAD_X, 2.0 * overview::TITLE_PAD_Y));
            let at = switcher::title_at(switcher.panel, text);
            self.text(&title.text, at, (1.0, 1.0), title.ink, alpha);
        }
        self.switcher_thumbnails(switcher, alpha);
        if switcher.selected_slot().is_some() {
            let slot = switcher.highlight.value(self.now);
            let reach = Point::from((switcher::HIGHLIGHT, switcher::HIGHLIGHT));
            let area = Rectangle::new(
                slot.loc - origin - reach,
                slot.size + reach.to_size().upscale(2.0),
            );
            let radii = Radii::all(switcher::HIGHLIGHT_RADIUS);
            let card = CardGlass::for_look(self.look);
            let tint = card.selected;
            if glass {
                let ids = (&switcher.highlight_id, &switcher.highlight_rim_id);
                self.glass_pane(ids, area, radii, tint, alpha);
            } else {
                self.shape(RoundedRect::new(
                    switcher.highlight_id,
                    area,
                    tint,
                    radii,
                    alpha,
                ));
            }
        }
        self.card(
            &switcher.card,
            switcher.panel,
            switcher::PANEL_RADIUS,
            alpha,
            glass,
        );
    }

    fn card(
        &mut self,
        ids: &CardIds,
        frame: Rectangle<f64, Logical>,
        radius: f64,
        alpha: f32,
        glass: bool,
    ) {
        self.card_shadow(&ids.shadow, frame, radius as i32, alpha);
        let area = Rectangle::new(frame.loc - self.place.origin.to_f64(), frame.size);
        let radii = Radii::all(radius);
        if glass {
            let card = CardGlass::for_look(self.look);
            self.glass_pane((&ids.fill, &ids.rim), area, radii, card.tint, alpha);
        } else {
            self.plain_card((&ids.fill, &ids.rim), area, radii, alpha);
        }
    }

    fn card_shadow(
        &mut self,
        ids: &SliceIds,
        frame: Rectangle<f64, Logical>,
        radius: i32,
        alpha: f32,
    ) {
        let pieces = self.assets.shadows.elements(
            self.renderer,
            ids,
            Cast::Card { radius },
            frame,
            1.0,
            (self.place.origin, self.place.scale),
            alpha,
        );
        for piece in pieces {
            self.picture(piece);
        }
    }

    fn plain_card(
        &mut self,
        (fill_id, rim): (&Id, &Id),
        area: Rectangle<f64, Logical>,
        radii: Radii,
        alpha: f32,
    ) {
        let look = CardGlass::for_look(self.look);
        self.shape(RoundedRect::new(*rim, area, look.plain_rim, radii, alpha).hollowed([1.0; 4]));
        self.shape(RoundedRect::new(*fill_id, area, look.plain, radii, alpha));
    }

    fn glass_pane(
        &mut self,
        (tint_id, rim_id): (&Id, &Id),
        area: Rectangle<f64, Logical>,
        radii: Radii,
        tint: [f32; 4],
        alpha: f32,
    ) {
        let rim = CardGlass::for_look(self.look).rim;
        self.shape(RoundedRect::new(*rim_id, area, rim, radii, alpha).hollowed([1.0; 4]));
        self.shape(RoundedRect::new(*tint_id, area, tint, radii, alpha));
    }

    fn snap_layouts(&mut self, output: &Output, layouts: Option<&SnapLayouts>, glass: bool) {
        let Some(layouts) = layouts.filter(|layouts| &layouts.output == output) else {
            return;
        };
        let alpha = layouts.alpha(self.now);
        if alpha <= 0.0 {
            return;
        }
        let origin = self.place.origin.to_f64();
        let [r, g, b, _] = meridian_accent::rgba(self.look.accent);
        for (index, part) in layouts.parts.iter().enumerate() {
            let color = if layouts.hovered == Some(index) {
                [r, g, b, 1.0]
            } else {
                snap_layouts::PART_COLOR
            };
            self.shape(RoundedRect::new(
                part.id,
                Rectangle::new(part.area.loc - origin, part.area.size),
                color,
                Radii::all(snap_layouts::PART_RADIUS),
                alpha,
            ));
        }
        self.card(
            &layouts.card,
            layouts.panel,
            snap_layouts::PANEL_RADIUS,
            alpha,
            glass,
        );
    }

    fn curtain(&mut self, output: &Output, curtain: Option<&Curtain>) {
        let Some(curtain) = curtain else {
            return;
        };
        let alpha = curtain.alpha(self.now);
        let size = output_area(output)
            .size
            .to_physical_precise_round(self.place.scale);
        self.solid(
            curtain.id,
            Rectangle::from_size(size),
            [0.0, 0.0, 0.0, alpha],
        );
    }

    fn idle_dim(&mut self, output: &Output, dim: Option<&IdleDim>) {
        let Some(dim) = dim else {
            return;
        };
        let size = output_area(output)
            .size
            .to_physical_precise_round(self.place.scale);
        self.solid(
            dim.id,
            Rectangle::from_size(size),
            [0.0, 0.0, 0.0, dim.alpha(self.now)],
        );
    }

    fn theme_fade(&mut self, output: &Output, fade: Option<&ThemeFade>) {
        let Some((fade, alpha)) = fade.and_then(|fade| Some((fade, fade.alpha(self.now)?))) else {
            return;
        };
        let Some(picture) = fade
            .pictures
            .iter()
            .find(|picture| &picture.output == output)
        else {
            return;
        };
        let Some(transform) = theme_fade::turned(picture.transform, output.current_transform())
        else {
            return;
        };
        // Drawn in the display's colors already.
        let mut sampled = whole(&picture.texture);
        sampled.transform = transform;
        let mut element = Element::new(
            picture.id,
            edges(self.place.physical_rect(output_area(output).to_f64())),
            Draw::Texture(sampled),
        );
        element.alpha = alpha;
        self.elements.push(element);
    }

    fn performance(&mut self, output: &Output, panel: Option<&performance::Panel>, glass: bool) {
        let Some(panel) = panel else {
            return;
        };
        let size = panel.card_size();
        let zone = map_of(output).usable().to_f64();
        let at = Point::from((
            (zone.loc.x + zone.size.w - size.w - performance::MARGIN).round(),
            zone.loc.y + performance::MARGIN,
        ));
        let origin = self.place.origin.to_f64();
        let text = origin + at + Point::from((performance::PADDING, performance::PADDING));
        self.text(&panel.text, text, (1.0, 1.0), panel.ink, 1.0);
        let ids = &panel.ids;
        let radius = performance::RADIUS;
        self.card_shadow(
            &ids.shadow,
            Rectangle::new(origin + at, size),
            radius as i32,
            1.0,
        );
        let card = Rectangle::new(at, size);
        let radii = Radii::all(radius);
        if glass {
            let look = CardGlass::for_look(self.look);
            self.glass_pane((&ids.tint, &ids.rim), card, radii, look.tint, 1.0);
        } else {
            self.plain_card((&ids.tint, &ids.rim), card, radii, 1.0);
        }
    }

    fn overview_title(&mut self, overview: &Overview, pose: Pose) {
        let Some(title) = &overview.title else {
            return;
        };
        let frame = pose.frame;
        let at = Point::from((
            frame.loc.x + (frame.size.w - f64::from(title.size.w)) / 2.0,
            frame.loc.y + frame.size.h + overview::TITLE_BELOW,
        ));
        let alpha = overview.content(self.now) as f32;
        let text = at + Point::from((overview::TITLE_PAD_X, overview::TITLE_PAD_Y));
        self.text(&title.text, text, (1.0, 1.0), title.ink, alpha);
        let size = title.size.to_f64();
        self.shape(RoundedRect::new(
            title.pill,
            Rectangle::new(at - self.place.origin.to_f64(), size),
            overview::TITLE_PILL,
            Radii::all(size.h / 2.0),
            alpha,
        ));
    }

    fn no_apps(&mut self, output: &Output, overview: &Overview) {
        let Some(title) = &overview.no_apps else {
            return;
        };
        let area = output_area(output).to_f64();
        let size = title.text.size;
        let at = Point::from((
            area.loc.x + (area.size.w - size.w) / 2.0,
            area.loc.y + (area.size.h - size.h) / 2.0,
        ));
        let alpha = overview.content(self.now) as f32;
        self.text(&title.text, at, (1.0, 1.0), title.ink, alpha);
    }

    fn close_all(&mut self, output: &Output, overview: &Overview) {
        let (Some(title), Some((frame, alpha))) =
            (&overview.close_all, overview.close_all_at(output, self.now))
        else {
            return;
        };
        let text = frame.loc + Point::from((overview::TITLE_PAD_X, overview::TITLE_PAD_Y));
        self.text(&title.text, text, (1.0, 1.0), title.ink, alpha);
        self.shape(RoundedRect::new(
            title.pill,
            Rectangle::new(frame.loc - self.place.origin.to_f64(), frame.size),
            overview::TITLE_PILL,
            Radii::all(frame.size.h / 2.0),
            alpha,
        ));
    }

    fn spread_window(
        &mut self,
        window: &mut Window,
        pose: Pose,
        dimmed: f32,
        overview: &Overview,
        selected: Option<(WindowId, Pose, f64)>,
    ) {
        if overview.closer() == Some(window.id) && self.rounded.is_none() {
            self.overview_close_button(overview, pose);
        }
        let rim = overview.close_rim(window.id, self.now);
        if rim > 0.0 && self.rounded.is_none() {
            self.overview_close_rim(overview, pose, window.frame().size.w, rim);
        }
        self.window(window, pose, dimmed);
        self.overview_highlight(overview, selected);
    }

    fn overview_close_button(&mut self, overview: &Overview, pose: Pose) {
        let alpha = overview.content(self.now) as f32;
        let area = overview::close_button(pose.frame);
        let origin = self.place.origin.to_f64();
        let pixels = (ICON_SIZE * self.place.scale.x).ceil() as u32;
        let icon = self
            .assets
            .theme_icons
            .icon(&["window-close-symbolic"], (pixels, pixels));
        if let Some(icon) = icon {
            let inset = (overview::CLOSE_SIZE - ICON_SIZE) / 2.0;
            self.icon(
                overview.close_icon,
                icon.texture,
                Rectangle::new(
                    area.loc - origin + Point::from((inset, inset)),
                    (ICON_SIZE, ICON_SIZE).into(),
                ),
                [1.0; 4],
                alpha,
            );
        }
        self.shape(RoundedRect::new(
            overview.close_button,
            Rectangle::new(area.loc - origin, area.size),
            overview::CLOSE_COLOR,
            Radii::all(overview::CLOSE_SIZE / 2.0),
            alpha,
        ));
    }

    fn overview_close_rim(&mut self, overview: &Overview, pose: Pose, width: i32, alpha: f32) {
        let scale = if width > 0 {
            pose.frame.size.w / f64::from(width)
        } else {
            1.0
        };
        let reach = Point::from((overview::CLOSE_RIM, overview::CLOSE_RIM));
        let area = Rectangle::new(
            pose.frame.loc - self.place.origin.to_f64() - reach,
            pose.frame.size + reach.to_size().upscale(2.0),
        );
        let radius = f64::from(CORNER_RADIUS) * scale * pose.round + overview::CLOSE_RIM;
        self.shape(
            RoundedRect::new(
                overview.close_rim,
                area,
                overview::CLOSE_RIM_COLOR,
                Radii::all(radius),
                alpha * pose.alpha,
            )
            .hollowed([overview::CLOSE_RIM; 4]),
        );
    }

    fn overview_highlight(&mut self, overview: &Overview, selected: Option<(WindowId, Pose, f64)>) {
        let Some((_, pose, width)) = selected else {
            return;
        };
        let shown = overview.content(self.now) as f32;
        let scale = if width > 0.0 {
            pose.frame.size.w / width
        } else {
            1.0
        };
        let reach = Point::from((overview::HIGHLIGHT, overview::HIGHLIGHT));
        let area = Rectangle::new(
            pose.frame.loc - self.place.origin.to_f64() - reach,
            pose.frame.size + reach.to_size().upscale(2.0),
        );
        let radius = f64::from(CORNER_RADIUS) * scale * pose.round + overview::HIGHLIGHT;
        self.shape(RoundedRect::new(
            overview.highlight,
            area,
            overview::HIGHLIGHT_COLOR,
            Radii::all(radius),
            shown,
        ));
    }

    fn overview_backdrop(
        &mut self,
        output: &Output,
        overview: &Overview,
        shell: &Shell,
        bounds: Rectangle<i32, Logical>,
        ringed: &[Option<WorkspaceId>],
    ) {
        let shown = overview.progress(self.now) as f32;
        self.card_labels(output, overview);
        self.overview_strip(
            output,
            overview,
            shell,
            ringed,
            overview.content(self.now) as f32,
        );
        if overview.switcher(output) {
            self.close_all(output, overview);
            self.no_apps(output, overview);
            return;
        }
        let glass = shell.desktop.glass;
        let cards = overview.cards(output, self.now);
        let backing = wallpaper::backing(
            self.renderer,
            &self.assets.wallpaper,
            glass,
            output,
            &shell.wallpaper.look,
            shell.wallpaper.picture.as_ref(),
            bounds,
            cards.iter().map(|card| card.index + 1).max().unwrap_or(0),
        )
        .unwrap_or_else(|error| {
            tracing::warn!("cannot draw the wallpaper: {error}");
            None
        });
        for card in cards {
            self.card_layers(output, shell, &card, overview.cover(self.now) as f32);
            if let Some(backing) = &backing {
                self.rounded_texture(
                    backing.cards[card.index],
                    card.frame,
                    &backing.texture,
                    (card.radius, true),
                    card.alpha * overview.cover(self.now) as f32,
                );
            }
        }
        let size = output_area(output).size;
        let frosted = backing.and_then(|backing| backing.frosted);
        // The middle card grows out of the output, so what is under it
        // needs no fade of its own; with reduced motion the card only fades.
        let alpha = if shell.desktop.animations.reduced {
            shown
        } else {
            1.0
        };
        let color = if frosted.is_some() {
            overview::DIM_COLOR
        } else {
            BACKDROP
        };
        self.shape(RoundedRect::new(
            overview.dim,
            Rectangle::from_size(size.to_f64()),
            color,
            Radii::default(),
            alpha,
        ));
        if let Some((id, texture)) = frosted {
            self.texture(id, output_area(output).to_f64(), &texture, alpha);
            // The wallpaper blurred is opaque, and what is under it hidden.
            if alpha >= 1.0
                && let Some(element) = self.elements.last_mut()
            {
                element.opaque = vec![element.geometry];
            }
        }
    }

    fn launch_card(&mut self, card: &crate::mobile::launch::Card) {
        let (frame, radius, alpha) = card.shown(self.now);
        if alpha <= 0.0 {
            return;
        }
        let origin = self.place.origin.to_f64();
        let area = card.icon_area(frame);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "an icon's pixels"
        )]
        // Drawn at its largest throughout, rather than again at each size.
        let pixels = (card.largest_icon() * self.place.scale.x).ceil() as u32;
        if let Some(icon) = self
            .assets
            .theme_icons
            .icon(&[&card.icon], (pixels, pixels))
        {
            if icon.symbolic {
                let [red, green, blue, _] = card.color;
                let ink = if 0.299 * red + 0.587 * green + 0.114 * blue > 0.5 {
                    overview::DARK_INK
                } else {
                    overview::WHITE_INK
                };
                let local = Rectangle::new(area.loc - origin, area.size);
                self.icon(card.icon_id, icon.texture, local, ink, alpha);
            } else {
                self.texture(card.icon_id, area, &icon.texture, alpha);
            }
        }
        self.shape(RoundedRect::new(
            card.fill_id,
            Rectangle::new(frame.loc - origin, frame.size),
            card.color,
            Radii::all(radius),
            alpha,
        ));
    }

    fn card_labels(&mut self, output: &Output, overview: &Overview) {
        let content = overview.content(self.now) as f32;
        if content <= 0.0 || overview.labels.is_empty() {
            return;
        }
        let origin = self.place.origin.to_f64();
        let side = overview::LABEL_ICON;
        let pixels = (side * self.place.scale.x).ceil() as u32;
        for card in overview.cards(output, self.now) {
            let Some(label) = overview
                .labels
                .iter()
                .find(|label| label.workspace == card.workspace)
            else {
                continue;
            };
            let alpha = content * card.alpha;
            let text = label.name.size;
            let width = side + overview::LABEL_ICON_GAP + text.w;
            let left = card.frame.loc.x + (card.frame.size.w - width) / 2.0;
            let top = card.frame.loc.y + card.frame.size.h + overview::LABEL_BELOW;
            let at = Point::from((
                left + side + overview::LABEL_ICON_GAP,
                top + (side - text.h) / 2.0,
            ));
            self.text(&label.name, at, (1.0, 1.0), overview::WHITE_INK, alpha);
            let Some(icon) = self
                .assets
                .theme_icons
                .icon(&[&label.icon], (pixels, pixels))
            else {
                continue;
            };
            let area = Rectangle::new(Point::from((left, top)), (side, side).into());
            if icon.symbolic {
                let area = Rectangle::new(area.loc - origin, area.size);
                self.icon(
                    label.icon_id,
                    icon.texture,
                    area,
                    overview::WHITE_INK,
                    alpha,
                );
            } else {
                self.texture(label.icon_id, area, &icon.texture, alpha);
            }
        }
    }

    fn strip_marks(
        &mut self,
        thumbnail: &WorkspaceThumbnail,
        wanting: bool,
        covered: &[Covered],
        shown: f32,
    ) {
        let origin = self.place.origin.to_f64();
        let [r, g, b, _] = meridian_accent::rgba(self.look.accent);
        for covered in covered
            .iter()
            .filter(|covered| covered.workspace == thumbnail.workspace)
        {
            if let Some(picture) = thumbnail.picture_of(covered.frame) {
                self.shape(RoundedRect::new(
                    covered.id,
                    Rectangle::new(picture.loc - origin, picture.size),
                    BLACK,
                    Radii::default(),
                    shown,
                ));
            }
        }
        if wanting {
            let (across, inset) = (overview::ATTENTION_MARK, overview::ATTENTION_INSET);
            let frame = thumbnail.frame;
            let corner = Point::from((
                frame.loc.x + frame.size.w - inset - across,
                frame.loc.y + inset,
            ));
            self.shape(RoundedRect::new(
                thumbnail.mark,
                Rectangle::new(corner - origin, (across, across).into()),
                [r, g, b, 1.0],
                Radii::all(across / 2.0),
                shown,
            ));
        }
    }

    fn overview_strip(
        &mut self,
        output: &Output,
        overview: &Overview,
        shell: &Shell,
        ringed: &[Option<WorkspaceId>],
        shown: f32,
    ) {
        let wanting: Vec<WorkspaceId> = shell
            .windows
            .iter()
            .filter(|window| window.attention)
            .map(|window| window.workspace)
            .collect();
        let covered: Vec<Covered> = self.blackout.map_or_else(Vec::new, |out| {
            shell
                .windows
                .iter()
                .filter(|window| out.contains(&window.id))
                .map(|window| Covered {
                    workspace: window.workspace,
                    frame: window.frame(),
                    id: window.ids.blackout_picture,
                })
                .collect()
        });
        let origin = self.place.origin.to_f64();
        let [r, g, b, _] = meridian_accent::rgba(self.look.accent);
        for thumbnail in overview
            .strip
            .iter()
            .filter(|thumbnail| &thumbnail.output == output && thumbnail.texture.is_some())
        {
            let radius = overview.picture_radius(thumbnail);
            let stream = shell.streams.of_workspace(thumbnail.workspace);
            if let Some(stream) = stream {
                let active = shell.workspaces.is_active(thumbnail.workspace);
                let thrown = shell
                    .windows
                    .iter()
                    .find(|window| window.workspace == thumbnail.workspace)
                    .map_or(0.0, |window| overview.close_rim(window.id, self.now));
                let color = stream::ring_color([r, g, b, 1.0], thrown);
                let closer = overview.stream_closer() == Some(thumbnail.workspace);
                self.stream_in_strip(stream, (thumbnail, radius), (active, closer, color), shown);
            }
            self.strip_marks(
                thumbnail,
                wanting.contains(&thumbnail.workspace),
                &covered,
                shown,
            );
            if let Some(texture) = &thumbnail.texture {
                self.rounded_texture(
                    thumbnail.element,
                    thumbnail.frame,
                    texture,
                    (radius, false),
                    shown,
                );
            }
            let Some(ring) = ringed
                .iter()
                .rposition(|&ringed| ringed == Some(thumbnail.workspace))
            else {
                continue;
            };
            let color = if ring == 0 {
                overview::HIGHLIGHT_COLOR
            } else {
                [r, g, b, 1.0]
            };
            let reach = Point::from((overview::WORKSPACE_RING, overview::WORKSPACE_RING));
            self.shape(RoundedRect::new(
                thumbnail.ring,
                Rectangle::new(
                    thumbnail.frame.loc - origin - reach,
                    thumbnail.frame.size + reach.to_size().upscale(2.0),
                ),
                color,
                Radii::all(radius + overview::WORKSPACE_RING),
                shown,
            ));
        }
    }

    fn wallpaper(&mut self, output: &Output, shell: &Shell, bounds: Rectangle<i32, Logical>) {
        let fading = shell.wallpaper_fade.and_then(|fade| fade.alpha(self.now));
        match wallpaper::elements(
            self.renderer,
            &self.assets.wallpaper,
            output,
            self.place.scale,
            &shell.wallpaper.look,
            shell.wallpaper.picture.as_ref(),
            bounds,
            fading,
        ) {
            Ok(elements) => {
                for element in elements {
                    self.picture(element);
                }
            }
            Err(error) => tracing::warn!("cannot draw the wallpaper: {error}"),
        }
    }

    fn layers(&mut self, output: &Output, layers: &[Layer], shell: &Shell) {
        // Over a fullscreen window the top layer shows faded in with the
        // overview, as far down as the bar is brought in, or whole while a
        // menu of it is open.
        let covered = shell.fullscreen_in_front(output) && !top_menu_open(output);
        let lowered = shell.bar_lowered(output, self.now).filter(|_| covered);
        let map = map_of(output);
        for &layer in layers {
            for surface in &stacked(&map, layer) {
                let namespace = surface.namespace();
                let (alpha, raised) = match lowered {
                    Some(down) if layer == Layer::Top => {
                        let bottom = layer_geometry(surface)
                            .map_or(0, |geometry| geometry.loc.y + geometry.size.h);
                        let raised = ((1.0 - down) * f64::from(bottom)).round() as i32;
                        (shell.layer_shown(namespace, output, self.now), raised)
                    }
                    _ if covered && layer == Layer::Top => {
                        (shell.layer_uncovered(namespace, output, self.now), 0)
                    }
                    _ => (shell.layer_shown(namespace, output, self.now), 0),
                };
                let posing = Posing::default();
                match shell.layer_pose(output, namespace, self.now) {
                    Some((shown, slid)) => {
                        let posing = layer_geometry(surface).map_or(posing, |geometry| {
                            let place = geometry.to_physical_precise_round(self.place.scale);
                            Posing {
                                moved: Point::from((0.0, slid * f64::from(place.size.h))),
                                within: Some(place),
                                ..posing
                            }
                        });
                        self.layer_surface(surface, layer, alpha * shown, raised, posing);
                    }
                    None => self.layer_surface(surface, layer, alpha, raised, posing),
                }
                if let Some((scrim, dark)) = shell.layer_scrim(output, namespace, self.now) {
                    self.darken(output, scrim, dark);
                }
            }
        }
    }

    fn keyboard_over_lock(&mut self, output: &Output, shell: &Shell) {
        if self.blackout.is_some() {
            return;
        }
        let map = map_of(output);
        for surface in stacked(&map, Layer::Overlay)
            .iter()
            .filter(|surface| on_screen_keyboard::over_lock(surface))
        {
            let alpha = shell.layer_shown(surface.namespace(), output, self.now);
            self.layer_surface(surface, Layer::Overlay, alpha, 0, Posing::default());
        }
    }

    fn layer_surface(
        &mut self,
        surface: &LayerSurface,
        layer: Layer,
        alpha: f32,
        raised: i32,
        posing: Posing,
    ) {
        let Some(geometry) = layer_geometry(surface).filter(|_| alpha > 0.0) else {
            return;
        };
        if self.blackout.is_some() && surface.prompt() {
            self.shape(RoundedRect::new(
                scene::surface_id(surface.wl_surface()),
                geometry.to_f64(),
                BLACK,
                Radii::default(),
                alpha,
            ));
            return;
        }
        let origin = geometry.loc - Point::from((0, raised));
        let scale = self.place.scale;
        let physical = |at: Point<i32, Logical>| at.to_physical_precise_round(scale).to_f64();
        if !BELOW.contains(&layer) {
            for (popup, offset) in popups_of(surface.wl_surface()) {
                let at = physical(origin + offset);
                self.posed_surface_tree(popup.wl_surface(), at, alpha, posing);
            }
        }
        self.posed_surface_tree(surface.wl_surface(), physical(origin), alpha, posing);
    }

    fn card_layers(&mut self, output: &Output, shell: &Shell, card: &CardShown, cover: f32) {
        let map = map_of(output);
        let area = output_area(output);
        let stretch = Scale::from((
            card.frame.size.w / f64::from(area.size.w.max(1)),
            card.frame.size.h / f64::from(area.size.h.max(1)),
        ));
        let posing = Posing {
            origin: Point::default(),
            stretch,
            moved: self.place.physical(card.frame.loc).to_i32_round().to_f64(),
            within: None,
        };
        let shape = self.place.physical_rect(card.frame);
        let radii = Radii::all(card.radius).scaled(self.place.scale.x);
        let in_place = posing.in_place();
        for &layer in &BELOW {
            for surface in &stacked(&map, layer) {
                let alpha =
                    shell.layer_shown(surface.namespace(), output, self.now) * card.alpha * cover;
                let Some(geometry) = layer_geometry(surface).filter(|_| alpha > 0.0) else {
                    continue;
                };
                let origin = geometry
                    .loc
                    .to_physical_precise_round(self.place.scale)
                    .to_f64();
                let elements = self.tree(surface.wl_surface(), origin, alpha, posing);
                let sdr = self.target.sdr;
                self.elements.extend(
                    elements
                        .into_iter()
                        .map(|element| rounded_surface(element, shape, radii, in_place, sdr)),
                );
            }
        }
    }

    fn desktop_menus(&mut self, output: &Output, shell: &Shell) {
        let map = map_of(output);
        for &layer in &BELOW {
            for surface in &stacked(&map, layer) {
                let alpha = shell.layer_shown(surface.namespace(), output, self.now);
                let Some(geometry) = layer_geometry(surface).filter(|_| alpha > 0.0) else {
                    continue;
                };
                let origin = geometry.loc;
                for (popup, offset) in popups_of(surface.wl_surface()) {
                    let at = (origin + offset)
                        .to_physical_precise_round(self.place.scale)
                        .to_f64();
                    self.surface_tree(popup.wl_surface(), at, alpha);
                }
            }
        }
    }

    fn lock(&mut self, output: &Output, locked: Option<&Locked>) -> bool {
        let Some(locked) = locked else {
            return false;
        };
        let shown = locked.shown(self.now);
        let size = output_area(output)
            .size
            .to_physical_precise_round(self.place.scale);
        if self.blackout.is_some() {
            self.solid(locked.cover, Rectangle::from_size(size), BLACK);
            return true;
        }
        if let Some(surface) = locked.surface_on(output) {
            self.surface_tree(surface, Point::default(), shown);
        }
        let cover = locked.cover_color().map(|channel| channel * shown);
        self.solid(locked.cover, Rectangle::from_size(size), cover);
        shown >= 1.0
    }

    fn cursor(&mut self, cursor: &Cursor, pointer: Point<f64, Logical>) {
        match &cursor.shown() {
            cursor::CursorImage::Hidden => {}
            cursor::CursorImage::Surface(surface) => {
                if !surface.is_alive() {
                    return;
                }
                let hotspot = crate::seat::cursor::hotspot(surface);
                let origin = self
                    .place
                    .physical(pointer - hotspot.to_f64())
                    .to_i32_round()
                    .to_f64();
                self.surface_tree(surface, origin, 1.0);
            }
            cursor::CursorImage::Named(icon) => {
                let Some(frame) = cursor.frame(*icon, self.now) else {
                    return;
                };
                self.pixels(&frame.buffer, pointer - frame.hotspot.to_f64(), None, 1.0);
            }
        }
    }

    fn drag_icon(&mut self, icon: &DragIcon, pointer: Point<f64, Logical>) {
        let place = self.place;
        let origin = (pointer - place.origin.to_f64() + icon.offset.to_f64())
            .to_physical_precise_round(place.scale)
            .to_f64();
        self.surface_tree(&icon.surface, origin, 1.0);
    }

    fn method_popup(&mut self, surface: &WlSurface, at: Point<i32, Logical>) {
        let place = self.place;
        let origin = (at - place.origin)
            .to_physical_precise_round(place.scale)
            .to_f64();
        self.surface_tree(surface, origin, 1.0);
    }

    fn surfaces(&mut self, window: &mut Window, framing: &Framing) {
        let place = self.place;
        let alpha = framing.pose.alpha;
        // Surfaces are drawn where the window really is, then moved and
        // stretched to where it shows.
        let real_origin = place
            .physical(framing.real_content.loc.to_f64())
            .to_i32_round();
        let size = framing.real_content.size;
        let posing = Posing {
            origin: real_origin.to_f64(),
            stretch: Scale::from((
                framing.content.size.w / f64::from(size.w.max(1)),
                framing.content.size.h / f64::from(size.h.max(1)),
            )),
            moved: (place.physical(framing.content.loc).to_i32_round() - real_origin).to_f64(),
            within: None,
        };
        let surface_origin = |offset: Point<i32, Logical>| {
            (framing.real_content.loc - place.origin + offset)
                .to_physical_precise_round(place.scale)
                .to_f64()
        };

        for (popup, offset) in popups_of(window.wl_surface()) {
            let origin = surface_origin(offset);
            self.posed_surface_tree(popup.wl_surface(), origin, alpha, posing);
        }

        self.titlebar(window, framing);

        let in_place = posing.in_place();
        // A tile whose client has yet to take a smaller size asked of it is
        // cut to that size, not drawn over the tiles beside it.
        let asked = window
            .asked_content()
            .filter(|_| in_place)
            .and_then(|asked| framing.content.intersection(asked.to_f64()));
        let shape = place.physical_rect(asked.unwrap_or(framing.content));
        // A window with glass of its own draws its own shape and shadow.
        let own_shape = !window.gets_shadow() && self.rounded.is_none();
        let radii = if let Some(radius) = self.rounded {
            Radii::all(radius)
        } else if own_shape {
            Radii::default()
        } else if framing.over_room {
            let radius = if framing.under_room {
                0.0
            } else {
                framing.radius()
            };
            Radii {
                top_left: radius,
                top_right: radius,
                ..Radii::default()
            }
        } else if window.decorated && framing.titlebar > 0.0 || framing.under_room {
            Radii::bottom(framing.radius())
        } else {
            Radii::all(framing.radius())
        }
        .scaled(place.scale.x);
        let surfaces = self.shaped_tree(
            window.wl_surface(),
            surface_origin(framing.surface_offset),
            alpha,
            posing,
            (!own_shape).then_some((shape, radii)),
        );
        let conversions = conversions(window.wl_surface(), self.target);
        let own = scene::surface_id(window.wl_surface());
        let content = edges(place.physical_rect(framing.content));
        let clip = edges(shape);
        for element in surfaces {
            let conversion = conversions
                .iter()
                .find(|(id, _)| *id == element.id)
                .map(|&(_, conversion)| conversion);
            // A surface reaching out of the window, a menu some clients draw
            // on a surface of its own, is not the window's to round or cut;
            // one over most of it is what the client draws its window on, as
            // browsers do, larger than it for a while as it shrinks.
            let reaching_out = element.id != own
                && !lies_within(element.geometry, content)
                && !covers_most(element.geometry, content);
            let radii = if reaching_out {
                Radii::default()
            } else {
                radii
            };
            let element = rounded_surface(element, shape, radii, in_place, conversion);
            // What a client draws outside its geometry, a shadow or a
            // margin of its own, is not shown.
            self.elements.push(if own_shape || reaching_out {
                element
            } else {
                element.clipped(clip)
            });
        }
    }

    fn titlebar(&mut self, window: &mut Window, framing: &Framing) {
        if window.titlebar_height() == 0 {
            return;
        }
        let drawn = crate::titlebar::Content {
            width: framing.real_content.size.w,
            title: window.title(),
            active: window.in_use.value(self.now) as f32,
            maximized: window.maximized(),
            round: framing.pose.round as f32,
            buttons: window.buttons.map(|button| button.value(self.now) as f32),
        };
        let frame = framing.pose.frame;
        let area = Rectangle::new(frame.loc, (frame.size.w, framing.titlebar).into());
        let bar = Size::from((f64::from(drawn.width), f64::from(crate::titlebar::HEIGHT)));
        let stretch = (area.size.w / bar.w, area.size.h / bar.h);
        let posed = frame != window.frame().to_f64();
        let typesetter = self.typesetter;
        let (paint, title) = window.titlebar.draw(self.look, &drawn, typesetter);
        if let Some((title, color, shows)) = title {
            // Stretched only when posed, so that a title as it is is placed
            // on the pixels it was set for.
            let stretch = if posed { stretch } else { (1.0, 1.0) };
            let at = area.loc + Point::from((title.at.x * stretch.0, title.at.y * stretch.1));
            self.text(&title.text, at, stretch, color, framing.pose.alpha * shows);
        }
        let maximize = if paint.maximized {
            "window-restore-symbolic"
        } else {
            "window-maximize-symbolic"
        };
        let buttons = [
            (paint.close, "window-close-symbolic"),
            (paint.maximize, maximize),
            (paint.minimize, "window-minimize-symbolic"),
        ];
        let pixels = (ICON_SIZE * self.place.scale.x).ceil() as u32;
        let mut glyphs = [false; 3];
        for (((center, name), id), glyph) in buttons
            .into_iter()
            .zip(&window.ids.buttons)
            .zip(&mut glyphs)
        {
            let Some(center) = center else {
                continue;
            };
            let Some(icon) = self.assets.theme_icons.icon(&[name], (pixels, pixels)) else {
                *glyph = true;
                continue;
            };
            let middle = Point::<f64, Logical>::from((f64::from(center), bar.h / 2.0));
            let corner = middle - Point::from((ICON_SIZE / 2.0, ICON_SIZE / 2.0));
            let at = area.loc - self.place.origin.to_f64()
                + Point::from((corner.x * stretch.0, corner.y * stretch.1));
            self.icon(
                *id,
                icon.texture,
                Rectangle::new(at, (ICON_SIZE * stretch.0, ICON_SIZE * stretch.1).into()),
                paint.foreground,
                framing.pose.alpha,
            );
        }
        let mut paint = paint;
        paint.background = self.target.color(paint.background);
        paint.foreground = self.target.color(paint.foreground);
        self.elements.push(titlebar::titlebar(
            window.ids.titlebar,
            (
                Rectangle::new(area.loc - self.place.origin.to_f64(), area.size),
                self.place.scale,
            ),
            bar,
            &paint,
            glyphs,
            framing.pose.alpha,
        ));
    }
}

fn conversions(root: &WlSurface, target: &Target) -> Vec<(Id, Conversion)> {
    let mut found = Vec::new();
    with_surface_tree_downward(
        root,
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            let description = states
                .cached_state
                .get::<SurfaceColor>()
                .current()
                .description;
            if let Some(conversion) = target.conversion(description.as_ref()) {
                found.push((scene::surface_id_of(states), conversion));
            }
        },
        |_, _, ()| true,
    );
    found
}

fn within_corners(shape: Rectangle<f64, Physical>, radius: f64) -> Vec<Rectangle<i32, Physical>> {
    let (left, top) = (shape.loc.x.ceil() + 1.0, shape.loc.y.ceil() + 1.0);
    let right = (shape.loc.x + shape.size.w).floor() - 1.0;
    let bottom = (shape.loc.y + shape.size.h).floor() - 1.0;
    let round = radius.max(0.0).ceil();
    let rect = |left: f64, top: f64, right: f64, bottom: f64| {
        (right > left && bottom > top).then(|| {
            Rectangle::new(
                (left as i32, top as i32).into(),
                ((right - left) as i32, (bottom - top) as i32).into(),
            )
        })
    };
    [
        rect(left + round, top, right - round, bottom),
        rect(left, top + round, right, bottom - round),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn covers_most(surface: Rectangle<i32, Physical>, content: Rectangle<i32, Physical>) -> bool {
    let area = |rect: Rectangle<i32, Physical>| i64::from(rect.size.w) * i64::from(rect.size.h);
    surface
        .intersection(content)
        .is_some_and(|both| 2 * area(both) > area(content))
}

fn lies_within(surface: Rectangle<i32, Physical>, content: Rectangle<i32, Physical>) -> bool {
    Rectangle::new(
        content.loc - Point::from((1, 1)),
        content.size + Size::from((2, 2)),
    )
    .contains_rect(surface)
}

/// A surface and where its origin is in the layout.
pub type SurfaceHit = (WlSurface, Point<f64, Logical>);

/// Whether a point in the layout falls on one of the window's surfaces, and
/// where in it.
pub fn surface_under(window: &Window, point: Point<f64, Logical>) -> Option<SurfaceHit> {
    let geometry = window.geometry();
    let origin = (window.content_origin() - geometry.loc).to_f64();
    let within = point - origin;
    if window.decorated
        && !Rectangle::new(geometry.loc, geometry.size)
            .to_f64()
            .contains(within)
    {
        return None;
    }
    // What its rounding cuts away is not the client's, but its popups may
    // reach over it.
    let rounded_away = window.frame().to_f64().contains(point) && !window.holds(point);
    tree_under(window.wl_surface(), within, geometry.loc, !rounded_away)
        .map(|(surface, location)| (surface, origin + location.to_f64()))
}

/// The topmost surface holding `point` of the popups of `root`, which they
/// are placed from `popups_from` in, then, with `own`, of its own tree; and
/// where that surface's origin is, all from the origin of `root`.
pub fn tree_under(
    root: &WlSurface,
    point: Point<f64, Logical>,
    popups_from: Point<i32, Logical>,
    own: bool,
) -> Option<(WlSurface, Point<i32, Logical>)> {
    popups_of(root)
        .into_iter()
        .find_map(|(popup, location)| {
            scene::under(popup.wl_surface(), point, popups_from + location)
        })
        .or_else(|| {
            own.then(|| scene::under(root, point, Point::default()))
                .flatten()
        })
}

fn straight([red, green, blue, alpha]: [f32; 4]) -> [f32; 4] {
    if alpha <= 0.0 {
        return [0.0; 4];
    }
    [red / alpha, green / alpha, blue / alpha, alpha]
}
