//! Canvas tree traversal, group culling, sticky positioning, and offscreen
//! group compositing.

use std::cell::RefCell;

use meridian_canvas::{
    Channel, Group, Icon, NodeData, NodeId, Paint, Path, Rect, Sticky, Text, limits,
};
use meridian_vulkan::Renderer;

use super::{
    GlassPane, Painting, Spot,
    layer::{self, Layers, Look},
    model::{Model, PICTURES_KEPT_FOR, Resources},
    node::{cast, look, pane, picture, rectangle},
    path::{masked_by, outlined},
    premultiplied,
    reach::Reach,
    shapes::{Shape, Shapes},
    spinner,
    surface::{marker, runs},
    transform::{Placing, Resize, Turn},
};
use crate::{
    OutputElement,
    geometry::{Physical, Point, Rectangle},
    gpu::programs::palette,
    raster::Rule,
    scene::{Draw, Element, Id, Input, Sampled},
    text::{Run, drawn as glyphs_drawn, piece},
};

pub(super) fn built(
    canvas: &mut Model,
    resources: &Resources,
    renderer: &mut Renderer,
    root: NodeId,
    spot: Spot,
    painting: Painting<'_>,
    (bounds, surface): (Rectangle<i32, Physical>, Rectangle<i32, Physical>),
) -> Vec<OutputElement> {
    let mut layers = std::mem::take(&mut canvas.pictures.layers);
    layers.begin_frame();
    let mut shapes = std::mem::take(&mut canvas.pictures.shapes);
    let mut building = Building {
        canvas,
        resources,
        layers: &mut layers,
        shapes: &mut shapes,
        glass: Vec::new(),
        renderer,
        spot,
        painting,
        bounds,
        surface,
        spinning: false,
        cuts: Vec::new(),
        clips: Vec::new(),
        stuck: Vec::new(),
        reach: Reach::new(canvas, painting.now),
    };
    let whole = Placing {
        offset: (0.0, 0.0),
        scale: (1.0, 1.0),
    };
    let mut drawn = Vec::new();
    building.node(root, whole, 1, &mut drawn);
    building.rasterize();
    let glass = std::mem::take(&mut building.glass);
    let spinning = building.spinning;
    layers.evict_inactive(
        painting.now,
        PICTURES_KEPT_FOR,
        layer::MAX_INACTIVE_LAYER_BYTES,
    );
    canvas.pictures.layers = layers;
    shapes.keep_drawn();
    canvas.pictures.shapes = shapes;
    if let Some(gauge) = canvas.gauge.as_mut() {
        gauge.placed = Some(spot.exact(gauge.rect));
    }
    if let Some(tint) = canvas.tint.as_mut() {
        tint.placed = Some(spot.exact(tint.rect));
    }
    if !glass.is_empty() || canvas.gauge.is_some() || canvas.tint.is_some() {
        // What is behind the canvas starts under its floor. Its panes stay
        // where they are among what it draws: glass blurs what is under it.
        drawn.insert(0, marker(canvas.floor, surface.loc));
    }
    canvas.glass = glass;
    canvas.spinning = spinning;
    drawn
}

#[derive(Default)]
struct Over {
    tiles: Option<(Point<i32, Physical>, Rectangle<i32, Physical>)>,
    source: Option<layer::Source>,
    kept: Option<[f32; 4]>,
    within: Option<Rectangle<i32, Physical>>,
}

struct GroupComposite {
    id: NodeId,
    bounds: Rectangle<i32, Physical>,
    tiled: Option<(Point<i32, Physical>, Option<layer::Source>)>,
    moved: (Option<Resize>, Option<Turn>),
    opacity: f32,
}

type Clipped = (f64, Rectangle<i32, Physical>);

pub(super) struct Building<'a, 'b> {
    pub(super) canvas: &'a Model,
    pub(super) resources: &'a Resources,
    pub(super) layers: &'a mut Layers,
    pub(super) shapes: &'a mut Shapes,
    pub(super) glass: Vec<GlassPane>,
    pub(super) renderer: &'a mut Renderer,
    pub(super) spot: Spot,
    pub(super) painting: Painting<'b>,
    pub(super) bounds: Rectangle<i32, Physical>,
    pub(super) surface: Rectangle<i32, Physical>,
    pub(super) spinning: bool,
    pub(super) cuts: Vec<Rectangle<i32, Physical>>,
    pub(super) clips: Vec<Clipped>,
    pub(super) stuck: Vec<(Id, usize)>,
    pub(super) reach: Reach<'a>,
}

