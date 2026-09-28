//! Parts of the shell's windows as panes of glass while glass is on in
//! Settings: meridian blurs what is behind them, and the widgets' own backgrounds, tinting that, have to let it show.
//! Their shapes follow the widgets as they are laid out, and go to the
//! compositor with the frame that draws them there.

use gtk::gdk;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gdk_wayland::prelude::*;
use wayland_client::protocol::wl_surface::WlSurface;

use crate::{
    motion,
    protocols::glass::meridian_glass_v1::{Contrast, MeridianGlassV1},
    wayland::Wayland,
};

const STYLE: &str = "
.glass {
    --glass-background: alpha(#1c1c20, 0.15);
    --glass-foreground: white;
    --glass-border: alpha(white, 0.12);
    --glass-shine: inset 0 1px alpha(white, 0.2), inset 0 -1px alpha(white, 0.05);
}
.glass.light {
    --glass-background: alpha(#fbfbfd, 0.05);
    --glass-foreground: #1c1c20;
    --glass-border: alpha(white, 0.4);
    --glass-shine: inset 0 1px alpha(white, 0.7), inset 0 -1px alpha(white, 0.15);
}
";

/// How rounded a part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corners {
    Radius(i32),
    Pill,
}

type Shape = (i32, i32, i32, i32, i32, f64);

struct Part {
    widget: glib::WeakRef<gtk::Widget>,
    corners: Corners,
}

struct Pane {
    window: glib::WeakRef<gtk::Widget>,
    parts: Vec<Part>,
    frost: u32,
    surface: Option<WlSurface>,
    glass: Option<MeridianGlassV1>,
    sent: Vec<Shape>,
    sent_contrast: Option<Contrast>,
    sent_frost: u32,
    clock: Option<(gdk::FrameClock, [glib::SignalHandlerId; 2])>,
}

pub struct Glass {
    wayland: Rc<Wayland>,
    panes: RefCell<Vec<Rc<RefCell<Pane>>>>,
}

impl Glass {
    pub fn new(wayland: &Rc<Wayland>) -> Rc<Self> {
        let glass = Rc::new(Self {
            wayland: Rc::clone(wayland),
            panes: RefCell::default(),
        });
        if let Some(display) = gdk::Display::default() {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(STYLE);
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let weak = Rc::downgrade(&glass);
        let restyle = move || {
            if let Some(glass) = weak.upgrade() {
                glass.restyle();
            }
        };
        if let Some(appearance) = motion::appearance() {
            let restyle = restyle.clone();
            appearance.connect_changed(Some("glass"), move |_, _| restyle());
        }
        adw::StyleManager::default().connect_dark_notify(move |_| restyle());
        glass
    }

    /// Whether the shell is glass: on in Settings, and drawn by the
    /// compositor.
    pub fn on(&self) -> bool {
        self.wayland.has_glass()
            && motion::appearance().is_none_or(|settings| {
                !motion::has_key(&settings, "glass") || settings.boolean("glass")
            })
    }

    /// Makes `widget`, which has to be in its window already, a pane of
    /// glass with `corners`. `frost` is the same for all glass in a window.
    /// It has the style class "glass" while it is glass, and "light" too in
    /// the light style, where dark content goes over it.
    pub fn make(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, corners: Corners, frost: u32) {
        let widget = widget.as_ref();
        let Some(window) = widget.native().map(Cast::upcast::<gtk::Widget>) else {
            glib::g_warning!(crate::LOG_DOMAIN, "glass for a widget in no window");
            return;
        };
        let pane = self.pane_of(&window);
        {
            let mut pane = pane.borrow_mut();
            pane.parts
                .retain(|part| part.widget.upgrade().is_some_and(|kept| &kept != widget));
            pane.parts.push(Part {
                widget: widget.downgrade(),
                corners,
            });
            pane.frost = frost;
        }
        self.style(&pane.borrow());
    }

    /// Takes the glass off `widget`.
    pub fn unmake(&self, widget: &impl IsA<gtk::Widget>) {
        let widget = widget.as_ref();
        widget.remove_css_class("glass");
        widget.remove_css_class("light");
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
            frost: 3,
            surface: None,
            glass: None,
            sent: Vec::new(),
            sent_contrast: None,
            sent_frost: 0,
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
        let on = self.on();
        let light = !adw::StyleManager::default().is_dark();
        for part in &pane.parts {
            if let Some(widget) = part.widget.upgrade() {
                set_class(&widget, "glass", on);
                set_class(&widget, "light", on && light);
            }
        }
        if let Some(window) = pane.window.upgrade() {
            set_class(
                &window,
                "glass-light",
                on && light && !pane.parts.is_empty(),
            );
        }
    }

    fn restyle(&self) {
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
        let shapes = if self.on() {
            shapes(&window, &pane.parts)
        } else {
            Vec::new()
        };
        let contrast = if adw::StyleManager::default().is_dark() {
            Contrast::Dark
        } else {
            Contrast::Light
        };
        if shapes == pane.sent
            && Some(contrast) == pane.sent_contrast
            && pane.frost == pane.sent_frost
            && (pane.glass.is_some() || shapes.is_empty())
        {
            return;
        }
        if pane.glass.is_none() {
            pane.glass = self.wayland.glass(&surface);
            pane.surface = Some(surface);
        }
        let Some(glass) = &pane.glass else {
            return;
        };
        glass.set_contrast(contrast);
        glass.set_frost(pane.frost);
        glass.clear();
        for &(x, y, width, height, radius, opacity) in &shapes {
            glass.add(x, y, width, height, radius, opacity);
        }
        pane.sent = shapes;
        pane.sent_contrast = Some(contrast);
        pane.sent_frost = pane.frost;
        // Nothing else may need drawing, and the shapes go with a commit.
        window.queue_draw();
        self.wayland.flush();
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
            let bounds = widget.compute_bounds(window)?;
            let opacity = opacity_of(&widget);
            let width = f64::from(bounds.width()).round() as i32;
            let height = f64::from(bounds.height()).round() as i32;
            if width <= 0 || height <= 0 || opacity <= 0.0 {
                return None;
            }
            let radius = match part.corners {
                Corners::Radius(radius) => radius,
                Corners::Pill => height / 2,
            };
            Some((
                (f64::from(bounds.x()) + offset_x).round() as i32,
                (f64::from(bounds.y()) + offset_y).round() as i32,
                width,
                height,
                radius,
                opacity,
            ))
        })
        .collect()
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
        move |_: &gdk::FrameClock| {
            if let (Some(glass), Some(pane)) = (glass.upgrade(), pane.upgrade()) {
                glass.update(&mut pane.borrow_mut());
            }
        }
    };
    // After the window has laid itself out, before it draws; and after
    // animations have moved it on, as a fade does without laying out.
    let handlers = [
        clock.connect_update(update.clone()),
        clock.connect_layout(update),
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
    pane.sent.clear();
    pane.sent_contrast = None;
    pane.sent_frost = 0;
}

fn set_class(widget: &gtk::Widget, name: &str, set: bool) {
    if set {
        widget.add_css_class(name);
    } else {
        widget.remove_css_class(name);
    }
}
