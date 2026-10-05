//! The shell's symbols that change while they show: one put in another's
//! place fades in as the other fades out, and one whose thing is on its way
//! pulses until it is there. A symbol the icon theme lacks, or draws in a
//! way GTK cannot, is Adwaita's.

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
};

use gtk::{gdk, gio, glib, prelude::*, subclass::prelude::*};

use crate::motion::{self, Spring, Sprung};

pub fn load_style() {
    motion::add_timed_style(include_str!("symbol.css"));
}

mod imp {
    use super::{OnceCell, RefCell, Sprung, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Symbol {
        /// Its two pictures, one over the other, and the names they show.
        pub pictures: OnceCell<[gtk::Image; 2]>,
        pub names: RefCell<[Option<String>; 2]>,
        /// How much the second shows, the first showing the rest.
        pub second: OnceCell<Sprung>,
        /// Following the icon theme, for the pictures to be found again.
        pub theme_changed: RefCell<Option<(gtk::IconTheme, glib::SignalHandlerId)>>,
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
            if let Some((theme, changed)) = self.theme_changed.take() {
                theme.disconnect(changed);
            }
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

    fn shown(&self) -> usize {
        usize::from(self.second().target() > 0.5)
    }

    fn put(&self, which: usize, name: Option<&str>) {
        self.imp().names.borrow_mut()[which] = name.map(str::to_owned);
        self.draw(which);
    }

    fn draw(&self, which: usize) {
        let picture = &self.pictures()[which];
        match &self.imp().names.borrow()[which] {
            Some(name) => picture.set_from_gicon(&drawable(name)),
            None => picture.clear(),
        }
    }
}

fn drawable(name: &str) -> gio::Icon {
    let themed = || gio::ThemedIcon::new(name).upcast();
    let Some(display) = gdk::Display::default() else {
        return themed();
    };
    let theme = gtk::IconTheme::for_display(&display);
    if let Some(found) = file_of(&theme, name)
        && draws(&found)
    {
        return themed();
    }
    thread_local! {
        static ADWAITA: OnceCell<gtk::IconTheme> = const { OnceCell::new() };
    }
    let adwaita = ADWAITA.with(|adwaita| {
        adwaita
            .get_or_init(|| {
                let adwaita = gtk::IconTheme::new();
                adwaita.set_search_path(
                    &theme
                        .search_path()
                        .iter()
                        .map(PathBuf::as_path)
                        .collect::<Vec<&Path>>(),
                );
                adwaita.set_resource_path(
                    &theme
                        .resource_path()
                        .iter()
                        .map(glib::GString::as_str)
                        .collect::<Vec<&str>>(),
                );
                adwaita.set_theme_name(Some("Adwaita"));
                adwaita
            })
            .clone()
    });
    file_of(&adwaita, name).map_or_else(themed, |file| {
        gio::FileIcon::new(&gio::File::for_path(file)).upcast()
    })
}

fn file_of(theme: &gtk::IconTheme, name: &str) -> Option<PathBuf> {
    if !theme.has_icon(name) {
        return None;
    }
    theme
        .lookup_icon(
            name,
            &[],
            16,
            1,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        )
        .file()?
        .path()
}

fn draws(file: &Path) -> bool {
    thread_local! {
        static SEEN: RefCell<HashMap<PathBuf, bool>> = RefCell::default();
    }
    SEEN.with(|seen| {
        *seen.borrow_mut().entry(file.to_owned()).or_insert_with(|| {
            file.extension().is_none_or(|extension| extension != "svg")
                || std::fs::read_to_string(file)
                    .is_ok_and(|drawing| !drawing.contains("transform="))
        })
    })
}

/// A symbol, showing `name` if any.
pub fn new(name: Option<&str>) -> Symbol {
    let symbol: Symbol = glib::Object::new();
    let pictures = [gtk::Image::new(), gtk::Image::new()];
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
    symbol.put(0, name);
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        let weak = symbol.downgrade();
        let changed = theme.connect_changed(move |_| {
            if let Some(symbol) = weak.upgrade() {
                symbol.draw(0);
                symbol.draw(1);
            }
        });
        symbol.imp().theme_changed.replace(Some((theme, changed)));
    }
    symbol
}

/// Shows `name` on `symbol`, fading it in over what it showed.
pub fn replace(symbol: &Symbol, name: &str) {
    if symbol.imp().names.borrow()[symbol.shown()].as_deref() == Some(name) {
        return;
    }
    let to_second = symbol.second().target() < 0.5;
    symbol.put(usize::from(to_second), Some(name));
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