impl Building<'_, '_> {
    fn node(&mut self, id: NodeId, placing: Placing, depth: usize, drawn: &mut Vec<OutputElement>) {
        let canvas = self.canvas;
        let Ok(node) = canvas.tree.get(id) else {
            return;
        };
        let ids = node.attached.ids;
        let (spot, painting) = (self.spot, self.painting);
        let data = canvas.shown(id, &node.data, painting.now);
        match &*data {
            NodeData::Group(group) if group.sticky.is_some() => {
                let shown_bounds = self.bounds;
                let sticks_in = self.sticks_in();
                if let Some(at) = sticks_in {
                    self.bounds = self.clips[at].1;
                }
                let first = drawn.len();
                self.group(id, group, placing, depth, drawn);
                if let Some(at) = sticks_in {
                    self.stuck
                        .extend(drawn[first..].iter().map(|element| (element.id, at)));
                }
                self.bounds = shown_bounds;
            }
            NodeData::Group(group) => self.group(id, group, placing, depth, drawn),
            NodeData::Rectangle(filled) => rectangle(drawn, ids, filled, placing, spot, painting),
            NodeData::Image(image) => {
                drawn.extend(picture(self.resources, ids[0], image, placing, spot));
            }
            NodeData::Shadow(shadow) => {
                drawn.extend(cast(ids[0], shadow, placing, spot, painting));
            }
            NodeData::Glass(glass) => {
                if let Some(pane) = pane(ids[0], glass, placing, spot) {
                    drawn.push(marker(pane.id, pane.placed.rect.loc.to_i32_round()));
                    self.glass.push(pane);
                }
            }
            NodeData::Text(text) => self.text(id, &node.attached.runs, text, placing, drawn),
            NodeData::Path(path) => self.path(id, ids[0], path, placing, drawn),
            NodeData::Icon(icon) => drawn.extend(self.icon(ids[0], icon, placing)),
            NodeData::Spinner(spinning) => {
                let clock = canvas
                    .spinners
                    .get(&id)
                    .copied()
                    .unwrap_or_else(|| spinner::SpinnerClock::start(painting.now));
                let element = spinner::element(
                    ids[0],
                    spinning,
                    clock,
                    canvas.pace,
                    placing,
                    spot,
                    painting,
                );
                self.spinning |= element.is_some();
                drawn.extend(element);
            }
        }
    }

    // Where what is in a group goes at the scale it is seen at rest, and
    // from there to where it shows, while its scale is on its way: where it
    // comes to rest, or where it started when it fades away as it goes, so
    // that it is rasterized at a stable resting size instead of a transient
    // intermediate scale, and a picture drawn as it came is taken up again
    // as it goes.
    pub(super) fn resize(
        &self,
        id: NodeId,
        group: &Group,
        placing: Placing,
    ) -> Option<(Placing, Resize)> {
        let [from_x, from_y, ..] = self.canvas.started_from(id, Channel::Scale)?;
        let NodeData::Group(rest) = &self.canvas.tree.get(id).ok()?.data else {
            return None;
        };
        if rest.scale == group.scale {
            return None;
        }
        let mut seen = rest.clone();
        if rest.opacity <= 0.0 {
            (seen.scale.x, seen.scale.y) = (from_x, from_y);
            if let Some([x, y, ..]) = self.canvas.started_from(id, Channel::Translation) {
                (seen.translation.x, seen.translation.y) = (x, y);
            }
        }
        if seen.scale.x <= 0.0 || seen.scale.y <= 0.0 {
            return None;
        }
        let seen = placing.within(&seen);
        let resize = Resize::between(seen, placing.within(group), self.spot)?;
        Some((seen, resize))
    }

    fn placed(
        &self,
        group: &Group,
        placing: Placing,
        resize: Option<(Placing, Resize)>,
        turned: bool,
    ) -> (Placing, Rectangle<i32, Physical>) {
        let whole = || {
            if self.bounds.is_empty() {
                self.surface
            } else {
                self.bounds.merge(self.surface)
            }
        };
        if let Some((rest, _)) = resize {
            (rest, whole())
        } else if turned {
            (self.spot.snapped(placing.within(group)), whole())
        } else {
            let within = self.kept_in_sight(placing.within(group), group.sticky, placing);
            (self.spot.snapped(within), self.bounds)
        }
    }

