//! Updates that wait before they are shown: games presenting in FIFO mode
//! have each frame shown, one a refresh, and players timing their frames
//! have them shown no sooner than asked. Windows out of sight are let to
//! draw about once a second, as is everything while the session's terminal
//! is switched away.

use crate::support;
use std::time::{Duration, Instant};

use meridian::{
    control::{Fake, Request, Switch, WorkspaceTarget},
    settings::WorkspaceCount,
};
use support::{
    Heard, Session, Solid, pacing,
    solid::{Layered, Running},
    wait_until,
};
use wayland_client::{backend::protocol::ProtocolError, protocol::wl_surface::WlSurface};

fn surface(client: &Running) -> WlSurface {
    match client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    {
        Heard::Opened { surface, .. } => surface,
        _ => unreachable!(),
    }
}

#[test]
fn updates_in_fifo_are_each_shown_a_refresh_apart() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    session.settle();
    let started = Instant::now();
    let shown = pacing::fifo_commits(&surface(&client), 6);
    assert_eq!((shown.presented, shown.discarded), (6, 0), "{shown:?}");
    let took = shown.last.expect("shown") - started;
    assert!(
        took >= Duration::from_millis(60),
        "all shown within {took:?}"
    );
}

#[test]
fn an_update_timed_for_later_is_shown_no_sooner() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let started = Instant::now();
    let shown = pacing::timed_commit(&surface(&client), Duration::from_millis(300));
    assert_eq!(shown.presented, 1, "{shown:?}");
    let took = shown.last.expect("shown") - started;
    assert!(took >= Duration::from_millis(280), "shown after {took:?}");
}

#[test]
fn a_timed_update_is_shown_at_the_first_refresh_from_its_time() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let after: Vec<Duration> = (0..24)
        .map(|step| Duration::from_millis(40) + Duration::from_micros(700) * step)
        .collect();
    let (shown, due) = pacing::timed_commits(&surface(&client), &after);
    assert_eq!(shown.presented, after.len(), "{shown:?}");
    for (&due, &(at, refresh)) in due.iter().zip(&shown.times) {
        assert!(
            at >= due,
            "shown {:?} before its time",
            due.saturating_sub(at)
        );
        assert!(
            at < due + refresh + Duration::from_millis(2),
            "shown {:?} after its time, a refresh being {refresh:?}",
            at.saturating_sub(due)
        );
    }
}

#[test]
fn an_update_waits_for_the_one_before_it_held_back() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("player", 0x3060C0).with_input());
    session.settle();
    let started = Instant::now();
    let shown = pacing::timed_then_untimed(&surface(&client), Duration::from_millis(300));
    assert_eq!(shown.presented + shown.discarded, 2, "{shown:?}");
    let took = shown.last.expect("shown") - started;
    assert!(took >= Duration::from_millis(280), "shown after {took:?}");
}

#[test]
fn an_update_superseded_before_it_is_shown_is_told_discarded() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("player", 0x3060C0).with_input());
    session.settle();
    let shown = pacing::superseded_commit(&surface(&client));
    assert_eq!((shown.presented, shown.discarded), (0, 1), "{shown:?}");
}

#[track_caller]
#[test]
fn an_update_shown_where_nothing_refreshes_is_told_at_no_rate() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let shown = pacing::commit_asking_rate(&surface(&client));
    assert_eq!(shown.presented, 1, "{shown:?}");
    let rates = pacing::Kind::FixedRate | pacing::Kind::VariableRate;
    assert!(!shown.kinds[0].intersects(rates), "{shown:?}");
}

fn assert_ended(error: Option<ProtocolError>, interface: &str, code: u32) {
    let error = error.expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        (interface, code)
    );
}

#[test]
fn a_surface_has_one_fifo_object_and_one_commit_timer_at_a_time() {
    let session = Session::start();
    let (fifo, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    assert_ended(pacing::two_fifos(&surface(&fifo)), "wp_fifo_manager_v1", 0);
    let (timed, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    assert_ended(
        pacing::two_timers(&surface(&timed)),
        "wp_commit_timing_manager_v1",
        0,
    );
}

#[test]
fn a_timestamp_must_be_valid_and_one_for_each_update() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    assert_ended(
        pacing::timestamps(&surface(&client), &[(1, 1_000_000_000)]),
        "wp_commit_timer_v1",
        0,
    );
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    assert_ended(
        pacing::timestamps(&surface(&client), &[(1, 0), (2, 0)]),
        "wp_commit_timer_v1",
        1,
    );
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    let error = pacing::timestamps(&surface(&client), &[(1, 999_999_999)]);
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_surface_with_too_many_updates_held_back_ends_its_client() {
    let session = Session::start();
    let (held, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let held = surface(&held);
    assert!(pacing::held_back_then(&held, 63), "ended with 64 waiting");
    assert!(!pacing::commits(&held, 1), "not ended with 65 waiting");
    assert!(session.alive());
    wait_until(
        || {
            !session
                .windows()
                .iter()
                .any(|window| window.app_id == "video")
        },
        "the window of the client ended gone",
    );
    let (other, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    session.settle();
    let shown = pacing::commit_asking(&surface(&other));
    assert_eq!(shown.presented, 1, "{shown:?}");
}

#[test]
fn a_client_with_too_many_updates_held_back_in_all_is_ended() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let client = surface(&client);
    assert!(pacing::held_back_on_surfaces(&client, 1024).is_some());
    assert_eq!(pacing::held_back_on_surfaces(&client, 1), None);
    assert!(session.alive());
}

#[test]
fn updates_held_back_on_a_thousand_surfaces_are_taken_in_at_once() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    session.settle();
    let took = pacing::held_back_on_surfaces(&surface(&client), 1024).expect("not ended");
    assert!(took < Duration::from_secs(2), "{took:?}");
}

#[test]
fn a_time_further_off_than_the_clock_counts_ends_nothing() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("video", 0x3060C0).with_input());
    let error = pacing::timestamps(&surface(&client), &[(u64::MAX, 999_999_999)]);
    assert!(error.is_none(), "{error:?}");
    session.settle();
    session.open_window(Solid::new("game", 0x30C060).with_input());
}

