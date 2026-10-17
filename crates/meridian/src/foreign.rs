//! xdg-foreign: a window of one client made the parent of another's, as a
//! portal's dialog is made a dialog of the window of the app that asked
//! for it. Each window attached to an exported one is let go of when the
//! export is, or the exported window closes, and its importer is told.
//!
//! Importing is out of sandboxed clients' reach: attached, a window of
//! theirs would block another app's. Exporting stays open to them, for a
//! portal to attach its dialogs to their windows.

use smithay::{
    reexports::{
        wayland_protocols::xdg::foreign::zv2::server::{
            zxdg_exported_v2::{self, ZxdgExportedV2},
            zxdg_exporter_v2::{self, ZxdgExporterV2},
            zxdg_imported_v2::{self, ZxdgImportedV2},
            zxdg_importer_v2::{self, ZxdgImporterV2},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{get_role, with_states},
        shell::{
            is_valid_parent,
            xdg::{XDG_TOPLEVEL_ROLE, XdgToplevelSurfaceData},
        },
    },
};

use crate::{
    security::{unguessable_name, unsandboxed},
    state::State,
};

const VERSION: u32 = 1;

pub fn create_globals(display: &DisplayHandle) {
    display.create_global::<State, ZxdgExporterV2, _>(VERSION, Exporter);
    display.create_global::<State, ZxdgImporterV2, _>(VERSION, Importer);
}

/// The windows exported and not let go of.
#[derive(Debug, Default)]
pub struct Exports(Vec<Export>);

#[derive(Debug)]
struct Export {
    handle: String,
    surface: WlSurface,
    imports: Vec<ZxdgImportedV2>,
    children: Vec<(WlSurface, ZxdgImportedV2)>,
}

fn set_parent(child: &WlSurface, parent: &WlSurface) {
    with_states(child, |states| {
        if let Some(role) = states.data_map.get::<XdgToplevelSurfaceData>() {
            role.lock().expect("the toplevel's state").parent = Some(parent.clone());
        }
    });
}

fn let_go_of(child: &WlSurface, parent: &WlSurface) {
    with_states(child, |states| {
        if let Some(role) = states.data_map.get::<XdgToplevelSurfaceData>() {
            let mut role = role.lock().expect("the toplevel's state");
            if role.parent.as_ref() == Some(parent) {
                role.parent = None;
            }
        }
    });
}

impl Exports {
    fn find(&mut self, handle: &str) -> Option<&mut Export> {
        self.0.iter_mut().find(|export| export.handle == handle)
    }

    fn end(&mut self, which: impl Fn(&Export) -> bool) {
        self.0.retain(|export| {
            if !which(export) {
                return true;
            }
            for (child, _) in &export.children {
                let_go_of(child, &export.surface);
            }
            for import in export.imports.iter().filter(|import| import.is_alive()) {
                import.destroyed();
            }
            false
        });
    }

    /// Ends every export of `surface`, a toplevel being destroyed.
    pub fn toplevel_destroyed(&mut self, surface: &WlSurface) {
        self.end(|export| export.surface == *surface);
    }
}

#[derive(Debug)]
struct Exporter;

impl GlobalDispatch2<ZxdgExporterV2, State> for Exporter {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZxdgExporterV2>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Exporter);
    }
}

impl Dispatch2<ZxdgExporterV2, State> for Exporter {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZxdgExporterV2,
        request: zxdg_exporter_v2::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zxdg_exporter_v2::Request::ExportToplevel { id, surface } = request else {
            return;
        };
        let handle = unguessable_name();
        let exported = data_init.init(id, Exported(handle.clone()));
        if get_role(&surface) != Some(XDG_TOPLEVEL_ROLE) {
            resource.post_error(
                zxdg_exporter_v2::Error::InvalidSurface,
                "only an xdg_toplevel can be exported",
            );
            return;
        }
        exported.handle(handle.clone());
        state.exports.0.push(Export {
            handle,
            surface,
            imports: Vec::new(),
            children: Vec::new(),
        });
    }
}

#[derive(Debug)]
struct Exported(String);

impl Dispatch2<ZxdgExportedV2, State> for Exported {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZxdgExportedV2,
        _request: zxdg_exported_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, _resource: &ZxdgExportedV2) {
        state.exports.end(|export| export.handle == self.0);
    }
}

#[derive(Debug)]
struct Importer;

impl GlobalDispatch2<ZxdgImporterV2, State> for Importer {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZxdgImporterV2>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Importer);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

impl Dispatch2<ZxdgImporterV2, State> for Importer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZxdgImporterV2,
        request: zxdg_importer_v2::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zxdg_importer_v2::Request::ImportToplevel { id, handle } = request else {
            return;
        };
        let imported = data_init.init(id, Imported(handle.clone()));
        match state.exports.find(&handle) {
            Some(export) => export.imports.push(imported),
            None => imported.destroyed(),
        }
    }
}

#[derive(Debug)]
struct Imported(String);

impl Dispatch2<ZxdgImportedV2, State> for Imported {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZxdgImportedV2,
        request: zxdg_imported_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let zxdg_imported_v2::Request::SetParentOf { surface: child } = request else {
            return;
        };
        // An import whose export ended is inert.
        let Some(export) = state.exports.find(&self.0) else {
            return;
        };
        if get_role(&child) != Some(XDG_TOPLEVEL_ROLE) || !is_valid_parent(&child, &export.surface)
        {
            resource.post_error(
                zxdg_imported_v2::Error::InvalidSurface,
                "the surface cannot be made a child of the exported window",
            );
            return;
        }
        set_parent(&child, &export.surface);
        export.children.retain(|(held, _)| *held != child);
        export.children.push((child, resource.clone()));
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZxdgImportedV2) {
        let Some(export) = state.exports.find(&self.0) else {
            return;
        };
        export.imports.retain(|import| import != resource);
        let parent = export.surface.clone();
        export.children.retain(|(child, by)| {
            let kept = by != resource;
            if !kept {
                let_go_of(child, &parent);
            }
            kept
        });
    }
}