    fn turn(&self, group: &Group, placing: Placing) -> Option<Turn> {
        if group.turn == 0.0 {
            return None;
        }
        let (x, y) = placing.within(group).at(group.pivot.x, group.pivot.y);
        Some(Turn {
            degrees: f64::from(group.turn),
            pivot: (
                self.spot.origin.x + x * self.spot.scale.x,
                self.spot.origin.y + y * self.spot.scale.y,
            ),
        })
    }

    fn icon(&self, id: Id, icon: &Icon, placing: Placing) -> Option<OutputElement> {
        let rect = placing.rect(icon.rect);
        let geometry = self.spot.physical(rect);
        if geometry.is_empty() {
            return None;
        }
        let painting = self.painting;
        // Drawn as large as it is, wherever it lies across pixels, so as not
        // to be drawn again a pixel larger as it moves.
        let drawing = crate::icon::icon_pixels(self.spot.exact(rect).size, self.spot.scale.x);
        let found = painting.icons.icon(&icon.names, drawing)?;
        let (width, height) = found.texture.size();
        let sampled = Sampled {
            image: found.texture,
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: crate::geometry::Transform::Normal,
            content: None,
        };
        let draw = if found.symbolic {
            let [foreground, success, warning, error] =
                icon.palette.map(|color| premultiplied(color, painting));
            let params = palette::Params {
                foreground,
                success,
                warning,
                error,
            };
            Draw::effect(&palette::SHADER, &params, Input::Texture(sampled))
        } else {
            Draw::Texture(sampled)
        };
        Some(Element::new(id, geometry, draw))
    }

    fn path(
        &mut self,
        id: NodeId,
        element: Id,
        path: &Path,
        placing: Placing,
        drawn: &mut Vec<OutputElement>,
    ) {
        let color = match &path.paint {
            Paint::Fill { color, .. } => *color,
            Paint::Stroke(stroke) => stroke.color,
        };
        if color[3] <= 0.0 {
            return;
        }
        let (spot, painting) = (self.spot, self.painting);
        let at = (
            spot.origin.x + placing.offset.0 * spot.scale.x,
            spot.origin.y + placing.offset.1 * spot.scale.y,
        );
        let base = Point::<i32, Physical>::from((at.0.floor() as i32, at.1.floor() as i32));
        let placed = [
            placing.scale.0 * spot.scale.x,
            placing.scale.1 * spot.scale.y,
            at.0 - at.0.floor(),
            at.1 - at.1.floor(),
        ];
        let shape = Shape::Path {
            elements: &path.elements,
            paint: &path.paint,
            placed,
        };
        let coverage = self.shapes.coverage(
            self.renderer,
            &mut painting.raster.borrow_mut(),
            ((id, 0), shape),
            from_base(self.bounds, base),
            || outlined(path, placed),
        );
        match coverage {
            Ok(Some((texture, shown))) => drawn.push(masked_by(
                element,
                texture,
                to_base(shown, base),
                premultiplied(color, painting),
            )),
            Ok(None) => {}
            Err(error) => tracing::warn!("cannot rasterize a canvas path: {error}"),
        }
    }