#[test]
fn a_fifo_object_may_be_destroyed_after_its_surface_but_not_used() {
    let session = Session::start();
    let (client, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    let surface = surface(&client);
    let error = pacing::fifo_outliving_surface(&surface, false);
    assert!(error.is_none(), "{error:?}");
    assert_ended(
        pacing::fifo_outliving_surface(&surface, true),
        "wp_fifo_v1",
        0,
    );
}

fn framed_in(client: &Running, span: Duration) -> usize {
    let mark = client.heard().mark();
    std::thread::sleep(span);
    client.heard().heard()[mark..]
        .iter()
        .filter(|heard| matches!(heard, Heard::Framed(_)))
        .count()
}

#[test]
fn a_frame_callback_carries_the_time_on_the_presentation_clock() {
    let session = Session::start();
    let client = session.open(Solid::new("video", 0x3060C0).playing().with_input());
    session.wait_count(1);
    let mark = client.heard().mark();
    std::thread::sleep(Duration::from_millis(200));
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let now = (now.tv_sec * 1000 + now.tv_nsec / 1_000_000) as u32;
    let times: Vec<u32> = client.heard().heard()[mark..]
        .iter()
        .filter_map(|heard| match heard {
            Heard::Framed(time) => Some(*time),
            _ => None,
        })
        .collect();
    assert_ne!(times, [] as [u32; 0]);
    for time in times {
        let ago = now.wrapping_sub(time);
        assert!(ago <= 1000, "told {time} ms, {ago} ms before {now}");
    }
}

#[test]
fn a_video_paced_on_its_subsurface_plays_at_about_the_refresh() {
    let session = Session::start();
    let client = session.open(
        Solid::new("video", 0x3060C0)
            .playing()
            .paced_on_subsurface()
            .with_input(),
    );
    session.wait_count(1);
    let shown = framed_in(&client, Duration::from_secs(1));
    assert!(shown >= 30, "{shown} in a second");
}

#[test]
fn a_window_on_another_workspace_draws_about_once_a_second() {
    let session = Session::configured(|config| {
        config.desktop.workspaces = WorkspaceCount::Fixed(2);
    });
    let client = session.open(Solid::new("video", 0x3060C0).playing().with_input());
    session.wait_count(1);
    let window = session.windows()[0].id;
    let shown = framed_in(&client, Duration::from_secs(1));
    session.request(Request::MoveToWorkspace {
        window,
        workspace: WorkspaceTarget::Number(2),
    });
    session.request(Request::Workspaces(Some(1)));
    std::thread::sleep(Duration::from_millis(500));
    let hidden = framed_in(&client, Duration::from_secs(3));
    session.request(Request::Workspaces(Some(2)));
    std::thread::sleep(Duration::from_millis(500));
    let back = framed_in(&client, Duration::from_secs(1));
    assert_about_once_a_second(shown, hidden, back);
}

#[test]
fn updates_in_fifo_go_on_for_a_window_on_another_workspace() {
    let session = Session::configured(|config| {
        config.desktop.workspaces = WorkspaceCount::Fixed(2);
    });
    let (client, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    session.settle();
    let window = session.windows()[0].id;
    session.request(Request::MoveToWorkspace {
        window,
        workspace: WorkspaceTarget::Number(2),
    });
    session.request(Request::Workspaces(Some(1)));
    session.settle();
    let shown = pacing::fifo_commits(&surface(&client), 6);
    assert_eq!(shown.presented + shown.discarded, 6, "{shown:?}");
}

#[test]
fn an_update_to_a_window_on_another_workspace_is_told_it_was_not_shown() {
    let session = Session::configured(|config| {
        config.desktop.workspaces = WorkspaceCount::Fixed(2);
    });
    let (client, _) = session.open_window(Solid::new("game", 0x30C060).with_input());
    session.settle();
    let window = session.windows()[0].id;
    session.request(Request::MoveToWorkspace {
        window,
        workspace: WorkspaceTarget::Number(2),
    });
    session.request(Request::Workspaces(Some(1)));
    session.settle();
    let shown = pacing::commit_asking(&surface(&client));
    assert_eq!((shown.presented, shown.discarded), (0, 1));
}

#[test]
fn a_window_under_a_fullscreen_one_draws_about_once_a_second() {
    let session = Session::start();
    let video_client = session.open(Solid::new("video", 0x3060C0).playing().with_input());
    session.wait_count(1);
    let shown = framed_in(&video_client, Duration::from_secs(1));
    let _game_client = session.open(Solid::new("game", 0x30C060));
    session.wait_count(2);
    let game = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "game")
        .expect("the game");
    session.fullscreen(game.id, Switch::On);
    std::thread::sleep(Duration::from_millis(500));
    let covered = framed_in(&video_client, Duration::from_secs(3));
    session.fullscreen(game.id, Switch::Off);
    std::thread::sleep(Duration::from_millis(500));
    let uncovered = framed_in(&video_client, Duration::from_secs(1));
    assert_about_once_a_second(shown, covered, uncovered);
}

#[test]
fn a_window_under_a_fullscreen_one_drawn_on_a_subsurface_draws_about_once_a_second() {
    let session = Session::start();
    let video_client = session.open(Solid::new("video", 0x3060C0).playing().with_input());
    session.wait_count(1);
    let shown = framed_in(&video_client, Duration::from_secs(1));
    let _game_client = session.open(Solid::new("game", 0x30C060).on_subsurface());
    session.wait_count(2);
    let game = session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "game")
        .expect("the game");
    session.fullscreen(game.id, Switch::On);
    std::thread::sleep(Duration::from_millis(500));
    let covered = framed_in(&video_client, Duration::from_secs(3));
    session.fullscreen(game.id, Switch::Off);
    std::thread::sleep(Duration::from_millis(500));
    let uncovered = framed_in(&video_client, Duration::from_secs(1));
    assert_about_once_a_second(shown, covered, uncovered);
}

