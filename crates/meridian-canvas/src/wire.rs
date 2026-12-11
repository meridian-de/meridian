//! Edits written as bytes and read back, as the crate's documentation
//! spells them. Reading checks every value against [`crate::limits`], and
//! never allocates more than the bytes it reads could fill.

use std::num::NonZeroU32;

use crate::{
    Animation, Border, Cap, Channel, Clip, Color, Contrast, Curve, DropShadow, Edit, FillRule,
    Filter, FontId, Glass, Glyph, Group, Icon, Image, ImageId, Join, NodeData, NodeId, Paint, Path,
    PathElement, Point, Radii, Rect, Rectangle, Shadow, Sine, Spinner, Sticky, Stroke, Text,
    Transform, limits,
};

const SIZE: u8 = 1;
const ROOT: u8 = 2;
const DESTROY: u8 = 3;
const CHILDREN: u8 = 4;
const ANIMATE: u8 = 5;
const GROUP: u8 = 16;
const RECTANGLE: u8 = 17;
const SHADOW: u8 = 18;
const GLASS: u8 = 19;
const TEXT: u8 = 20;
const ICON: u8 = 21;
const IMAGE: u8 = 22;
const PATH: u8 = 23;
const SPINNER: u8 = 24;
const SYNTHESIZED_TEXT: u8 = 25;

/// Bytes that are not edits, or edits with values out of their bounds.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("at byte {offset}: {what}")]
pub struct Malformed {
    pub offset: usize,
    pub what: &'static str,
}

impl Edit {
    /// Appends the edit's bytes to `out`, its values as they are.
    pub fn write(&self, out: &mut Vec<u8>) {
        Writer { out, fit: false }.edit(self);
    }

    /// Appends the edit's bytes to `out` as reading takes them: every value
    /// kept within its bounds, one not a number at the bound nearest 0, and
    /// every list cut to its limit, so that what a client draws is never
    /// refused for a value its arithmetic took a little past an end.
    pub fn write_within_limits(&self, out: &mut Vec<u8>) {
        Writer { out, fit: true }.edit(self);
    }
}

struct Writer<'a> {
    out: &'a mut Vec<u8>,
    fit: bool,
}

fn kept(value: f32, low: f32, high: f32) -> f32 {
    if value.is_nan() {
        0.0_f32.clamp(low, high)
    } else {
        value.clamp(low, high)
    }
}

fn room(target: f32, times: f32, (low, high, _): (f32, f32, &str)) -> f32 {
    if times == 0.0 {
        return f32::MAX;
    }
    let within = |most: f32| {
        (low..=high).contains(&(target - most * times))
            && (low..=high).contains(&(target + most * times))
    };
    // Divided back, the most can be an ulp or two past what multiplies
    // back within.
    let mut most = ((target - low).min(high - target) / times).clamp(0.0, f32::MAX);
    for _ in 0..4 {
        if within(most) {
            return most;
        }
        most = most.next_down();
    }
    0.0
}

fn reach(target: f32, (low, high, _): (f32, f32, &str)) -> (f32, f32) {
    let (mut least, mut most) = ((low - target).min(0.0), (high - target).max(0.0));
    for _ in 0..4 {
        if target + least < low {
            least = least.next_up();
        }
        if target + most > high {
            most = most.next_down();
        }
    }
    if target + least < low {
        least = 0.0;
    }
    if target + most > high {
        most = 0.0;
    }
    (least, most)
}

