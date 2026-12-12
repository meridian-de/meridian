use std::{rc::Rc, time::Duration};

use meridian_style::Tier;
use meridian_text::Font;

use super::{AudioTrackInfo, QualityInfo, SubtitleTrackInfo, VideoEvent, VideoState};
use crate::{
    MenuItem, Side, View,
    button::{button, icon_button},
    controls::slider,
    i18n::tr,
    menu::menu,
    view::{
        Align, Insets, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
        first_fitting, label, spinner,
    },
};

const SEEK_BAR_MIN_WIDTH: f32 = 120.0;
const SEEK_BAR_NARROW_MIN_WIDTH: f32 = 72.0;
const VOLUME_SLIDER_WIDTH: f32 = 64.0;
const SPEED_PRESETS: &[f32] = &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

#[track_caller]
pub(super) fn controls_view<M: Clone + 'static>(
    state: &VideoState,
    map: impl Fn(VideoEvent) -> M + 'static,
) -> View<M> {
    let map: Rc<dyn Fn(VideoEvent) -> M> = Rc::new(map);
    let wide = build_bar(state, &map, false);
    let narrow = build_bar(state, &map, true);
    let bar = first_fitting([wide, narrow]);
    crate::overlay![bar]
        .part(Tier::Menu)
        .radius(14.0)
        .input_region()
        .into()
}

#[track_caller]
fn build_bar<M: Clone + 'static>(
    state: &VideoState,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
    narrow: bool,
) -> View<M> {
    let play_btn = play_button(state, map);
    let busy = state.buffering.then(|| {
        spinner()
            .accessible_name(tr!("buffering"))
            .align(Align::Center, Align::Center)
            .key("buffering")
    });
    let elapsed = time_label(state.position, "elapsed");
    let seek_bar = seek_slider(state, map, narrow);
    let total = time_label(state.duration, "duration");
    let mute_btn = state.has_audio.then(|| mute_button(state, map));
    let vol_slider = (state.has_audio && !narrow).then(|| volume_slider(state, map));
    let speed_btn = speed_popover(state.rate, map);
    let audio_btn = (state.audio_tracks.len() > 1)
        .then(|| audio_track_popover(&state.audio_tracks, state.active_audio_track, map));
    let sub_btn = (!state.subtitle_tracks.is_empty())
        .then(|| subtitle_popover(&state.subtitle_tracks, state.active_subtitle_track, map));
    let quality_btn = (state.qualities.len() > 1)
        .then(|| quality_popover(&state.qualities, state.active_quality, map));

    crate::row![
        play_btn,
        ..busy,
        elapsed,
        seek_bar,
        total,
        ..mute_btn,
        ..vol_slider,
        speed_btn,
        ..audio_btn,
        ..sub_btn,
        ..quality_btn,
    ]
    .spacing(if narrow { 6.0 } else { 8.0 })
    .align(Align::Fill, Align::Center)
    .margin(Insets::xy(12.0, 6.0))
    .into()
}

#[track_caller]
fn play_button<M: Clone + 'static>(
    state: &VideoState,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
) -> View<M> {
    let (icon, name) = if state.playing {
        ("media-playback-pause-symbolic", tr!("pause"))
    } else if state.ended {
        ("view-refresh-symbolic", tr!("replay"))
    } else {
        ("media-playback-start-symbolic", tr!("play"))
    };
    icon_button(icon, name)
        .flat()
        .on_glass()
        .on_press(map(VideoEvent::TogglePlay))
        .key("play")
        .into()
}

#[track_caller]
fn time_label<M>(duration: Duration, key: &'static str) -> View<M> {
    label(format_time(duration))
        .font(Font::SMALL.tabular())
        .align(Align::Center, Align::Center)
        .key(key)
        .into()
}

#[track_caller]
fn seek_slider<M: Clone + 'static>(
    state: &VideoState,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
    narrow: bool,
) -> View<M> {
    let total_ms = state.duration.as_millis() as f32;
    let fraction = if total_ms > 0.0 {
        (state.position.as_millis() as f32 / total_ms).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let seek_map = Rc::clone(map);
    let seek_duration = state.duration;
    let min_w = if narrow {
        SEEK_BAR_NARROW_MIN_WIDTH
    } else {
        SEEK_BAR_MIN_WIDTH
    };
    slider(fraction, move |share, held| {
        let target = Duration::from_secs_f64(seek_duration.as_secs_f64() * f64::from(share));
        if held {
            seek_map(VideoEvent::Scrub(target))
        } else {
            seek_map(VideoEvent::Seek(target))
        }
    })
    .accessible_name(tr!("seek"))
    .min_width(min_w)
    .expand_width()
}

#[track_caller]
fn mute_button<M: Clone + 'static>(
    state: &VideoState,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
) -> View<M> {
    let icon_name = if state.muted || state.volume <= 0.001 {
        "audio-volume-muted-symbolic"
    } else if state.volume < 0.34 {
        "audio-volume-low-symbolic"
    } else if state.volume < 0.67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    let label_text = if state.muted {
        tr!("unmute")
    } else {
        tr!("mute")
    };
    icon_button(icon_name, label_text)
        .flat()
        .on_glass()
        .on_press(map(VideoEvent::ToggleMute))
        .key("mute")
        .into()
}