    fn text(
        &mut self,
        id: NodeId,
        runs: &RefCell<Vec<Id>>,
        text: &Text,
        placing: Placing,
        drawn: &mut Vec<OutputElement>,
    ) {
        let Some(face) = self.resources.font(text.font).cloned() else {
            return;
        };
        if text.color[3] <= 0.0 {
            return;
        }
        let (spot, painting) = (self.spot, self.painting);
        let across = placing.scale.0 * spot.scale.x;
        let down = placing.scale.1 * spot.scale.y;
        let run = Run {
            foreground: text.color,
            face: &face,
            ppem: f64::from(text.size) * down,
            stretch: across / down,
            skew: text.skew,
            embolden: text.embolden,
        };
        let pens = text.glyphs.iter().map(|glyph| {
            let at = placing.at(
                text.origin.x + glyph.offset.x,
                text.origin.y + glyph.offset.y,
            );
            let pen = Point::from((
                spot.origin.x + at.0 * spot.scale.x,
                spot.origin.y + at.1 * spot.scale.y,
            ));
            (glyph.id, pen)
        });
        let glyphs = painting.glyphs;
        let (placed, large) = match glyphs.place(self.renderer, run, pens, self.bounds) {
            Ok(placed) => placed,
            Err(error) => {
                tracing::warn!("cannot rasterize a canvas text: {error}");
                return;
            }
        };
        let color = premultiplied(text.color, painting);
        let mut runs = runs.borrow_mut();
        let mut count = glyphs_drawn(&placed, color, &mut runs, drawn);
        for (at, glyph) in (0..).zip(&large) {
            let base = glyph.place.loc;
            let coverage = self.shapes.coverage(
                self.renderer,
                &mut painting.raster.borrow_mut(),
                ((id, at), Shape::Glyph(glyph.key)),
                from_base(self.bounds, base),
                || {
                    let lines = glyphs.outline(&face, glyph);
                    Some((Rectangle::from_size(glyph.place.size), lines, Rule::NonZero))
                },
            );
            match coverage {
                Ok(Some((texture, shown))) => {
                    let element = piece(&mut runs, count);
                    count += 1;
                    drawn.push(masked_by(element, texture, to_base(shown, base), color));
                }
                Ok(None) => {}
                Err(error) => tracing::warn!("cannot rasterize a large glyph: {error}"),
            }
        }
    }

    fn rasterize(&mut self) {
        let painting = self.painting;
        if let Err(error) = painting
            .glyphs
            .flush(self.renderer, &mut painting.raster.borrow_mut())
        {
            tracing::warn!("cannot rasterize a canvas text's glyphs: {error}");
        }
    }

    fn children(
        &mut self,
        children: &[NodeId],
        placed: Placing,
        (depth, within, clip): (usize, Option<Rectangle<i32, Physical>>, Option<Clipped>),
        drawn: &mut Vec<OutputElement>,
    ) -> bool {
        let clips = self.clips.len();
        self.clips.extend(clip);
        let panes = self.glass.len();
        let spinning = std::mem::take(&mut self.spinning);
        let shown_bounds = self.bounds;
        // With nothing of it to draw, the sticky groups in it are drawn all
        // the same: they show in the bounds of the clip they keep in sight
        // in, over its tiles, wherever they lie.
        self.bounds = within.unwrap_or_default();
        for &child in children {
            if self.within_bounds(child, placed) || self.reach.sticks(child) {
                self.node(child, placed, depth + 1, drawn);
            }
        }
        self.bounds = shown_bounds;
        self.clips.truncate(clips);
        let held = self.glass.len() == panes && !self.spinning;
        self.spinning |= spinning;
        held
    }

    fn over(
        &mut self,
        id: NodeId,
        group: &Group,
        placed: Placing,
        cut: Option<Rectangle<i32, Physical>>,
        (bounds, unscaled): (Rectangle<i32, Physical>, bool),
    ) -> Over {
        let canvas = self.canvas;
        let Ok(node) = canvas.tree.get(id) else {
            return Over::default();
        };
        // Pictured in tiles, what is in it may show anywhere the tiles that
        // show reach, and is drawn that far: else what is at the edge of
        // what shows would change as it moves, and every tile it is in.
        let widest = group.clip.map_or([0.0; 4], |clip| {
            [clip.fade.x, clip.fade.x, clip.fade.y, clip.fade.y]
        });
        let widest = look(group, placed, self.spot, self.painting, widest);
        let tiles = (unscaled && widest.cut_only())
            .then(|| self.tiles_origin(node.children(), placed))
            .zip(cut)
            .map(|(origin, cut)| (origin.unwrap_or(cut.loc), cut));
        // Its tiles drawn from what it still is, what is in it is drawn only
        // where tiles come into sight, and fades as it did.
        let source = tiles
            .filter(|_| !self.reach.moves(id))
            .map(|_| self.source(node.changed(), placed));
        // Only a group without glass, pictured in one run, keeps its tiles.
        let kept = source.zip(tiles).and_then(|(source, (origin, cut))| {
            let layer = self.layers.get(id, 0)?;
            Some((
                layer.kept_from(&source)?,
                layer.missing(origin, cut, bounds),
            ))
        });
        // What its blur and shadows spread into sight is drawn too.
        let within = match &kept {
            Some((_, missing)) => missing.iter().copied().reduce(Rectangle::merge),
            None if bounds.is_empty() => None,
            None => Some(
                tiles
                    .and_then(|(origin, cut)| layer::tiles_cover(origin, cut, bounds))
                    .unwrap_or_else(|| crate::glass::grown(bounds, widest.spill())),
            ),
        };
        Over {
            tiles,
            source,
            kept: kept.map(|(fade, _)| fade),
            within,
        }
    }

