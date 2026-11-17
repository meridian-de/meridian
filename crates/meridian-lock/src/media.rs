//! What is playing, on the lock screen: the cover, the song, and buttons to
//! go back, play or pause and go on, while there is a player.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use meridian_face::look::{DIM, card};
use meridian_i18n::gettext;
use meridian_media::{Players, Playing};
use meridian_toolkit::{
    Align, Display, Font, KeptPicture, Sender, View, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, WidgetMaterial, column, icon, label, overlay, picture, row,
};

const COVER_SIZE: f32 = 48.0;
const COVER_RADIUS: f32 = 8.0;
const NO_COVER: &str = "audio-x-generic-symbolic";
const ABOUT_WIDTH: f32 = 200.0;
const BUTTON: f32 = 34.0;
/// The most a cover fetched holds, and how long a fetch waits for more of
/// it before it gives up.
const LARGEST: u64 = 4 << 20;
const STALLED: Duration = Duration::from_secs(15);

/// What the players and the card tell the lock.
#[derive(Debug, Clone)]
pub enum Told {
    Changed,
    /// A button pressed, for this method of the player's.
    Call(&'static str),
    /// The cover at this address is in the file, fetched from afar.
    Fetched(String, PathBuf),
    /// The cover at this address could be read, or could not.
    Read(String, bool),
}

pub struct Media {
    display: Display,
    tell: Rc<dyn Fn(Told)>,
    players: Rc<Players>,
    playing: Option<Playing>,
    cover: Cover,
}

#[derive(Default)]
struct Cover {
    url: String,
    file: Option<(PathBuf, KeptPicture)>,
    read: bool,
    fetching: Option<glib::JoinHandle<()>>,
    fetched: Option<PathBuf>,
}

impl Media {
    /// Follows the players, telling the lock through `sender` as `wrap`
    /// makes messages of it.
    pub fn follow<M: 'static>(display: &Display, sender: &Sender<M>, wrap: fn(Told) -> M) -> Self {
        let sender = sender.clone();
        let tell: Rc<dyn Fn(Told)> = Rc::new(move |told| sender.send(wrap(told)));
        let changed = Rc::clone(&tell);
        Self {
            display: display.clone(),
            players: Players::watch(move || changed(Told::Changed)),
            tell,
            playing: None,
            cover: Cover::default(),
        }
    }

    pub fn update(&mut self, told: Told) {
        match told {
            Told::Changed => {
                self.playing = self.players.shown();
                let url = self
                    .playing
                    .as_ref()
                    .map(|playing| playing.art_url.clone())
                    .unwrap_or_default();
                if url != self.cover.url {
                    self.show_cover(url);
                }
            }
            Told::Call(method) => self.players.call(method),
            Told::Fetched(url, path) => {
                if url == self.cover.url {
                    self.cover.fetched = Some(path.clone());
                    self.read_cover(url, path);
                } else {
                    remove(&path);
                }
            }
            Told::Read(url, read) => {
                if url == self.cover.url {
                    self.cover.read = read;
                }
            }
        }
    }

    fn show_cover(&mut self, url: String) {
        self.cover = Cover::default();
        self.cover.url.clone_from(&url);
        if url.is_empty() {
            return;
        }
        if let Some(path) = meridian_desktop::exec::path_of_uri(&url) {
            self.read_cover(url, path);
            return;
        }
        let scheme = url
            .split_once(':')
            .map(|(scheme, _)| scheme.to_ascii_lowercase());
        if !matches!(scheme.as_deref(), Some("http" | "https")) {
            tracing::debug!("no cover from {url}: not a file or a web address");
            return;
        }
        let tell = Rc::clone(&self.tell);
        self.cover.fetching = Some(glib::spawn_future_local(async move {
            let fetching = url.clone();
            let fetched =
                gio::spawn_blocking(move || meridian_network::fetch(&fetching, LARGEST, STALLED))
                    .await;
            let bytes = match fetched {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(error)) => {
                    tracing::debug!("no cover from {url}: {error}");
                    return;
                }
                Err(_) => return,
            };
            match keep(&bytes) {
                Ok(path) => tell(Told::Fetched(url, path)),
                Err(error) => tracing::warn!("cannot keep the cover from {url}: {error}"),
            }
        }));
    }

    fn read_cover(&mut self, url: String, path: PathBuf) {
        let tell = Rc::clone(&self.tell);
        let kept = self
            .display
            .read_picture(&path, move |read| tell(Told::Read(url, read)));
        self.cover.file = Some((path, kept));
    }

    /// The card, while something plays; its buttons tell the lock as
    /// `wrap` makes messages of what they say.
    pub fn card<M: Clone + 'static>(&self, wrap: fn(Told) -> M) -> Option<View<M>> {
        let playing = self.playing.as_ref()?;
        let cover = match &self.cover.file {
            Some((path, _)) if self.cover.read => picture(path)
                .min_size(COVER_SIZE, COVER_SIZE)
                .radius(COVER_RADIUS)
                .clip(),
            _ => icon(NO_COVER, COVER_SIZE).into(),
        };
        let mut about = vec![
            label(&playing.title)
                .font(Font::HEADING)
                .ellipsize()
                .max_text_width(ABOUT_WIDTH)
                .align(Align::Start, Align::Center),
        ];
        if !playing.artist.is_empty() {
            about.push(
                label(&playing.artist)
                    .ellipsize()
                    .max_text_width(ABOUT_WIDTH)
                    .opacity(DIM)
                    .align(Align::Start, Align::Center),
            );
        }
        let button = |(name, said): (&str, String), method: &'static str, can: bool| {
            overlay![icon(name, 16.0).align(Align::Center, Align::Center)]
                .min_size(BUTTON, BUTTON)
                .accessible_name(said)
                .radius(BUTTON / 2.0)
                .flat_control()
                .on_press(wrap(Told::Call(method)))
                // The typing stays with the password.
                .focusable(false)
                .enabled(can)
                .align(Align::Start, Align::Center)
        };
        let play_pause = if playing.playing {
            ("media-playback-pause-symbolic", gettext("Pause"))
        } else {
            ("media-playback-start-symbolic", gettext("Play"))
        };
        Some(card(
            row![
                cover.align(Align::Start, Align::Center),
                column(about)
                    .expand_width()
                    .align(Align::Fill, Align::Center),
                button(
                    ("media-skip-backward-symbolic", gettext("Previous")),
                    "Previous",
                    playing.can_go_previous,
                ),
                button(play_pause, "PlayPause", playing.can_play_pause),
                button(
                    ("media-skip-forward-symbolic", gettext("Next")),
                    "Next",
                    playing.can_go_next,
                ),
            ]
            .spacing(12.0)
            .into(),
        ))
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        if let Some(fetching) = self.fetching.take() {
            fetching.abort();
        }
        if let Some(path) = self.fetched.take() {
            remove(&path);
        }
    }
}

fn keep(bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::{io::Write, os::unix::fs::DirBuilderExt};
    let directory = glib::user_runtime_dir().join("meridian-lock");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let mut file = tempfile::Builder::new()
        .prefix("cover-")
        .tempfile_in(&directory)?;
    file.write_all(bytes)?;
    let (_, path) = file.keep().map_err(|error| error.error)?;
    Ok(path)
}

fn remove(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        tracing::debug!("cannot remove {}: {error}", path.display());
    }
}
