//! meridian-stream-workspace-v1: another machine's display, streamed here, as
//! a workspace of its own after the last of its display's row. The workspace
//! shown decides who has the input: while the stream's is shown and the
//! overview is not open, its window has the keyboard and every finger, and
//! the compositor's gestures and edges stay out of the way, but for those of
//! five fingers, which do what three do elsewhere: the way out where there is
//! no keyboard, as the shortcut taking the shortcuts back is.

use std::time::Instant;

use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Point, Rectangle, Size},
    protocols::stream_workspace::{
        meridian_stream_workspace_v1::{self, MeridianStreamWorkspaceV1},
        meridian_stream_workspaces_v1::{self, MeridianStreamWorkspacesV1},
    },
    scene::Id,
    security::unsandboxed,
    state::State,
    typeset::Text,
    window::{Window, WindowId},
    workspaces::WorkspaceId,
    xdg::Toplevel,
};

/// The fingers that do over a stream what three do elsewhere.
pub const STREAM_FINGERS: usize = 5;
/// The most signal bars a stream shows.
pub const MOST_BARS: u32 = 3;
const NAME_LENGTH: usize = 64;
const LOST_TEXT_SCALE: f64 = 1.5;
const LOST_GAP: f64 = 16.0;
const LOST_BUTTON_HEIGHT: f64 = 38.0;
const LOST_BUTTON_SIDES: f64 = 26.0;
const BUTTON_GAP: f64 = 12.0;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianStreamWorkspacesV1, _>(1, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianStreamWorkspacesV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianStreamWorkspacesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<MeridianStreamWorkspacesV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianStreamWorkspacesV1,
        request: meridian_stream_workspaces_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let meridian_stream_workspaces_v1::Request::GetStreamWorkspace { id, toplevel, name } =
            request
        else {
            return;
        };
        let surface = Toplevel::from_object(&toplevel).map(|toplevel| {
            let committed = toplevel.committed().is_some();
            (toplevel.wl_surface().clone(), committed)
        });
        let given = data_init.init(id, Given);
        let Some((surface, committed)) = surface else {
            return;
        };
        if committed {
            resource.post_error(
                meridian_stream_workspaces_v1::Error::Mapped,
                "the window was committed before it was given a stream workspace",
            );
            return;
        }
        if state.shell.streams.of_surface(&surface).is_some() {
            resource.post_error(
                meridian_stream_workspaces_v1::Error::Given,
                "the window has a stream workspace already",
            );
            return;
        }
        let name: String = name.chars().take(NAME_LENGTH).collect();
        let shell = &state.shell;
        let named = shell
            .typesetter
            .set(&name, &shell.desktop.look.title_font, None);
        state.shell.streams.list.push(Stream {
            resource: given,
            surface,
            named,
            workspace: None,
            signal: MOST_BARS,
            lost: None,
            question: None,
            shown: None,
            ids: StreamIds::default(),
        });
    }
}

#[derive(Debug)]
struct Given;

impl Requests<MeridianStreamWorkspaceV1> for Given {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianStreamWorkspaceV1,
        request: meridian_stream_workspace_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use meridian_stream_workspace_v1::Request;
        let shell = &mut state.shell;
        let Some(stream) = shell.streams.of_resource_mut(resource) else {
            return;
        };
        match request {
            Request::SetSignal { bars } => stream.signal = bars.min(MOST_BARS),
            Request::SetLost {
                text,
                close,
                connect,
            } => {
                let font = &shell.desktop.look.title_font;
                stream.lost = Some(Lost {
                    text: shell
                        .typesetter
                        .set(&text, &scaled_font(font, LOST_TEXT_SCALE), None),
                    close: shell.typesetter.set(&close, font, None),
                    connect: shell.typesetter.set(&connect, font, None),
                });
            }
            Request::SetConnected => stream.lost = None,
            Request::SetEndQuestion { text, keep, end } => {
                let font = &shell.desktop.look.title_font;
                stream.question = Some(Question {
                    text: shell
                        .typesetter
                        .set(&text, &scaled_font(font, LOST_TEXT_SCALE), None),
                    keep: shell.typesetter.set(&keep, font, None),
                    end: shell.typesetter.set(&end, font, None),
                });
            }
            Request::Show => {
                if let Some(workspace) = stream.workspace {
                    state.show_stream(workspace);
                }
            }
            Request::Destroy => {}
        }
        state.queue_frame();
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &MeridianStreamWorkspaceV1,
    ) {
        state.stream_gone(resource);
    }
}

/// The other machine cannot be reached: what is said over its picture, and
/// on the buttons under that, set.
#[derive(Debug)]
pub struct Lost {
    pub text: Text,
    pub close: Text,
    pub connect: Text,
}

/// Where the parts of what a lost stream says go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LostPlaces {
    pub text: Point<f64, Logical>,
    pub close: Rectangle<f64, Logical>,
    pub connect: Rectangle<f64, Logical>,
}