    fn source(&self, changed: u64, placed: Placing) -> layer::Source {
        let painting = self.painting;
        layer::Source {
            changed,
            resources: self.resources.changes(),
            icons: painting.icons.changes(),
            hinting: painting.glyphs.hinting(),
            scale: (
                placed.scale.0 * self.spot.scale.x,
                placed.scale.1 * self.spot.scale.y,
            ),
            within_pixel: (self.spot.origin.x.fract(), self.spot.origin.y.fract()),
            target: *painting.target,
            display: painting.display,
            simple_corners: self.renderer.simple_corners,
        }
    }

    fn within_bounds(&self, id: NodeId, placing: Placing) -> bool {
        if self.bounds.is_empty() {
            return false;
        }
        if placing.scale.0 <= 0.0 || placing.scale.1 <= 0.0 {
            return true;
        }
        self.reach.of(id).is_some_and(|reach| {
            let shown = self.spot.exact(placing.rect(reach));
            shown.overlaps(crate::glass::grown(self.bounds, 1).to_f64())
        })
    }

    fn tiles_origin(&self, children: &[NodeId], placing: Placing) -> Option<Point<i32, Physical>> {
        let &[id] = children else {
            return None;
        };
        let node = self.canvas.tree.get(id).ok()?;
        let shown = self.canvas.shown(id, &node.data, self.painting.now);
        let NodeData::Group(group) = &*shown else {
            return None;
        };
        let placed = self.spot.snapped(placing.within(group));
        Some(self.spot.physical(placed.rect(Rect::default())).loc)
    }

    fn group(
        &mut self,
        id: NodeId,
        group: &Group,
        placing: Placing,
        depth: usize,
        drawn: &mut Vec<OutputElement>,
    ) {
        if depth > limits::DEPTH || group.opacity <= 0.0 {
            return;
        }
        let Ok(node) = self.canvas.tree.get(id) else {
            return;
        };
        // While it is scaled on its way, what is in it is drawn once at the
        // scale it goes to, and that picture scaled: text and paths drawn
        // afresh at each scale would be rasterized again every frame.
        let resize = self.resize(id, group, placing);
        let turn = self.turn(group, placing);
        let (placed, bounds) = self.placed(group, placing, resize, turn.is_some());
        // Drawn into one picture whole, to be scaled or turned.
        let whole = resize.is_some() || turn.is_some();
        let cut = group
            .clip
            .map(|clip| (clip, self.spot.physical(placed.rect(clip.rect))));
        let Over {
            tiles,
            source,
            kept,
            within,
        } = self.over(
            id,
            group,
            placed,
            cut.map(|(_, cut)| cut),
            (bounds, resize.is_none()),
        );
        let panes_before = self.glass.len();
        // What is in it goes straight into `drawn`, so that an element is
        // not copied again at every group above it.
        let (first, cuts) = (drawn.len(), self.cuts.len());
        let (stuck_before, clips) = (self.stuck.len(), self.clips.len());
        let clip = cut.map(|(clip, _)| (placed.rect(clip.rect).loc.y, bounds));
        let held = self.children(node.children(), placed, (depth, within, clip), drawn);
        let cut_to = cut.map(|(_, cut)| cut);
        let stuck = self.take_stuck(drawn, (first, stuck_before, clips), cut_to, group.opacity);
        if let Some((_, resize)) = resize {
            for pane in &mut self.glass[panes_before..] {
                resize.pane(pane);
            }
        }
        let (look, pictured) =
            self.group_look_and_cut((group, placed), cut, (kept, whole), (first, cuts), drawn);
        let direct = !whole
            && look.plain()
            && self.fades_directly(
                group.opacity,
                node.children(),
                &drawn[first..],
                self.glass.len() > panes_before,
            );
        if direct {
            self.layers.remove_node(id);
            if group.opacity < 1.0 {
                for element in &mut drawn[first..] {
                    element.alpha *= group.opacity;
                    element.opaque.clear();
                }
            }
            drawn.extend(stuck);
            return;
        }
        let composite = GroupComposite {
            id,
            bounds,
            tiled: tiles
                .filter(|_| pictured)
                .map(|(origin, _)| (origin, source.filter(|_| held))),
            moved: (resize.map(|(_, resize)| resize), turn),
            opacity: group.opacity,
        };
        let group_drawn = drawn.drain(first..).collect();
        self.composite_group(&composite, &look, group_drawn, stuck, drawn);
    }