impl Writer<'_> {
    fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn f32(&mut self, value: f32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn within(&mut self, value: f32, low: f32, high: f32) {
        self.f32(if self.fit {
            kept(value, low, high)
        } else {
            value
        });
    }

    fn positive(&mut self, value: f32, most: f32) {
        self.f32(if !self.fit {
            value
        } else if value > 0.0 {
            value.min(most)
        } else {
            f32::MIN_POSITIVE
        });
    }

    fn coordinate(&mut self, value: f32) {
        self.within(value, -limits::COORDINATE, limits::COORDINATE);
    }

    fn length(&mut self, value: f32) {
        self.within(value, 0.0, limits::COORDINATE);
    }

    fn unit(&mut self, value: f32) {
        self.within(value, 0.0, 1.0);
    }

    fn blur(&mut self, value: f32) {
        self.within(value, 0.0, limits::BLUR);
    }

    fn pixels(&mut self, value: u32) {
        self.u32(if self.fit {
            value.min(limits::SIZE)
        } else {
            value
        });
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn id(&mut self, id: NodeId) {
        self.u32(id.0.get());
    }

    fn count(&mut self, count: usize, most: usize) -> usize {
        let count = if self.fit { count.min(most) } else { count };
        self.u32(u32::try_from(count).unwrap_or(u32::MAX));
        count
    }

    fn point(&mut self, point: Point) {
        self.coordinate(point.x);
        self.coordinate(point.y);
    }

    fn rect(&mut self, rect: Rect) {
        self.coordinate(rect.x);
        self.coordinate(rect.y);
        self.length(rect.width);
        self.length(rect.height);
    }

    fn radii(&mut self, radii: Radii) {
        for radius in radii {
            self.length(radius);
        }
    }

    fn color(&mut self, color: Color) {
        for value in color {
            self.unit(value);
        }
    }

    fn edit(&mut self, edit: &Edit) {
        match edit {
            Edit::Size { width, height } => {
                self.u8(SIZE);
                self.pixels(*width);
                self.pixels(*height);
            }
            Edit::Root(root) => {
                self.u8(ROOT);
                self.u32(root.map_or(0, |id| id.0.get()));
            }
            Edit::Destroy(id) => {
                self.u8(DESTROY);
                self.id(*id);
            }
            Edit::Children { group, children } => {
                self.u8(CHILDREN);
                self.id(*group);
                let count = self.count(children.len(), limits::CHILDREN);
                for child in &children[..count] {
                    self.id(*child);
                }
            }
            Edit::Animate(animation) => self.animation(animation),
            Edit::Node { id, node } => self.node(*id, node),
        }
    }

    fn animation(&mut self, animation: &Animation) {
        self.u8(ANIMATE);
        self.id(animation.node);
        let channel = animation.channel;
        self.u8(byte_of(channel));
        let len = channel.count();
        let mut target = animation.target;
        for (index, value) in target[..len].iter_mut().enumerate() {
            let (low, high, _) = bounds(channel, index);
            if self.fit {
                *value = kept(*value, low, high);
            }
            self.f32(*value);
        }
        self.bool(animation.velocity.is_some());
        if let Some(velocity) = &animation.velocity {
            for value in &velocity[..len] {
                self.within(*value, -limits::VELOCITY, limits::VELOCITY);
            }
        }
        // What swings about the target, at most as far as it may go from
        // it either way.
        let swing = |writer: &mut Self, values: &[f32; 4], times: f32| {
            for (index, value) in values[..len].iter().enumerate() {
                if writer.fit {
                    let most = room(target[index], times, bounds(channel, index));
                    writer.within(*value, -most, most);
                } else {
                    writer.f32(*value);
                }
            }
        };
        // What goes out from the target one way, as far as its bounds.
        let out = |writer: &mut Self, values: &[f32; 4]| {
            for (index, value) in values[..len].iter().enumerate() {
                if writer.fit {
                    let (least, most) = reach(target[index], bounds(channel, index));
                    writer.within(*value, least, most);
                } else {
                    writer.f32(*value);
                }
            }
        };
        match &animation.curve {
            Curve::Spring { response } => {
                self.u8(0);
                self.positive(*response, limits::SPRING_RESPONSE);
            }
            Curve::Decay { rate } => {
                self.u8(1);
                self.within(*rate, limits::MIN_DECAY_RATE, limits::DECAY_RATE);
            }
            Curve::Shake { swing: shake } => {
                self.u8(2);
                swing(self, shake, 1.0);
            }
            Curve::Leap {
                height,
                period,
                leaps,
            } => {
                self.u8(3);
                out(self, height);
                self.positive(*period, limits::LEAP_PERIOD);
                self.u32(*leaps);
            }
            Curve::Sweep { span, travel, wait } => {
                self.u8(4);
                out(self, span);
                self.positive(*travel, limits::SWEEP_TIME);
                self.within(*wait, 0.0, limits::SWEEP_TIME);
            }
            Curve::Wave {
                swing: waving,
                sines,
            } => {
                self.u8(5);
                let amplitudes = sines.map(|sine| {
                    if self.fit {
                        kept(sine.amplitude, -1.0, 1.0)
                    } else {
                        sine.amplitude
                    }
                });
                let most: f32 = amplitudes.iter().map(|amplitude| amplitude.abs()).sum();
                swing(self, waving, most);
                for (sine, amplitude) in sines.iter().zip(amplitudes) {
                    self.within(sine.frequency, 0.0, limits::WAVE_FREQUENCY);
                    self.f32(amplitude);
                    self.within(sine.phase, -limits::WAVE_PHASE, limits::WAVE_PHASE);
                }
            }
            Curve::Follow { ago } => {
                self.u8(7);
                self.within(*ago, 0.0, limits::FOLLOWED_AGO);
            }
        }
        self.u32(animation.cookie);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm a kind of node, each as plain as the next"
    )]
    fn node(&mut self, id: NodeId, node: &NodeData) {
        match node {
            NodeData::Group(group) => {
                self.u8(GROUP);
                self.id(id);
                self.point(group.translation);
                self.within(group.scale.x, 0.0, limits::SCALE);
                self.within(group.scale.y, 0.0, limits::SCALE);
                self.within(group.turn, -limits::TURN, limits::TURN);
                self.point(group.pivot);
                self.unit(group.opacity);
                self.bool(group.clip.is_some());
                if let Some(clip) = &group.clip {
                    self.rect(clip.rect);
                    self.radii(clip.radii);
                    self.length(clip.fade.x);
                    self.length(clip.fade.y);
                }
                self.bool(group.filter.is_some());
                if let Some(filter) = &group.filter {
                    self.blur(filter.blur);
                    self.within(filter.brightness, 0.0, limits::FILTER_FACTOR);
                    self.within(filter.saturation, 0.0, limits::FILTER_FACTOR);
                }
                let count = self.count(group.shadows.len(), limits::SHADOWS);
                for shadow in &group.shadows[..count] {
                    self.point(shadow.offset);
                    self.blur(shadow.blur);
                    self.color(shadow.color);
                }
                self.bool(group.sticky.is_some());
                if let Some(sticky) = group.sticky {
                    self.coordinate(sticky.top);
                    self.coordinate(sticky.until);
                }
            }
            NodeData::Rectangle(rectangle) => {
                self.u8(RECTANGLE);
                self.id(id);
                self.rect(rectangle.rect);
                self.radii(rectangle.radii);
                self.color(rectangle.color);
                self.bool(rectangle.bottom.is_some());
                if let Some(bottom) = rectangle.bottom {
                    self.color(bottom);
                }
                self.bool(rectangle.border.is_some());
                if let Some(border) = &rectangle.border {
                    self.length(border.width);
                    self.color(border.color);
                }
            }
            NodeData::Shadow(shadow) => {
                self.u8(SHADOW);
                self.id(id);
                self.rect(shadow.rect);
                self.radii(shadow.radii);
                self.point(shadow.offset);
                self.blur(shadow.blur);
                self.coordinate(shadow.spread);
                self.color(shadow.color);
                self.bool(shadow.inset);
            }
            NodeData::Glass(glass) => {
                self.u8(GLASS);
                self.id(id);
                self.rect(glass.rect);
                for radius in glass.radii {
                    self.coordinate(radius);
                }
                self.unit(glass.opacity);
                self.u8(match glass.contrast {
                    Contrast::None => 0,
                    Contrast::Dark => 1,
                    Contrast::Light => 2,
                });
                self.u8(if self.fit {
                    glass.frost.clamp(1, limits::FROST)
                } else {
                    glass.frost
                });
                self.length(glass.fade);
            }
            NodeData::Text(text) => {
                let skew = if self.fit {
                    kept(text.skew, -limits::SKEW, limits::SKEW)
                } else {
                    text.skew
                };
                let synthesized = skew != 0.0 || text.embolden;
                self.u8(if synthesized { SYNTHESIZED_TEXT } else { TEXT });
                self.id(id);
                self.point(text.origin);
                self.u32(text.font.0);
                self.positive(text.size, limits::FONT_SIZE);
                self.color(text.color);
                if synthesized {
                    self.f32(skew);
                    self.bool(text.embolden);
                }
                let count = self.count(text.glyphs.len(), limits::GLYPHS);
                for glyph in &text.glyphs[..count] {
                    self.u32(glyph.id);
                    self.point(glyph.offset);
                }
            }
            NodeData::Icon(icon) => {
                self.u8(ICON);
                self.id(id);
                self.rect(icon.rect);
                let fit = self.fit;
                let mut names: Vec<&str> = icon
                    .names
                    .iter()
                    .map(String::as_str)
                    .filter(|name| !fit || limits::icon_name(name))
                    .collect();
                // An icon has a name: one no theme has is drawn as missing.
                if fit && names.is_empty() {
                    names.push("image-missing");
                }
                let count = self.count(names.len(), limits::ICON_NAMES);
                for name in &names[..count] {
                    self.u32(u32::try_from(name.len()).unwrap_or(u32::MAX));
                    self.out.extend_from_slice(name.as_bytes());
                }
                for color in icon.palette {
                    self.color(color);
                }
            }
            NodeData::Image(image) => {
                self.u8(IMAGE);
                self.id(id);
                self.rect(image.rect);
                self.u32(image.image.0);
                self.bool(image.source.is_some());
                if let Some(source) = image.source {
                    self.rect(source);
                }
                self.radii(image.radii);
                self.u8(if self.fit {
                    image.blocks.min(limits::BLOCKS)
                } else {
                    image.blocks
                });
                self.u8(image.transform.wire());
            }
            NodeData::Spinner(spinner) => {
                self.u8(SPINNER);
                self.id(id);
                self.rect(spinner.rect);
                self.color(spinner.color);
            }
            NodeData::Path(path) => {
                self.u8(PATH);
                self.id(id);
                let count = self.count(path.elements.len(), limits::PATH_ELEMENTS);
                for element in &path.elements[..count] {
                    match *element {
                        PathElement::Move(to) => {
                            self.u8(0);
                            self.point(to);
                        }
                        PathElement::Line(to) => {
                            self.u8(1);
                            self.point(to);
                        }
                        PathElement::Quadratic(control, to) => {
                            self.u8(2);
                            self.point(control);
                            self.point(to);
                        }
                        PathElement::Cubic(first, second, to) => {
                            self.u8(3);
                            self.point(first);
                            self.point(second);
                            self.point(to);
                        }
                        PathElement::Close => self.u8(4),
                    }
                }
                match &path.paint {
                    Paint::Fill { rule, color } => {
                        self.u8(0);
                        self.u8(match rule {
                            FillRule::NonZero => 0,
                            FillRule::EvenOdd => 1,
                        });
                        self.color(*color);
                    }
                    Paint::Stroke(stroke) => self.stroke(stroke),
                }
            }
        }
    }

    fn stroke(&mut self, stroke: &Stroke) {
        self.u8(1);
        self.positive(stroke.width, limits::STROKE_WIDTH);
        self.u8(match stroke.cap {
            Cap::Butt => 0,
            Cap::Round => 1,
            Cap::Square => 2,
        });
        self.u8(match stroke.join {
            Join::Miter => 0,
            Join::Round => 1,
            Join::Bevel => 2,
        });
        self.within(stroke.miter_limit, 1.0, limits::MITER_LIMIT);
        let mut dashes = stroke.dashes.as_slice();
        // Dashes that add up to nothing leave the line whole.
        if self.fit
            && dashes
                .iter()
                .map(|dash| kept(*dash, 0.0, limits::COORDINATE))
                .sum::<f32>()
                <= 0.0
        {
            dashes = &[];
        }
        let count = self.count(dashes.len(), limits::DASHES);
        for dash in &dashes[..count] {
            self.length(*dash);
        }
        self.coordinate(stroke.dash_offset);
        self.color(stroke.color);
    }
}

