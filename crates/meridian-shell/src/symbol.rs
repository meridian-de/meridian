//! The shell's symbols that change while they show: one put in another's
//! place fades in as the other fades out, and one whose thing is on its way
//! pulses until it is there.

use std::cell::OnceCell;

use gtk::{glib, prelude::*, subclass::prelude::*};

use crate::motion::{self, Spring, Sprung};

pub fn load_style() {
    motion::add_timed_style(include_str!("symbol.css"));
}

mod imp {
    use super::{OnceCell, Sprung, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Symbol {
        /// Its two pictures, one over the other.
        pub pictures: OnceCell<[gtk::Image; 2]>,
        /// How much the second shows, the first showing the rest.
        pub second: OnceCell<Sprung>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Symbol {
        const NAME: &'static str = "MeridianSymbol";
        type Type = super::Symbol;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Symbol {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Symbol {}
}

glib::wrapper! {
    /// A symbol: two pictures, one of them shown, the other fading in over
    /// it when it is put in its place.
    pub struct Symbol(ObjectSubclass<imp::Symbol>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Symbol {
    fn pictures(&self) -> &[gtk::Image; 2] {
        self.imp().pictures.get().expect("made with its pictures")
    }

    fn second(&self) -> &Sprung {
        self.imp().second.get().expect("made with its fade")
    }

    fn shown(&self) -> &gtk::Image {
        &self.pictures()[usize::from(self.second().target() > 0.5)]
    }
}

/// A symbol, showing `name` if any.
pub fn new(name: Option<&str>) -> Symbol {
    let symbol: Symbol = glib::Object::new();
    let pictures = [gtk::Image::new(), gtk::Image::new()];
    pictures[0].set_icon_name(name);
    pictures[1].set_opacity(0.0);
    for picture in &pictures {
        picture.set_parent(&symbol);
    }
    let faded = pictures.clone();
    let second = Sprung::new(&symbol, 0.0, move |second| {
        let second = second.clamp(0.0, 1.0);
        faded[0].set_opacity(1.0 - second);
        faded[1].set_opacity(second);
    });
    let _ = symbol.imp().pictures.set(pictures);
    let _ = symbol.imp().second.set(second);
    symbol
}

/// Shows `name` on `symbol`, fading it in over what it showed.
pub fn replace(symbol: &Symbol, name: &str) {
    if symbol.shown().icon_name().as_deref() == Some(name) {
        return;
    }
    let to_second = symbol.second().target() < 0.5;
    symbol.pictures()[usize::from(to_second)].set_icon_name(Some(name));
    symbol
        .second()
        .to(if to_second { 1.0 } else { 0.0 }, Spring::QUICK, || ());
}

/// As `replace`, for the symbol `button` shows.
pub fn replace_on(button: &gtk::Button, name: &str) {
    let symbol = button.child().and_downcast::<Symbol>().unwrap_or_else(|| {
        let symbol = new(button.icon_name().as_deref());
        button.set_child(Some(&symbol));
        // What a button with a symbol alone has, and loses with a
        // child given to it.
        button.add_css_class("image-button");
        symbol
    });
    replace(&symbol, name);
}

/// Has `symbol` pulse while what it stands for is `waiting`.
pub fn pulse(symbol: &impl IsA<gtk::Widget>, waiting: bool) {
    if waiting {
        symbol.add_css_class("symbol-waiting");
    } else {
        symbol.remove_css_class("symbol-waiting");
    }
}
