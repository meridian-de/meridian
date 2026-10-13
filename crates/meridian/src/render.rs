//! What an output shows, as render elements, topmost first.

pub mod bounded;
pub mod glass;
pub mod lamp;
pub mod loupe;
pub mod rounded;
pub mod shadow;
pub mod snapshot;
pub mod target;
pub mod titlebar;
pub mod wallpaper;

use std::time::Instant;

use anyhow::Context;
use smithay::{
    backend::renderer::{
        Renderer, Texture,
        element::{
            AsRenderElements, Element, Id, Kind,
            memory::MemoryRenderBufferRenderElement,
            solid::SolidColorRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            texture::TextureRenderElement,
            utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
        utils::{CommitCounter, RendererSurfaceStateUserData},
    },
    desktop::{LayerMap, LayerSurface, PopupManager, WindowSurfaceType, layer_map_for_output},
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::{
        compositor::{TraversalAction, with_states, with_surface_tree_downward},
        shell::wlr_layer::Layer,
    },
};

use self::{
    bounded::Bounded,
    glass::{GlassElement, GlassShaders},
    lamp::{LampElement, LampShader},
    loupe::{LoupeElement, LoupeShader},
    rounded::{Radii, RoundedRect, RoundedSurface, RoundedTexture, Shaders},
    shadow::{Cast, Shadows, SliceIds},
    target::{Target, Targeted},
    titlebar::{ButtonIcon, ICON_SIZE, TitlebarShader, TitlebarShape},
    wallpaper::WallpaperShaders,
};
use crate::{
    animation::Pose,
    blackout::Prompt,
    color::{Conversion, management::SurfaceColor},
    cursor::Cursor,
    curtain::Curtain,
    glass::CardGlass,
    layers::{BELOW, stacked},
    lock::Locked,
    on_screen_keyboard,
    overview::{self, CardShown, Overview, WorkspaceThumbnail},
    performance,
    settings::{BACKDROP, Look},
    shell::output_area,
    snap_layouts::{self, SnapLayouts},
    state::{Closing, DragIcon, Shell},
    switcher::{self, Switcher},
    theme_fade::{self, ThemeFade},
    tiling::Snapping,
    touch_gestures::{self, BackArrow, BottomHandle},
    window::{CORNER_RADIUS, Window, WindowId},
    workspaces::{Row, SCRATCHPAD, WorkspaceId},
};

const DIM: f32 = 0.3;
const SNAP_PREVIEW: f32 = 0.35;

/// A surface moved and stretched along with the window it belongs to.
pub type Posed<E> = RelocateRenderElement<RescaleRenderElement<E>>;

smithay::backend::renderer::element::render_elements! {
    pub OutputElement<=GlesRenderer>;
    Surface = Posed<WaylandSurfaceRenderElement<GlesRenderer>>,
    Content = Posed<RoundedSurface>,
    Clipped = CropRenderElement<Posed<RoundedSurface>>,
    Buffer = MemoryRenderBufferRenderElement<GlesRenderer>,
    Texture = TextureRenderElement<GlesTexture>,
    Shape = RoundedRect,
    Card = RoundedTexture,
    Titlebar = TitlebarShape,
    Icon = ButtonIcon,
    Solid = SolidColorRenderElement,
    Glass = GlassElement,
    Lamp = LampElement,
    Loupe = LoupeElement,
    Bounded = Bounded,
    TargetedSurface = Targeted<Posed<WaylandSurfaceRenderElement<GlesRenderer>>>,
    TargetedBuffer = Targeted<MemoryRenderBufferRenderElement<GlesRenderer>>,
    TargetedTexture = Targeted<TextureRenderElement<GlesTexture>>,
}

/// What drawing windows takes besides the renderer.
#[derive(Debug)]
pub struct Assets {
    pub shaders: Shaders,
    pub shadows: Shadows,
    pub glass: GlassShaders,
    pub lamp: LampShader,
    pub loupe: LoupeShader,
    pub wallpaper: WallpaperShaders,
    pub titlebar: TitlebarShader,
}

impl Assets {
    /// # Errors
    /// When the renderer refuses a shader or an image.
    pub fn new(renderer: &mut GlesRenderer) -> anyhow::Result<Self> {
        Ok(Self {
            shaders: Shaders::compile(renderer).context("compiling the shaders")?,
            shadows: Shadows::new(renderer).context("baking the shadows")?,
            glass: GlassShaders::compile(renderer).context("compiling the glass shaders")?,
            lamp: LampShader::compile(renderer).context("compiling the lamp shader")?,
            loupe: LoupeShader::compile(renderer).context("compiling the loupe shader")?,
            wallpaper: WallpaperShaders::compile(renderer)
                .context("compiling the wallpaper shaders")?,
            titlebar: TitlebarShader::compile(renderer).context("compiling the titlebar shader")?,
        })
    }
}

fn spliced(source: &str) -> String {
    const PIECES: [(&str, &str); 8] = [
        ("//_SAMPLED_", include_str!("render/shaders/sampled.glsl")),
        ("//_SHAPE_", include_str!("render/shaders/shape.glsl")),
        ("//_DEBUG_", include_str!("render/shaders/debug.glsl")),
        ("//_COVERAGE_", include_str!("render/shaders/coverage.glsl")),
        ("//_GAUSS_", include_str!("render/shaders/gauss.glsl")),
        ("//_LIGHT_", include_str!("render/shaders/light.glsl")),
        ("//_DITHER_", include_str!("render/shaders/dither.glsl")),
        ("//_COLOR_", include_str!("render/shaders/color.glsl")),
    ];
    PIECES
        .iter()
        .fold(source.to_owned(), |source, (mark, piece)| {
            source.replace(mark, piece)
        })
}

#[derive(Debug, Clone, Copy)]
struct Place {
    origin: Point<i32, Logical>,
    scale: Scale<f64>,
}

impl Place {
    fn physical(&self, point: Point<f64, Logical>) -> Point<f64, Physical> {
        (point - self.origin.to_f64()).to_physical(self.scale)
    }

    fn physical_rect(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Physical> {
        Rectangle::new(self.physical(rect.loc), rect.size.to_physical(self.scale))
    }
}

/// The ids a card Meridian draws itself is drawn by: its fill, which its
/// glass goes under, its rim and shines, and its shadow.
#[derive(Debug)]
pub struct CardIds {
    pub fill: Id,
    pub rims: [Id; 3],
    pub shadow: SliceIds,
}

impl CardIds {
    pub fn new() -> Self {
        Self {
            fill: Id::new(),
            rims: std::array::from_fn(|_| Id::new()),
            shadow: std::array::from_fn(|_| Id::new()),
        }
    }
}

impl Default for CardIds {
    fn default() -> Self {
        Self::new()
    }
}

/// What an output shows, the cursor too when `cursor`, and where among it
/// the wallpaper starts.
#[expect(
    clippy::too_many_lines,
    reason = "the layers of an output, bottom to top, in the order they stack"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output, what it shows and what it is drawn in"
)]
pub fn output_elements(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    output: &Output,
    target: &Target,
    shell: &mut Shell,
    now: Instant,
    cursor: bool,
    blackout: Option<&[WindowId]>,
) -> (Vec<OutputElement>, usize) {
    let dimmed: Vec<f32> = shell
        .windows
        .iter()
        .map(|window| window.dimmed.value(now) as f32)
        .collect();
    let windows_ids: Vec<WindowId> = shell.windows.iter().map(|window| window.id).collect();
    let place = Place {
        origin: output.current_location(),
        scale: Scale::from(output.current_scale().fractional_scale()),
    };
    let mut painter = Painter {
        renderer,
        assets,
        look: &shell.desktop.look,
        place,
        target,
        now,
        elements: Vec::new(),
        blackout,
        spaces: Vec::new(),
    };
    painter.curtain(output, shell.curtain.as_ref());
    if cursor {
        painter.cursor(&shell.cursor, shell.pointer);
    }
    painter.performance(
        output,
        shell.performance.panel.as_ref(),
        shell.desktop.glass,
    );
    painter.back_arrow(output, shell.back_arrow.as_ref(), shell.desktop.glass);
    painter.bottom_handle(output, shell.bottom_handle.as_ref());
    painter.theme_fade(output, shell.theme_fade.as_ref());
    if shell.locked.is_some() {
        painter.keyboard_over_lock(output, shell);
    }
    if painter.lock(output, shell.locked.as_ref()) {
        let none = painter.elements.len();
        return (
            target::convert(painter.elements, target, &assets.shaders, &painter.spaces),
            none,
        );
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
            let element = leaving
                .snapshot
                .element(painter.renderer, painter.place, pose);
            painter.elements.push(OutputElement::Texture(element));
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
    let snapping = shell.snapping.as_ref();
    let overview = shell.overview.as_ref();
    let selected = overview.and_then(|overview| {
        let id = overview.selected()?;
        let window = windows.iter().find(|window| window.id == id)?;
        let pose = overview.pose(id, now, window.pose(now))?;
        Some((id, pose, f64::from(window.frame().size.w)))
    });
    if let (Some(overview), Some((_, pose, _))) = (overview, selected) {
        painter.overview_title(overview, pose);
    }
    // Topmost first, so each goes right after the window it stays under.
    let closings_under = |painter: &mut Painter, above: Option<WindowId>| {
        let stays = |closing: &&Closing| match closing.under {
            Some(id) if windows_ids.contains(&id) => Some(id) == above,
            _ => above.is_none(),
        };
        let shown = |closing: &&Closing| painter.blackout.is_none() || !closing.kept_out;
        for closing in gone.iter().rev().filter(stays).filter(shown) {
            let pose = closing.motion.pose(painter.now, closing.snapshot.pose());
            let element = closing
                .snapshot
                .element(painter.renderer, painter.place, pose);
            painter.elements.push(OutputElement::Texture(element));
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
            painter.scratchpad_glass(output, pane, glass);
            painter.elements.append(&mut under_glass);
        }
        leaving_over(&mut painter, Some(window.id));
        let spread = overview.and_then(|open| open.pose(window.id, now, window.pose(now)));
        let offset = workspaces.window_offset(window, output, now);
        if let (Some(pose), Some(overview)) = (spread, overview) {
            let selected = selected.filter(|_| lifted(window.id));
            if pose.frame.overlaps(output_area(output).to_f64()) {
                painter.spread_window(window, pose, dimmed, overview, selected);
            }
        } else if let Some(offset) = offset.filter(|_| window.drawn()) {
            let opacity = workspaces.window_opacity(window, now);
            painter.window_on_workspace(window, dimmed, output, offset, opacity);
        }
        if let Some(snapping) = snapping.filter(|snapping| snapping.window == window.id) {
            painter.snap_preview(snapping, glass);
        }
        closings_under(&mut painter, Some(window.id));
    }
    if let Some(pane) = scratchpad {
        painter.scratchpad_glass(output, pane, glass);
        painter.elements.append(&mut under_glass);
    }
    if let Some(overview) = overview {
        let ringed = [
            workspaces.row(&output.name()).map(Row::active),
            overview.drop_target(shell.pointer, now),
        ];
        painter.overview_backdrop(output, overview, shell, bounds, &ringed);
    }
    // In the overview they are in the cards, which shrink with them.
    if overview.is_none_or(|overview| overview.cards(output, now).is_empty()) {
        painter.layers(output, &BELOW, shell);
    }
    let wallpaper = painter.elements.len();
    painter.wallpaper(output, shell, bounds);
    (
        target::convert(painter.elements, target, &assets.shaders, &painter.spaces),
        wallpaper,
    )
}

/// The pointer's image by itself, its top left corner at the origin.
pub struct CursorImage {
    pub elements: Vec<RelocateRenderElement<OutputElement>>,
    /// Where the image is around the pointer, which is at the origin.
    pub area: Rectangle<i32, Physical>,
}

/// The pointer's image at `scale`. None while it is hidden.
pub fn cursor_image(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    shell: &Shell,
    scale: f64,
    now: Instant,
) -> Option<CursorImage> {
    let scale = Scale::from(scale);
    let mut painter = Painter {
        renderer,
        assets,
        look: &shell.desktop.look,
        target: &Target::SDR,
        place: Place {
            origin: Point::default(),
            scale,
        },
        now,
        elements: Vec::new(),
        blackout: None,
        spaces: Vec::new(),
    };
    painter.cursor(&shell.cursor, Point::default());
    let area = painter
        .elements
        .iter()
        .map(|element| element.geometry(scale))
        .reduce(Rectangle::merge)?;
    let elements = painter
        .elements
        .into_iter()
        .map(|element| {
            RelocateRenderElement::from_element(
                element,
                Point::default() - area.loc,
                Relocate::Relative,
            )
        })
        .collect();
    Some(CursorImage { elements, area })
}

fn window_surface_elements(
    renderer: &mut GlesRenderer,
    surface: &WlSurface,
    location: Point<i32, Physical>,
    scale: Scale<f64>,
    alpha: f32,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    if surface.is_alive() {
        return render_elements_from_surface_tree(
            renderer,
            surface,
            location,
            scale,
            alpha,
            Kind::Unspecified,
        );
    }
    with_states(surface, |states| {
        let offset = states
            .data_map
            .get::<RendererSurfaceStateUserData>()?
            .lock()
            .ok()?
            .view()?
            .offset
            .to_f64()
            .to_physical(scale);
        WaylandSurfaceRenderElement::from_surface(
            renderer,
            surface,
            states,
            location.to_f64() + offset,
            alpha,
            Kind::Unspecified,
        )
        .ok()
        .flatten()
    })
    .into_iter()
    .collect()
}

struct Painter<'a> {
    renderer: &'a mut GlesRenderer,
    assets: &'a Assets,
    look: &'a Look,
    place: Place,
    target: &'a Target,
    now: Instant,
    elements: Vec<OutputElement>,
    blackout: Option<&'a [WindowId]>,
    spaces: Vec<(Id, Conversion)>,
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
}