    fn group_look_and_cut(
        &mut self,
        (group, placed): (&Group, Placing),
        cut: Option<(meridian_canvas::Clip, Rectangle<i32, Physical>)>,
        (kept, whole): (Option<[f32; 4]>, bool),
        (first, cuts): (usize, usize),
        drawn: &mut [OutputElement],
    ) -> (Look, bool) {
        let fade = kept.unwrap_or_else(|| match cut {
            Some((clip, cut)) => {
                let widths = (
                    f64::from(clip.fade.x) * placed.scale.0 * self.spot.scale.x,
                    f64::from(clip.fade.y) * placed.scale.1 * self.spot.scale.y,
                );
                faded_sides(&drawn[first..], &self.cuts[cuts..], cut, widths)
            }
            None => [0.0; 4],
        });
        let look = look(group, placed, self.spot, self.painting, fade);
        let pictured = !whole && look.cut_only();
        if let Some((_, cut)) = cut {
            // Tiles are cut as they are shown, and hold what is in them
            // whole; glass under them is cut square with them.
            for element in &mut drawn[first..] {
                if !pictured || self.glass.iter().any(|pane| pane.id == element.id) {
                    element.clip_to(cut);
                }
            }
        }
        self.cuts.truncate(cuts);
        self.cuts.extend(cut.map(|(_, cut)| cut));
        (look, pictured)
    }

    fn composite_group(
        &mut self,
        composite: &GroupComposite,
        look: &Look,
        group_drawn: Vec<OutputElement>,
        stuck: Vec<OutputElement>,
        drawn: &mut Vec<OutputElement>,
    ) {
        // Glass blurs what is under it, which a picture of the group that
        // held what is over it too would hide: what is in it is pictured in
        // runs, each pane between what is under it and what is over it,
        // faded and cut square with the group. Its shadows are cast from
        // the lowest run that draws anything.
        let runs = runs(group_drawn, |element| {
            self.glass.iter().any(|pane| pane.id == element.id)
        });
        let casting = runs.iter().position(|(inner, _)| !inner.is_empty());
        self.rasterize();
        for (run, (mut inner, pane)) in runs.into_iter().enumerate() {
            inner.reverse();
            let run_look = if Some(run) == casting {
                look.clone()
            } else {
                Look {
                    shadows: Vec::new(),
                    ..look.clone()
                }
            };
            drawn.extend(self.picture(
                (composite.id, run),
                inner,
                &run_look,
                composite.tiled.as_ref(),
                composite.bounds,
                composite.moved,
            ));
            if let Some(mut pane) = pane {
                pane.alpha *= composite.opacity;
                if let Some(resize) = composite.moved.0 {
                    pane.geometry = resize.physical(pane.geometry);
                }
                drawn.push(pane);
            }
        }
        drawn.extend(stuck);
    }

    fn fades_directly(
        &self,
        opacity: f32,
        children: &[NodeId],
        drawn: &[OutputElement],
        has_glass: bool,
    ) -> bool {
        if opacity >= 1.0 {
            return true;
        }
        if has_glass {
            return false;
        }
        if children.len() == 1
            && matches!(
                self.canvas.tree.get(children[0]).map(|child| &child.data),
                Ok(NodeData::Text(_))
            )
        {
            return true;
        }
        !elements_overlap(drawn)
    }

    fn take_stuck(
        &mut self,
        drawn: &mut Vec<OutputElement>,
        (first, stuck_before, at): (usize, usize, usize),
        cut: Option<Rectangle<i32, Physical>>,
        opacity: f32,
    ) -> Vec<OutputElement> {
        let Some(cut) = cut.filter(|_| self.stuck.len() > stuck_before) else {
            return Vec::new();
        };
        let ids: Vec<Id> = self.stuck[stuck_before..]
            .iter()
            .map(|&(id, _)| id)
            .collect();
        self.stuck.retain(|&(_, sticks_in)| sticks_in < at);
        let (mut stuck, kept): (Vec<_>, Vec<_>) = drawn
            .drain(first..)
            .partition(|element| ids.contains(&element.id));
        drawn.extend(kept);
        for element in &mut stuck {
            element.clip_to(cut);
            element.alpha *= opacity;
            element.opaque.clear();
        }
        stuck
    }