#[track_caller]
fn volume_slider<M: Clone + 'static>(
    state: &VideoState,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
) -> View<M> {
    let level = if state.muted {
        0.0
    } else {
        state.volume.clamp(0.0, 1.0)
    };
    let vol_map = Rc::clone(map);
    slider(level, move |share, _| vol_map(VideoEvent::SetVolume(share)))
        .accessible_name(tr!("volume"))
        .min_width(VOLUME_SLIDER_WIDTH)
        .clamp(VOLUME_SLIDER_WIDTH, VOLUME_SLIDER_WIDTH)
        .key("volume")
}

#[track_caller]
fn speed_popover<M: Clone + 'static>(rate: f32, map: &Rc<dyn Fn(VideoEvent) -> M>) -> View<M> {
    let speed_map = Rc::clone(map);
    button(format_rate(rate))
        .flat()
        .small()
        .on_glass()
        .accessible_name(tr!("playback-speed"))
        .tooltip(tr!("playback-speed"))
        .popover_on_press_lazy(
            Side::Top,
            move || {
                let items: Vec<MenuItem<M>> = SPEED_PRESETS
                    .iter()
                    .map(|&preset| {
                        MenuItem::new(format_rate(preset), speed_map(VideoEvent::SetRate(preset)))
                            .checked((rate - preset).abs() < 0.01)
                    })
                    .collect();
                menu([items])
            },
            None,
        )
        .key("speed")
        .into()
}

#[track_caller]
fn audio_track_popover<M: Clone + 'static>(
    tracks: &[AudioTrackInfo],
    active: Option<usize>,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
) -> View<M> {
    let tracks = tracks.to_vec();
    let track_map = Rc::clone(map);
    icon_button("audio-x-generic-symbolic", tr!("audio-track"))
        .flat()
        .on_glass()
        .popover_on_press_lazy(
            Side::Top,
            move || {
                let items: Vec<MenuItem<M>> = tracks
                    .iter()
                    .map(|track| {
                        MenuItem::new(
                            track.label.clone(),
                            track_map(VideoEvent::SelectAudioTrack(track.index)),
                        )
                        .checked(active == Some(track.index))
                    })
                    .collect();
                menu([items])
            },
            None,
        )
        .key("audio-tracks")
        .into()
}

#[track_caller]
fn subtitle_popover<M: Clone + 'static>(
    tracks: &[SubtitleTrackInfo],
    active: Option<usize>,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
) -> View<M> {
    let tracks = tracks.to_vec();
    let sub_map = Rc::clone(map);
    icon_button("insert-text-symbolic", tr!("subtitles"))
        .flat()
        .on_glass()
        .popover_on_press_lazy(
            Side::Top,
            move || {
                let mut items = Vec::with_capacity(tracks.len() + 1);
                items.push(
                    MenuItem::new(
                        tr!("subtitles-off"),
                        sub_map(VideoEvent::SelectSubtitleTrack(None)),
                    )
                    .checked(active.is_none()),
                );
                for track in &tracks {
                    items.push(
                        MenuItem::new(
                            track.label.clone(),
                            sub_map(VideoEvent::SelectSubtitleTrack(Some(track.index))),
                        )
                        .checked(active == Some(track.index)),
                    );
                }
                menu([items])
            },
            None,
        )
        .key("subtitle-tracks")
        .into()
}

#[track_caller]
fn quality_popover<M: Clone + 'static>(
    qualities: &[QualityInfo],
    active: Option<usize>,
    map: &Rc<dyn Fn(VideoEvent) -> M>,
) -> View<M> {
    let qualities = qualities.to_vec();
    let quality_map = Rc::clone(map);
    icon_button("emblem-system-symbolic", tr!("quality"))
        .flat()
        .on_glass()
        .popover_on_press_lazy(
            Side::Top,
            move || {
                let items: Vec<MenuItem<M>> = qualities
                    .iter()
                    .map(|opt| {
                        MenuItem::new(
                            opt.label.clone(),
                            quality_map(VideoEvent::SelectQuality(opt.index)),
                        )
                        .checked(active == Some(opt.index))
                    })
                    .collect();
                menu([items])
            },
            None,
        )
        .key("quality")
        .into()
}

