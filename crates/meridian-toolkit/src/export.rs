//! Windows handed to other programs by a handle, for them to put their
//! own dialogs over.

use std::fmt;

use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, protocol::wl_surface::WlSurface};
use wayland_protocols::xdg::foreign::zv2::client::zxdg_exported_v2::{self, ZxdgExportedV2};

use crate::display::{Display, dispatch_until};

/// A window handed out, by its handle while this is kept.
#[must_use]
pub struct Exported {
    exported: ZxdgExportedV2,
    handle: String,
}

impl fmt::Debug for Exported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exported")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl Exported {
    /// Returns the opaque `xdg_foreign` handle string for parenting a portal or
    /// child window to this surface.
    pub fn handle(&self) -> &str {
        &self.handle
    }
}

impl Drop for Exported {
    fn drop(&mut self) {
        self.exported.destroy();
    }
}

impl Display {
    /// The window of `surface` handed out; none when the compositor hands
    /// out no windows.
    pub fn export(&self, surface: &WlSurface) -> Option<Exported> {
        if !surface.is_alive() {
            return None;
        }
        let foreign = self.shared().heard.borrow().exporter.clone()?;
        if !foreign.is_alive() {
            return None;
        }
        let mut queue = self.connection().new_event_queue::<Handed>();
        let exported = foreign.export_toplevel(surface, &queue.handle(), ());
        if !exported.is_alive() {
            return None;
        }
        let mut handed = Handed(None);
        if let Err(error) = dispatch_until(self.connection(), &mut queue, &mut handed, |handed| {
            handed.0.is_some()
        }) {
            tracing::warn!("the compositor handed out no window: {error}");
            exported.destroy();
            return None;
        }
        handed.0.map(|handle| Exported { exported, handle })
    }
}

struct Handed(Option<String>);

impl Dispatch<ZxdgExportedV2, ()> for Handed {
    fn event(
        handed: &mut Self,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            handed.0 = Some(handle);
        }
    }
}
