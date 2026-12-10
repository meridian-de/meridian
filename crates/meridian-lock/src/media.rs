//! What is playing, on the lock screen: the cover, the song, and buttons to
//! go back, play or pause and go on, while there is a player.

use meridian_locale::tr;
use std::{path::PathBuf, rc::Rc};

use meridian_face::look::{DIM, card};
use meridian_media::{Players, Playing};
use meridian_toolkit::{
    Align, Display, Font, KeptPicture, Sender, View, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, column, icon, label, overlay, picture, row, surface::WidgetMaterial,
};

const COVER_SIZE: f32 = 48.0;
const COVER_RADIUS: f32 = 8.0;
const NO_COVER: &str = "audio-x-generic-symbolic";
const ABOUT_WIDTH: f32 = 200.0;
const BUTTON: f32 = 34.0;

/// What the players and the card tell the lock.
#[derive(Debug, Clone)]
pub enum MediaEvent {
    Changed,
    /// A button pressed, for this method of the player's.
    Call(&'static str),
    /// The cover at this address is in the file.
    Found(String, PathBuf),
    /// The cover at this address could be read, or could not.
    Read(String, bool),
}

pub struct Media {
    display: Display,
    tell: Rc<dyn Fn(MediaEvent)>,
    players: Rc<Players>,
    playing: Option<Playing>,
    cover: Cover,
}

#[derive(Default)]
struct Cover {
    url: String,
    file: Option<(PathBuf, KeptPicture)>,
    read: bool,
    finding: Option<meridian_loop::Task>,
}

impl Media {
    /// Follows the players, telling the lock through `sender` as `wrap`
    /// makes messages of it.
    pub fn follow<M: 'static>(
        display: &Display,
        sender: &Sender<M>,
        wrap: fn(MediaEvent) -> M,
    ) -> Self {
        let sender = sender.clone();
        let tell: Rc<dyn Fn(MediaEvent)> = Rc::new(move |told| sender.send(wrap(told)));
        let changed = Rc::clone(&tell);
        Self {
            display: display.clone(),
            players: Players::watch(move || changed(MediaEvent::Changed)),
            tell,
            playing: None,
            cover: Cover::default(),
        }
    }

    pub fn update(&mut self, told: MediaEvent) {
        match told {
            MediaEvent::Changed => {
                self.playing = self.players.shown();
                let (url, player) = self
                    .playing
                    .as_ref()
                    .map(|playing| (playing.art_url.clone(), playing.player.clone()))
                    .unwrap_or_default();
                if url != self.cover.url {
                    self.show_cover(url, player);
                }
            }
            MediaEvent::Call(method) => self.players.call(method),
            MediaEvent::Found(url, path) => {
                if url == self.cover.url {
                    self.read_cover(url, path);
                }
            }
            MediaEvent::Read(url, read) => {
                if url == self.cover.url {
                    self.cover.read = read;
                }
            }
        }
    }

    fn show_cover(&mut self, url: String, player: String) {
        self.cover = Cover::default();
        self.cover.url.clone_from(&url);
        if url.is_empty() {
            return;
        }
        let Some(runtime) = meridian_dirs::runtime_dir() else {
            return;
        };
        let covers = runtime.join("meridian-lock/covers");
        let tell = Rc::clone(&self.tell);
        self.cover.finding = Some(meridian_loop::Task::start(async move {
            if let Some(path) = meridian_media::cover::file(&url, &player, &covers).await {
                tell(MediaEvent::Found(url, path));
            }
        }));
    }

    fn read_cover(&mut self, url: String, path: PathBuf) {
        let tell = Rc::clone(&self.tell);
        let kept = self
            .display
            .read_picture(&path, move |read| tell(MediaEvent::Read(url, read)));
        self.cover.file = Some((path, kept));
    }

    /// The card, while something plays; its buttons tell the lock as
    /// `wrap` makes messages of what they say.
    pub fn card<M: Clone + 'static>(&self, wrap: fn(MediaEvent) -> M) -> Option<View<M>> {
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
                .radius(meridian_toolkit::style::control_radius(BUTTON))
                .flat_control()
                .on_press(wrap(MediaEvent::Call(method)))
                // The typing stays with the password.
                .focusable(false)
                .enabled(can)
                .align(Align::Start, Align::Center)
        };
        let play_pause = if playing.playing {
            ("media-playback-pause-symbolic", tr!("pause"))
        } else {
            ("media-playback-start-symbolic", tr!("play"))
        };
        Some(card(
            row![
                cover.align(Align::Start, Align::Center),
                column(about)
                    .expand_width()
                    .align(Align::Fill, Align::Center),
                button(
                    ("media-skip-backward-symbolic", tr!("previous")),
                    "Previous",
                    playing.can_go_previous,
                ),
                button(play_pause, "PlayPause", playing.can_play_pause),
                button(
                    ("media-skip-forward-symbolic", tr!("next")),
                    "Next",
                    playing.can_go_next,
                ),
            ]
            .spacing(12.0)
            .into(),
        ))
    }
}
