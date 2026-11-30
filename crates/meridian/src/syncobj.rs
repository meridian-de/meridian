//! linux-drm-syncobj: explicit sync, the points on a client's timelines a
//! buffer is drawn by and given back at.

pub(crate) mod timeline;

use std::{
    os::fd::{AsFd, OwnedFd},
    sync::{Arc, Mutex, MutexGuard},
};

use tracing::warn;
use wayland_protocols::wp::linux_drm_syncobj::v1::server::{
    wp_linux_drm_syncobj_manager_v1::{self, WpLinuxDrmSyncobjManagerV1},
    wp_linux_drm_syncobj_surface_v1::{self, WpLinuxDrmSyncobjSurfaceV1},
    wp_linux_drm_syncobj_timeline_v1::{self, WpLinuxDrmSyncobjTimelineV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, Weak, protocol::wl_surface::WlSurface,
};

use crate::{
    buffers::DrawnAfter,
    compositor::{
        BufferAssignment, Cacheable, SurfaceAttributes, SurfaceData, add_destruction_hook,
        add_pre_commit_hook, with_states,
    },
    dispatch::{Binds, Requests},
    dmabuf::{Dmabuf, dmabuf_of},
    extension::{attach, attached},
    state::State,
};

pub use self::timeline::Release;
use self::timeline::{Point, Syncobj, Wakeup};

const VERSION: u32 = 1;

/// Offers explicit sync, with clients' timelines imported on `device`,
/// where the kernel can tell when their points are signaled.
pub fn create_global(display: &DisplayHandle, device: OwnedFd) {
    if timeline::waits_on(device.as_fd()) {
        display.create_global::<State, WpLinuxDrmSyncobjManagerV1, _>(
            VERSION,
            Manager(Arc::new(device)),
        );
    }
}

/// Whether a surface's buffers use explicit sync (false for implicit
/// buffer fences).
pub fn is_explicit(states: &SurfaceData) -> bool {
    attached::<WpLinuxDrmSyncobjSurfaceV1>(states).is_some()
}

/// Takes the release point of the buffer the commit applied attached.
pub fn take_release(states: &SurfaceData) -> Option<Release> {
    states
        .cached_state
        .get::<Committed>()
        .current()
        .release
        .take()
}

#[derive(Debug, Default)]
struct Syncing {
    acquire: Option<Point>,
    release: Option<Point>,
    waits: Vec<Wakeup>,
}

fn syncing(states: &SurfaceData) -> MutexGuard<'_, Syncing> {
    states
        .data_map
        .get::<Mutex<Syncing>>()
        .expect("a surface given a syncobj object is syncing")
        .lock()
        .expect("the surface's explicit sync")
}

#[derive(Debug, Default)]
pub(crate) struct Committed {
    attaches: bool,
    release: Option<Release>,
}

impl Cacheable for Committed {
    fn commit(&mut self) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self) {
        if self.attaches {
            *into = self;
        }
    }
}

fn check_commit(state: &mut State, surface: &WlSurface) {
    use wp_linux_drm_syncobj_surface_v1::Error;
    let acquire = with_states(surface, |states| {
        let given = {
            let mut syncing = syncing(states);
            (syncing.acquire.take(), syncing.release.take())
        };
        let assigned = match &states
            .cached_state
            .get::<SurfaceAttributes>()
            .pending()
            .buffer
        {
            Some(BufferAssignment::NewBuffer(buffer)) => Some(Some(buffer.clone())),
            Some(BufferAssignment::Removed) => Some(None),
            None => None,
        };
        let mut committed = states.cached_state.get::<Committed>();
        let committed = committed.pending();
        committed.attaches = assigned.is_some();
        let object = attached::<WpLinuxDrmSyncobjSurfaceV1>(states)?;
        let (error, message) = match (assigned.flatten(), given) {
            (None, (None, None)) => return None,
            (None, _) => (Error::NoBuffer, "sync points given without a buffer"),
            (Some(_), (None, _)) => (Error::NoAcquirePoint, "a buffer given no acquire point"),
            (Some(_), (_, None)) => (Error::NoReleasePoint, "a buffer given no release point"),
            (Some(_), (Some(acquire), Some(release))) if acquire.conflicts_with(&release) => (
                Error::ConflictingPoints,
                "the release point comes no later than the acquire point",
            ),
            (Some(buffer), _) if dmabuf_of(&buffer).is_none() => (
                Error::UnsupportedBuffer,
                "sync points given with a buffer not on the GPU",
            ),
            (Some(buffer), (Some(acquire), Some(release))) => {
                committed.release = Some(Release::new(release));
                return dmabuf_of(&buffer).map(|dmabuf| (acquire, dmabuf.clone()));
            }
        };
        object.post_error(error, message);
        None
    });
    if let Some((acquire, dmabuf)) = acquire {
        state.wait_until_drawn(surface, &acquire, dmabuf);
    }
}