impl Lost {
    /// Where its text and its buttons go over a picture `frame`, which shows
    /// the window at `scale` of its size.
    pub fn places(&self, frame: Rectangle<f64, Logical>, scale: f64) -> LostPlaces {
        let (text, [close, connect]) =
            side_by_side(&self.text, [&self.close, &self.connect], frame, scale);
        LostPlaces {
            text,
            close,
            connect,
        }
    }
}

/// What is asked in the place of a stream's picture thrown away: the
/// question, and the buttons keeping and ending the stream, set.
#[derive(Debug)]
pub struct Question {
    pub text: Text,
    pub keep: Text,
    pub end: Text,
}

/// Where the parts of a question go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Asking {
    pub text: Point<f64, Logical>,
    pub keep: Rectangle<f64, Logical>,
    pub end: Rectangle<f64, Logical>,
}

impl Question {
    /// Where its text and its buttons, side by side under it, go in the
    /// middle of `frame`.
    pub fn places(&self, frame: Rectangle<f64, Logical>) -> Asking {
        let (text, [keep, end]) = side_by_side(&self.text, [&self.keep, &self.end], frame, 1.0);
        Asking { text, keep, end }
    }
}

fn side_by_side(
    text: &Text,
    labels: [&Text; 2],
    frame: Rectangle<f64, Logical>,
    scale: f64,
) -> (Point<f64, Logical>, [Rectangle<f64, Logical>; 2]) {
    let [first, second] = labels.map(|label| {
        Size::from((
            (label.size.w + 2.0 * LOST_BUTTON_SIDES) * scale,
            LOST_BUTTON_HEIGHT * scale,
        ))
    });
    let text = text.size.upscale(scale);
    let height = text.h + (LOST_GAP + LOST_BUTTON_HEIGHT) * scale;
    let middle = frame.loc.x + frame.size.w / 2.0;
    let top = frame.loc.y + (frame.size.h - height) / 2.0;
    let buttons = top + height - first.h;
    let gap = BUTTON_GAP * scale;
    let left = middle - (first.w + gap + second.w) / 2.0;
    (
        Point::from((middle - text.w / 2.0, top)),
        [
            Rectangle::new(Point::from((left, buttons)), first),
            Rectangle::new(Point::from((left + first.w + gap, buttons)), second),
        ],
    )
}

fn scaled_font(font: &str, scale: f64) -> String {
    match font.rsplit_once(' ') {
        Some((face, size)) => match size.parse::<f64>() {
            Ok(size) => format!("{face} {}", size * scale),
            Err(_) => font.to_owned(),
        },
        None => font.to_owned(),
    }
}

/// What is drawn of a stream apart from its window, by the scene's ids.
#[derive(Debug, Default)]
pub struct StreamIds {
    pub ring: Id,
    pub strip_ring: Id,
    pub chip: Id,
    pub chip_icon: Id,
    pub bars: [Id; MOST_BARS as usize],
    pub close: Id,
    pub close_icon: Id,
    pub shade: Id,
    pub strip_shade: Id,
    pub lost_close: Id,
    pub connect: Id,
    pub keep: Id,
    pub end: Id,
}

/// A window showing another machine's display.
#[derive(Debug)]
pub struct Stream {
    resource: MeridianStreamWorkspaceV1,
    surface: WlSurface,
    /// The other machine's name, set.
    pub named: Text,
    /// Once its window is mapped.
    pub workspace: Option<WorkspaceId>,
    /// From 0 to [`MOST_BARS`].
    pub signal: u32,
    pub lost: Option<Lost>,
    pub question: Option<Question>,
    shown: Option<bool>,
    pub ids: StreamIds,
}

impl Stream {
    /// Tells its client the user asked to end it.
    pub fn ask_to_disconnect(&self) {
        self.resource.disconnect();
    }

    /// Tells its client the user asked to connect again.
    pub fn ask_to_connect(&self) {
        self.resource.connect();
    }

    /// Tells its client the user ended it, answering its question or
    /// closing it once lost.
    pub fn end(&self) {
        self.resource.end();
    }

    /// Presses what it says once lost over its picture `frame`, which shows
    /// its window at `scale` of its size, at `at`: whether a button was
    /// there.
    pub fn press_lost(
        &self,
        frame: Rectangle<f64, Logical>,
        scale: f64,
        at: Point<f64, Logical>,
    ) -> bool {
        let Some(lost) = &self.lost else {
            return false;
        };
        let places = lost.places(frame, scale);
        if places.close.contains(at) {
            self.end();
        } else if places.connect.contains(at) {
            self.ask_to_connect();
        } else {
            return false;
        }
        true
    }
}

#[derive(Debug, Default)]
pub struct Streams {
    list: Vec<Stream>,
}

impl Streams {
    pub fn of_surface(&self, surface: &WlSurface) -> Option<&Stream> {
        self.list.iter().find(|stream| stream.surface == *surface)
    }

    fn of_resource_mut(&mut self, resource: &MeridianStreamWorkspaceV1) -> Option<&mut Stream> {
        self.list
            .iter_mut()
            .find(|stream| stream.resource == *resource)
    }