impl Framing {
    fn new(window: &Window, pose: Pose) -> Self {
        let real = window.frame();
        let decor = if pose.whole && real.size.w > 0 {
            pose.frame.size.w / f64::from(real.size.w)
        } else {
            1.0
        };
        let titlebar = f64::from(window.titlebar_height()) * decor;
        let geometry = window.surface.geometry();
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
        }
    }

    fn radius(&self) -> f64 {
        f64::from(CORNER_RADIUS) * self.decor * self.pose.round
    }
}

fn whole(texture: &GlesTexture) -> Rectangle<f64, Logical> {
    Rectangle::from_size(texture.size().to_logical(1, Transform::Normal).to_f64())
}

impl Painter<'_> {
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
        let bounds = self.place.physical_rect(slid).to_i32_round();
        let drawn = self.elements.split_off(start);
        self.elements.extend(
            drawn
                .into_iter()
                .map(|element| OutputElement::Bounded(Bounded::new(element, bounds))),
        );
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
            let element = lamp.element(&self.assets.lamp, self.place, along, self.now);
            self.elements.push(OutputElement::Lamp(element));
            return;
        }
        let reshaping = window.motion.and_then(|motion| motion.reshaping(self.now));
        if let (Some(before), Some(share)) = (&window.reshaped, reshaping) {
            let elements = before.elements(self.renderer, self.place, pose, share as f32);
            self.elements
                .extend(elements.into_iter().map(OutputElement::Texture));
        }
        let framing = Framing::new(window, pose);
        if dimmed > 0.0 {
            self.dim(window, &framing, dimmed);
        }
        self.surfaces(window, &framing);
        if window.gets_shadow() && pose.round > 0.0 {
            self.shadow(window, &framing);
        }
    }

    fn scratchpad_glass(&mut self, output: &Output, (pane, alpha): (&Id, f32), glass: bool) {
        let area = Rectangle::from_size(output_area(output).size.to_f64());
        let tint = if glass {
            CardGlass::for_look(self.look).backdrop
        } else {
            SCRATCHPAD_DIM
        };
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            pane.clone(),
            &self.assets.shaders,
            area,
            tint,
            Radii::default(),
            alpha,
        )));
    }

    fn blacked_out(&mut self, window: &Window, pose: Pose) {
        let framing = Framing::new(window, pose);
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            window.ids.blackout.clone(),
            &self.assets.shaders,
            Rectangle::new(pose.frame.loc - self.place.origin.to_f64(), pose.frame.size),
            BLACK,
            Radii::all(framing.radius()),
            pose.alpha,
        )));
        if window.gets_shadow() && pose.round > 0.0 {
            self.shadow(window, &framing);
        }
    }

    fn shadow(&mut self, window: &Window, framing: &Framing) {
        let alpha = framing.pose.alpha * framing.pose.round as f32;
        let in_use = window.in_use.value(self.now) as f32;
        let looks = [(true, in_use), (false, 1.0 - in_use)];
        for (active, share) in looks.into_iter().filter(|&(_, share)| share > 0.0) {
            self.elements.extend(
                self.assets
                    .shadows
                    .elements(
                        self.renderer,
                        &window.ids.shadow[usize::from(active)],
                        Cast::Window { active },
                        framing.pose.frame,
                        framing.decor,
                        (self.place.origin, self.place.scale),
                        alpha * share,
                    )
                    .into_iter()
                    .map(OutputElement::Texture),
            );
        }
    }

    fn dim(&mut self, window: &Window, framing: &Framing, dimmed: f32) {
        let frame = framing.pose.frame;
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            window.ids.dim.clone(),
            &self.assets.shaders,
            Rectangle::new(frame.loc - self.place.origin.to_f64(), frame.size),
            [0.0, 0.0, 0.0, DIM],
            Radii::all(framing.radius()),
            framing.pose.alpha * dimmed,
        )));
    }

    fn snap_preview(&mut self, snapping: &Snapping, glass: bool) {
        let preview = snapping.preview(self.now);
        let area = Rectangle::new(preview.loc - self.place.origin.to_f64(), preview.size);
        let radii = Radii::all(f64::from(CORNER_RADIUS));
        let opacity = snapping.opacity(self.now) as f32;
        if glass {
            self.card_shadow(&snapping.shadow_ids, preview, CORNER_RADIUS, opacity);
            let tint = CardGlass::for_look(self.look).tint;
            self.glass_pane(
                (&snapping.id, &snapping.rim_ids),
                area,
                radii,
                tint,
                opacity,
            );
            return;
        }
        let [r, g, b, _] = self.look.accent;
        let alpha = SNAP_PREVIEW;
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            snapping.id.clone(),
            &self.assets.shaders,
            area,
            [r * alpha, g * alpha, b * alpha, alpha],
            radii,
            opacity,
        )));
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
                self.elements.push(OutputElement::Shape(RoundedRect::new(
                    thumbnail.element.clone(),
                    &self.assets.shaders,
                    Rectangle::new(thumbnail.frame.loc - origin, thumbnail.frame.size),
                    BLACK,
                    Radii::default(),
                    alpha,
                )));
                continue;
            }
            self.elements.push(OutputElement::Texture(
                TextureRenderElement::from_static_texture(
                    thumbnail.element.clone(),
                    self.renderer.context_id(),
                    self.place.physical(thumbnail.frame.loc),
                    texture.clone(),
                    1,
                    Transform::Normal,
                    Some(alpha),
                    Some(whole(texture)),
                    Some(thumbnail.frame.size.to_i32_round()),
                    None,
                    Kind::Unspecified,
                ),
            ));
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
            if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                self.renderer,
                self.place.physical(at),
                &title.text,
                Some(alpha),
                None,
                None,
                Kind::Unspecified,
            ) {
                self.elements.push(OutputElement::Buffer(element));
            }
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
            let tint = CardGlass::for_look(self.look).selected;
            if glass {
                let ids = (&switcher.highlight_id, &switcher.highlight_rim_ids);
                self.glass_pane(ids, area, radii, tint, alpha);
            } else {
                self.elements.push(OutputElement::Shape(RoundedRect::new(
                    switcher.highlight_id.clone(),
                    &self.assets.shaders,
                    area,
                    tint,
                    radii,
                    alpha,
                )));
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

    fn back_arrow(&mut self, output: &Output, arrow: Option<&BackArrow>, glass: bool) {
        let Some(arrow) = arrow.filter(|arrow| &arrow.output == output) else {
            return;
        };
        let shown = arrow.shown() as f32;
        if shown <= 0.0 {
            return;
        }
        let frame = arrow.frame();
        let pixels = (ICON_SIZE * self.place.scale.x).ceil() as u32;
        let icon = self.assets.titlebar.icon(
            self.renderer,
            &self.look.icon_theme,
            "go-previous-symbolic",
            pixels,
        );
        if let Some(texture) = icon {
            let middle = frame.loc + Point::from((frame.size.w / 2.0, frame.size.h / 2.0));
            let corner = middle - Point::from((ICON_SIZE / 2.0, ICON_SIZE / 2.0));
            let color = if self.look.dark {
                [1.0, 1.0, 1.0, 1.0]
            } else {
                [0.0, 0.0, 0.0, 0.8]
            };
            self.elements.push(OutputElement::Icon(ButtonIcon::new(
                arrow.icon.clone(),
                CommitCounter::default(),
                &self.assets.titlebar,
                texture,
                Rectangle::new(
                    corner - self.place.origin.to_f64(),
                    (ICON_SIZE, ICON_SIZE).into(),
                ),
                color,
                shown,
            )));
        }
        self.card(
            &arrow.card,
            frame,
            touch_gestures::ARROW_SIZE / 2.0,
            shown,
            glass,
        );
    }

    fn bottom_handle(&mut self, output: &Output, handle: Option<&BottomHandle>) {
        let Some(handle) = handle.filter(|handle| &handle.output == output) else {
            return;
        };
        let frame = handle.frame();
        let color = if self.look.dark {
            [1.0, 1.0, 1.0, 1.0]
        } else {
            [0.0, 0.0, 0.0, 0.8]
        };
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            handle.id.clone(),
            &self.assets.shaders,
            Rectangle::new(frame.loc - self.place.origin.to_f64(), frame.size),
            color,
            Radii::all(frame.size.h / 2.0),
            1.0,
        )));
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
            let tint = CardGlass::for_look(self.look).tint;
            self.glass_pane((&ids.fill, &ids.rims), area, radii, tint, alpha);
        } else {
            self.plain_card((&ids.fill, &ids.rims), area, radii, alpha);
        }
    }

    fn card_shadow(
        &mut self,
        ids: &SliceIds,
        frame: Rectangle<f64, Logical>,
        radius: i32,
        alpha: f32,
    ) {
        self.elements.extend(
            self.assets
                .shadows
                .elements(
                    self.renderer,
                    ids,
                    Cast::Card { radius },
                    frame,
                    1.0,
                    (self.place.origin, self.place.scale),
                    alpha,
                )
                .into_iter()
                .map(OutputElement::Texture),
        );
    }

    fn plain_card(
        &mut self,
        (fill_id, rims): (&Id, &[Id; 3]),
        area: Rectangle<f64, Logical>,
        radii: Radii,
        alpha: f32,
    ) {
        let look = CardGlass::for_look(self.look);
        self.elements.push(OutputElement::Shape(
            RoundedRect::new(
                rims[0].clone(),
                &self.assets.shaders,
                area,
                look.plain_rim,
                radii,
                alpha,
            )
            .hollowed([1.0; 4]),
        ));
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            fill_id.clone(),
            &self.assets.shaders,
            area,
            look.plain,
            radii,
            alpha,
        )));
    }

    fn glass_pane(
        &mut self,
        (tint_id, rims): (&Id, &[Id; 3]),
        area: Rectangle<f64, Logical>,
        radii: Radii,
        tint: [f32; 4],
        alpha: f32,
    ) {
        let rim = CardGlass::for_look(self.look).rim;
        // All round, then moved down and up by a pixel.
        let insets = [[1.0; 4], [0.0, 1.0, 0.0, -1.0], [0.0, -1.0, 0.0, 1.0]];
        for ((id, color), inset) in rims.iter().zip(rim).zip(insets) {
            self.elements.push(OutputElement::Shape(
                RoundedRect::new(id.clone(), &self.assets.shaders, area, color, radii, alpha)
                    .hollowed(inset),
            ));
        }
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            tint_id.clone(),
            &self.assets.shaders,
            area,
            tint,
            radii,
            alpha,
        )));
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
        let [r, g, b, _] = self.look.accent;
        for (index, part) in layouts.parts.iter().enumerate() {
            let color = if layouts.hovered == Some(index) {
                [r, g, b, 1.0]
            } else {
                snap_layouts::PART_COLOR
            };
            self.elements.push(OutputElement::Shape(RoundedRect::new(
                part.id.clone(),
                &self.assets.shaders,
                Rectangle::new(part.area.loc - origin, part.area.size),
                color,
                Radii::all(snap_layouts::PART_RADIUS),
                alpha,
            )));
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
        self.elements
            .push(OutputElement::Solid(SolidColorRenderElement::new(
                curtain.id.clone(),
                Rectangle::from_size(size),
                // Drawn again as it moves.
                (alpha * 1000.0) as usize,
                [0.0, 0.0, 0.0, alpha],
                Kind::Unspecified,
            )));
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
        self.elements.push(OutputElement::Texture(
            TextureRenderElement::from_static_texture(
                picture.id.clone(),
                self.renderer.context_id(),
                self.place.physical(Point::default()),
                picture.texture.clone(),
                1,
                transform,
                Some(alpha),
                Some(Rectangle::from_size(
                    picture.texture.size().to_logical(1, transform).to_f64(),
                )),
                Some(output_area(output).size),
                None,
                Kind::Unspecified,
            ),
        ));
    }

    fn performance(&mut self, output: &Output, panel: Option<&performance::Panel>, glass: bool) {
        let Some(panel) = panel else {
            return;
        };
        let size = panel.card_size();
        let zone = layer_map_for_output(output).non_exclusive_zone().to_f64();
        let at = Point::from((
            (zone.loc.x + zone.size.w - size.w - performance::MARGIN).round(),
            zone.loc.y + performance::MARGIN,
        ));
        let origin = self.place.origin.to_f64();
        let text = origin + at + Point::from((performance::PADDING, performance::PADDING));
        if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
            self.renderer,
            self.place.physical(text),
            &panel.text,
            None,
            None,
            None,
            Kind::Unspecified,
        ) {
            self.elements.push(OutputElement::Buffer(element));
        }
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
            let tint = CardGlass::for_look(self.look).tint;
            self.glass_pane((&ids.tint, &ids.rims), card, radii, tint, 1.0);
        } else {
            self.plain_card((&ids.tint, &ids.rims), card, radii, 1.0);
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
        if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
            self.renderer,
            self.place.physical(text),
            &title.text,
            Some(alpha),
            None,
            None,
            Kind::Unspecified,
        ) {
            self.elements.push(OutputElement::Buffer(element));
        }
        let size = title.size.to_f64();
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            title.pill.clone(),
            &self.assets.shaders,
            Rectangle::new(at - self.place.origin.to_f64(), size),
            overview::TITLE_PILL,
            Radii::all(size.h / 2.0),
            alpha,
        )));
    }

    fn spread_window(
        &mut self,
        window: &mut Window,
        pose: Pose,
        dimmed: f32,
        overview: &Overview,
        selected: Option<(WindowId, Pose, f64)>,
    ) {
        if overview.closer() == Some(window.id) {
            self.overview_close_button(overview, pose);
        }
        self.window(window, pose, dimmed);
        self.overview_highlight(overview, selected);
    }

    fn overview_close_button(&mut self, overview: &Overview, pose: Pose) {
        let alpha = overview.content(self.now) as f32;
        let area = overview::close_button(pose.frame);
        let origin = self.place.origin.to_f64();
        let pixels = (ICON_SIZE * self.place.scale.x).ceil() as u32;
        let icon = self.assets.titlebar.icon(
            self.renderer,
            &self.look.icon_theme,
            "window-close-symbolic",
            pixels,
        );
        if let Some(texture) = icon {
            let inset = (overview::CLOSE_SIZE - ICON_SIZE) / 2.0;
            self.elements.push(OutputElement::Icon(ButtonIcon::new(
                overview.close_icon.clone(),
                CommitCounter::default(),
                &self.assets.titlebar,
                texture,
                Rectangle::new(
                    area.loc - origin + Point::from((inset, inset)),
                    (ICON_SIZE, ICON_SIZE).into(),
                ),
                [1.0; 4],
                alpha,
            )));
        }
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            overview.close_button.clone(),
            &self.assets.shaders,
            Rectangle::new(area.loc - origin, area.size),
            overview::CLOSE_COLOR,
            Radii::all(overview::CLOSE_SIZE / 2.0),
            alpha,
        )));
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
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            overview.highlight.clone(),
            &self.assets.shaders,
            area,
            overview::HIGHLIGHT_COLOR,
            Radii::all(radius),
            shown,
        )));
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
        self.overview_strip(
            output,
            overview,
            shell,
            ringed,
            overview.content(self.now) as f32,
        );
        let look = &shell.desktop.look;
        let picture =
            (shell.picture.as_ref()).filter(|_| look.wallpaper.picture_uri(look.dark).is_some());
        let glass = shell.desktop.glass.then_some(&self.assets.glass);
        let cards = overview.cards(output, self.now);
        let backing = wallpaper::backing(
            self.renderer,
            &self.assets.wallpaper,
            glass,
            output,
            &look.wallpaper,
            picture,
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
                let inner = TextureRenderElement::from_static_texture(
                    backing.cards[card.index].clone(),
                    self.renderer.context_id(),
                    self.place.physical(card.frame.loc),
                    backing.texture.clone(),
                    1,
                    Transform::Normal,
                    Some(card.alpha * overview.cover(self.now) as f32),
                    Some(whole(&backing.texture)),
                    Some(card.frame.size.to_i32_round()),
                    None,
                    Kind::Unspecified,
                );
                self.elements.push(OutputElement::Card(RoundedTexture::new(
                    inner,
                    backing.texture.clone(),
                    &self.assets.shaders,
                    self.place.physical_rect(card.frame),
                    Radii::all(card.radius).scaled(self.place.scale.x),
                )));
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
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            overview.dim.clone(),
            &self.assets.shaders,
            Rectangle::from_size(size.to_f64()),
            color,
            Radii::default(),
            alpha,
        )));
        if let Some((id, texture)) = frosted {
            self.elements.push(OutputElement::Texture(
                TextureRenderElement::from_static_texture(
                    id,
                    self.renderer.context_id(),
                    self.place.physical(output_area(output).loc.to_f64()),
                    texture.clone(),
                    1,
                    Transform::Normal,
                    Some(alpha),
                    Some(whole(&texture)),
                    Some(size),
                    None,
                    Kind::Unspecified,
                ),
            ));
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
        let [r, g, b, _] = self.look.accent;
        for covered in covered
            .iter()
            .filter(|covered| covered.workspace == thumbnail.workspace)
        {
            if let Some(picture) = thumbnail.picture_of(covered.frame) {
                self.elements.push(OutputElement::Shape(RoundedRect::new(
                    covered.id.clone(),
                    &self.assets.shaders,
                    Rectangle::new(picture.loc - origin, picture.size),
                    BLACK,
                    Radii::default(),
                    shown,
                )));
            }
        }
        if wanting {
            let (across, inset) = (overview::ATTENTION_MARK, overview::ATTENTION_INSET);
            let frame = thumbnail.frame;
            let corner = Point::from((
                frame.loc.x + frame.size.w - inset - across,
                frame.loc.y + inset,
            ));
            self.elements.push(OutputElement::Shape(RoundedRect::new(
                thumbnail.mark.clone(),
                &self.assets.shaders,
                Rectangle::new(corner - origin, (across, across).into()),
                [r, g, b, 1.0],
                Radii::all(across / 2.0),
                shown,
            )));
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
                    id: window.ids.blackout_picture.clone(),
                })
                .collect()
        });
        let origin = self.place.origin.to_f64();
        let [r, g, b, _] = self.look.accent;
        for thumbnail in overview
            .strip
            .iter()
            .filter(|thumbnail| &thumbnail.output == output && thumbnail.texture.is_some())
        {
            let radius = overview.picture_radius(thumbnail);
            self.strip_marks(
                thumbnail,
                wanting.contains(&thumbnail.workspace),
                &covered,
                shown,
            );
            if let Some(texture) = &thumbnail.texture {
                let inner = TextureRenderElement::from_static_texture(
                    thumbnail.element.clone(),
                    self.renderer.context_id(),
                    self.place.physical(thumbnail.frame.loc),
                    texture.clone(),
                    1,
                    Transform::Normal,
                    Some(shown),
                    Some(whole(texture)),
                    Some(thumbnail.frame.size.to_i32_round()),
                    None,
                    Kind::Unspecified,
                );
                self.elements.push(OutputElement::Card(RoundedTexture::new(
                    inner,
                    texture.clone(),
                    &self.assets.shaders,
                    self.place.physical_rect(thumbnail.frame),
                    Radii::all(radius).scaled(self.place.scale.x),
                )));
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
            self.elements.push(OutputElement::Shape(RoundedRect::new(
                thumbnail.ring.clone(),
                &self.assets.shaders,
                Rectangle::new(
                    thumbnail.frame.loc - origin - reach,
                    thumbnail.frame.size + reach.to_size().upscale(2.0),
                ),
                color,
                Radii::all(radius + overview::WORKSPACE_RING),
                shown,
            )));
        }
    }

    fn wallpaper(&mut self, output: &Output, shell: &Shell, bounds: Rectangle<i32, Logical>) {
        let look = &shell.desktop.look;
        let wallpaper = &look.wallpaper;
        let picture =
            (shell.picture.as_ref()).filter(|_| wallpaper.picture_uri(look.dark).is_some());
        let fading = shell.wallpaper_fade.and_then(|fade| fade.alpha(self.now));
        match wallpaper::elements(
            self.renderer,
            &self.assets.wallpaper,
            output,
            wallpaper,
            picture,
            bounds,
            fading,
        ) {
            Ok(elements) => self
                .elements
                .extend(elements.into_iter().map(OutputElement::Texture)),
            Err(error) => tracing::warn!("cannot draw the wallpaper: {error}"),
        }
    }

    fn layers(&mut self, output: &Output, layers: &[Layer], shell: &Shell) {
        let map = layer_map_for_output(output);
        let covered = shell.fullscreen_in_front(output);
        for &layer in layers {
            for surface in &stacked(&map, layer) {
                let alpha = if covered && layer == Layer::Top {
                    shell.layer_uncovered(surface.namespace(), self.now)
                } else {
                    shell.layer_shown(surface.namespace(), self.now)
                };
                self.layer_surface(&map, surface, layer, alpha, shell);
            }
        }
    }

    fn keyboard_over_lock(&mut self, output: &Output, shell: &Shell) {
        if self.blackout.is_some() {
            return;
        }
        let map = layer_map_for_output(output);
        for surface in stacked(&map, Layer::Overlay)
            .iter()
            .filter(|surface| on_screen_keyboard::over_lock(surface))
        {
            let alpha = shell.layer_shown(surface.namespace(), self.now);
            self.layer_surface(&map, surface, Layer::Overlay, alpha, shell);
        }
    }

    fn layer_surface(
        &mut self,
        map: &LayerMap,
        surface: &LayerSurface,
        layer: Layer,
        alpha: f32,
        shell: &Shell,
    ) {
        let Some(mut geometry) = map.layer_geometry(surface).filter(|_| alpha > 0.0) else {
            return;
        };
        geometry.loc.y += shell.layer_lowered(surface, geometry.size.h, self.now);
        if self.blackout.is_some() && surface.user_data().get::<Prompt>().is_some() {
            self.elements.push(OutputElement::Shape(RoundedRect::new(
                Id::from_wayland_resource(surface.wl_surface()),
                &self.assets.shaders,
                geometry.to_f64(),
                BLACK,
                Radii::default(),
                alpha,
            )));
            return;
        }
        let origin =
            (geometry.loc - surface.geometry().loc).to_physical_precise_round(self.place.scale);
        self.keep_spaces(surface.wl_surface());
        for (popup, _) in PopupManager::popups_for_surface(surface.wl_surface()) {
            self.keep_spaces(popup.wl_surface());
        }
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = if BELOW.contains(&layer) {
            render_elements_from_surface_tree(
                self.renderer,
                surface.wl_surface(),
                origin,
                self.place.scale,
                alpha,
                Kind::Unspecified,
            )
        } else {
            surface.render_elements(self.renderer, origin, self.place.scale, alpha)
        };
        self.elements.extend(elements.into_iter().map(|element| {
            OutputElement::Surface(posed(
                element,
                Point::default(),
                Scale::from(1.0),
                Point::default(),
            ))
        }));
    }

    fn card_layers(&mut self, output: &Output, shell: &Shell, card: &CardShown, cover: f32) {
        let map = layer_map_for_output(output);
        let area = output_area(output);
        let stretch = Scale::from((
            card.frame.size.w / f64::from(area.size.w.max(1)),
            card.frame.size.h / f64::from(area.size.h.max(1)),
        ));
        let moved = self.place.physical(card.frame.loc).to_i32_round();
        let shape = self.place.physical_rect(card.frame);
        let radii = Radii::all(card.radius).scaled(self.place.scale.x);
        let in_place = moved == Point::default() && stretch == Scale::from(1.0);
        let shaders = &self.assets.shaders;
        for &layer in &BELOW {
            for surface in &stacked(&map, layer) {
                let alpha = shell.layer_shown(surface.namespace(), self.now) * card.alpha * cover;
                let Some(geometry) = map.layer_geometry(surface).filter(|_| alpha > 0.0) else {
                    continue;
                };
                let origin = (geometry.loc - surface.geometry().loc)
                    .to_physical_precise_round(self.place.scale);
                let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                    render_elements_from_surface_tree(
                        self.renderer,
                        surface.wl_surface(),
                        origin,
                        self.place.scale,
                        alpha,
                        Kind::Unspecified,
                    );
                self.elements.extend(elements.into_iter().map(|element| {
                    OutputElement::Content(posed(
                        RoundedSurface::new(
                            element,
                            shaders,
                            shape,
                            radii,
                            in_place,
                            self.target.sdr,
                        ),
                        Point::default(),
                        stretch,
                        moved,
                    ))
                }));
            }
        }
    }

    fn desktop_menus(&mut self, output: &Output, shell: &Shell) {
        let map = layer_map_for_output(output);
        for &layer in &BELOW {
            for surface in &stacked(&map, layer) {
                let alpha = shell.layer_shown(surface.namespace(), self.now);
                let Some(geometry) = map.layer_geometry(surface).filter(|_| alpha > 0.0) else {
                    continue;
                };
                let origin = geometry.loc - surface.geometry().loc;
                for (popup, offset) in PopupManager::popups_for_surface(surface.wl_surface()) {
                    let at = (origin + offset - popup.geometry().loc)
                        .to_physical_precise_round(self.place.scale);
                    let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                        render_elements_from_surface_tree(
                            self.renderer,
                            popup.wl_surface(),
                            at,
                            self.place.scale,
                            alpha,
                            Kind::Unspecified,
                        );
                    self.elements.extend(elements.into_iter().map(|element| {
                        OutputElement::Surface(posed(
                            element,
                            Point::default(),
                            Scale::from(1.0),
                            Point::default(),
                        ))
                    }));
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
            self.elements
                .push(OutputElement::Solid(SolidColorRenderElement::new(
                    locked.cover.clone(),
                    Rectangle::from_size(size),
                    0,
                    BLACK,
                    Kind::Unspecified,
                )));
            return true;
        }
        if let Some(surface) = locked.surface_on(output) {
            self.keep_spaces(surface);
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    self.renderer,
                    surface,
                    Point::default(),
                    self.place.scale,
                    shown,
                    Kind::Unspecified,
                );
            self.elements.extend(surfaces.into_iter().map(|element| {
                OutputElement::Surface(posed(
                    element,
                    Point::default(),
                    Scale::from(1.0),
                    Point::default(),
                ))
            }));
        }
        self.elements
            .push(OutputElement::Solid(SolidColorRenderElement::new(
                locked.cover.clone(),
                Rectangle::from_size(size),
                // Drawn again as it fades in, and once left behind.
                (shown * 1000.0) as usize * 2 + usize::from(locked.abandoned()),
                locked.cover_color().map(|channel| channel * shown),
                Kind::Unspecified,
            )));
        shown >= 1.0
    }

    fn cursor(&mut self, cursor: &Cursor, pointer: Point<f64, Logical>) {
        match &cursor.shown() {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(surface) => {
                if !surface.is_alive() {
                    return;
                }
                let hotspot = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .map(|data| data.lock().expect("the cursor's hotspot").hotspot)
                })
                .unwrap_or_default();
                let origin = self
                    .place
                    .physical(pointer - hotspot.to_f64())
                    .to_i32_round();
                self.keep_spaces(surface);
                let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                    render_elements_from_surface_tree(
                        self.renderer,
                        surface,
                        origin,
                        self.place.scale,
                        1.0,
                        Kind::Cursor,
                    );
                self.elements.extend(surfaces.into_iter().map(|element| {
                    OutputElement::Surface(posed(
                        element,
                        Point::default(),
                        Scale::from(1.0),
                        Point::default(),
                    ))
                }));
            }
            CursorImageStatus::Named(icon) => {
                let Some(frame) = cursor.frame(*icon, self.now) else {
                    return;
                };
                let at = self.place.physical(pointer - frame.hotspot.to_f64());
                if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                    self.renderer,
                    at,
                    &frame.buffer,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    self.elements.push(OutputElement::Buffer(element));
                }
            }
        }
    }

    fn drag_icon(&mut self, icon: &DragIcon, pointer: Point<f64, Logical>) {
        let place = self.place;
        let origin = (pointer - place.origin.to_f64() + icon.offset.to_f64())
            .to_physical_precise_round(place.scale);
        self.keep_spaces(&icon.surface);
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                self.renderer,
                &icon.surface,
                origin,
                place.scale,
                1.0,
                Kind::Unspecified,
            );
        self.elements.extend(surfaces.into_iter().map(|element| {
            OutputElement::Surface(posed(
                element,
                Point::default(),
                Scale::from(1.0),
                Point::default(),
            ))
        }));
    }

    fn method_popup(&mut self, surface: &WlSurface, at: Point<i32, Logical>) {
        self.keep_spaces(surface);
        let place = self.place;
        let origin = (at - place.origin).to_physical_precise_round(place.scale);
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                self.renderer,
                surface,
                origin,
                place.scale,
                1.0,
                Kind::Unspecified,
            );
        self.elements.extend(surfaces.into_iter().map(|element| {
            OutputElement::Surface(posed(
                element,
                Point::default(),
                Scale::from(1.0),
                Point::default(),
            ))
        }));
    }

    fn surfaces(&mut self, window: &mut Window, framing: &Framing) {
        let place = self.place;
        let alpha = framing.pose.alpha;
        // Surfaces are drawn where the window really is, then moved and
        // stretched to where it shows.
        let real_origin = place
            .physical(framing.real_content.loc.to_f64())
            .to_i32_round::<i32>();
        let size = framing.real_content.size;
        let stretch = Scale::from((
            framing.content.size.w / f64::from(size.w.max(1)),
            framing.content.size.h / f64::from(size.h.max(1)),
        ));
        let moved = place.physical(framing.content.loc).to_i32_round::<i32>() - real_origin;
        let surface_origin = |offset: Point<i32, Logical>| {
            (framing.real_content.loc - place.origin + offset)
                .to_physical_precise_round(place.scale)
        };

        for (popup, offset) in PopupManager::popups_for_surface(window.wl_surface()) {
            self.keep_spaces(popup.wl_surface());
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    self.renderer,
                    popup.wl_surface(),
                    surface_origin(offset - popup.geometry().loc),
                    place.scale,
                    alpha,
                    Kind::Unspecified,
                );
            self.elements.extend(surfaces.into_iter().map(|element| {
                OutputElement::Surface(posed(element, real_origin, stretch, moved))
            }));
        }

        self.titlebar(window, framing);

        let in_place = moved == Point::default() && stretch == Scale::from(1.0);
        // A tile whose client has yet to take a smaller size asked of it is
        // cut to that size, not drawn over the tiles beside it.
        let asked = window
            .asked_content()
            .filter(|_| in_place)
            .and_then(|asked| framing.content.intersection(asked.to_f64()));
        let shape = place.physical_rect(asked.unwrap_or(framing.content));
        // A window with glass of its own draws its own shape and shadow.
        let own_shape = !window.gets_shadow();
        let radii = if own_shape {
            Radii::default()
        } else if window.decorated && framing.titlebar > 0.0 {
            Radii::bottom(framing.radius())
        } else {
            Radii::all(framing.radius())
        }
        .scaled(place.scale.x);
        let surfaces = window_surface_elements(
            self.renderer,
            window.wl_surface(),
            surface_origin(framing.surface_offset),
            place.scale,
            alpha,
        );
        let shaders = &self.assets.shaders;
        let conversions = conversions(window.wl_surface(), self.target);
        let own = Id::from_wayland_resource(window.wl_surface());
        let real_shape = place
            .physical_rect(framing.real_content.to_f64())
            .to_i32_round::<i32>();
        let clip = shape.to_i32_round();
        for element in surfaces {
            let conversion = conversions
                .iter()
                .find(|(id, _)| id == element.id())
                .map(|&(_, conversion)| conversion);
            // A surface reaching out of the window, a menu some clients draw
            // on a surface of its own, is not the window's to round or cut;
            // one over most of it is what the client draws its window on, as
            // browsers do, larger than it for a while as it shrinks.
            let geometry = element.geometry(place.scale);
            let reaching_out = *element.id() != own
                && !lies_within(geometry, real_shape)
                && !covers_most(geometry, real_shape);
            let element = posed(
                RoundedSurface::new(
                    element,
                    shaders,
                    shape,
                    if reaching_out {
                        Radii::default()
                    } else {
                        radii
                    },
                    in_place,
                    conversion,
                ),
                real_origin,
                stretch,
                moved,
            );
            // What a client draws outside its geometry, a shadow or a
            // margin of its own, is not shown.
            if own_shape || reaching_out {
                self.elements.push(OutputElement::Content(element));
            } else if let Some(element) =
                CropRenderElement::from_element(element, place.scale, clip)
            {
                self.elements.push(OutputElement::Clipped(element));
            }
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
        let text_scale = self.place.scale.x.ceil() as i32;
        let posed = frame != window.frame().to_f64();
        let (paint, title) = window.titlebar.draw(self.look, &drawn, text_scale);
        if let Some((title, shows)) = title {
            let at = area.loc + Point::from((title.at.x * stretch.0, title.at.y * stretch.1));
            // Stretched only when posed: a title drawn as it is stays sharp.
            // A size alone would cut the buffer to it rather than scale it.
            let size = posed.then(|| {
                Size::<f64, Logical>::from((title.size.w * stretch.0, title.size.h * stretch.1))
                    .to_i32_round()
            });
            if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                self.renderer,
                self.place.physical(at),
                &title.buffer,
                Some(framing.pose.alpha * shows),
                posed.then(|| Rectangle::from_size(title.size)),
                size,
                Kind::Unspecified,
            ) {
                self.elements.push(OutputElement::Buffer(element));
            }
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
            let Some(texture) =
                self.assets
                    .titlebar
                    .icon(self.renderer, &self.look.icon_theme, name, pixels)
            else {
                *glyph = true;
                continue;
            };
            let middle = Point::<f64, Logical>::from((f64::from(center), bar.h / 2.0));
            let corner = middle - Point::from((ICON_SIZE / 2.0, ICON_SIZE / 2.0));
            let at = area.loc - self.place.origin.to_f64()
                + Point::from((corner.x * stretch.0, corner.y * stretch.1));
            self.elements.push(OutputElement::Icon(ButtonIcon::new(
                id.clone(),
                window.titlebar.commit,
                &self.assets.titlebar,
                texture,
                Rectangle::new(at, (ICON_SIZE * stretch.0, ICON_SIZE * stretch.1).into()),
                paint.foreground,
                framing.pose.alpha,
            )));
        }
        self.elements
            .push(OutputElement::Titlebar(TitlebarShape::new(
                window.ids.titlebar.clone(),
                window.titlebar.commit,
                &self.assets.titlebar,
                Rectangle::new(area.loc - self.place.origin.to_f64(), area.size),
                bar,
                paint,
                glyphs,
                framing.pose.alpha,
            )));
    }
}