    fn sticks_in(&self) -> Option<usize> {
        (0..self.clips.len())
            .rev()
            .max_by(|&a, &b| self.clips[a].0.total_cmp(&self.clips[b].0))
    }

    fn kept_in_sight(&self, within: Placing, sticky: Option<Sticky>, placing: Placing) -> Placing {
        let (Some(sticky), Some(at)) = (sticky, self.sticks_in()) else {
            return within;
        };
        let top = self.clips[at].0;
        let highest = top + f64::from(sticky.top) * placing.scale.1;
        let until = placing.offset.1 + f64::from(sticky.until) * placing.scale.1;
        let y = within.offset.1;
        if y >= highest {
            return within;
        }
        Placing {
            offset: (within.offset.0, highest.min(until).max(y)),
            ..within
        }
    }

    fn picture(
        &mut self,
        (id, run): (NodeId, usize),
        inner: Vec<OutputElement>,
        look: &Look,
        tiled: Option<&(Point<i32, Physical>, Option<layer::Source>)>,
        bounds: Rectangle<i32, Physical>,
        (resize, turn): (Option<Resize>, Option<Turn>),
    ) -> Vec<OutputElement> {
        let layer = self.layers.of(id, run, self.painting.now);
        let elements = match tiled {
            Some(&(origin, source)) => {
                layer.tiled(self.renderer, &inner, look, (origin, bounds), source)
            }
            None => layer.elements(
                self.renderer,
                inner,
                look,
                (bounds, resize.is_some() || turn.is_some()),
                "group picture",
            ),
        };
        match elements {
            Ok(mut elements) => {
                elements.reverse();
                if let Some(resize) = resize {
                    for element in &mut elements {
                        element.geometry = resize.physical(element.geometry);
                    }
                }
                match turn {
                    Some(turn) => elements
                        .into_iter()
                        .map(|element| turn.of(element))
                        .collect(),
                    None => elements,
                }
            }
            Err(error) => {
                tracing::warn!("cannot draw a canvas group on its own: {error}");
                Vec::new()
            }
        }
    }
}

fn elements_overlap(elements: &[OutputElement]) -> bool {
    const LIMIT: usize = 32;
    if elements.len() <= 1 {
        return false;
    }
    if elements.len() > LIMIT {
        return true;
    }
    for (at, first) in elements.iter().enumerate() {
        let Some(area) = first.area() else {
            continue;
        };
        for second in &elements[at + 1..] {
            if second.area().is_some_and(|other| area.overlaps(other)) {
                return true;
            }
        }
    }
    false
}

fn faded_sides(
    inner: &[OutputElement],
    cuts: &[Rectangle<i32, Physical>],
    cut: Rectangle<i32, Physical>,
    (across, down): (f64, f64),
) -> [f32; 4] {
    let Some(extent) = inner
        .iter()
        .filter_map(OutputElement::area)
        .chain(cuts.iter().copied())
        .reduce(Rectangle::merge)
        .filter(|_| across > 0.0 || down > 0.0)
    else {
        return [0.0; 4];
    };
    // A pixel over is rounding, not something running on past the side.
    let past = |beyond: i32, width: f64| (f64::from(beyond - 1)).clamp(0.0, width) as f32;
    [
        past(cut.loc.x - extent.loc.x, across),
        past(
            extent.loc.x + extent.size.w - cut.loc.x - cut.size.w,
            across,
        ),
        past(cut.loc.y - extent.loc.y, down),
        past(extent.loc.y + extent.size.h - cut.loc.y - cut.size.h, down),
    ]
}

fn from_base(
    rect: Rectangle<i32, Physical>,
    base: Point<i32, Physical>,
) -> Rectangle<i32, Physical> {
    Rectangle::new((rect.loc.x - base.x, rect.loc.y - base.y).into(), rect.size)
}

fn to_base(rect: Rectangle<i32, Physical>, base: Point<i32, Physical>) -> Rectangle<i32, Physical> {
    Rectangle::new((rect.loc.x + base.x, rect.loc.y + base.y).into(), rect.size)
}