/// The edits in a commit's bytes, one at a time, ending at the first that
/// is malformed.
#[derive(Debug)]
pub struct Decoder<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
}

impl Iterator for Decoder<'_> {
    type Item = Result<Edit, Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.at >= self.bytes.len() {
            return None;
        }
        let start = self.at;
        let edit = Reader {
            bytes: self.bytes,
            at: &mut self.at,
        }
        .edit();
        if edit.is_err() {
            self.at = self.bytes.len();
        }
        Some(edit.map_err(|what| Malformed {
            offset: start,
            what,
        }))
    }
}

type Read<T> = Result<T, &'static str>;

struct Reader<'a, 'b> {
    bytes: &'a [u8],
    at: &'b mut usize,
}

impl Reader<'_, '_> {
    fn take<const N: usize>(&mut self) -> Read<[u8; N]> {
        let end = self.at.checked_add(N).ok_or("ends early")?;
        let bytes = self.bytes.get(*self.at..end).ok_or("ends early")?;
        *self.at = end;
        Ok(bytes.try_into().expect("a slice of N bytes"))
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(*self.at)
    }

    fn u8(&mut self) -> Read<u8> {
        Ok(self.take::<1>()?[0])
    }

    fn u32(&mut self) -> Read<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    fn f32(&mut self) -> Read<f32> {
        let value = f32::from_le_bytes(self.take()?);
        if value.is_finite() {
            Ok(value)
        } else {
            Err("a value is not finite")
        }
    }