impl Painter<'_> {
    fn keep_spaces(&mut self, root: &WlSurface) {
        self.spaces.extend(conversions(root, self.target));
    }
}

fn conversions(root: &WlSurface, target: &Target) -> Vec<(Id, Conversion)> {
    let mut found = Vec::new();
    with_surface_tree_downward(
        root,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |surface, states, ()| {
            let description = states
                .cached_state
                .get::<SurfaceColor>()
                .current()
                .description;
            if let Some(conversion) = target.conversion(description.as_ref()) {
                found.push((Id::from_wayland_resource(surface), conversion));
            }
        },
        |_, _, ()| true,
    );
    found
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

fn posed<E: Element>(
    element: E,
    origin: Point<i32, Physical>,
    stretch: Scale<f64>,
    moved: Point<i32, Physical>,
) -> Posed<E> {
    RelocateRenderElement::from_element(
        RescaleRenderElement::from_element(element, origin, stretch),
        moved,
        Relocate::Relative,
    )
}

/// A surface and where its origin is in the layout.
pub type SurfaceHit = (WlSurface, Point<f64, Logical>);

/// Whether a point in the layout falls on one of the window's surfaces, and
/// where in it.
pub fn surface_under(window: &Window, point: Point<f64, Logical>) -> Option<SurfaceHit> {
    let geometry = window.surface.geometry();
    let origin = (window.content_origin() - geometry.loc).to_f64();
    let within = point - origin;
    if window.decorated
        && !Rectangle::new(geometry.loc, geometry.size)
            .to_f64()
            .contains(within)
    {
        return None;
    }
    window
        .surface
        .surface_under(within, WindowSurfaceType::ALL)
        .map(|(surface, location)| (surface, origin + location.to_f64()))
}