#[test]
fn a_session_switched_away_lets_its_windows_and_layers_draw_about_once_a_second() {
    let session = Session::start();
    let window = session.open(Solid::new("video", 0x3060C0).playing().with_input());
    let layer = session.open(
        Solid::new("panel", 0xC06030)
            .playing()
            .layered(Layered::default()),
    );
    session.wait_count(1);
    let shown = [&window, &layer].map(|client| framed_in(client, Duration::from_secs(1)));
    session.request(Request::Fake(Fake::Away(true)));
    std::thread::sleep(Duration::from_millis(500));
    let away = [&window, &layer].map(|client| framed_in(client, Duration::from_secs(3)));
    session.request(Request::Fake(Fake::Away(false)));
    std::thread::sleep(Duration::from_millis(500));
    let back = [&window, &layer].map(|client| framed_in(client, Duration::from_secs(1)));
    for at in 0..2 {
        assert_about_once_a_second(shown[at], away[at], back[at]);
    }
}

/// Let to draw at about the 60 Hz refresh shown, once a second in three
/// seconds hidden (one more where a second falls on either end), and as
/// often again once back. A frame is asked for at a time, so a loaded
/// machine missing some refreshes shows fewer than 60.
#[track_caller]
fn assert_about_once_a_second(shown: usize, hidden: usize, back: usize) {
    assert!(shown >= 30, "{shown} in a second shown");
    assert!(
        (1..=4).contains(&hidden),
        "{hidden} in 3 s hidden, {shown} in a second shown"
    );
    assert!(back > shown / 2, "{back} in a second back, {shown} before");
}

#[test]
fn a_pacing_log_names_each_surface_a_window_commits_a_buffer_on() {
    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("pacing");
    let session = Session::configured(|config| config.pacing_log = Some(log.clone()));
    let _client = session.open_window(Solid::new("game", 0x30C060).on_subsurface());
    let _drawn_on_the_gpu = session.open_window(Solid::new("gpu", 0x3060C0).dmabuf());
    session.settle();
    assert!(session.alive());
    let lines = std::fs::read_to_string(&log).unwrap();
    let commits: Vec<_> = lines
        .lines()
        .filter(|line| line.starts_with("commit "))
        .collect();
    assert!(
        commits.iter().any(|line| line.contains("role=root")),
        "{commits:?}"
    );
    assert!(
        commits.iter().any(|line| line.contains("role=sync")),
        "{commits:?}"
    );
    assert!(
        commits
            .iter()
            .all(|line| !line.ends_with("waited=-") && line.contains(" waited=")),
        "{commits:?}"
    );
    for kind in ["buffer=shm", "buffer=dmabuf"] {
        assert!(
            commits.iter().any(|line| line.contains(kind)),
            "{commits:?}"
        );
    }
    assert!(
        commits
            .iter()
            .all(|line| line.contains(" program=") && !line.contains(" program=- ")),
        "{commits:?}"
    );
}