    fn within(&mut self, low: f32, high: f32, what: &'static str) -> Read<f32> {
        let value = self.f32()?;
        if (low..=high).contains(&value) {
            Ok(value)
        } else {
            Err(what)
        }
    }

    fn coordinate(&mut self) -> Read<f32> {
        self.within(
            -limits::COORDINATE,
            limits::COORDINATE,
            "a coordinate is out of bounds",
        )
    }

    fn length(&mut self) -> Read<f32> {
        self.within(0.0, limits::COORDINATE, "a length is out of bounds")
    }

    fn pixels(&mut self) -> Read<u32> {
        let value = self.u32()?;
        if value <= limits::SIZE {
            Ok(value)
        } else {
            Err("a size is out of bounds")
        }
    }

    fn unit(&mut self) -> Read<f32> {
        self.within(0.0, 1.0, "a share is not from 0 to 1")
    }

    fn bool(&mut self) -> Read<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("a flag is neither 0 nor 1"),
        }
    }

    fn id(&mut self) -> Read<NodeId> {
        NonZeroU32::new(self.u32()?)
            .map(NodeId)
            .ok_or("a node id is 0")
    }

    fn count(&mut self, most: usize, least: usize) -> Read<usize> {
        let count = usize::try_from(self.u32()?).map_err(|_| "a list is too long")?;
        if count > most {
            return Err("a list is too long");
        }
        if count.saturating_mul(least) > self.remaining() {
            return Err("ends early");
        }
        Ok(count)
    }

    fn point(&mut self) -> Read<Point> {
        Ok(Point {
            x: self.coordinate()?,
            y: self.coordinate()?,
        })
    }

    fn rect(&mut self) -> Read<Rect> {
        Ok(Rect {
            x: self.coordinate()?,
            y: self.coordinate()?,
            width: self.length()?,
            height: self.length()?,
        })
    }

    fn blocks(&mut self) -> Read<u8> {
        let blocks = self.u8()?;
        if blocks > limits::BLOCKS {
            return Err("blocks are too wide");
        }
        Ok(blocks)
    }

    fn radii(&mut self) -> Read<Radii> {
        Ok([
            self.length()?,
            self.length()?,
            self.length()?,
            self.length()?,
        ])
    }

    fn color(&mut self) -> Read<Color> {
        Ok([self.unit()?, self.unit()?, self.unit()?, self.unit()?])
    }

    fn blur(&mut self) -> Read<f32> {
        self.within(0.0, limits::BLUR, "a blur is out of bounds")
    }

    fn edit(&mut self) -> Read<Edit> {
        Ok(match self.u8()? {
            SIZE => Edit::Size {
                width: self.pixels()?,
                height: self.pixels()?,
            },
            ROOT => Edit::Root(NonZeroU32::new(self.u32()?).map(NodeId)),
            DESTROY => Edit::Destroy(self.id()?),
            CHILDREN => {
                let group = self.id()?;
                let count = self.count(limits::CHILDREN, 4)?;
                let children = (0..count).map(|_| self.id()).collect::<Read<_>>()?;
                Edit::Children { group, children }
            }
            ANIMATE => Edit::Animate(self.animation()?),
            GROUP => Edit::Node {
                id: self.id()?,
                node: NodeData::Group(self.group()?),
            },
            RECTANGLE => Edit::Node {
                id: self.id()?,
                node: NodeData::Rectangle(Rectangle {
                    rect: self.rect()?,
                    radii: self.radii()?,
                    color: self.color()?,
                    bottom: if self.bool()? {
                        Some(self.color()?)
                    } else {
                        None
                    },
                    border: if self.bool()? {
                        Some(Border {
                            width: self.length()?,
                            color: self.color()?,
                        })
                    } else {
                        None
                    },
                }),
            },
            SHADOW => Edit::Node {
                id: self.id()?,
                node: NodeData::Shadow(Shadow {
                    rect: self.rect()?,
                    radii: self.radii()?,
                    offset: self.point()?,
                    blur: self.blur()?,
                    spread: self.coordinate()?,
                    color: self.color()?,
                    inset: self.bool()?,
                }),
            },
            GLASS => Edit::Node {
                id: self.id()?,
                node: NodeData::Glass(self.glass()?),
            },
            TEXT => Edit::Node {
                id: self.id()?,
                node: NodeData::Text(self.text(false)?),
            },
            SYNTHESIZED_TEXT => Edit::Node {
                id: self.id()?,
                node: NodeData::Text(self.text(true)?),
            },
            ICON => Edit::Node {
                id: self.id()?,
                node: NodeData::Icon(self.icon()?),
            },
            IMAGE => Edit::Node {
                id: self.id()?,
                node: NodeData::Image(Image {
                    rect: self.rect()?,
                    image: ImageId(self.u32()?),
                    source: if self.bool()? {
                        Some(self.rect()?)
                    } else {
                        None
                    },
                    radii: self.radii()?,
                    blocks: self.blocks()?,
                    transform: Transform::from_wire(self.u8()?)
                        .ok_or("no transform has this byte")?,
                }),
            },
            PATH => Edit::Node {
                id: self.id()?,
                node: NodeData::Path(self.path()?),
            },
            SPINNER => Edit::Node {
                id: self.id()?,
                node: NodeData::Spinner(Spinner {
                    rect: self.rect()?,
                    color: self.color()?,
                }),
            },
            _ => return Err("no edit has this byte"),
        })
    }

    fn animation(&mut self) -> Read<Animation> {
        let node = self.id()?;
        let channel = match self.u8()? {
            0 => Channel::Translation,
            1 => Channel::Scale,
            2 => Channel::Opacity,
            3 => Channel::Bounds,
            4 => Channel::Color,
            5 => Channel::Turn,
            _ => return Err("no channel has this byte"),
        };
        let mut target = [0.0; 4];
        for (index, value) in target[..channel.count()].iter_mut().enumerate() {
            let (low, high, what) = bounds(channel, index);
            *value = self.within(low, high, what)?;
        }
        let velocity = if self.bool()? {
            let mut velocity = [0.0; 4];
            for value in &mut velocity[..channel.count()] {
                *value = self.within(
                    -limits::VELOCITY,
                    limits::VELOCITY,
                    "a velocity is out of bounds",
                )?;
            }
            Some(velocity)
        } else {
            None
        };
        let curve = self.curve(channel, &target)?;
        Ok(Animation {
            node,
            channel,
            target,
            velocity,
            curve,
            cookie: self.u32()?,
        })
    }

    fn curve(&mut self, channel: Channel, target: &[f32; 4]) -> Read<Curve> {
        Ok(match self.u8()? {
            0 => Curve::Spring {
                response: self.positive(limits::SPRING_RESPONSE, "a response is out of bounds")?,
            },
            1 => Curve::Decay {
                rate: self.within(
                    limits::MIN_DECAY_RATE,
                    limits::DECAY_RATE,
                    "a rate is out of bounds",
                )?,
            },
            2 => {
                let mut swing = [0.0; 4];
                for (index, value) in swing[..channel.count()].iter_mut().enumerate() {
                    *value = self.f32()?;
                    let (low, high, _) = bounds(channel, index);
                    let ends = [target[index] - *value, target[index] + *value];
                    if !ends.iter().all(|end| (low..=high).contains(end)) {
                        return Err("a shake swings out of bounds");
                    }
                }
                Curve::Shake { swing }
            }
            3 => {
                let mut height = [0.0; 4];
                for (index, value) in height[..channel.count()].iter_mut().enumerate() {
                    *value = self.f32()?;
                    let (low, high, _) = bounds(channel, index);
                    if !(low..=high).contains(&(target[index] + *value)) {
                        return Err("a leap goes out of bounds");
                    }
                }
                Curve::Leap {
                    height,
                    period: self
                        .positive(limits::LEAP_PERIOD, "a leap's period is out of bounds")?,
                    leaps: self.u32()?,
                }
            }
            4 => {
                let mut span = [0.0; 4];
                for (index, value) in span[..channel.count()].iter_mut().enumerate() {
                    *value = self.f32()?;
                    let (low, high, _) = bounds(channel, index);
                    if !(low..=high).contains(&(target[index] + *value)) {
                        return Err("a sweep goes out of bounds");
                    }
                }
                Curve::Sweep {
                    span,
                    travel: self
                        .positive(limits::SWEEP_TIME, "a sweep's crossing is out of bounds")?,
                    wait: self.within(
                        0.0,
                        limits::SWEEP_TIME,
                        "a sweep's wait is out of bounds",
                    )?,
                }
            }
            5 => {
                let mut swing = [0.0; 4];
                for value in &mut swing[..channel.count()] {
                    *value = self.f32()?;
                }
                let sines = self.sines()?;
                let most: f32 = sines.iter().map(|sine| sine.amplitude.abs()).sum();
                for (index, value) in swing[..channel.count()].iter().enumerate() {
                    let (low, high, _) = bounds(channel, index);
                    let ends = [target[index] - value * most, target[index] + value * most];
                    if !ends.iter().all(|end| (low..=high).contains(end)) {
                        return Err("a wave swings out of bounds");
                    }
                }
                Curve::Wave { swing, sines }
            }
            7 => Curve::Follow {
                ago: self.within(0.0, limits::FOLLOWED_AGO, "a followed place is too old")?,
            },
            _ => return Err("no curve has this byte"),
        })
    }

    fn sines(&mut self) -> Read<[Sine; 3]> {
        let mut sines = [Sine {
            frequency: 0.0,
            amplitude: 0.0,
            phase: 0.0,
        }; 3];
        for sine in &mut sines {
            *sine = Sine {
                frequency: self.within(
                    0.0,
                    limits::WAVE_FREQUENCY,
                    "a sine's frequency is out of bounds",
                )?,
                amplitude: self.within(-1.0, 1.0, "a sine's amplitude is out of bounds")?,
                phase: self.within(
                    -limits::WAVE_PHASE,
                    limits::WAVE_PHASE,
                    "a sine's phase is out of bounds",
                )?,
            };
        }
        Ok(sines)
    }

    fn positive(&mut self, most: f32, what: &'static str) -> Read<f32> {
        let value = self.within(0.0, most, what)?;
        if value > 0.0 { Ok(value) } else { Err(what) }
    }

    fn group(&mut self) -> Read<Group> {
        let translation = self.point()?;
        let scale = Point {
            x: self.within(0.0, limits::SCALE, "a scale is out of bounds")?,
            y: self.within(0.0, limits::SCALE, "a scale is out of bounds")?,
        };
        let turn = self.within(-limits::TURN, limits::TURN, "a turn is out of bounds")?;
        let pivot = self.point()?;
        let opacity = self.unit()?;
        let clip = if self.bool()? {
            Some(Clip {
                rect: self.rect()?,
                radii: self.radii()?,
                fade: Point {
                    x: self.length()?,
                    y: self.length()?,
                },
            })
        } else {
            None
        };
        let filter = if self.bool()? {
            let factor = |reader: &mut Self| {
                reader.within(
                    0.0,
                    limits::FILTER_FACTOR,
                    "a filter's factor is out of bounds",
                )
            };
            Some(Filter {
                blur: self.blur()?,
                brightness: factor(self)?,
                saturation: factor(self)?,
            })
        } else {
            None
        };
        let count = self.count(limits::SHADOWS, 28)?;
        let shadows = (0..count)
            .map(|_| {
                Ok(DropShadow {
                    offset: self.point()?,
                    blur: self.blur()?,
                    color: self.color()?,
                })
            })
            .collect::<Read<_>>()?;
        let sticky = if self.bool()? {
            Some(Sticky {
                top: self.coordinate()?,
                until: self.coordinate()?,
            })
        } else {
            None
        };
        Ok(Group {
            translation,
            scale,
            turn,
            pivot,
            opacity,
            clip,
            filter,
            shadows,
            sticky,
        })
    }

    fn glass(&mut self) -> Read<Glass> {
        let rect = self.rect()?;
        let radii = [
            self.coordinate()?,
            self.coordinate()?,
            self.coordinate()?,
            self.coordinate()?,
        ];
        let opacity = self.unit()?;
        let contrast = match self.u8()? {
            0 => Contrast::None,
            1 => Contrast::Dark,
            2 => Contrast::Light,
            _ => return Err("no contrast has this byte"),
        };
        let frost = self.u8()?;
        if !(1..=limits::FROST).contains(&frost) {
            return Err("a frost is out of bounds");
        }
        let fade = self.length()?;
        Ok(Glass {
            rect,
            radii,
            opacity,
            contrast,
            frost,
            fade,
        })
    }

    fn text(&mut self, synthesized: bool) -> Read<Text> {
        let origin = self.point()?;
        let font = FontId(self.u32()?);
        let size = self.positive(limits::FONT_SIZE, "a font size is out of bounds")?;
        let color = self.color()?;
        let (skew, embolden) = if synthesized {
            (
                self.within(-limits::SKEW, limits::SKEW, "a skew is out of bounds")?,
                self.bool()?,
            )
        } else {
            (0.0, false)
        };
        let count = self.count(limits::GLYPHS, 12)?;
        let glyphs = (0..count)
            .map(|_| {
                Ok(Glyph {
                    id: self.u32()?,
                    offset: self.point()?,
                })
            })
            .collect::<Read<_>>()?;
        Ok(Text {
            origin,
            font,
            size,
            color,
            skew,
            embolden,
            glyphs,
        })
    }

    fn icon(&mut self) -> Read<Icon> {
        let rect = self.rect()?;
        let count = self.count(limits::ICON_NAMES, 5)?;
        if count == 0 {
            return Err("an icon has no name");
        }
        let names = (0..count)
            .map(|_| {
                let len = self.count(limits::ICON_NAME, 1)?;
                let end = *self.at + len;
                let name = std::str::from_utf8(&self.bytes[*self.at..end])
                    .map_err(|_| "an icon's name is not UTF-8")?;
                if !limits::icon_name(name) {
                    return Err("an icon's name is not one an icon theme has");
                }
                let name = name.to_owned();
                *self.at = end;
                Ok(name)
            })
            .collect::<Read<Vec<String>>>()?;
        Ok(Icon {
            rect,
            names,
            palette: [self.color()?, self.color()?, self.color()?, self.color()?],
        })
    }

    fn path(&mut self) -> Read<Path> {
        let count = self.count(limits::PATH_ELEMENTS, 1)?;
        let elements = (0..count)
            .map(|_| {
                Ok(match self.u8()? {
                    0 => PathElement::Move(self.point()?),
                    1 => PathElement::Line(self.point()?),
                    2 => PathElement::Quadratic(self.point()?, self.point()?),
                    3 => PathElement::Cubic(self.point()?, self.point()?, self.point()?),
                    4 => PathElement::Close,
                    _ => return Err("no path element has this byte"),
                })
            })
            .collect::<Read<_>>()?;
        let paint = match self.u8()? {
            0 => Paint::Fill {
                rule: match self.u8()? {
                    0 => FillRule::NonZero,
                    1 => FillRule::EvenOdd,
                    _ => return Err("no fill rule has this byte"),
                },
                color: self.color()?,
            },
            1 => Paint::Stroke(self.stroke()?),
            _ => return Err("no paint has this byte"),
        };
        Ok(Path { elements, paint })
    }

    fn stroke(&mut self) -> Read<Stroke> {
        let width = self.positive(limits::STROKE_WIDTH, "a stroke's width is out of bounds")?;
        let cap = match self.u8()? {
            0 => Cap::Butt,
            1 => Cap::Round,
            2 => Cap::Square,
            _ => return Err("no cap has this byte"),
        };
        let join = match self.u8()? {
            0 => Join::Miter,
            1 => Join::Round,
            2 => Join::Bevel,
            _ => return Err("no join has this byte"),
        };
        let miter_limit =
            self.within(1.0, limits::MITER_LIMIT, "a miter limit is out of bounds")?;
        let count = self.count(limits::DASHES, 4)?;
        let dashes: Vec<f32> = (0..count).map(|_| self.length()).collect::<Read<_>>()?;
        if !dashes.is_empty() && dashes.iter().sum::<f32>() <= 0.0 {
            return Err("dashes add up to nothing");
        }
        Ok(Stroke {
            width,
            cap,
            join,
            miter_limit,
            dashes,
            dash_offset: self.coordinate()?,
            color: self.color()?,
        })
    }
}

fn byte_of(channel: Channel) -> u8 {
    match channel {
        Channel::Translation => 0,
        Channel::Scale => 1,
        Channel::Opacity => 2,
        Channel::Bounds => 3,
        Channel::Color => 4,
        Channel::Turn => 5,
    }
}

fn bounds(channel: Channel, index: usize) -> (f32, f32, &'static str) {
    const COORDINATE: (f32, f32, &str) = (
        -limits::COORDINATE,
        limits::COORDINATE,
        "a coordinate is out of bounds",
    );
    match channel {
        Channel::Translation => COORDINATE,
        Channel::Scale => (0.0, limits::SCALE, "a scale is out of bounds"),
        Channel::Turn => (-limits::TURN, limits::TURN, "a turn is out of bounds"),
        Channel::Opacity | Channel::Color => (0.0, 1.0, "a share is not from 0 to 1"),
        Channel::Bounds if index < 2 => COORDINATE,
        Channel::Bounds => (0.0, limits::COORDINATE, "a length is out of bounds"),
    }
}
