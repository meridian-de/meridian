//! Parts of GTK windows as panes of glass, while the compositor draws glass
//! (`meridian-glass-v1`) and glass is on in Settings: the compositor blurs
//! what is behind them, and the parts' own
//! backgrounds, tinting that, let it show. Their shapes follow the parts as
//! they are laid out and faded, and go to the compositor with the frame that
//! draws them there.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gdk_wayland::prelude::*;
use gtk::gdk;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_surface::WlSurface},
};

use self::protocol::{
    meridian_glass_manager_v1::MeridianGlassManagerV1,
    meridian_glass_v1::{Contrast, MeridianGlassV1},
};

const STYLE: &str = include_str!("../../../data/glass.css");
/// A part set in only while hovered or chosen, which keeps its fill.
pub const TRANSIENT: &str = "glass-transient";
/// Of a part whose top corners flare into the edge it hangs from.
const FLARED_TOP: &str = "glass-flared-top";
const LIST_RADIUS: i32 = 20;

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
    )]

    use wayland_client::{self, protocol::*};

    pub mod __interfaces {
        use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
        wayland_scanner::generate_interfaces!("../../protocols/meridian-glass-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-glass-v1.xml");
}

/// How rounded a part is. It has to be rounded as its CSS rounds it, or the
/// blur shows past the tint at its corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corners {
    Radius(i32),
    /// Rounded by half its height.
    Pill,
    /// Top left, top right, bottom right, bottom left. A negative one
    /// flares out past the side along the edge above or below it, as where
    /// a bar meets the edge it hangs from.
    Each([i32; 4]),
}

/// What a part is, which sets how far what is behind is blurred and how the
/// part is tinted and lifted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// A bar, a dock, a pill: blurred a little, with a small shadow.
    Bar,
    /// A card of its own: blurred more, with a shadow.
    Card,
    /// A menu's or a tooltip's card, whose popover casts the shadow.
    Menu,
    /// A card body text goes over, tinted enough to read it over anything.
    Dialog,
    /// All of the screen.
    Backdrop,
    /// A part set into another's glass, as a tile into a card, which keeps
    /// its own colors: the glass under it has its own rim.
    Inset,
}

impl Tier {
    fn frost(self) -> u32 {
        match self {
            Self::Inset => 1,
            Self::Bar => 3,
            Self::Card | Self::Menu | Self::Dialog => 4,
            Self::Backdrop => 6,
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Bar => "glass-bar",
            Self::Card => "glass-card",
            Self::Menu => "glass-menu",
            Self::Dialog => "glass-dialog",
            Self::Backdrop => "glass-backdrop",
            Self::Inset => "glass-inset",
        }
    }
}

const TIER_CLASSES: [&str; 6] = [
    "glass-bar",
    "glass-card",
    "glass-menu",
    "glass-dialog",
    "glass-backdrop",
    "glass-inset",
];

type Shape = (i32, i32, i32, i32, [i32; 4], f64);

struct Part {
    widget: glib::WeakRef<gtk::Widget>,
    corners: Corners,
    tier: Tier,
}

struct Pane {
    window: glib::WeakRef<gtk::Widget>,
    parts: Vec<Part>,
    surface: Option<WlSurface>,
    glass: Option<MeridianGlassV1>,
    sent: Option<Sent>,
    clock: Option<(gdk::FrameClock, [glib::SignalHandlerId; 2])>,
}

#[derive(PartialEq)]
struct Sent {
    shapes: Vec<Shape>,
    contrast: Contrast,
    frost: u32,
}

impl Pane {
    fn frost(&self) -> u32 {
        self.parts
            .iter()
            .map(|part| part.tier.frost())
            .max()
            .unwrap_or(Tier::Bar.frost())
    }
}

struct Registry;

impl Dispatch<WlRegistry, GlobalListContents> for Registry {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Registry: ignore MeridianGlassManagerV1);
delegate_noop!(Registry: ignore MeridianGlassV1);

struct Compositor {
    connection: Connection,
    queue: RefCell<EventQueue<Registry>>,
    manager: MeridianGlassManagerV1,
}

impl Compositor {
    fn new() -> Option<Self> {
        let display = gdk::Display::default()?;
        let display = display.downcast_ref::<gdk_wayland::WaylandDisplay>()?;
        let backend = display.wl_display()?.backend().upgrade()?;
        let connection = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<Registry>(&connection)
            .inspect_err(|error| {
                tracing::warn!("cannot list the compositor's globals: {error}");
            })
            .ok()?;
        let manager = globals.bind(&queue.handle(), 1..=2, ()).ok()?;
        Some(Self {
            connection,
            queue: RefCell::new(queue),
            manager,
        })
    }