pub(super) fn format_rate(rate: f32) -> String {
    let rounded = (rate * 100.0).round() as i32;
    if rounded % 100 == 0 {
        format!("{}x", rounded / 100)
    } else if rounded % 10 == 0 {
        format!("{rate:.1}x")
    } else {
        format!("{rate:.2}x")
    }
}

pub(super) fn format_time(duration: Duration) -> String {
    let total_secs = duration.as_secs();
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use meridian_canvas::Transform;
    use meridian_style::{Choices, Style};

    use super::*;
    use crate::{Widget, access::Role, empty, input::Fingers, lightbox};

    fn base_state(has_audio: bool) -> VideoState {
        VideoState {
            playing: false,
            ended: false,
            buffering: false,
            buffered: Duration::ZERO,
            muted: false,
            volume: 1.0,
            rate: 1.0,
            has_audio,
            position: Duration::ZERO,
            duration: Duration::from_secs(4),
            coded_size: (640, 360),
            transform: Transform::Normal,
            audio_tracks: Vec::new(),
            active_audio_track: None,
            subtitle_tracks: Vec::new(),
            active_subtitle_track: None,
            subtitle_lines: Vec::new(),
            qualities: Vec::new(),
            active_quality: None,
            error: None,
        }
    }

    fn keyed_node<M>(
        node: &crate::tree::Node<M>,
        key: crate::view::Key,
    ) -> Option<&crate::tree::Node<M>> {
        if node.key == Some(key) {
            return Some(node);
        }
        node.children
            .iter()
            .filter(|child| node.shown.shows(child))
            .find_map(|child| keyed_node(child, key))
    }

    fn bounds_of<M>(root: &crate::tree::Node<M>, name: &'static str) -> (f32, f32, f32, f32) {
        let id = keyed_node(root, crate::view::Key::of(name))
            .and_then(crate::input::id_of)
            .expect("keyed node");
        let (node, frame) =
            crate::input::find(root, id, crate::input::Frame::SURFACE).expect("framed node");
        (frame.x, frame.y, node.place.width, node.place.height)
    }

    fn click_node<M: Clone>(
        fingers: &mut Fingers,
        root: &mut crate::tree::Node<M>,
        (x, y): (f32, f32),
    ) -> Vec<M> {
        let now = Instant::now();
        let mut told = Vec::new();
        for input in [
            crate::seat::Input::Down {
                by: crate::Finger::Pointer,
                x,
                y,
                keys: crate::view::Modifiers::default(),
            },
            crate::seat::Input::Up {
                by: crate::Finger::Pointer,
            },
        ] {
            fingers.take(root, &input, now, now, &mut told, &mut Vec::new());
        }
        told
    }

    #[test]
    fn format_time_and_rate_strings() {
        assert_eq!(format_time(Duration::from_secs(0)), "0:00");
        assert_eq!(format_time(Duration::from_secs(65)), "1:05");
        assert_eq!(format_time(Duration::from_secs(3661)), "1:01:01");
        assert_eq!(format_rate(0.5), "0.5x");
        assert_eq!(format_rate(0.75), "0.75x");
        assert_eq!(format_rate(1.0), "1x");
        assert_eq!(format_rate(1.5), "1.5x");
        assert_eq!(format_rate(2.0), "2x");
    }

    #[test]
    fn video_controls_pad_trailing_control_and_absorb_presses_in_lightbox() {
        #[derive(Debug, Clone, PartialEq)]
        enum Msg {
            Close,
            Video(VideoEvent),
        }

        let style = Style::new(Choices::default());
        for has_audio in [false, true] {
            let state = base_state(has_audio);
            let controls = controls_view(&state, Msg::Video)
                .clamp(440.0, 440.0)
                .align(Align::Fill, Align::End)
                .margin(Insets::xy(16.0, 16.0))
                .key("controls");
            let view: View<Msg> = lightbox(
                empty()
                    .min_size(120.0, 80.0)
                    .align(Align::Center, Align::Center),
                Msg::Close,
            )
            .bottom(controls)
            .into();
            let mut root = crate::draw::drawn(view.styled_in(&style), 600.0, 400.0);

            let (pill_x, _, pill_w, _) = bounds_of(&root, "controls");
            let (play_x, play_y, play_w, play_h) = bounds_of(&root, "play");
            let (end_x, end_y, end_w, end_h) = bounds_of(&root, "speed");
            let left_inset = play_x - pill_x;
            let right_inset = (pill_x + pill_w) - (end_x + end_w);
            assert!(
                left_inset >= 11.5 && (left_inset - right_inset).abs() < 0.5,
                "has_audio={has_audio}: expected symmetric controls pill padding >= 12px, got left={left_inset} right={right_inset}"
            );

            let mut fingers = Fingers::default();
            let (dur_x, dur_y, dur_w, dur_h) = bounds_of(&root, "duration");
            assert_eq!(
                click_node(
                    &mut fingers,
                    &mut root,
                    (dur_x + dur_w / 2.0, dur_y + dur_h / 2.0)
                ),
                []
            );
            assert_eq!(
                click_node(&mut fingers, &mut root, (pill_x + 4.0, end_y + end_h / 2.0)),
                []
            );
            assert_eq!(
                click_node(
                    &mut fingers,
                    &mut root,
                    (play_x + play_w / 2.0, play_y + play_h / 2.0)
                ),
                [Msg::Video(VideoEvent::TogglePlay)]
            );
            assert_eq!(
                click_node(&mut fingers, &mut root, (20.0, dur_y + dur_h / 2.0)),
                [Msg::Close]
            );
        }
    }

    #[test]
    fn video_controls_seek_bar_has_usable_min_width_without_360px_overflow() {
        fn find_slider<M>(node: &crate::tree::Node<M>, left: f32) -> Option<(f32, f32)> {
            let x = left + node.place.x;
            if node
                .handlers
                .get()
                .and_then(|h| h.access.as_deref())
                .and_then(|a| a.role)
                == Some(Role::Slider)
            {
                return Some((x, node.place.width));
            }
            node.children
                .iter()
                .filter(|child| node.shown.shows(child))
                .find_map(|child| find_slider(child, x))
        }

        let style = Style::new(Choices::default());
        let mut state = base_state(true);
        state.position = Duration::from_secs(65);
        state.duration = Duration::from_secs(5025);

        let natural_root = crate::draw::drawn(
            controls_view(&state, |ev| ev)
                .align(Align::Center, Align::End)
                .styled_in(&style),
            800.0,
            400.0,
        );
        let (_, seek_w) = find_slider(&natural_root, 0.0).expect("seek slider");
        assert!(
            seek_w >= 100.0,
            "seek_bar must keep a usable minimum width in natural-width containers, got {seek_w}"
        );

        let narrow_root = crate::draw::drawn(
            controls_view(&state, |ev| ev)
                .align(Align::Fill, Align::End)
                .key("controls")
                .styled_in(&style),
            360.0,
            400.0,
        );
        let (speed_x, _, speed_w, _) = bounds_of(&narrow_root, "speed");
        assert!(
            speed_x + speed_w <= 360.5,
            "video controls must not overflow 360 px width: speed right edge = {}",
            speed_x + speed_w
        );
    }

    #[test]
    fn optional_popovers_hide_when_single_or_empty_and_appear_when_populated() {
        let style = Style::new(Choices::default());
        let empty_state = base_state(true);
        let root = crate::draw::drawn(
            controls_view(&empty_state, |ev| ev).styled_in(&style),
            800.0,
            400.0,
        );
        assert!(keyed_node(&root, crate::view::Key::of("audio-tracks")).is_none());
        assert!(keyed_node(&root, crate::view::Key::of("subtitle-tracks")).is_none());
        assert!(keyed_node(&root, crate::view::Key::of("quality")).is_none());
        assert!(keyed_node(&root, crate::view::Key::of("buffering")).is_none());
        assert!(keyed_node(&root, crate::view::Key::of("volume")).is_some());

        let mut rich = base_state(true);
        rich.buffering = true;
        rich.audio_tracks = vec![
            AudioTrackInfo {
                index: 0,
                label: "English".to_owned(),
                language: Some("en".to_owned()),
                codec: "AAC".to_owned(),
                channels: 2,
            },
            AudioTrackInfo {
                index: 1,
                label: "Spanish".to_owned(),
                language: Some("es".to_owned()),
                codec: "AAC".to_owned(),
                channels: 2,
            },
        ];
        rich.subtitle_tracks = vec![SubtitleTrackInfo {
            index: 0,
            label: "English".to_owned(),
            language: Some("en".to_owned()),
        }];
        rich.qualities = vec![
            QualityInfo {
                index: 0,
                label: "720p".to_owned(),
                resolution: Some((1280, 720)),
                bandwidth: Some(2_500_000),
            },
            QualityInfo {
                index: 1,
                label: "1080p".to_owned(),
                resolution: Some((1920, 1080)),
                bandwidth: Some(5_000_000),
            },
        ];
        let rich_root = crate::draw::drawn(
            controls_view(&rich, |ev| ev).styled_in(&style),
            800.0,
            400.0,
        );
        assert!(keyed_node(&rich_root, crate::view::Key::of("audio-tracks")).is_some());
        assert!(keyed_node(&rich_root, crate::view::Key::of("subtitle-tracks")).is_some());
        assert!(keyed_node(&rich_root, crate::view::Key::of("quality")).is_some());
        assert!(keyed_node(&rich_root, crate::view::Key::of("buffering")).is_some());
    }
}
