use crate::support;
use meridian::control::WindowInfo;
use support::{
    BLUE, RED, Session, assert_color,
    subsurfaces::{self, GREY, Misuse, Tree},
};

fn open(session: &Session, app_id: &str) -> (Tree, WindowInfo) {
    let tree = Tree::new(session.connect(), app_id);
    let window = session.wait_window(app_id);
    (tree, window)
}

fn shows(session: &Session, window: &WindowInfo, (x, y): (i32, i32), color: [u8; 3]) {
    session.settle();
    assert_color(&session.screenshot(), (window.x + x, window.y + y), color);
}

#[test]
fn a_synchronized_subsurface_shows_its_commit_from_its_parents_next_on() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "synced");
    let sub = tree.sub(None, RED, (50, 50));
    shows(&session, &window, (10, 10), GREY);
    tree.commit();
    shows(&session, &window, (10, 10), RED);
    tree.draw(&sub, BLUE, (50, 50));
    shows(&session, &window, (10, 10), RED);
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
}

#[test]
fn what_a_synchronized_subsurface_attached_without_committing_is_not_shown() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "uncommitted");
    let sub = tree.sub(None, RED, (50, 50));
    tree.commit();
    tree.attach(&sub, BLUE, (50, 50));
    tree.commit();
    shows(&session, &window, (10, 10), RED);
}

#[test]
fn a_subsurface_moves_with_its_parents_commit_alone() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "moved");
    let sub = tree.sub(None, RED, (50, 50));
    tree.commit();
    sub.subsurface.set_position(100, 50);
    tree.roundtrip();
    shows(&session, &window, (10, 10), RED);
    tree.commit();
    shows(&session, &window, (10, 10), GREY);
    shows(&session, &window, (110, 60), RED);
    // A desynchronized one too, with no commit of its own.
    let desynchronized = tree.desynchronized_sub(BLUE, (50, 50));
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
    desynchronized.subsurface.set_position(200, 100);
    tree.commit();
    shows(&session, &window, (10, 10), GREY);
    shows(&session, &window, (210, 110), BLUE);
}

#[test]
fn subsurfaces_are_restacked_with_their_parents_commit() {
    let session = Session::start();
    let mut tree = Tree::holed(session.connect(), "restacked");
    let window = session.wait_window("restacked");
    let red = tree.sub(None, RED, (100, 100));
    let blue = tree.sub(None, BLUE, (100, 100));
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
    red.subsurface.place_above(&blue.surface);
    tree.roundtrip();
    shows(&session, &window, (10, 10), BLUE);
    tree.commit();
    shows(&session, &window, (10, 10), RED);
    // Just above the window, under the other.
    red.subsurface.place_above(&tree.root);
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
    // Below the window, seen through its clear corner.
    for sub in [&red, &blue] {
        sub.subsurface.place_below(&tree.root);
    }
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
    shows(&session, &window, (80, 80), GREY);
    red.subsurface.place_above(&blue.surface);
    tree.commit();
    shows(&session, &window, (10, 10), RED);
    red.subsurface.place_below(&blue.surface);
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
    assert!(tree.ended().is_none());
}

#[test]
fn a_new_subsurface_shows_from_its_parents_next_commit() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "added");
    let _sub = tree.desynchronized_sub(RED, (50, 50));
    shows(&session, &window, (10, 10), GREY);
    tree.commit();
    shows(&session, &window, (10, 10), RED);
}

#[test]
fn a_subsurface_made_desynchronized_shows_what_it_committed_at_once() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "desynced");
    let child = tree.sub(None, RED, (100, 100));
    tree.commit();
    tree.draw(&child, BLUE, (100, 100));
    shows(&session, &window, (10, 10), RED);
    child.subsurface.set_desync();
    tree.roundtrip();
    shows(&session, &window, (10, 10), BLUE);
    // Synchronized again, it waits for its parent.
    child.subsurface.set_sync();
    tree.draw(&child, RED, (100, 100));
    shows(&session, &window, (10, 10), BLUE);
    tree.commit();
    shows(&session, &window, (10, 10), RED);
}