    fn glass(&self, surface: &WlSurface) -> MeridianGlassV1 {
        self.manager
            .get_glass(surface, &self.queue.borrow().handle(), ())
    }

    fn flush(&self) {
        let _ = self.queue.borrow_mut().dispatch_pending(&mut Registry);
        if let Err(error) = self.connection.flush() {
            tracing::warn!("cannot reach the compositor: {error}");
        }
    }
}

pub struct Glass {
    compositor: Option<Compositor>,
    style: Option<gtk::CssProvider>,
    accent: Option<Rc<meridian_accent::Style>>,
    tint: Option<gtk::CssProvider>,
    appearance: Option<gio::Settings>,
    panes: RefCell<Vec<Rc<RefCell<Pane>>>>,
    following: RefCell<HashSet<usize>>,
    styling: Cell<bool>,
}

thread_local! {
    static SHARED: Rc<Glass> = Glass::new();
}

impl Glass {
    /// The glass of GTK's default display, made the first time it is wanted.
    pub fn shared() -> Rc<Self> {
        SHARED.with(Rc::clone)
    }

    fn new() -> Rc<Self> {
        let display = gdk::Display::default();
        let style = display.as_ref().map(|display| {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(STYLE);
            // Above the app's own, so that glass' colors win over whatever
            // a part's rule gives it when it is not glass.
            gtk::style_context_add_provider_for_display(
                display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
            provider
        });
        let accent = display.as_ref().map(meridian_accent::Style::follow);
        let tint = display.as_ref().map(|display| {
            let provider = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
            provider
        });
        let appearance = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup("org.meridian.appearance", true))
            .filter(|schema| schema.has_key("glass"))
            .map(|_| gio::Settings::new("org.meridian.appearance"));
        let glass = Rc::new(Self {
            compositor: Compositor::new(),
            style,
            accent,
            tint,
            appearance,
            panes: RefCell::default(),
            following: RefCell::default(),
            styling: Cell::new(false),
        });
        let weak = Rc::downgrade(&glass);
        let restyle = move || {
            if let Some(glass) = weak.upgrade() {
                glass.restyle();
            }
        };
        if let Some(appearance) = &glass.appearance {
            let restyle = restyle.clone();
            appearance.connect_changed(Some("glass"), move |_, _| restyle());
            let weak = Rc::downgrade(&glass);
            appearance.connect_changed(None, move |_, key| {
                if key.starts_with("glass-tint")
                    && let Some(glass) = weak.upgrade()
                {
                    glass.tint();
                }
            });
        }
        if let Some(accent) = &glass.accent {
            let weak = Rc::downgrade(&glass);
            accent.connect_changed(move |_| {
                if let Some(glass) = weak.upgrade() {
                    glass.tint();
                }
            });
        }
        glass.tint();
        adw::StyleManager::default().connect_dark_notify(move |_| restyle());
        glass.follow_style();
        glass
    }

    fn follow_style(&self) {
        if let Some(style) = &self.style {
            style.set_prefers_color_scheme(if dark() {
                gtk::InterfaceColorScheme::Dark
            } else {
                gtk::InterfaceColorScheme::Light
            });
        }
    }

    fn tint(&self) {
        let (Some(tint), Some(accent)) = (&self.tint, &self.accent) else {
            return;
        };
        let amount = self
            .appearance
            .as_ref()
            .filter(|appearance| {
                appearance
                    .settings_schema()
                    .is_some_and(|schema| schema.has_key("glass-tint"))
                    && appearance.boolean("glass-tint")
            })
            .map(|appearance| {
                meridian_accent::glass_tint(appearance.double("glass-tint-strength"))
            });
        tint.load_from_string(&amount.map_or_else(String::new, |amount| {
            format!(
                ":root {{ --glass-tint: {}; --glass-tint-amount: {:.0}%; }}",
                meridian_accent::hex(accent.accent()),
                amount * 100.0
            )
        }));
    }

    /// The accent of the display, where there is one.
    pub fn accent(&self) -> Option<Rc<meridian_accent::Style>> {
        self.accent.clone()
    }

    /// Whether there is glass: the compositor draws it, and it is on in
    /// Settings.
    pub fn on(&self) -> bool {
        self.compositor.is_some()
            && self
                .appearance
                .as_ref()
                .is_none_or(|settings| settings.boolean("glass"))
    }