    /// The stream whose workspace this is.
    pub fn of_workspace(&self, workspace: WorkspaceId) -> Option<&Stream> {
        self.list
            .iter()
            .find(|stream| stream.workspace == Some(workspace))
    }

    /// The stream the window `id` shows, if it shows one.
    pub fn of_window(&self, windows: &[Window], id: WindowId) -> Option<&Stream> {
        let window = windows.iter().find(|window| window.id == id)?;
        self.of_surface(window.wl_surface())
    }
}

impl State {
    pub(crate) fn stream_of_window(&self, id: WindowId) -> Option<&Stream> {
        self.shell.streams.of_window(&self.shell.windows, id)
    }

    pub(crate) fn press_lost_stream(&self, at: Point<f64, Logical>) -> bool {
        if self.overview_active() {
            return false;
        }
        let now = Instant::now();
        self.shell.windows.iter().any(|window| {
            self.shell.workspaces.is_active(window.workspace)
                && self
                    .shell
                    .streams
                    .of_surface(window.wl_surface())
                    .is_some_and(|stream| stream.press_lost(window.pose(now).frame, 1.0, at))
        })
    }

    pub(crate) fn place_stream(&mut self, id: WindowId) -> bool {
        let Some(surface) = self
            .shell
            .window(id)
            .map(|window| window.wl_surface().clone())
        else {
            return false;
        };
        if self
            .shell
            .streams
            .of_surface(&surface)
            .is_none_or(|stream| stream.workspace.is_some())
        {
            return false;
        }
        let Some(output) = self.current_output().or_else(|| self.panel_output()) else {
            return false;
        };
        let Some(workspace) = self.shell.workspaces.add_stream(&output.name()) else {
            return false;
        };
        if let Some(stream) = self
            .shell
            .streams
            .list
            .iter_mut()
            .find(|stream| stream.surface == surface)
        {
            stream.workspace = Some(workspace);
        }
        if let Some(window) = self.shell.window_mut(id) {
            window.workspace = workspace;
        }
        true
    }

    pub(crate) fn stream_window_unmapped(&mut self, id: WindowId) {
        let Some(surface) = self
            .shell
            .window(id)
            .map(|window| window.wl_surface().clone())
        else {
            return;
        };
        let Some(workspace) = self
            .shell
            .streams
            .list
            .iter_mut()
            .find(|stream| stream.surface == surface)
            .and_then(|stream| {
                stream.shown = None;
                stream.workspace.take()
            })
        else {
            return;
        };
        self.shell.workspaces.remove_stream(workspace);
    }

    fn stream_gone(&mut self, resource: &MeridianStreamWorkspaceV1) {
        let Some(at) = self
            .shell
            .streams
            .list
            .iter()
            .position(|stream| stream.resource == *resource)
        else {
            return;
        };
        let stream = self.shell.streams.list.remove(at);
        let Some(workspace) = stream.workspace else {
            return;
        };
        let Some(into) = self.shell.workspaces.remove_stream(workspace) else {
            return;
        };
        for window in &mut self.shell.windows {
            if window.workspace == workspace {
                window.workspace = into;
            }
        }
        self.tidy_workspaces();
    }

    fn show_stream(&mut self, workspace: WorkspaceId) {
        if self.shell.workspaces.is_active(workspace) {
            let window = self.front_of(workspace);
            self.close_overview(window);
        } else {
            self.switch_to_workspace(workspace);
        }
    }

    fn front_of(&self, workspace: WorkspaceId) -> Option<WindowId> {
        self.shell.focus_order.iter().copied().find(|&id| {
            self.shell
                .window(id)
                .is_some_and(|window| window.mapped && window.workspace == workspace)
        })
    }

    pub(crate) fn tell_streams_shown(&mut self) {
        let workspaces = &self.shell.workspaces;
        for stream in &mut self.shell.streams.list {
            let Some(workspace) = stream.workspace else {
                continue;
            };
            let shown = workspaces.is_active(workspace);
            if stream.shown != Some(shown) {
                stream.shown = Some(shown);
                stream.resource.shown(u32::from(shown));
            }
        }
    }

    fn stream_in_front(&self) -> Option<&Stream> {
        if self.overview_active() {
            return None;
        }
        let surface = self.keyboard_focus()?;
        self.shell.streams.of_surface(&surface).filter(|stream| {
            stream
                .workspace
                .is_some_and(|workspace| self.shell.workspaces.is_active(workspace))
        })
    }

    pub(crate) fn stream_has_input(&self) -> bool {
        self.stream_in_front()
            .is_some_and(|stream| stream.lost.is_none())
    }

    pub(crate) fn touch_is_whole(&self) -> bool {
        self.stream_has_input()
    }

    pub(crate) fn leave_or_enter_stream(&mut self) {
        if self.stream_in_front().is_some() {
            self.open_overview();
            return;
        }
        let shown_stream = self
            .current_row()
            .map(crate::workspaces::Row::active)
            .filter(|&workspace| self.shell.streams.of_workspace(workspace).is_some());
        match shown_stream {
            Some(workspace) if self.overview_active() => self.show_stream(workspace),
            _ => self.restore_shortcuts(),
        }
    }
}
