//! Dialogs over their parent. A dialog opens centered on what shows of its
//! parent, inside the display's usable area when it fits there. A modal one
//! is attached: it stays there as either window moves or changes size, it
//! goes with its parent to other workspaces, and dragging it drags the
//! parent. A dialog another app made the parent of through xdg-foreign, as
//! a portal's is, counts as modal.

use smithay::{
    reexports::{
        wayland_protocols::xdg::foreign::zv2::server::zxdg_importer_v2::ZxdgImporterV2,
        wayland_server::{Client, DataInit, DisplayHandle, New},
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{GlobalData, GlobalDispatch2, xdg_foreign::XdgForeignState},
};

use crate::{WindowId, layers::usable_area, security::unsandboxed, state::State, window::Window};

/// Where a dialog of `size` goes over a parent framed by `parent`: centered
/// on what shows of the parent in `area`, and inside `area` along each way
/// it fits.
pub fn over_parent(
    size: Size<i32, Logical>,
    parent: Rectangle<i32, Logical>,
    area: Option<Rectangle<i32, Logical>>,
) -> Point<i32, Logical> {
    let shown = area
        .and_then(|area| area.intersection(parent))
        .unwrap_or(parent);
    let centred = Point::from((
        shown.loc.x + (shown.size.w - size.w) / 2,
        shown.loc.y + (shown.size.h - size.h) / 2,
    ));
    let Some(area) = area else {
        return centred;
    };
    let within = |at: i32, length: i32, start: i32, room: i32| {
        if length <= room {
            at.clamp(start, start + room - length)
        } else {
            at
        }
    };
    Point::from((
        within(centred.x, size.w, area.loc.x, area.size.w),
        within(centred.y, size.h, area.loc.y, area.size.h),
    ))
}

impl State {
    pub(crate) fn attached_to(&self, id: WindowId) -> Option<WindowId> {
        let dialog = self
            .shell
            .window(id)
            .filter(|window| window.mapped && window.modal())?;
        let parent = self.shell.window_by_surface(&dialog.parent()?)?;
        parent.mapped.then_some(parent.id)
    }

    pub(crate) fn place_over(&self, dialog: &Window, parent: &Window) -> Point<i32, Logical> {
        let frame = parent.frame();
        let area = self
            .output_at((frame.loc + frame.size.downscale(2)).to_f64())
            .map(|output| usable_area(&output));
        over_parent(dialog.frame().size, frame, area)
    }

    pub(crate) fn move_as_asked(&mut self, id: WindowId, to: Point<i32, Logical>) {
        let (id, to) = match self.attached_to(id) {
            Some(parent) => {
                let location = |id| self.shell.window(id).map(|window| window.location);
                let (Some(dialog), Some(from)) = (location(id), location(parent)) else {
                    return;
                };
                (parent, from + (to - dialog))
            }
            None => (id, to),
        };
        self.move_to(id, to);
        self.follow_display(id);
    }

    pub(crate) fn attach_dialogs(&mut self) {
        let ids: Vec<WindowId> = self.shell.windows.iter().map(|window| window.id).collect();
        for id in ids {
            let Some(parent) = self.attached_to(id) else {
                continue;
            };
            let (Some(dialog), Some(parent)) = (self.shell.window(id), self.shell.window(parent))
            else {
                continue;
            };
            let location = self.place_over(dialog, parent);
            let workspace = parent.workspace;
            if let Some(dialog) = self.shell.window_mut(id) {
                dialog.location = location;
                dialog.workspace = workspace;
            }
        }
    }
}

/// Puts the importer of xdg-foreign, which makes one client's window the
/// parent of another's, out of sandboxed clients' reach: attached, such a
/// window would block the other app's. Exporting stays open to them, for a
/// portal to attach its dialogs to their windows.
pub fn restrict_importer(display: &DisplayHandle, foreign: &XdgForeignState) {
    display.remove_global::<State>(foreign.importer_global());
    display.create_global::<State, ZxdgImporterV2, _>(1, ImporterGlobal);
}

#[derive(Debug)]
struct ImporterGlobal;

impl GlobalDispatch2<ZxdgImporterV2, State> for ImporterGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZxdgImporterV2>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, GlobalData);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_dialog_is_centred_on_its_parent() {
        let area = Some(rect(0, 0, 1000, 800));
        let at = over_parent((200, 100).into(), rect(100, 100, 400, 300), area);
        assert_eq!(at, Point::from((200, 200)));
    }

    #[test]
    fn a_dialog_is_centred_on_what_shows_of_its_parent() {
        let area = Some(rect(0, 0, 1000, 800));
        let at = over_parent((200, 100).into(), rect(800, 100, 400, 300), area);
        assert_eq!(at, Point::from((800, 200)));
    }

    #[test]
    fn a_dialog_stays_inside_the_area_where_it_fits() {
        let area = Some(rect(0, 32, 1000, 768));
        let at = over_parent((300, 200).into(), rect(-50, 0, 100, 100), area);
        assert_eq!(at, Point::from((0, 32)));
        let tall = over_parent((300, 900).into(), rect(100, 100, 400, 300), area);
        assert_eq!(tall.x, 150);
        assert_eq!(tall.y, 250 - 450);
    }
}