    /// Makes `widget`, which has to be in its window already, a pane of
    /// glass of `tier`, with `corners`. While it is glass it has the style
    /// classes "glass" and the tier's, "glass-card" and the like, and
    /// "light" too where dark content goes over it.
    pub fn make(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, corners: Corners, tier: Tier) {
        let widget = widget.as_ref();
        let Some(window) = widget.native().map(Cast::upcast::<gtk::Widget>) else {
            tracing::warn!("glass for a widget in no window");
            return;
        };
        let pane = self.pane_of(&window);
        let mut pane = pane.borrow_mut();
        // Made again as it was, as a widget shown again is, it is styled
        // already; styling every part anew each time costs a style change
        // of each.
        let same = |part: &Part| {
            part.widget.upgrade().as_ref() == Some(widget)
                && part.corners == corners
                && part.tier == tier
        };
        if pane.parts.iter().any(same) {
            return;
        }
        pane.parts
            .retain(|part| part.widget.upgrade().is_some_and(|kept| &kept != widget));
        let part = || Part {
            widget: widget.downgrade(),
            corners,
            tier,
        };
        pane.parts.push(part());
        drop(pane);
        self.style_part(&part());
    }

    /// Makes every boxed list under `root` one of a dialog's, rounder than
    /// libadwaita has it, and a pane set into the glass it is on.
    pub fn make_lists(self: &Rc<Self>, root: &impl IsA<gtk::Widget>) {
        let mut within = vec![root.as_ref().clone()];
        while let Some(part) = within.pop() {
            if part.has_css_class("boxed-list") {
                part.add_css_class("dialog-list");
                self.make(&part, Corners::Radius(LIST_RADIUS), Tier::Inset);
            }
            within.extend(std::iter::successors(
                part.first_child(),
                gtk::Widget::next_sibling,
            ));
        }
    }

    /// Sets `widget` into the glass it is on, as [`Tier::Inset`], while
    /// `shows` holds for it: for a control with a fill of its own only
    /// while it is hovered, chosen or being edited, which keeps that fill
    /// ([`TRANSIENT`]). A widget followed already is left as it is.
    pub fn make_while(
        self: &Rc<Self>,
        widget: &impl IsA<gtk::Widget>,
        corners: Corners,
        shows: impl Fn(&gtk::Widget) -> bool + 'static,
    ) {
        let address = widget.as_ptr() as usize;
        if !self.following.borrow_mut().insert(address) {
            return;
        }
        let glass = Rc::downgrade(self);
        widget.add_weak_ref_notify_local(move || {
            if let Some(glass) = glass.upgrade() {
                glass.following.borrow_mut().remove(&address);
            }
        });
        let glass = Rc::downgrade(self);
        let follow = Rc::new(move |widget: &gtk::Widget| {
            let Some(glass) = glass.upgrade() else {
                return;
            };
            if glass.styling.get() {
                return;
            }
            let wanted = widget.native().is_some() && shows(widget);
            match (wanted, glass.is_part(widget)) {
                (true, false) => glass.make(widget, corners, Tier::Inset),
                (false, true) => glass.unmake(widget),
                _ => {}
            }
        });
        let widget = widget.as_ref();
        widget.add_css_class(TRANSIENT);
        let changed = Rc::clone(&follow);
        widget.connect_state_flags_changed(move |widget, _| changed(widget));
        let changed = Rc::clone(&follow);
        widget.connect_notify_local(Some("css-classes"), move |widget, _| changed(widget));
        let changed = Rc::clone(&follow);
        widget.connect_map(move |widget| changed(widget));
        follow(widget);
    }

    fn is_part(&self, widget: &gtk::Widget) -> bool {
        self.panes.borrow().iter().any(|pane| {
            pane.borrow()
                .parts
                .iter()
                .any(|part| part.widget.upgrade().as_ref() == Some(widget))
        })
    }

    /// Takes the glass off `widget`.
    pub fn unmake(&self, widget: &impl IsA<gtk::Widget>) {
        let widget = widget.as_ref();
        self.styling.set(true);
        unstyle(widget);
        self.styling.set(false);
        for pane in self.panes.borrow().iter() {
            let mut pane = pane.borrow_mut();
            let before = pane.parts.len();
            pane.parts
                .retain(|part| part.widget.upgrade().is_some_and(|kept| &kept != widget));
            if pane.parts.len() != before {
                self.style(&pane);
                if let Some(window) = pane.window.upgrade() {
                    window.queue_draw();
                }
            }
        }
    }