#[test]
fn a_subsurface_on_a_synchronized_one_is_synchronized_through_it() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "nested");
    let child = tree.sub(None, BLUE, (100, 100));
    let grandchild = tree.sub(Some(&child), RED, (20, 20));
    grandchild.subsurface.set_desync();
    tree.commit_sub(&child);
    tree.commit();
    shows(&session, &window, (10, 10), RED);
    tree.draw(&grandchild, GREY, (20, 20));
    shows(&session, &window, (10, 10), RED);
    // Desynchronized again while its parent is synchronized, it still is.
    grandchild.subsurface.set_sync();
    grandchild.subsurface.set_desync();
    tree.roundtrip();
    shows(&session, &window, (10, 10), RED);
    // Let go with its parent.
    child.subsurface.set_desync();
    tree.roundtrip();
    shows(&session, &window, (10, 10), GREY);
}

#[test]
fn a_subsurface_whose_object_is_destroyed_goes_at_once() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "unmade");
    let sub = tree.sub(None, RED, (50, 50));
    let under = tree.sub(Some(&sub), BLUE, (20, 20));
    tree.commit_sub(&sub);
    tree.commit();
    shows(&session, &window, (10, 10), BLUE);
    tree.roundtrip();
    assert_eq!(
        (
            tree.outputs_of(&sub.surface),
            tree.outputs_of(&under.surface)
        ),
        (1, 1)
    );
    sub.subsurface.destroy();
    tree.roundtrip();
    shows(&session, &window, (10, 10), GREY);
    tree.roundtrip();
    // Shown nowhere, it and those on it left the output.
    assert_eq!(
        (
            tree.outputs_of(&sub.surface),
            tree.outputs_of(&under.surface)
        ),
        (0, 0)
    );
}

#[test]
fn a_subsurface_whose_parent_is_destroyed_is_left_inert() {
    let session = Session::start();
    let (mut tree, _) = open(&session, "orphaned");
    let child = tree.sub(None, RED, (50, 50));
    let grandchild = tree.sub(Some(&child), BLUE, (20, 20));
    child.subsurface.destroy();
    child.surface.destroy();
    let stranger = tree.sub(None, RED, (10, 10));
    grandchild.subsurface.place_above(&stranger.surface);
    grandchild.subsurface.set_position(5, 5);
    assert!(tree.ended().is_none());
    // Synchronized to nothing, its commits are applied: a buffer a newer
    // one took the place of goes back.
    let replaced = tree.draw(&grandchild, RED, (20, 20));
    tree.draw(&grandchild, BLUE, (20, 20));
    assert!(tree.released(&replaced));
}

#[test]
fn a_buffer_replaced_before_it_was_shown_goes_back() {
    let session = Session::start();
    let (mut tree, window) = open(&session, "replaced");
    let sub = tree.sub(None, RED, (50, 50));
    let replaced = tree.draw(&sub, BLUE, (50, 50));
    tree.draw(&sub, RED, (50, 50));
    tree.commit();
    shows(&session, &window, (10, 10), RED);
    assert!(tree.released(&replaced));
}

#[test]
fn surfaces_and_subsurfaces_used_wrongly_end_their_client() {
    use Misuse::*;
    let session = Session::start();
    for misuse in [
        OwnParent,
        DescendantParent,
        SecondSubsurface,
        WindowAsSubsurface,
        PlacedAboveItself,
        PlacedAboveAStranger,
        SurfaceBeforeSubsurface,
        UnknownTransform,
        ZeroScale,
        BufferUnevenAtItsScale,
        ScaleUnevenForItsBuffer,
        NestedTooDeep,
        NestedTooDeepFromBelow,
    ] {
        let error = subsurfaces::misuse(session.connect(), misuse)
            .unwrap_or_else(|| panic!("{misuse:?} was let through"));
        assert_eq!(
            (error.object_interface.as_str(), error.code),
            subsurfaces::expected(misuse),
            "{misuse:?}: {}",
            error.message
        );
    }
    // A surface with no role is not shown, and a viewport picks the part
    // shown, so neither is held to its scale.
    assert!(subsurfaces::uneven_where_allowed(session.connect()).is_none());
    assert!(session.alive());
}
