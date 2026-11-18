//! An app's preferences, kept as the desktop keeps its own: each group of
//! them a TOML file in the app's config folder, holding only what differs
//! from the defaults the app's code gives. A group is a struct deriving
//! serde's traits and `Keys`, its keys its fields in kebab case, each
//! described by its doc comment and limited by `#[key(...)]`:
//!
//! ```ignore
//! #[derive(Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
//! #[serde(default, rename_all = "kebab-case")]
//! struct Reading {
//!     /// How large the text is, in points.
//!     #[key(range = 8..=72)]
//!     font_size: u32,
//! }
//!
//! impl Group for Reading {
//!     const NAME: &'static str = "reading";
//! }
//! ```
//!
//! A write changes only the keys that changed, keeps a person's comments,
//! and replaces the file in one step, so a crash leaves the old file or the
//! new; a file that cannot be read leaves its group on the defaults.

use meridian_config::Store;

pub use meridian_config::{Choices, Described, Group, Key, Keys, Limit, Shape};

use crate::{sender::Sender, subscription::Subscription};

/// The preferences of one app, by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    store: Store,
}

impl Settings {
    /// The preferences of the app `id`, in `$XDG_CONFIG_HOME/ID`, the
    /// version before each write in `$XDG_STATE_HOME/ID/settings`.
    pub fn of(id: &str) -> Self {
        Self {
            store: Store::app(id),
        }
    }

    /// The desktop's own settings, for an app that shows what they set,
    /// as the clock's format, and follows them.
    pub fn desktop() -> Self {
        Self {
            store: Store::desktop(),
        }
    }

    /// Preferences kept under `folder`, as a test keeps them.
    pub fn in_folder(folder: &std::path::Path) -> Self {
        Self {
            store: Store::at(folder),
        }
    }

    /// Group `G` as its file has it, saying in the log what in the file was
    /// left out.
    pub fn get<G: Group>(&self) -> G {
        self.store.get()
    }

    /// Changes group `G` as `change` does, saying in the log when it cannot
    /// be written.
    pub fn change<G: Group>(&self, change: impl FnOnce(&mut G)) {
        if let Err(error) = self.store.update(change) {
            tracing::warn!("{} was not changed: {error}", G::NAME);
        }
    }

    /// Tells group `G` each time its file is written with other values, by
    /// the app or anything else: a person editing it, the app's other
    /// windows, a script.
    pub fn followed<G: Group>(&self) -> Subscription<G> {
        Subscription::new(self.clone(), follow::<G>)
    }
}

fn follow<G: Group>(settings: Settings, sender: Sender<G>) -> Option<meridian_loop::Source> {
    let Settings { store } = settings;
    let mut was = store.get::<G>();
    let following = store.clone();
    meridian_loop::follow_every(&following, move |written| {
        if !written.includes(G::NAME) {
            return;
        }
        let now = store.get::<G>();
        if now != was {
            was = now.clone();
            sender.send(now);
        }
    })
}