    fn pane_of(self: &Rc<Self>, window: &gtk::Widget) -> Rc<RefCell<Pane>> {
        self.panes
            .borrow_mut()
            .retain(|pane| pane.borrow().window.upgrade().is_some());
        if let Some(pane) = self
            .panes
            .borrow()
            .iter()
            .find(|pane| pane.borrow().window.upgrade().as_ref() == Some(window))
        {
            return Rc::clone(pane);
        }
        let pane = Rc::new(RefCell::new(Pane {
            window: window.downgrade(),
            parts: Vec::new(),
            surface: None,
            glass: None,
            sent: None,
            clock: None,
        }));
        self.panes.borrow_mut().push(Rc::clone(&pane));
        let (glass, weak_pane) = (Rc::downgrade(self), Rc::downgrade(&pane));
        window.connect_realize(move |_| follow(&glass, &weak_pane));
        let weak_pane = Rc::downgrade(&pane);
        window.connect_unrealize(move |_| {
            if let Some(pane) = weak_pane.upgrade() {
                unfollow(&mut pane.borrow_mut());
            }
        });
        if window.is_realized() {
            follow(&Rc::downgrade(self), &Rc::downgrade(&pane));
        }
        pane
    }

    fn style(&self, pane: &Pane) {
        for part in &pane.parts {
            self.style_part(part);
        }
    }

    fn style_part(&self, part: &Part) {
        let Some(widget) = part.widget.upgrade() else {
            return;
        };
        let on = self.on();
        self.styling.set(true);
        for class in TIER_CLASSES {
            set_class(&widget, class, on && class == part.tier.class());
        }
        // A part set into glass keeps its own colors.
        set_class(&widget, "glass", on && part.tier != Tier::Inset);
        set_class(&widget, "light", on && !dark());
        let hung =
            matches!(part.corners, Corners::Each([left, right, _, _]) if left < 0 || right < 0);
        set_class(&widget, FLARED_TOP, on && hung);
        self.styling.set(false);
    }

    fn restyle(&self) {
        self.follow_style();
        for pane in self.panes.borrow().iter() {
            let mut pane = pane.borrow_mut();
            self.style(&pane);
            // Nothing need be laid out again, which is when shapes go.
            self.update(&mut pane);
            if let Some(window) = pane.window.upgrade() {
                window.queue_draw();
            }
        }
    }

    fn update(&self, pane: &mut Pane) {
        let Some(compositor) = &self.compositor else {
            return;
        };
        let Some(window) = pane.window.upgrade() else {
            return;
        };
        let surface = window
            .native()
            .and_then(|native| native.surface())
            .and_downcast::<gdk_wayland::WaylandSurface>()
            .and_then(|surface| surface.wl_surface());
        if surface != pane.surface {
            drop_glass(pane);
        }
        let Some(surface) = surface else {
            return;
        };
        let now = Sent {
            shapes: if self.on() {
                shapes(&window, &pane.parts)
            } else {
                Vec::new()
            },
            contrast: if dark() {
                Contrast::Dark
            } else {
                Contrast::Light
            },
            frost: pane.frost(),
        };
        let unchanged = pane.sent.as_ref() == Some(&now);
        if unchanged || (pane.glass.is_none() && now.shapes.is_empty()) {
            return;
        }
        let glass = pane.glass.get_or_insert_with(|| compositor.glass(&surface));
        pane.surface = Some(surface);
        glass.set_contrast(now.contrast);
        glass.set_frost(now.frost);
        glass.clear();
        for &(x, y, width, height, radii, opacity) in &now.shapes {
            let [top_left, top_right, bottom_right, bottom_left] = radii;
            if glass.version() >= 2 && radii.iter().any(|&radius| radius != top_left) {
                glass.add_corners(
                    x,
                    y,
                    width,
                    height,
                    top_left,
                    top_right,
                    bottom_right,
                    bottom_left,
                    opacity,
                );
            } else {
                glass.add(
                    x,
                    y,
                    width,
                    height,
                    radii.into_iter().fold(0, i32::max),
                    opacity,
                );
            }
        }
        pane.sent = Some(now);
        // Nothing else may need drawing, and the shapes go with a commit.
        window.queue_draw();
        compositor.flush();
    }
}