fn end_waits(_state: &mut State, surface: &WlSurface) {
    with_states(surface, |states| {
        for wakeup in syncing(states).waits.drain(..) {
            wakeup.wake();
        }
    });
}

impl State {
    fn wait_until_drawn(&mut self, surface: &WlSurface, acquire: &Point, dmabuf: Dmabuf) {
        let Some(client) = surface.client() else {
            return;
        };
        let signalled = match acquire.wait() {
            Ok(signalled) => signalled,
            Err(error) => {
                warn!("a buffer is taken without waiting for its acquire point: {error}");
                return;
            }
        };
        let wakeup = signalled.wakeup();
        let drawn_after = DrawnAfter::of(surface);
        let blocker = signalled.blocker(dmabuf, Arc::clone(&drawn_after));
        if self.block_until(surface, client, signalled, blocker, drawn_after) {
            with_states(surface, |states| {
                let waits = &mut syncing(states).waits;
                waits.retain(Wakeup::is_waiting);
                waits.push(wakeup);
            });
        }
    }
}

#[derive(Debug, Clone)]
struct Manager(Arc<OwnedFd>);

impl Binds<WpLinuxDrmSyncobjManagerV1> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpLinuxDrmSyncobjManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, self.clone());
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<WpLinuxDrmSyncobjManagerV1> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpLinuxDrmSyncobjManagerV1,
        request: wp_linux_drm_syncobj_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wp_linux_drm_syncobj_manager_v1::Request::GetSurface { id, surface } => {
                let object = data_init.init(id, Synced(surface.downgrade()));
                if !attach(&surface, &object) {
                    resource.post_error(
                        wp_linux_drm_syncobj_manager_v1::Error::SurfaceExists,
                        "the surface has a syncobj object",
                    );
                    return;
                }
                let first = with_states(&surface, |states| {
                    states.data_map.insert_if_missing(Mutex::<Syncing>::default)
                });
                if first {
                    add_pre_commit_hook(&surface, check_commit);
                    add_destruction_hook(&surface, end_waits);
                }
            }
            wp_linux_drm_syncobj_manager_v1::Request::ImportTimeline { id, fd } => {
                match Syncobj::import(&self.0, fd.as_fd()) {
                    Ok(timeline) => {
                        data_init.init(id, Imported(Some(Arc::new(timeline))));
                    }
                    Err(error) => {
                        data_init.init(id, Imported(None));
                        resource.post_error(
                            wp_linux_drm_syncobj_manager_v1::Error::InvalidTimeline,
                            format!("the timeline cannot be imported: {error}"),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct Imported(Option<Arc<Syncobj>>);

impl Requests<WpLinuxDrmSyncobjTimelineV1> for Imported {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpLinuxDrmSyncobjTimelineV1,
        _request: wp_linux_drm_syncobj_timeline_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

#[derive(Debug)]
struct Synced(Weak<WlSurface>);

impl Requests<WpLinuxDrmSyncobjSurfaceV1> for Synced {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpLinuxDrmSyncobjSurfaceV1,
        request: wp_linux_drm_syncobj_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use wp_linux_drm_syncobj_surface_v1::Request;
        let (give, timeline, high, low): (fn(&mut Syncing, Point), _, _, _) = match request {
            Request::SetAcquirePoint {
                timeline,
                point_hi,
                point_lo,
            } => (
                |syncing, point| syncing.acquire = Some(point),
                timeline,
                point_hi,
                point_lo,
            ),
            Request::SetReleasePoint {
                timeline,
                point_hi,
                point_lo,
            } => (
                |syncing, point| syncing.release = Some(point),
                timeline,
                point_hi,
                point_lo,
            ),
            // Points given for a commit not yet made are forgotten, never
            // signaled; those of commits made stay.
            Request::Destroy => {
                if let Ok(surface) = self.0.upgrade() {
                    with_states(&surface, |states| {
                        let mut syncing = syncing(states);
                        syncing.acquire = None;
                        syncing.release = None;
                    });
                }
                return;
            }
            _ => return,
        };
        let Ok(surface) = self.0.upgrade() else {
            resource.post_error(
                wp_linux_drm_syncobj_surface_v1::Error::NoSurface,
                "the surface was destroyed",
            );
            return;
        };
        let Some(timeline) = timeline
            .data::<Imported>()
            .and_then(|imported| imported.0.clone())
        else {
            return;
        };
        let point = Point::new(timeline, (u64::from(high) << 32) | u64::from(low));
        with_states(&surface, |states| give(&mut syncing(states), point));
    }
}