fn shapes(window: &gtk::Widget, parts: &[Part]) -> Vec<Shape> {
    let (offset_x, offset_y) = window
        .native()
        .map_or((0.0, 0.0), |native| native.surface_transform());
    parts
        .iter()
        .filter_map(|part| {
            let widget = part.widget.upgrade()?;
            if !widget.is_drawable() {
                return None;
            }
            let mut bounds = widget.compute_bounds(window)?;
            let radii = match part.corners {
                Corners::Radius(radius) => [radius; 4],
                Corners::Pill => [(f64::from(bounds.height()) / 2.0).round() as i32; 4],
                Corners::Each(radii) => radii,
            };
            // What a part is set into may be scrolled or closing up, and
            // shows only so much of it.
            if part.tier == Tier::Inset {
                bounds = shown_of(&widget, window, bounds)?;
            }
            let opacity = opacity_of(&widget);
            let width = f64::from(bounds.width()).round() as i32;
            let height = f64::from(bounds.height()).round() as i32;
            if width <= 0 || height <= 0 || opacity <= 0.0 {
                return None;
            }
            Some((
                (f64::from(bounds.x()) + offset_x).round() as i32,
                (f64::from(bounds.y()) + offset_y).round() as i32,
                width,
                height,
                radii,
                opacity,
            ))
        })
        .collect()
}

fn shown_of(
    widget: &gtk::Widget,
    window: &gtk::Widget,
    bounds: gtk::graphene::Rect,
) -> Option<gtk::graphene::Rect> {
    std::iter::successors(widget.parent(), gtk::Widget::parent)
        .take_while(|ancestor| ancestor != window)
        .filter(|ancestor| ancestor.overflow() == gtk::Overflow::Hidden)
        .try_fold(bounds, |shown, ancestor| {
            shown.intersection(&ancestor.compute_bounds(window)?)
        })
}

fn opacity_of(widget: &gtk::Widget) -> f64 {
    std::iter::successors(Some(widget.clone()), gtk::Widget::parent)
        .map(|widget| widget.opacity())
        .product()
}

fn follow(glass: &Weak<Glass>, pane: &Weak<RefCell<Pane>>) {
    let Some(shared) = pane.upgrade() else {
        return;
    };
    let mut locked = shared.borrow_mut();
    let Some(clock) = locked
        .window
        .upgrade()
        .and_then(|window| window.frame_clock())
    else {
        return;
    };
    if locked.clock.is_some() {
        return;
    }
    let update = {
        let (glass, pane) = (glass.clone(), pane.clone());
        move |_: &[glib::Value]| {
            if let (Some(glass), Some(pane)) = (glass.upgrade(), pane.upgrade()) {
                glass.update(&mut pane.borrow_mut());
            }
            None
        }
    };
    // After the window has laid itself out, before it draws; and after
    // animations have moved it on, as a fade does without laying out.
    // Last among the handlers of both: GTK connects a widget's animation
    // as it starts, and ahead of that the glass is a frame behind, left
    // short of whole once the animation ends.
    let handlers = [
        clock.connect_local("update", true, update.clone()),
        clock.connect_local("layout", true, update),
    ];
    locked.clock = Some((clock, handlers));
}

fn unfollow(pane: &mut Pane) {
    if let Some((clock, handlers)) = pane.clock.take() {
        for handler in handlers {
            clock.disconnect(handler);
        }
    }
    drop_glass(pane);
}

fn drop_glass(pane: &mut Pane) {
    if let Some(glass) = pane.glass.take() {
        glass.destroy();
    }
    pane.surface = None;
    pane.sent = None;
}

/// Whether `widget` is hovered, pressed, checked or selected: when a
/// control flat at rest has a fill.
pub fn lit(widget: &gtk::Widget) -> bool {
    widget.state_flags().intersects(
        gtk::StateFlags::PRELIGHT
            | gtk::StateFlags::ACTIVE
            | gtk::StateFlags::CHECKED
            | gtk::StateFlags::SELECTED,
    )
}

fn unstyle(widget: &gtk::Widget) {
    for class in ["glass", "light", FLARED_TOP]
        .into_iter()
        .chain(TIER_CLASSES)
    {
        widget.remove_css_class(class);
    }
}

fn set_class(widget: &gtk::Widget, name: &str, set: bool) {
    if set {
        widget.add_css_class(name);
    } else {
        widget.remove_css_class(name);
    }
}

fn dark() -> bool {
    adw::StyleManager::default().is_dark()
}
