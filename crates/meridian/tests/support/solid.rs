//! A client drawing windows of one flat color, so that single pixels tell
//! what the compositor drew around and over them.

use std::{
    fs::File,
    io::Write,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{Arc, mpsc::Sender},
};

use meridian_kms::drm::{self, control::Device as _, control::syncobj};

use gbm::{BufferObject, BufferObjectFlags, Device as GbmDevice, Format as GbmFormat, Modifier};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region,
        wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
        wl_touch,
    },
};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_surface_v1, wp_color_manager_v1, wp_image_description_creator_params_v1,
    wp_image_description_v1,
};
use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1, wp_color_representation_surface_v1,
};
use wayland_protocols::wp::content_type::v1::client::{
    wp_content_type_manager_v1, wp_content_type_v1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1,
};
use wayland_protocols::wp::input_timestamps::zv1::client::{
    zwp_input_timestamps_manager_v1, zwp_input_timestamps_v1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};
use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
    wp_linux_drm_syncobj_manager_v1, wp_linux_drm_syncobj_surface_v1,
    wp_linux_drm_syncobj_timeline_v1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_confined_pointer_v1, zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_pinch_v1, zwp_pointer_gesture_swipe_v1, zwp_pointer_gestures_v1,
};
use wayland_protocols::wp::pointer_warp::v1::client::wp_pointer_warp_v1;
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1;
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2, zwp_tablet_pad_v2, zwp_tablet_seat_v2, zwp_tablet_tool_v2, zwp_tablet_v2,
};
use wayland_protocols::wp::tearing_control::v1::client::{
    wp_tearing_control_manager_v1, wp_tearing_control_v1,
};
use wayland_protocols::wp::text_input::zv1::client::{
    zwp_text_input_manager_v1, zwp_text_input_v1,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3, zwp_text_input_v3,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::{
    decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1},
    dialog::v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1},
    shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base},
    toplevel_icon::v1::client::{xdg_toplevel_icon_manager_v1, xdg_toplevel_icon_v1},
    toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use xkbcommon::xkb;

pub use super::heard::Running;
use super::{
    heard::{Gesturing, Heard, Penning, Pointing, Shell, Touching},
    stream_workspace::{MeridianStreamWorkspacesV1, meridian_stream_workspace_v1},
    turns::Turns,
};

/// Clients drawing their own frame round it this much.
const RADIUS: i32 = 15;

/// How the window is framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decorations {
    /// Asks for the compositor's titlebar.
    Server,
    /// Draws no frame and asks for none.
    Client,
    /// Draws its own frame and negotiates client-side decorations through
    /// xdg-decoration, such as a browser placing tabs in its titlebar.
    ClientAsked,
    /// Draws no frame, and leaves its corners clear the way a toolkit
    /// rounding them does.
    Rounded,
}

/// A second window the client opens once its first is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Child {
    Plain,
    /// A dialog its parent cannot be used past.
    Modal,
}

#[derive(Debug, Clone)]
pub struct Solid {
    pub app_id: String,
    pub title: String,
    /// 0xRRGGBB.
    pub color: u32,
    /// The size it asks for when left to choose.
    pub size: (i32, i32),
    pub decorations: Decorations,
    /// Clear space around the window, outside its geometry, the way toolkits
    /// leave room for shadows.
    pub margin: i32,
    /// Painted in the margins, as a toolkit's shadow.
    pub shadow: Option<u32>,
    pub child: Option<Child>,
    /// The smallest it lets itself be made.
    pub min_size: Option<(i32, i32)>,
    /// The largest it lets itself be made.
    pub max_size: Option<(i32, i32)>,
    /// Sizes it takes by itself, one for each key it hears.
    pub resizing: Vec<(i32, i32)>,
    /// A surface of its own in this color over the window's bottom right
    /// corner, reaching out past it, as some toolkits draw their menus.
    pub overhang: Option<u32>,
    /// Takes a size asked of it only in a state holding it to that size:
    /// maximized, fullscreen, tiled or resized by hand. Otherwise it keeps
    /// the size it has, as some toolkits do.
    pub held_sizes_only: bool,
    /// Asked to close, stays open, as an app with something to save does.
    pub stays_open: bool,
    /// A key pressed is its own maximize button, as Wine's frame has: told
    /// it is maximized, it takes its own size back and asks to be put back;
    /// otherwise it grows past the output by itself and asks to be
    /// maximized.
    pub own_maximize: bool,
    /// Says it is modal, with no parent, as a dialog of a program with no
    /// window of its own does.
    pub modal: bool,
    /// Tells the test what it hears of the keyboard.
    pub input: bool,
    /// Asks to have every key to itself while it has the keyboard.
    pub inhibit_shortcuts: bool,
    /// Holds idle off while it is shown.
    pub inhibit_idle: bool,
    /// Opens a menu, a popup holding the pointer, when pressed on.
    pub menu: bool,
    /// Asks for the menu's hold with a serial it was never sent.
    pub forged_menu: bool,
    /// Keeps its menu once it is dismissed, as a client busy elsewhere
    /// does a while.
    pub keeps_dismissed_menu: bool,
    /// Tells the test what the pointer does over it.
    pub pointer: bool,
    /// Takes drawing tablets, and tells the test what their pens do over it.
    pub pen: bool,
    /// Names this shape for a pen that comes over it.
    pub pen_cursor: Option<wp_cursor_shape_device_v1::Shape>,
    /// Tells the test how the pointer moves, over relative-pointer.
    pub relative: bool,
    /// Tells the test when its pointer's, keyboard's and touch's timed
    /// events happened, over input-timestamps, and the time each came with.
    pub stamped: bool,
    /// Tells the test of touchpad gestures, over pointer-gestures.
    pub gestures: bool,
    /// Has a text field in use while it has the keyboard, and tells the
    /// test what an input method types into it.
    pub text_field: bool,
    /// Its text field speaks the older text-input, version 1, as browsers
    /// do.
    pub old_text_field: bool,
    /// Its text field speaks the second version of text-input 3, which
    /// says when the on-screen keyboard is wanted.
    pub newer_text_field: bool,
    /// Its text field asks for the on-screen keyboard as a finger lifts
    /// from its window, as toolkits do for a tap on a field, and for it to
    /// go at a click.
    pub asking_for_keys: bool,
    /// Its text field has keys of its own on the screen.
    pub own_keys: bool,
    /// The right half of its window is a second text field, with keys of
    /// its own on the screen; a finger coming down on either half moves
    /// its one text-input to that field, disabling and enabling it again
    /// as toolkits do.
    pub keypad_field: bool,
    /// Where its text field's cursor is on its window.
    pub text_cursor: (i32, i32, i32, i32),
    /// Its text field's cursor goes across with a finger moving on it, as a
    /// selection's handle dragged takes it.
    pub text_cursor_following: bool,
    /// Points a popup at its text field's line under a finger moving on
    /// it, like GTK's text magnifier, without moving the cursor.
    pub pointing_popup: bool,
    pub touch_context_popup: bool,
    /// Asks to be moved by the press of each finger down on it, as a
    /// titlebar does.
    pub moving_on_touch: bool,
    /// Asks the same once the finger first moves, as toolkits do once it
    /// went past their drag threshold.
    pub moving_once_dragged: bool,
    /// Takes the bounds it is told as its size, as apps sizing themselves to
    /// the display do.
    pub filling_bounds: bool,
    /// Takes no touch, as apps that never ask for it.
    pub touchless: bool,
    /// Asks to hold the pointer once it comes over its window.
    pub holding: Option<Holding>,
    /// Asks as soon as its window is drawn instead, whether or not the
    /// pointer came, as Xwayland does for a game.
    pub holding_at_once: bool,
    /// Asks to move the pointer to this point of its surface once it comes
    /// over it, over pointer-warp.
    pub warp: Option<(f64, f64)>,
    /// Creates a layer surface instead of an xdg toplevel window.
    pub layered: Option<Layered>,
    /// Asks to be shown as soon as it is drawn.
    pub tearing: bool,
    /// What it says it shows.
    pub content: Option<wp_content_type_v1::Type>,
    /// An icon from the theme, set over xdg-toplevel-icon.
    pub icon_name: Option<String>,
    /// What it calls its window, over xdg-toplevel-tag.
    pub tag: Option<String>,
    /// The activation token it was started with, which its window
    /// activates with before it first maps.
    pub started_with: Option<String>,
    /// Shows another machine of this name, fullscreen on a stream
    /// workspace.
    pub stream: Option<String>,
    /// An icon of this color, 0xRRGGBB.
    pub icon_color: Option<u32>,
    /// The sides of the icon's buffers, each a square of its color.
    pub icon_sides: Vec<i32>,
    /// The icon's memory drawn over in white once Meridian has the icon,
    /// as a client using it again for something else would.
    pub icon_memory_reused: bool,
    /// What it is drawn with in place of its color, 0xAARRGGBB,
    /// premultiplied.
    pub tint: Option<u32>,
    /// Drawn into buffers on the GPU, handed over as dmabufs.
    pub dmabuf: bool,
    /// Those buffers in YUV, all of one luma and chroma.
    pub yuv: Option<Samples>,
    /// What it says of the colors of its buffers.
    pub said: Option<(
        wp_color_representation_surface_v1::Coefficients,
        wp_color_representation_surface_v1::Range,
    )>,
    /// Its dmabufs handed over with points of a timeline of its own, which
    /// it tells the test of.
    pub explicit_sync: bool,
    /// Drawn as a single pixel, stretched to its size by a viewport.
    pub single_pixel: bool,
    /// Tells the test when what it drew is shown.
    pub presentation: bool,
    /// Tells the test the outputs its window is on and the scales it is
    /// asked to draw at.
    pub scales: bool,
    /// Asks to be fullscreen on the output of this name before it first
    /// draws, as games do.
    pub fullscreen_on: Option<String>,
    /// Asks to be maximized before it first draws, as apps opening the way
    /// they were last left do.
    pub maximized_at_start: bool,
    /// Left to pick its own size, keeps the one it has, as browsers do.
    pub keeps_size: bool,
    /// Draws at least its least size whatever it is asked, as an app whose
    /// layout needs the room does.
    pub draws_least: bool,
    /// Takes sizes rounded down to whole multiples of this, as terminals
    /// do to their cells.
    pub cell: Option<i32>,
    /// Asks, each time it draws, to be told when to draw next, and tells
    /// the test when it is.
    pub frames: bool,
    /// Draws again each time it is told to, in its color and the inverse
    /// of it by turns, the way a video plays.
    pub playing: bool,
    /// How many frames a size asked of it waits before it takes it, its
    /// state taken at once, the way browsers go fullscreen.
    pub lag: u32,
    /// While it lags, says it has the size asked already, its old buffer
    /// short of that.
    pub geometry_first: bool,
    /// Draws its window on a subsurface over all of it, the way browsers
    /// do, which lags as the window resizes while the surface under it
    /// takes the size at once.
    pub on_subsurface: bool,
    /// Asks to be told when to draw next on that subsurface, as video
    /// players do.
    pub frames_on_subsurface: bool,
    /// Asks on that subsurface to be shown as soon as it is drawn.
    pub tearing_on_subsurface: bool,
    /// What the pointer looks like over its windows.
    pub cursor: Option<PointerImage>,
    /// The color space its window says it is drawn in.
    pub color_space: Option<ColorSpace>,
}

/// A color space a window says, over color-management-v1, it is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSpace {
    /// PQ-encoded BT.2020, as HDR video is.
    Pq,
    /// Light itself, sRGB primaries.
    Linear,
    /// What the outputs show: sRGB primaries at gamma 2.2.
    Gamma22,
}

/// A cursor a client sets.
#[derive(Debug, Clone, Copy)]
pub enum PointerImage {
    /// A square surface of this color, 0xRRGGBB, its top left the hotspot.
    Square(u32),
    /// As `Square`, then attached again moved by an offset, which moves
    /// the image and leaves the pointer where it is.
    SquareMoved(u32, i32, i32),
    Shape(wp_cursor_shape_device_v1::Shape),
    Hidden,
}

/// How large a square cursor is.
pub const SQUARE: i32 = 8;

/// Where the text cursor of its text field is on its window.
pub const TEXT_CURSOR: (i32, i32, i32, i32) = (40, 30, 2, 18);

/// Where a layer surface goes, and what it takes.
#[derive(Debug, Clone, Copy)]
pub struct Layered {
    pub layer: zwlr_layer_shell_v1::Layer,
    pub anchor: zwlr_layer_surface_v1::Anchor,
    pub keyboard: zwlr_layer_surface_v1::KeyboardInteractivity,
    pub zone: i32,
    /// Kept from the edges it is anchored to.
    pub margin: i32,
    /// Opens a popup when pressed on.
    pub popup: bool,
    /// The popup holds the pointer, as menus do.
    pub menu: bool,
}

impl Default for Layered {
    fn default() -> Self {
        Self {
            layer: zwlr_layer_shell_v1::Layer::Top,
            anchor: zwlr_layer_surface_v1::Anchor::empty(),
            keyboard: zwlr_layer_surface_v1::KeyboardInteractivity::None,
            zone: 0,
            margin: 0,
            popup: false,
            menu: false,
        }
    }
}

/// How a window holds the pointer, over pointer-constraints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Holding {
    Locked,
    /// Locked, saying it draws the pointer at this point of its surface.
    LockedDrawingAt(f64, f64),
    Confined,
}

impl Solid {
    pub fn new(app_id: &str, color: u32) -> Self {
        Self {
            app_id: app_id.to_owned(),
            title: app_id.to_owned(),
            color,
            size: (400, 300),
            decorations: Decorations::Server,
            margin: 0,
            shadow: None,
            child: None,
            min_size: None,
            max_size: None,
            resizing: Vec::new(),
            held_sizes_only: false,
            stays_open: false,
            own_maximize: false,
            overhang: None,
            modal: false,
            input: false,
            inhibit_shortcuts: false,
            inhibit_idle: false,
            menu: false,
            forged_menu: false,
            keeps_dismissed_menu: false,
            pointer: false,
            pen: false,
            pen_cursor: None,
            relative: false,
            stamped: false,
            gestures: false,
            text_field: false,
            old_text_field: false,
            newer_text_field: false,
            asking_for_keys: false,
            own_keys: false,
            keypad_field: false,
            text_cursor: TEXT_CURSOR,
            text_cursor_following: false,
            pointing_popup: false,
            touch_context_popup: false,
            moving_on_touch: false,
            moving_once_dragged: false,
            filling_bounds: false,
            touchless: false,
            holding: None,
            holding_at_once: false,
            warp: None,
            layered: None,
            tearing: false,
            content: None,
            icon_name: None,
            tag: None,
            started_with: None,
            stream: None,
            icon_color: None,
            icon_sides: vec![16],
            icon_memory_reused: false,
            tint: None,
            dmabuf: false,
            yuv: None,
            said: None,
            explicit_sync: false,
            single_pixel: false,
            presentation: false,
            scales: false,
            fullscreen_on: None,
            maximized_at_start: false,
            keeps_size: false,
            draws_least: false,
            cell: None,
            frames: false,
            playing: false,
            lag: 0,
            geometry_first: false,
            on_subsurface: false,
            frames_on_subsurface: false,
            tearing_on_subsurface: false,
            cursor: None,
            color_space: None,
        }
    }

    pub fn cursor(mut self, image: PointerImage) -> Self {
        self.input = true;
        self.cursor = Some(image);
        self
    }

    pub fn single_pixel(mut self) -> Self {
        self.single_pixel = true;
        self
    }

    pub fn hearing_presentation(mut self) -> Self {
        self.input = true;
        self.presentation = true;
        self
    }

    pub fn hearing_scales(mut self) -> Self {
        self.input = true;
        self.scales = true;
        self
    }

    pub fn fullscreen_on(mut self, output: &str) -> Self {
        self.fullscreen_on = Some(output.to_owned());
        self
    }

    pub fn maximized_at_start(mut self) -> Self {
        self.maximized_at_start = true;
        self
    }

    pub fn keeping_size(mut self) -> Self {
        self.keeps_size = true;
        self
    }

    pub fn in_cells_of(mut self, cell: i32) -> Self {
        self.cell = Some(cell);
        self
    }

    pub fn hearing_frames(mut self) -> Self {
        self.input = true;
        self.frames = true;
        self
    }

    pub fn lagging(mut self, frames: u32) -> Self {
        self.frames = true;
        self.lag = frames;
        self
    }

    pub fn on_subsurface(mut self) -> Self {
        self.on_subsurface = true;
        self
    }

    pub fn paced_on_subsurface(mut self) -> Self {
        self.on_subsurface = true;
        self.frames_on_subsurface = true;
        self
    }

    pub fn tearing_on_subsurface(mut self) -> Self {
        self.on_subsurface = true;
        self.tearing_on_subsurface = true;
        self
    }

    pub fn geometry_first(mut self) -> Self {
        self.geometry_first = true;
        self
    }

    pub fn playing(mut self) -> Self {
        self.frames = true;
        self.playing = true;
        self
    }

    pub fn dmabuf(mut self) -> Self {
        self.dmabuf = true;
        self
    }

    /// In buffers on the GPU of NV12: the same `y`, `u` and `v` everywhere.
    pub fn nv12(mut self, yuv: [u8; 3]) -> Self {
        self.dmabuf = true;
        self.yuv = Some(Samples::Nv12(yuv));
        self
    }

    /// In buffers on the GPU of P010: the same ten-bit `y`, `u` and `v`
    /// everywhere.
    pub fn p010(mut self, yuv: [u16; 3]) -> Self {
        self.dmabuf = true;
        self.yuv = Some(Samples::P010(yuv));
        self
    }

    /// Saying its buffers' colors are held in `coefficients` and `range`.
    pub fn said(
        mut self,
        coefficients: wp_color_representation_surface_v1::Coefficients,
        range: wp_color_representation_surface_v1::Range,
    ) -> Self {
        self.said = Some((coefficients, range));
        self
    }

    pub fn explicit_sync(mut self) -> Self {
        self.dmabuf = true;
        self.explicit_sync = true;
        self.input = true;
        self
    }

    pub fn tint(mut self, argb: u32) -> Self {
        self.tint = Some(argb);
        self
    }

    pub fn tagged(mut self, tag: &str) -> Self {
        self.tag = Some(tag.to_owned());
        self
    }

    pub fn started_with(mut self, token: &str) -> Self {
        self.started_with = Some(token.to_owned());
        self
    }

    pub fn icon(mut self, name: &str) -> Self {
        self.icon_name = Some(name.to_owned());
        self
    }

    pub fn icon_color(mut self, color: u32) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// Supplies icon buffers at these pixel sizes instead of the default 16.
    pub fn icon_sides(mut self, sides: &[i32]) -> Self {
        self.icon_sides = sides.to_vec();
        self
    }

    pub fn icon_memory_reused(mut self) -> Self {
        self.icon_memory_reused = true;
        self
    }

    pub fn color_space(mut self, space: ColorSpace) -> Self {
        self.color_space = Some(space);
        self
    }

    pub fn tearing(mut self) -> Self {
        self.tearing = true;
        self
    }

    pub fn content(mut self, content: wp_content_type_v1::Type) -> Self {
        self.content = Some(content);
        self
    }

    /// A layer surface instead of a window, hearing its input.
    pub fn layered(mut self, layered: Layered) -> Self {
        self.layered = Some(layered);
        self.input = true;
        self
    }

    pub fn size(mut self, width: i32, height: i32) -> Self {
        self.size = (width, height);
        self
    }

    pub fn decorations(mut self, decorations: Decorations) -> Self {
        self.decorations = decorations;
        self
    }

    pub fn margin(mut self, margin: i32) -> Self {
        self.margin = margin;
        self
    }

    pub fn shadow(mut self, color: u32) -> Self {
        self.shadow = Some(color);
        self
    }

    pub fn with_child(mut self) -> Self {
        self.child = Some(Child::Plain);
        self
    }

    pub fn min_size(mut self, width: i32, height: i32) -> Self {
        self.min_size = Some((width, height));
        self
    }

    /// Lets itself be made no smaller than this, and draws at least this
    /// large whatever it is asked.
    pub fn min_size_drawn(mut self, width: i32, height: i32) -> Self {
        self.min_size = Some((width, height));
        self.draws_least = true;
        self
    }

    pub fn max_size(mut self, width: i32, height: i32) -> Self {
        self.max_size = Some((width, height));
        self
    }

    /// Takes the next of `sizes` by itself on each key it hears.
    pub fn resizing_on_keys(mut self, sizes: &[(i32, i32)]) -> Self {
        self.input = true;
        self.resizing = sizes.to_vec();
        self
    }

    pub fn modal(mut self) -> Self {
        self.modal = true;
        self
    }

    pub fn taking_only_held_sizes(mut self) -> Self {
        self.held_sizes_only = true;
        self
    }

    pub fn staying_open(mut self) -> Self {
        self.stays_open = true;
        self
    }

    pub fn with_own_maximize_button(mut self) -> Self {
        self.own_maximize = true;
        self.input = true;
        self
    }

    pub fn with_overhang(mut self, color: u32) -> Self {
        self.overhang = Some(color);
        self
    }

    pub fn with_input(mut self) -> Self {
        self.input = true;
        self
    }

    pub fn with_menu(mut self) -> Self {
        self.menu = true;
        self.with_input()
    }

    pub fn keeping_dismissed_menu(mut self) -> Self {
        self.keeps_dismissed_menu = true;
        self.with_menu()
    }

    pub fn with_forged_menu(mut self) -> Self {
        self.forged_menu = true;
        self.with_menu()
    }

    pub fn inhibiting_shortcuts(mut self) -> Self {
        self.input = true;
        self.inhibit_shortcuts = true;
        self
    }

    /// Shows the machine `name` on a stream workspace, with the keyboard
    /// and pointer as the stream client takes them.
    pub fn streaming(mut self, name: &str) -> Self {
        self.stream = Some(name.to_owned());
        self.pointer = true;
        self.inhibiting_shortcuts()
    }

    pub fn hearing_pointer(mut self) -> Self {
        self.input = true;
        self.pointer = true;
        self
    }

    pub fn hearing_pen(mut self) -> Self {
        self.input = true;
        self.pen = true;
        self
    }

    pub fn pen_cursor(mut self, shape: wp_cursor_shape_device_v1::Shape) -> Self {
        self.pen_cursor = Some(shape);
        self.hearing_pen()
    }

    pub fn hearing_input_timestamps(mut self) -> Self {
        self.stamped = true;
        self
    }

    pub fn hearing_relative_motion(mut self) -> Self {
        self.relative = true;
        self.hearing_pointer()
    }

    pub fn with_text_field(mut self) -> Self {
        self.text_field = true;
        self.with_input()
    }

    /// Has its text field's cursor `y` down its window.
    pub fn text_cursor_down(mut self, y: i32) -> Self {
        self.text_cursor.1 = y;
        self
    }

    /// Has its text field's cursor go across with a finger moving on it.
    pub fn text_cursor_following(mut self) -> Self {
        self.text_cursor_following = true;
        self
    }

    /// Has a popup point at its text field's line under a moving finger.
    pub fn pointing_popup(mut self) -> Self {
        self.pointing_popup = true;
        self
    }

    /// Opens an ungrabbed context-menu popup anchored around the touch point.
    pub fn touch_context_popup(mut self) -> Self {
        self.touch_context_popup = true;
        self.with_input()
    }

    pub fn moving_on_touch(mut self) -> Self {
        self.moving_on_touch = true;
        self
    }

    pub fn moving_once_dragged(mut self) -> Self {
        self.moving_once_dragged = true;
        self
    }

    pub fn filling_bounds(mut self) -> Self {
        self.filling_bounds = true;
        self
    }

    pub fn touchless(mut self) -> Self {
        self.touchless = true;
        self
    }

    pub fn with_old_text_field(mut self) -> Self {
        self.old_text_field = true;
        self.with_text_field()
    }

    pub fn with_newer_text_field(mut self) -> Self {
        self.newer_text_field = true;
        self.with_text_field()
    }

    pub fn asking_for_keys(mut self) -> Self {
        self.asking_for_keys = true;
        self
    }

    /// Has keys of its own on the screen, saying so over the second
    /// version of text-input 3.
    pub fn with_own_keys(mut self) -> Self {
        self.own_keys = true;
        self.with_newer_text_field()
    }

    pub fn with_keypad_field(mut self) -> Self {
        self.keypad_field = true;
        self.with_text_field()
    }

    pub fn hearing_gestures(mut self) -> Self {
        self.gestures = true;
        self.hearing_pointer()
    }

    pub fn holding_pointer(mut self, holding: Holding) -> Self {
        self.holding = Some(holding);
        self.hearing_relative_motion()
    }

    pub fn holding_pointer_at_once(mut self, holding: Holding) -> Self {
        self.holding_at_once = true;
        self.holding_pointer(holding)
    }

    pub fn warping_pointer_to(mut self, x: f64, y: f64) -> Self {
        self.warp = Some((x, y));
        self.hearing_pointer()
    }

    pub fn inhibiting_idle(mut self) -> Self {
        self.input = true;
        self.inhibit_idle = true;
        self
    }

    pub fn with_modal_child(mut self) -> Self {
        self.child = Some(Child::Modal);
        self
    }

    /// Connects over the stream and runs until its windows are closed or it
    /// is killed. It hears its input when made [`Solid::with_input`].
    pub fn run(self, stream: UnixStream) -> Running {
        Running::spawn(stream, move |stream, sender| {
            let sender = self.input.then_some(sender);
            client(self, stream, sender);
        })
    }
}

/// Activates a client's window with `token`, as an app started again
/// brings forward the window it has open.
pub fn activate(client: &Running, token: &str) {
    let Heard::Opened {
        surface,
        activation,
        ..
    } = client.heard().wait_for("the window", |heard| {
        matches!(
            heard,
            Heard::Opened {
                shell: Shell::Toplevel(_),
                ..
            }
        )
    })
    else {
        unreachable!()
    };
    activation
        .expect("xdg_activation_v1")
        .activate(token.to_owned(), &surface);
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    Connection::from_backend(backend)
        .flush()
        .expect("the activation sent");
}

/// Changes a client's layer surface from the test, and commits the change.
pub fn relayer(client: &Running, change: impl FnOnce(&zwlr_layer_surface_v1::ZwlrLayerSurfaceV1)) {
    let Heard::Opened {
        surface,
        shell: Shell::Layer(layer),
        ..
    } = client.heard().wait_for("the layer surface", |heard| {
        matches!(
            heard,
            Heard::Opened {
                shell: Shell::Layer(_),
                ..
            }
        )
    })
    else {
        unreachable!()
    };
    change(&layer);
    surface.commit();
    let backend = surface
        .backend()
        .upgrade()
        .expect("the client is connected");
    Connection::from_backend(backend)
        .flush()
        .expect("the change sent");
}

struct Window {
    surface: wl_surface::WlSurface,
    role: Role,
    objects: Vec<BufferObject<()>>,
    viewport: Option<wp_viewport::WpViewport>,
    representation: Option<wp_color_representation_surface_v1::WpColorRepresentationSurfaceV1>,
    color: u32,
    /// Asked for until configured otherwise.
    size: (i32, i32),
    configured: Option<(i32, i32)>,
    maximized: bool,
    drawn_size: Option<(i32, i32)>,
    lagged: u32,
    content: Option<(wl_surface::WlSurface, wl_subsurface::WlSubsurface)>,
    drawn: bool,
    closed: bool,
}

enum Role {
    Toplevel {
        xdg: xdg_surface::XdgSurface,
        toplevel: xdg_toplevel::XdgToplevel,
        decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
        dialog: Option<xdg_dialog_v1::XdgDialogV1>,
    },
    Layer(zwlr_layer_surface_v1::ZwlrLayerSurfaceV1),
    Popup {
        xdg: xdg_surface::XdgSurface,
        popup: xdg_popup::XdgPopup,
    },
}

impl Role {
    fn xdg(&self) -> Option<&xdg_surface::XdgSurface> {
        match self {
            Self::Toplevel { xdg, .. } | Self::Popup { xdg, .. } => Some(xdg),
            Self::Layer(_) => None,
        }
    }
}

struct Client {
    options: Solid,
    compositor: wl_compositor::WlCompositor,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: wl_shm::WlShm,
    wm_base: xdg_wm_base::XdgWmBase,
    decorations: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    layers: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    tearing: Option<wp_tearing_control_manager_v1::WpTearingControlManagerV1>,
    content_types: Option<wp_content_type_manager_v1::WpContentTypeManagerV1>,
    dialogs: Option<xdg_wm_dialog_v1::XdgWmDialogV1>,
    inhibitors:
        Option<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1>,
    idle_inhibitors: Option<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1>,
    icons: Option<xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1>,
    tags: Option<xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1>,
    activation: Option<XdgActivationV1>,
    streams: Option<MeridianStreamWorkspacesV1>,
    icon_memory: Option<File>,
    awaiting_frame: Vec<usize>,
    dmabufs: Option<(zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, GbmDevice<File>)>,
    representation: Option<wp_color_representation_manager_v1::WpColorRepresentationManagerV1>,
    explicit: Option<Explicit>,
    single_pixel: Option<(
        wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
        wp_viewporter::WpViewporter,
    )>,
    presentation: Option<wp_presentation::WpPresentation>,
    fractional_scales: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    cursor_shapes: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    colors: Option<wp_color_manager_v1::WpColorManagerV1>,
    cursor_surface: Option<wl_surface::WlSurface>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    constraints: Option<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1>,
    warper: Option<wp_pointer_warp_v1::WpPointerWarpV1>,
    relative_pointers: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1>,
    timestamps: Option<zwp_input_timestamps_manager_v1::ZwpInputTimestampsManagerV1>,
    gestures: Option<zwp_pointer_gestures_v1::ZwpPointerGesturesV1>,
    text_inputs: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    old_text_inputs: Option<zwp_text_input_manager_v1::ZwpTextInputManagerV1>,
    old_text_input: Option<zwp_text_input_v1::ZwpTextInputV1>,
    text_input: Option<zwp_text_input_v3::ZwpTextInputV3>,
    typing: Option<String>,
    composing: Option<String>,
    deleting: Option<(u32, u32)>,
    holds: bool,
    touch: Option<wl_touch::WlTouch>,
    xkb: Option<xkb::State>,
    heard: Option<Sender<Heard>>,
    windows: Vec<Window>,
    outputs: Vec<(wl_output::WlOutput, String)>,
    turns: Turns,
    to_move_by: Option<u32>,
}

#[expect(
    clippy::too_many_lines,
    reason = "the whole client, one event after another"
)]
fn client(options: Solid, stream: UnixStream, heard: Option<Sender<Heard>>) {
    let Ok(connection) = Connection::from_socket(stream) else {
        return;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<Client>(&connection) else {
        return;
    };
    let handle = queue.handle();
    let mut client = Client {
        compositor: globals.bind(&handle, 4..=6, ()).expect("wl_compositor"),
        subcompositor: globals.bind(&handle, 1..=1, ()).ok(),
        shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
        wm_base: globals.bind(&handle, 1..=6, ()).expect("xdg_wm_base"),
        decorations: globals.bind(&handle, 1..=1, ()).ok(),
        layers: globals.bind(&handle, 1..=4, ()).ok(),
        tearing: globals.bind(&handle, 1..=1, ()).ok(),
        content_types: globals.bind(&handle, 1..=1, ()).ok(),
        dialogs: globals.bind(&handle, 1..=1, ()).ok(),
        inhibitors: globals.bind(&handle, 1..=1, ()).ok(),
        idle_inhibitors: globals.bind(&handle, 1..=1, ()).ok(),
        icons: globals.bind(&handle, 1..=1, ()).ok(),
        tags: globals.bind(&handle, 1..=1, ()).ok(),
        activation: globals.bind(&handle, 1..=1, ()).ok(),
        streams: globals.bind(&handle, 1..=1, ()).ok(),
        icon_memory: None,
        awaiting_frame: Vec::new(),
        dmabufs: None,
        representation: None,
        explicit: None,
        single_pixel: None,
        presentation: None,
        fractional_scales: None,
        cursor_shapes: None,
        colors: None,
        cursor_surface: None,
        seat: heard
            .is_some()
            .then(|| globals.bind(&handle, 1..=9, ()).expect("wl_seat")),
        keyboard: None,
        pointer: None,
        constraints: globals.bind(&handle, 1..=1, ()).ok(),
        warper: globals.bind(&handle, 1..=1, ()).ok(),
        relative_pointers: globals.bind(&handle, 1..=1, ()).ok(),
        timestamps: globals.bind(&handle, 1..=1, ()).ok(),
        gestures: globals.bind(&handle, 1..=3, ()).ok(),
        text_inputs: globals
            .bind(
                &handle,
                1..=if options.newer_text_field { 2 } else { 1 },
                (),
            )
            .ok(),
        old_text_inputs: globals.bind(&handle, 1..=1, ()).ok(),
        old_text_input: None,
        text_input: None,
        typing: None,
        composing: None,
        deleting: None,
        holds: false,
        touch: None,
        xkb: None,
        heard,
        windows: Vec::new(),
        outputs: Vec::new(),
        turns: Turns::default(),
        to_move_by: None,
        options,
    };
    if client.options.color_space.is_some() {
        client.colors = Some(
            globals
                .bind(&handle, 1..=2, ())
                .expect("wp_color_manager_v1"),
        );
    }
    if client.options.single_pixel {
        client.single_pixel = Some((
            globals
                .bind(&handle, 1..=1, ())
                .expect("wp_single_pixel_buffer_manager_v1"),
            globals.bind(&handle, 1..=1, ()).expect("wp_viewporter"),
        ));
    }
    if client.options.presentation {
        client.presentation = Some(globals.bind(&handle, 1..=2, ()).expect("wp_presentation"));
    }
    client.take_tablets(&globals, &handle);
    if !client.listen_for_outputs(&globals, &mut queue) {
        return;
    }
    if matches!(client.options.cursor, Some(PointerImage::Shape(_)))
        || client.options.pen_cursor.is_some()
    {
        client.cursor_shapes = Some(
            globals
                .bind(&handle, 1..=1, ())
                .expect("wp_cursor_shape_manager_v1"),
        );
    }
    if client.options.dmabuf {
        let manager = globals
            .bind(&handle, 3..=5, ())
            .expect("zwp_linux_dmabuf_v1");
        client.dmabufs = Some((manager, render_node()));
    }
    if client.options.said.is_some() {
        client.representation = Some(
            globals
                .bind(&handle, 1..=1, ())
                .expect("wp_color_representation_manager_v1"),
        );
    }
    if client.options.explicit_sync {
        client.explicit = Some(Explicit::new(&client, &globals, &handle));
    }
    match client.options.layered {
        Some(layered) => client.open_layer(&handle, layered),
        None => client.open(&handle, None),
    }
    while client.windows.iter().any(|window| !window.closed) {
        if client.options.child.is_some()
            && client.windows.len() == 1
            && client.windows[0].drawn
            && let Role::Toplevel { toplevel, .. } = &client.windows[0].role
        {
            let parent = toplevel.clone();
            client.open(&handle, Some(&parent));
        }
        let turns = client.turns.clone();
        if turns.dispatch(&mut queue, &mut client).is_err() {
            return;
        }
    }
    let _ = connection.flush();
}

impl Client {
    fn listen_for_outputs(&mut self, globals: &GlobalList, queue: &mut EventQueue<Self>) -> bool {
        let handle = queue.handle();
        if self.options.scales {
            self.fractional_scales = Some(
                globals
                    .bind(&handle, 1..=1, ())
                    .expect("wp_fractional_scale_manager_v1"),
            );
        } else if self.options.fullscreen_on.is_none() {
            return true;
        }
        // Entering an output is told by the client's own object for it.
        globals.contents().with_list(|list| {
            for global in list.iter().filter(|global| global.interface == "wl_output") {
                globals.registry().bind::<wl_output::WlOutput, _, _>(
                    global.name,
                    global.version.min(4),
                    &handle,
                    (),
                );
            }
        });
        self.options.fullscreen_on.is_none() || queue.roundtrip(self).is_ok()
    }

    fn window_surface(&self, handle: &QueueHandle<Self>) -> wl_surface::WlSurface {
        let surface = self.compositor.create_surface(handle, self.turns.clone());
        if let Some(scales) = &self.fractional_scales {
            scales.get_fractional_scale(&surface, handle, ());
        }
        surface
    }

    fn limit(&self, toplevel: &xdg_toplevel::XdgToplevel) {
        if let Some((width, height)) = self.options.min_size {
            toplevel.set_min_size(width, height);
        }
        if let Some((width, height)) = self.options.max_size {
            toplevel.set_max_size(width, height);
        }
    }

    fn stream_on(&self, toplevel: &xdg_toplevel::XdgToplevel, handle: &QueueHandle<Self>) {
        let Some(name) = &self.options.stream else {
            return;
        };
        let streams = self
            .streams
            .as_ref()
            .expect("meridian_stream_workspaces_v1");
        toplevel.set_fullscreen(None);
        let workspace = streams.get_stream_workspace(toplevel, name.clone(), handle, ());
        self.hear(Heard::StreamWorkspace(workspace));
    }

    fn open(&mut self, handle: &QueueHandle<Self>, parent: Option<&xdg_toplevel::XdgToplevel>) {
        let index = self.windows.len();
        let surface = self.window_surface(handle);
        let xdg = self.wm_base.get_xdg_surface(&surface, handle, index);
        let toplevel = xdg.get_toplevel(handle, index);
        toplevel.set_app_id(self.options.app_id.clone());
        let child = parent.is_some();
        toplevel.set_title(if child {
            "Dialog".to_owned()
        } else {
            self.options.title.clone()
        });
        toplevel.set_parent(parent);
        if !child {
            self.limit(&toplevel);
        }
        let fullscreen_on = self.options.fullscreen_on.as_ref().filter(|_| !child);
        if let Some((output, _)) =
            fullscreen_on.and_then(|name| self.outputs.iter().find(|(_, named)| named == name))
        {
            toplevel.set_fullscreen(Some(output));
        }
        if self.options.maximized_at_start && !child {
            toplevel.set_maximized();
        }
        if !child {
            self.stream_on(&toplevel, handle);
        }
        let modal = if child {
            self.options.child == Some(Child::Modal)
        } else {
            self.options.modal
        };
        let dialog = modal.then(|| {
            let dialogs = self.dialogs.as_ref().expect("xdg_wm_dialog_v1");
            let dialog = dialogs.get_xdg_dialog(&toplevel, handle, ());
            dialog.set_modal();
            dialog
        });
        let decoration = self.decorations.as_ref().and_then(|manager| {
            let mode = match self.options.decorations {
                Decorations::Server => zxdg_toplevel_decoration_v1::Mode::ServerSide,
                Decorations::ClientAsked => zxdg_toplevel_decoration_v1::Mode::ClientSide,
                Decorations::Client | Decorations::Rounded => return None,
            };
            let decoration = manager.get_toplevel_decoration(&toplevel, handle, ());
            decoration.set_mode(mode);
            Some(decoration)
        });
        if !child {
            self.describe(&surface, handle);
        }
        if self.options.inhibit_shortcuts
            && !child
            && let (Some(inhibitors), Some(seat)) = (&self.inhibitors, &self.seat)
        {
            inhibitors.inhibit_shortcuts(&surface, seat, handle, ());
        }
        if !child {
            self.introduce(&toplevel, &surface, handle);
        }
        if self.options.inhibit_idle && !child {
            let inhibitors = self
                .idle_inhibitors
                .as_ref()
                .expect("zwp_idle_inhibit_manager_v1");
            let inhibitor = inhibitors.create_inhibitor(&surface, handle, ());
            self.hear(Heard::HoldingIdle(inhibitor));
        }
        surface.commit();
        self.hear(Heard::Opened {
            surface: surface.clone(),
            shell: Shell::Toplevel(toplevel.clone()),
            activation: self.activation.clone(),
        });
        self.windows.push(Window {
            surface,
            objects: Vec::new(),
            viewport: None,
            representation: None,
            role: Role::Toplevel {
                xdg,
                toplevel,
                decoration,
                dialog,
            },
            color: if child { 0xF0_F0F0 } else { self.options.color },
            size: if child { (200, 120) } else { self.options.size },
            configured: None,
            maximized: false,
            drawn_size: None,
            lagged: 0,
            content: None,
            drawn: false,
            closed: false,
        });
    }

    fn introduce(
        &mut self,
        toplevel: &xdg_toplevel::XdgToplevel,
        surface: &wl_surface::WlSurface,
        handle: &QueueHandle<Self>,
    ) {
        self.set_icon(toplevel, handle);
        if let Some(tag) = &self.options.tag {
            let tags = self.tags.as_ref().expect("xdg_toplevel_tag_manager_v1");
            tags.set_toplevel_tag(toplevel, tag.clone());
        }
        if let (Some(token), Some(activation)) = (&self.options.started_with, &self.activation) {
            activation.activate(token.clone(), surface);
        }
    }

    fn describe(&self, surface: &wl_surface::WlSurface, handle: &QueueHandle<Self>) {
        if let (Some(space), Some(colors)) = (self.options.color_space, &self.colors) {
            use wp_color_manager_v1::{Primaries, RenderIntent, TransferFunction};
            let (tf, primaries) = match space {
                ColorSpace::Pq => (TransferFunction::St2084Pq, Primaries::Bt2020),
                ColorSpace::Linear => (TransferFunction::ExtLinear, Primaries::Srgb),
                ColorSpace::Gamma22 => (TransferFunction::Gamma22, Primaries::Srgb),
            };
            let params = colors.create_parametric_creator(handle, ());
            params.set_tf_named(tf);
            params.set_primaries_named(primaries);
            let description = params.create(handle, ());
            colors
                .get_surface(surface, handle, ())
                .set_image_description(&description, RenderIntent::Perceptual);
            description.destroy();
        }
        if self.options.tearing
            && let Some(manager) = &self.tearing
        {
            let control = manager.get_tearing_control(surface, handle, ());
            control.set_presentation_hint(wp_tearing_control_v1::PresentationHint::Async);
        }
        if let Some(content) = self.options.content {
            self.content_types
                .as_ref()
                .expect("wp_content_type_manager_v1")
                .get_surface_content_type(surface, handle, ())
                .set_content_type(content);
        }
    }

    fn open_layer(&mut self, handle: &QueueHandle<Self>, layered: Layered) {
        use zwlr_layer_surface_v1::Anchor;
        let index = self.windows.len();
        let surface = self.window_surface(handle);
        let layer = self
            .layers
            .as_ref()
            .expect("zwlr_layer_shell_v1")
            .get_layer_surface(
                &surface,
                None,
                layered.layer,
                self.options.app_id.clone(),
                handle,
                index,
            );
        let (width, height) = self.options.size;
        let across = |sides: Anchor| layered.anchor.contains(sides);
        layer.set_size(
            if across(Anchor::Left | Anchor::Right) {
                0
            } else {
                width.unsigned_abs()
            },
            if across(Anchor::Top | Anchor::Bottom) {
                0
            } else {
                height.unsigned_abs()
            },
        );
        layer.set_anchor(layered.anchor);
        layer.set_exclusive_zone(layered.zone);
        self.describe(&surface, handle);
        let margin = layered.margin;
        layer.set_margin(margin, margin, margin, margin);
        layer.set_keyboard_interactivity(layered.keyboard);
        surface.commit();
        self.hear(Heard::Opened {
            surface: surface.clone(),
            shell: Shell::Layer(layer.clone()),
            activation: self.activation.clone(),
        });
        self.windows.push(Window {
            surface,
            objects: Vec::new(),
            viewport: None,
            representation: None,
            role: Role::Layer(layer),
            color: self.options.color,
            size: self.options.size,
            configured: None,
            maximized: false,
            drawn_size: None,
            lagged: 0,
            content: None,
            drawn: false,
            closed: false,
        });
    }

    fn point_popup(&mut self, handle: &QueueHandle<Self>, x: i32) {
        let (_, y, _, height) = self.options.text_cursor;
        let anchor = (x, y, 8, height);
        let popup = self.windows.iter().find_map(|window| match &window.role {
            Role::Popup { popup, .. } => Some(popup.clone()),
            _ => None,
        });
        let Some(popup) = popup else {
            self.open_popup(handle, 0, anchor);
            return;
        };
        let positioner = self.wm_base.create_positioner(handle, ());
        positioner.set_size(120, 80);
        positioner.set_anchor_rect(anchor.0, anchor.1, anchor.2, anchor.3);
        positioner.set_anchor(xdg_positioner::Anchor::BottomLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        popup.reposition(&positioner, 0);
        positioner.destroy();
    }

    fn open_popup(
        &mut self,
        handle: &QueueHandle<Self>,
        serial: u32,
        anchor: (i32, i32, i32, i32),
    ) {
        let (parent, layer) = match self.windows.first().map(|window| &window.role) {
            Some(Role::Toplevel { xdg, .. }) => (Some(xdg.clone()), None),
            Some(Role::Layer(layer)) => (None, Some(layer.clone())),
            _ => return,
        };
        let index = self.windows.len();
        let surface = self.compositor.create_surface(handle, self.turns.clone());
        let xdg = self.wm_base.get_xdg_surface(&surface, handle, index);
        let positioner = self.wm_base.create_positioner(handle, ());
        positioner.set_size(120, 80);
        positioner.set_anchor_rect(anchor.0, anchor.1, anchor.2, anchor.3);
        positioner.set_anchor(xdg_positioner::Anchor::BottomLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let popup = xdg.get_popup(parent.as_ref(), &positioner, handle, index);
        positioner.destroy();
        if let Some(layer) = layer {
            layer.get_popup(&popup);
        }
        let menu = self.options.menu || self.options.layered.is_some_and(|layered| layered.menu);
        if let (Some(seat), true) = (&self.seat, menu) {
            let serial = if self.options.forged_menu {
                serial.wrapping_add(1000)
            } else {
                serial
            };
            popup.grab(seat, serial);
        }
        surface.commit();
        self.windows.push(Window {
            surface,
            objects: Vec::new(),
            viewport: None,
            representation: None,
            role: Role::Popup { xdg, popup },
            color: 0xF0_F0F0,
            size: (120, 80),
            configured: None,
            maximized: false,
            drawn_size: None,
            lagged: 0,
            content: None,
            drawn: false,
            closed: false,
        });
    }

    fn set_icon(&mut self, toplevel: &xdg_toplevel::XdgToplevel, handle: &QueueHandle<Self>) {
        let (name, color) = (&self.options.icon_name, self.options.icon_color);
        if name.is_none() && color.is_none() {
            return;
        }
        let manager = self.icons.as_ref().expect("xdg_toplevel_icon_manager_v1");
        let icon = manager.create_icon(handle, ());
        if let Some(name) = name {
            icon.set_name(name.clone());
        }
        let sides = color.map_or(&[][..], |_| self.options.icon_sides.as_slice());
        let buffers: Vec<_> = sides
            .iter()
            .zip(std::iter::repeat(color.unwrap_or_default()))
            .map(|(&side, color)| {
                let pixels: Vec<u8> = (0..side * side)
                    .flat_map(|_| (0xFF00_0000 | color).to_le_bytes())
                    .collect();
                let mut file = tempfile::tempfile().expect("a file for shared memory");
                file.write_all(&pixels).expect("pixels written");
                let pool = self
                    .shm
                    .create_pool(file.as_fd(), side * side * 4, handle, ());
                let buffer = pool.create_buffer(
                    0,
                    side,
                    side,
                    side * 4,
                    wl_shm::Format::Argb8888,
                    handle,
                    (),
                );
                pool.destroy();
                icon.add_buffer(&buffer, 1);
                (buffer, file)
            })
            .collect();
        manager.set_icon(toplevel, Some(&icon));
        icon.destroy();
        // The icon is the window's from here, its buffers free to go.
        for (buffer, file) in buffers {
            buffer.destroy();
            if self.options.icon_memory_reused {
                self.icon_memory = Some(file);
            }
        }
    }

    fn set_cursor(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        serial: u32,
        handle: &QueueHandle<Self>,
    ) {
        match self.options.cursor {
            None => {}
            Some(PointerImage::Hidden) => pointer.set_cursor(serial, None, 0, 0),
            Some(PointerImage::Shape(shape)) => {
                let shapes = self
                    .cursor_shapes
                    .as_ref()
                    .expect("wp_cursor_shape_manager_v1");
                let device = shapes.get_pointer(pointer, handle, ());
                device.set_shape(serial, shape);
                device.destroy();
            }
            Some(PointerImage::Square(color) | PointerImage::SquareMoved(color, ..)) => {
                let surface = self
                    .cursor_surface
                    .get_or_insert_with(|| {
                        self.compositor.create_surface(handle, self.turns.clone())
                    })
                    .clone();
                let pixels: Vec<u8> = (0..SQUARE * SQUARE)
                    .flat_map(|_| (0xFF00_0000 | color).to_le_bytes())
                    .collect();
                let mut file = tempfile::tempfile().expect("a file for the cursor");
                file.write_all(&pixels).expect("the cursor written");
                let pool = self
                    .shm
                    .create_pool(file.as_fd(), SQUARE * SQUARE * 4, handle, ());
                let buffer = pool.create_buffer(
                    0,
                    SQUARE,
                    SQUARE,
                    SQUARE * 4,
                    wl_shm::Format::Argb8888,
                    handle,
                    (),
                );
                pool.destroy();
                surface.attach(Some(&buffer), 0, 0);
                surface.damage_buffer(0, 0, SQUARE, SQUARE);
                surface.commit();
                pointer.set_cursor(serial, Some(&surface), 0, 0);
                if let Some(PointerImage::SquareMoved(_, dx, dy)) = self.options.cursor {
                    if surface.version() >= 5 {
                        surface.offset(dx, dy);
                        surface.attach(Some(&buffer), 0, 0);
                    } else {
                        surface.attach(Some(&buffer), dx, dy);
                    }
                    surface.damage_buffer(0, 0, SQUARE, SQUARE);
                    surface.commit();
                }
            }
        }
    }

    fn buffer(
        &mut self,
        index: usize,
        (width, height): (i32, i32),
        pixels: &[u8],
        handle: &QueueHandle<Self>,
    ) -> wl_buffer::WlBuffer {
        let window = &mut self.windows[index];
        if let Some((buffers, viewporter)) = &self.single_pixel {
            let channel = |shift: u32| (window.color >> shift & 0xFF) * (u32::MAX / 0xFF);
            let buffer = buffers.create_u32_rgba_buffer(
                channel(16),
                channel(8),
                channel(0),
                u32::MAX,
                handle,
                (),
            );
            let viewport = window
                .viewport
                .get_or_insert_with(|| viewporter.get_viewport(&window.surface, handle, ()));
            viewport.set_destination(width, height);
            return buffer;
        }
        if let (Some(manager), Some((coefficients, range))) =
            (&self.representation, self.options.said)
        {
            let object = window
                .representation
                .get_or_insert_with(|| manager.get_surface(&window.surface, handle, ()));
            object.set_coefficients_and_range(coefficients, range);
        }
        if let Some((manager, device)) = &self.dmabufs {
            let (buffer, object) = match self.options.yuv {
                Some(samples) => yuv(manager, device, (width, height), samples, handle),
                None => dmabuf(manager, device, (width, height), pixels, handle),
            };
            window.objects.push(object);
            return buffer;
        }
        let stride = width * 4;
        let mut file = tempfile::tempfile().expect("a file for shared memory");
        file.write_all(pixels).expect("pixels written");
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * height, handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            handle,
            (),
        );
        pool.destroy();
        buffer
    }

    fn overhang(
        &self,
        parent: &wl_surface::WlSurface,
        (x, y): (i32, i32),
        handle: &QueueHandle<Self>,
    ) {
        const SIDE: i32 = 80;
        let (Some(color), Some(subcompositor)) = (self.options.overhang, &self.subcompositor)
        else {
            return;
        };
        let surface = self.compositor.create_surface(handle, self.turns.clone());
        let overhang = subcompositor.get_subsurface(&surface, parent, handle, ());
        overhang.set_position(x - SIDE / 2, y - SIDE / 2);
        overhang.set_desync();
        let pixels = (0xFF00_0000 | color)
            .to_le_bytes()
            .repeat((SIDE * SIDE) as usize);
        let stride = SIDE * 4;
        let mut file = tempfile::tempfile().expect("a file for shared memory");
        file.write_all(&pixels).expect("pixels written");
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * SIDE, handle, ());
        let buffer =
            pool.create_buffer(0, SIDE, SIDE, stride, wl_shm::Format::Argb8888, handle, ());
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, SIDE, SIDE);
        surface.commit();
    }

    fn draw_on_subsurface(
        &mut self,
        index: usize,
        (width, height): (i32, i32),
        pixels: &[u8],
        handle: &QueueHandle<Self>,
    ) {
        let Some(subcompositor) = &self.subcompositor else {
            return;
        };
        if self.windows[index].content.is_none() {
            let surface = self.compositor.create_surface(handle, self.turns.clone());
            let subsurface =
                subcompositor.get_subsurface(&surface, &self.windows[index].surface, handle, ());
            if self.options.tearing_on_subsurface
                && let Some(manager) = &self.tearing
            {
                let control = manager.get_tearing_control(&surface, handle, ());
                control.set_presentation_hint(wp_tearing_control_v1::PresentationHint::Async);
            }
            self.windows[index].content = Some((surface, subsurface));
        }
        let stride = width * 4;
        let mut file = tempfile::tempfile().expect("a file for shared memory");
        file.write_all(pixels).expect("pixels written");
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * height, handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            if pixels.chunks(4).all(|pixel| pixel[3] == 0xFF) {
                wl_shm::Format::Xrgb8888
            } else {
                wl_shm::Format::Argb8888
            },
            handle,
            (),
        );
        pool.destroy();
        let Some((surface, _)) = &self.windows[index].content else {
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        if self.options.frames && self.options.frames_on_subsurface {
            ask_frame(&mut self.awaiting_frame, surface, index, handle);
        }
        surface.commit();
    }

    fn press_own_maximize(&mut self, handle: &QueueHandle<Self>) {
        let own = self.options.size;
        let window = &mut self.windows[0];
        let Role::Toplevel { toplevel, .. } = &window.role else {
            return;
        };
        if window.maximized {
            toplevel.unset_maximized();
            window.size = own;
        } else {
            toplevel.set_maximized();
            window.size = (4000, 3000);
        }
        window.configured = None;
        self.draw(0, handle);
    }

    fn sizes(&mut self, index: usize) -> ((i32, i32), (i32, i32)) {
        let lag = self.options.lag;
        let (keeps_size, cell) = (self.options.keeps_size, self.options.cell);
        let window = &mut self.windows[index];
        let asked = match window.configured {
            Some((width, height)) if width > 0 && height > 0 => (width, height),
            _ if keeps_size => window.drawn_size.unwrap_or(window.size),
            _ => window.size,
        };
        let asked = cell.map_or(asked, |cell| (asked.0 / cell * cell, asked.1 / cell * cell));
        let asked = match self.options.min_size.filter(|_| self.options.draws_least) {
            Some((width, height)) => (asked.0.max(width), asked.1.max(height)),
            None => asked,
        };
        let size = match window.drawn_size {
            Some(drawn) if drawn != asked && window.lagged < lag => {
                window.lagged += 1;
                drawn
            }
            _ => {
                window.lagged = 0;
                asked
            }
        };
        window.drawn_size = Some(size);
        (asked, size)
    }

    fn draw(&mut self, index: usize, handle: &QueueHandle<Self>) {
        let margin = self.options.margin;
        let rounded = self.options.decorations == Decorations::Rounded;
        let tint = self.options.tint;
        let shadow = self.options.shadow;
        let (geometry, (width, height)) = self.sizes(index);
        let window = &mut self.windows[index];
        let (buffer_width, buffer_height) = (width + 2 * margin, height + 2 * margin);
        let mut pixels = Vec::with_capacity((buffer_width * 4 * buffer_height) as usize);
        for y in 0..buffer_height {
            for x in 0..buffer_width {
                let inside = x >= margin
                    && y >= margin
                    && x < margin + width
                    && y < margin + height
                    && !(rounded && outside_corner(x - margin, y - margin, width, height));
                let in_margin =
                    x < margin || y < margin || x >= margin + width || y >= margin + height;
                let pixel = if inside {
                    tint.unwrap_or(0xFF00_0000 | window.color)
                } else if in_margin || rounded {
                    // Toolkits shade the corners they leave clear too.
                    shadow.map_or(0, |color| 0xFF00_0000 | color)
                } else {
                    0
                };
                pixels.extend_from_slice(&pixel.to_le_bytes());
            }
        }
        if !window.drawn && index == 0 {
            let surface = window.surface.clone();
            self.overhang(&surface, (margin + width, margin + height), handle);
        }
        let on_subsurface = self.options.on_subsurface;
        let (pixels, buffer_width, buffer_height) = if on_subsurface {
            self.draw_on_subsurface(index, (buffer_width, buffer_height), &pixels, handle);
            let (width, height) = (geometry.0 + 2 * margin, geometry.1 + 2 * margin);
            (vec![0; (width * height * 4) as usize], width, height)
        } else {
            (pixels, buffer_width, buffer_height)
        };
        let buffer = self.buffer(index, (buffer_width, buffer_height), &pixels, handle);
        let window = &mut self.windows[index];
        if let Some(xdg) = window.role.xdg() {
            let (width, height) = if self.options.geometry_first || on_subsurface {
                geometry
            } else {
                (width, height)
            };
            xdg.set_window_geometry(margin, margin, width, height);
        }
        // What the compositor tells a rounded client-side window by.
        let opaque = self.compositor.create_region(handle, ());
        opaque.add(margin, margin, width, height);
        if rounded {
            let (right, bottom) = (margin + width - RADIUS, margin + height - RADIUS);
            for (x, y) in [
                (margin, margin),
                (right, margin),
                (margin, bottom),
                (right, bottom),
            ] {
                opaque.subtract(x, y, RADIUS, RADIUS);
            }
        }
        if tint.is_none_or(|tint| tint >> 24 == 0xFF) && !on_subsurface {
            window.surface.set_opaque_region(Some(&opaque));
        }
        opaque.destroy();
        if let Some(explicit) = &mut self.explicit {
            explicit.points(&window.surface, handle);
        }
        window.surface.attach(Some(&buffer), 0, 0);
        window
            .surface
            .damage_buffer(0, 0, buffer_width, buffer_height);
        if let Some(presentation) = &self.presentation {
            presentation.feedback(&window.surface, handle, ());
        }
        if self.options.frames && !self.options.frames_on_subsurface {
            ask_frame(&mut self.awaiting_frame, &window.surface, index, handle);
        }
        window.surface.commit();
        let first = !window.drawn;
        let popup = matches!(window.role, Role::Popup { .. });
        window.drawn = true;
        if first
            && !popup
            && self.options.holding_at_once
            && let Some(pointer) = self.pointer.clone()
        {
            let surface = window.surface.clone();
            self.hold(&pointer, &surface, handle);
        }
        match (first, popup) {
            (true, true) => self.hear(Heard::PopupShown),
            (true, false) => self.hear(Heard::Drawn),
            _ => {}
        }
    }
}

/// The first GPU's render node, which the compositor draws on too.
pub fn render_node() -> GbmDevice<File> {
    GbmDevice::new(render_node_file()).expect("GBM on the render node")
}

pub fn render_node_file() -> File {
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .expect("/dev/dri")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    let node = nodes.first().expect("a render node");
    File::options()
        .read(true)
        .write(true)
        .open(node)
        .expect("the render node opens")
}

/// A linear buffer on the GPU holding the pixels, argb8888 rows packed
/// tight, handed over as a dmabuf.
pub fn dmabuf<D>(
    manager: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    device: &GbmDevice<File>,
    (width, height): (i32, i32),
    pixels: &[u8],
    handle: &QueueHandle<D>,
) -> (wl_buffer::WlBuffer, BufferObject<()>)
where
    D: Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()>
        + Dispatch<wl_buffer::WlBuffer, ()>
        + 'static,
{
    let (w, h) = (width.unsigned_abs(), height.unsigned_abs());
    let mut object = device
        .create_buffer_object_with_modifiers2::<()>(
            w,
            h,
            GbmFormat::Argb8888,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a buffer on the GPU");
    let row = w as usize * 4;
    object
        .map_mut(0, 0, w, h, |mapped| {
            let stride = mapped.stride() as usize;
            let rows = mapped.buffer_mut().chunks_mut(stride);
            for (target, source) in rows.zip(pixels.chunks(row)) {
                target[..row].copy_from_slice(source);
            }
        })
        .expect("the buffer mapped");
    let fd = object.fd_for_plane(0).expect("the buffer's dmabuf");
    let modifier = u64::from(object.modifier());
    let params = manager.create_params(handle, ());
    params.add(
        fd.as_fd(),
        0,
        object.offset(0),
        object.stride_for_plane(0),
        (modifier >> 32) as u32,
        (modifier & 0xFFFF_FFFF) as u32,
    );
    let buffer = params.create_immed(
        width,
        height,
        GbmFormat::Argb8888 as u32,
        zwp_linux_buffer_params_v1::Flags::empty(),
        handle,
        (),
    );
    params.destroy();
    (buffer, object)
}

/// One luma and chroma everywhere in a YUV buffer.
#[derive(Debug, Clone, Copy)]
pub enum Samples {
    Nv12([u8; 3]),
    /// Ten bits a sample, each in the top of sixteen.
    P010([u16; 3]),
}

impl Samples {
    fn fourcc(self) -> u32 {
        match self {
            Self::Nv12(_) => GbmFormat::Nv12 as u32,
            Self::P010(_) => GbmFormat::P010 as u32,
        }
    }

    fn bytes(self) -> (Vec<u8>, Vec<u8>) {
        match self {
            Self::Nv12([luma, cb, cr]) => (vec![luma], vec![cb, cr]),
            Self::P010([luma, cb, cr]) => {
                let held = |sample: u16| (sample << 6).to_le_bytes();
                (held(luma).to_vec(), [held(cb), held(cr)].concat())
            }
        }
    }
}

/// A linear YUV buffer on the GPU of one `samples`, its chroma in the same
/// file after its luma, as a video decoder lays one out.
pub fn yuv<D>(
    manager: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    device: &GbmDevice<File>,
    (width, height): (i32, i32),
    samples: Samples,
    handle: &QueueHandle<D>,
) -> (wl_buffer::WlBuffer, BufferObject<()>)
where
    D: Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()>
        + Dispatch<wl_buffer::WlBuffer, ()>
        + 'static,
{
    let (luma, chroma) = samples.bytes();
    let (columns, lines) = (width.unsigned_abs(), height.unsigned_abs());
    let row_bytes = columns * luma.len() as u32;
    // Whole pages of rows between the planes, whatever the GPU's rows are.
    let rows = lines + lines / 2 + 4096 / row_bytes.max(1) + 2;
    let mut object = device
        .create_buffer_object_with_modifiers2::<()>(
            row_bytes,
            rows,
            GbmFormat::R8,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a buffer on the GPU");
    let stride = object.stride_for_plane(0) as usize;
    let chroma_at = (stride * lines as usize).next_multiple_of(4096);
    object
        .map_mut(0, 0, row_bytes, rows, |mapped| {
            let stride = mapped.stride() as usize;
            let bytes = mapped.buffer_mut();
            for row in bytes[..stride * lines as usize].chunks_mut(stride) {
                for sample in row[..row_bytes as usize].chunks_exact_mut(luma.len()) {
                    sample.copy_from_slice(&luma);
                }
            }
            let pairs = (columns as usize / 2) * chroma.len();
            for row in bytes[chroma_at..]
                .chunks_mut(stride)
                .take(lines as usize / 2)
            {
                for pair in row[..pairs].chunks_exact_mut(chroma.len()) {
                    pair.copy_from_slice(&chroma);
                }
            }
        })
        .expect("the buffer mapped");
    let fd = object.fd_for_plane(0).expect("the buffer's dmabuf");
    let params = manager.create_params(handle, ());
    for (plane, offset) in [(0, 0), (1, chroma_at as u32)] {
        params.add(fd.as_fd(), plane, offset, stride as u32, 0, 0);
    }
    let buffer = params.create_immed(
        width,
        height,
        samples.fourcc(),
        zwp_linux_buffer_params_v1::Flags::empty(),
        handle,
        (),
    );
    params.destroy();
    (buffer, object)
}

/// The first render node as the DRM device its syncobjs live on.
pub struct Node(pub File);

impl AsFd for Node {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Node {}
impl drm::control::Device for Node {}

struct Explicit {
    manager: wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
    node: Node,
    acquire: (
        syncobj::Handle,
        wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
    ),
    release: wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
    surfaces: Vec<(
        wl_surface::WlSurface,
        wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
    )>,
    point: u64,
}

impl Explicit {
    fn new(client: &Client, globals: &GlobalList, handle: &QueueHandle<Client>) -> Self {
        let manager: wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1 = globals
            .bind(handle, 1..=1, ())
            .expect("wp_linux_drm_syncobj_manager_v1");
        let node = Node(render_node_file());
        let timeline = || {
            let syncobj = node.create_syncobj(false).expect("a syncobj");
            let fd = node
                .syncobj_to_fd(syncobj, false)
                .expect("the syncobj shared");
            let timeline = manager.import_timeline(fd.as_fd(), handle, ());
            (syncobj, fd, timeline)
        };
        let (acquire, _, acquired) = timeline();
        let (_, released, release) = timeline();
        client.hear(Heard::Timeline(SharedTimeline(Arc::new(released))));
        Self {
            manager,
            node,
            acquire: (acquire, acquired),
            release,
            surfaces: Vec::new(),
            point: 0,
        }
    }

    fn points(&mut self, surface: &wl_surface::WlSurface, handle: &QueueHandle<Client>) {
        let index = self
            .surfaces
            .iter()
            .position(|(known, _)| known == surface)
            .unwrap_or_else(|| {
                let syncobj = self.manager.get_surface(surface, handle, ());
                self.surfaces.push((surface.clone(), syncobj));
                self.surfaces.len() - 1
            });
        let syncobj = &self.surfaces[index].1;
        self.point += 1;
        let (acquire, acquired) = &self.acquire;
        self.node
            .syncobj_timeline_signal(&[*acquire], &[self.point])
            .expect("the acquire point signalled");
        let (high, low) = ((self.point >> 32) as u32, self.point as u32);
        syncobj.set_acquire_point(acquired, high, low);
        syncobj.set_release_point(&self.release, high, low);
    }
}

/// A client's timeline, shared with the test.
#[derive(Debug, Clone)]
pub struct SharedTimeline(pub Arc<std::os::fd::OwnedFd>);

impl PartialEq for SharedTimeline {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

fn ask_frame(
    awaiting: &mut Vec<usize>,
    surface: &wl_surface::WlSurface,
    index: usize,
    handle: &QueueHandle<Client>,
) {
    if !awaiting.contains(&index) {
        surface.frame(handle, index);
        awaiting.push(index);
    }
}

fn outside_corner(x: i32, y: i32, width: i32, height: i32) -> bool {
    let dx = (RADIUS - x).max(x - (width - 1 - RADIUS)).max(0);
    let dy = (RADIUS - y).max(y - (height - 1 - RADIUS)).max(0);
    dx > 0 && dy > 0 && dx * dx + dy * dy > RADIUS * RADIUS
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, usize> for Client {
    fn event(
        client: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        &index: &usize,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            // Meridian took the icon in before it configured the window.
            if let Some(memory) = client.icon_memory.take() {
                let white = vec![0xFF; 16 * 16 * 4];
                memory.write_all_at(&white, 0).expect("the icon drawn over");
            }
            xdg.ack_configure(serial);
            client.draw(index, handle);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, usize> for Client {
    fn event(
        client: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                client.windows[index].maximized = states.as_chunks::<4>().0.iter().any(|&state| {
                    u32::from_ne_bytes(state) == u32::from(xdg_toplevel::State::Maximized)
                });
                let held = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter_map(|&state| {
                        xdg_toplevel::State::try_from(u32::from_ne_bytes(state)).ok()
                    })
                    .any(|state| {
                        use xdg_toplevel::State::{
                            Fullscreen, Maximized, Resizing, TiledBottom, TiledLeft, TiledRight,
                            TiledTop,
                        };
                        matches!(
                            state,
                            Maximized
                                | Fullscreen
                                | Resizing
                                | TiledLeft
                                | TiledRight
                                | TiledTop
                                | TiledBottom
                        )
                    });
                client.hear(Heard::Configured(width, height));
                if held || !client.options.held_sizes_only {
                    client.windows[index].configured = Some((width, height));
                }
            }
            xdg_toplevel::Event::ConfigureBounds { width, height }
                if client.options.filling_bounds && width > 0 && height > 0 =>
            {
                client.windows[index].size = (width, height);
            }
            xdg_toplevel::Event::WmCapabilities { capabilities } => {
                let can = |capability: xdg_toplevel::WmCapabilities| {
                    capabilities
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|&word| u32::from_ne_bytes(word) == u32::from(capability))
                };
                client.hear(Heard::Maximizable(can(
                    xdg_toplevel::WmCapabilities::Maximize,
                )));
                client.hear(Heard::Minimizable(can(
                    xdg_toplevel::WmCapabilities::Minimize,
                )));
            }
            xdg_toplevel::Event::Close if client.options.stays_open => {}
            xdg_toplevel::Event::Close => {
                let window = &mut client.windows[index];
                if let Role::Toplevel {
                    xdg,
                    toplevel,
                    decoration,
                    dialog,
                } = &mut window.role
                {
                    // Both have to go before the toplevel does.
                    if let Some(decoration) = decoration.take() {
                        decoration.destroy();
                    }
                    if let Some(dialog) = dialog.take() {
                        dialog.destroy();
                    }
                    toplevel.destroy();
                    xdg.destroy();
                }
                window.surface.destroy();
                window.closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, usize> for Client {
    fn event(
        client: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        &index: &usize,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                let side = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
                client.windows[index].configured = Some((side(width), side(height)));
                client.draw(index, handle);
            }
            zwlr_layer_surface_v1::Event::Closed => {
                let window = &mut client.windows[index];
                layer.destroy();
                window.surface.destroy();
                window.closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, usize> for Client {
    fn event(
        client: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure { width, height, .. } => {
                client.windows[index].configured = Some((width, height));
            }
            xdg_popup::Event::PopupDone => {
                client.hear(Heard::PopupDismissed);
                if client.options.keeps_dismissed_menu {
                    return;
                }
                let window = &mut client.windows[index];
                popup.destroy();
                if let Some(xdg) = window.role.xdg() {
                    xdg.destroy();
                }
                window.surface.destroy();
                window.closed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Client {
    fn event(
        _: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            buffer.destroy();
        }
    }
}

impl Client {
    fn ask_for_keys(&self, up: bool) {
        if let Some(field) = &self.old_text_input {
            if up {
                field.show_input_panel();
            } else {
                field.hide_input_panel();
            }
        } else if let Some(field) = self
            .text_input
            .as_ref()
            .filter(|field| field.version() >= 2)
        {
            if up {
                field.show_input_panel();
            } else {
                field.hide_input_panel();
            }
        }
    }

    fn hear_composed(&mut self) {
        if let Some((before, after)) = self.deleting.take() {
            self.hear(Heard::Deleted { before, after });
        }
        if let Some(text) = self.typing.take() {
            self.hear(Heard::Typed(text));
        }
        if let Some(text) = self.composing.take().filter(|text| !text.is_empty()) {
            self.hear(Heard::Composing(text));
        }
    }

    fn hear(&self, heard: Heard) {
        if let Some(sender) = &self.heard {
            let _ = sender.send(heard);
        }
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure {
            mode: WEnum::Value(mode),
        } = event
        {
            client.hear(Heard::Decorated(
                mode == zxdg_toplevel_decoration_v1::Mode::ServerSide,
            ));
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Client {
    fn event(
        client: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Keyboard) && client.keyboard.is_none() {
            let keyboard = seat.get_keyboard(handle, ());
            if client.options.stamped {
                client
                    .timestamps
                    .as_ref()
                    .expect("zwp_input_timestamps_manager_v1")
                    .get_keyboard_timestamps(&keyboard, handle, "keyboard");
            }
            client.keyboard = Some(keyboard);
            if client.options.old_text_field {
                client.old_text_input = Some(
                    client
                        .old_text_inputs
                        .as_ref()
                        .expect("zwp_text_input_manager_v1")
                        .create_text_input(handle, ()),
                );
            } else if client.options.text_field {
                client
                    .text_inputs
                    .as_ref()
                    .expect("zwp_text_input_manager_v3")
                    .get_text_input(seat, handle, ());
            }
        }
        if capabilities.contains(wl_seat::Capability::Pointer) && client.pointer.is_none() {
            let pointer = seat.get_pointer(handle, ());
            if client.options.stamped {
                client
                    .timestamps
                    .as_ref()
                    .expect("zwp_input_timestamps_manager_v1")
                    .get_pointer_timestamps(&pointer, handle, "pointer");
            }
            if client.options.relative {
                client
                    .relative_pointers
                    .as_ref()
                    .expect("zwp_relative_pointer_manager_v1")
                    .get_relative_pointer(&pointer, handle, ());
            }
            if client.options.gestures {
                let gestures = client.gestures.as_ref().expect("zwp_pointer_gestures_v1");
                gestures.get_swipe_gesture(&pointer, handle, ());
                gestures.get_pinch_gesture(&pointer, handle, ());
            }
            client.pointer = Some(pointer);
        }
        if capabilities.contains(wl_seat::Capability::Touch) && !client.options.touchless {
            if client.touch.is_none() {
                let touch = seat.get_touch(handle, ());
                if client.options.stamped {
                    client
                        .timestamps
                        .as_ref()
                        .expect("zwp_input_timestamps_manager_v1")
                        .get_touch_timestamps(&touch, handle, "touch");
                }
                client.touch = Some(touch);
            }
        } else if let Some(touch) = client.touch.take() {
            touch.release();
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                // Every client is handed the same file, and so its offset.
                let mut bytes = vec![0; size as usize];
                File::from(fd)
                    .read_exact_at(&mut bytes, 0)
                    .expect("the keymap read");
                let text = String::from_utf8(bytes).expect("the keymap is text");
                let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                let keymap = xkb::Keymap::new_from_string(
                    &context,
                    text.trim_end_matches('\0').to_owned(),
                    xkb::KEYMAP_FORMAT_TEXT_V1,
                    xkb::KEYMAP_COMPILE_NO_FLAGS,
                )
                .expect("a keymap xkbcommon reads");
                client.xkb = Some(xkb::State::new(&keymap));
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                if let (Some(field), Some(seat)) = (&client.old_text_input, &client.seat) {
                    field.activate(seat, &surface);
                    field.set_content_type(
                        zwp_text_input_v1::ContentHint::None,
                        zwp_text_input_v1::ContentPurpose::Normal,
                    );
                    let (x, y, width, height) = client.options.text_cursor;
                    field.set_cursor_rectangle(x, y, width, height);
                    field.commit_state(0);
                }
                client.hear(Heard::Focus(true));
            }
            wl_keyboard::Event::Leave { .. } => client.hear(Heard::Focus(false)),
            wl_keyboard::Event::Key {
                key, state, time, ..
            } => {
                if client.options.stamped {
                    client.hear(Heard::Timed {
                        device: "keyboard",
                        millis: time,
                    });
                }
                let pressed = state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                client.hear(Heard::Key { code: key, pressed });
                if pressed && client.options.own_maximize {
                    client.press_own_maximize(handle);
                }
                if pressed && !client.options.resizing.is_empty() {
                    let last = client.windows.len() - 1;
                    client.windows[last].size = client.options.resizing.remove(0);
                    client.windows[last].configured = None;
                    client.draw(last, handle);
                }
                let text = client
                    .xkb
                    .as_ref()
                    .filter(|_| pressed)
                    .map(|xkb| xkb.key_get_utf8(xkb::Keycode::new(key + 8)))
                    .unwrap_or_default();
                if !text.is_empty() && !text.chars().any(char::is_control) {
                    client.hear(Heard::Text(text));
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb) = &mut client.xkb {
                    xkb.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
                client.hear(Heard::Modifiers {
                    depressed: mods_depressed,
                    locked: mods_locked,
                    group,
                });
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                client.hear(Heard::Repeat { rate, delay });
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(
        client: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        connection: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter {
            serial,
            ref surface,
            ..
        } = event
        {
            client.hear(Heard::Hovered { serial });
            client.set_cursor(pointer, serial, handle);
            client.hold(pointer, surface, handle);
            if let Some((x, y)) = client.options.warp.take() {
                let warper = client.warper.as_ref().expect("wp_pointer_warp_v1");
                warper.warp_pointer(surface, pointer, x, y, serial);
                connection.display().sync(handle, Warped);
            }
        }
        if client.options.stamped
            && let wl_pointer::Event::Motion { time, .. }
            | wl_pointer::Event::Button { time, .. }
            | wl_pointer::Event::Axis { time, .. }
            | wl_pointer::Event::AxisStop { time, .. } = event
        {
            client.hear(Heard::Timed {
                device: "pointer",
                millis: time,
            });
        }
        if client.options.pointer
            && let Some(pointing) = pointing(&event)
        {
            client.hear(Heard::Pointer(pointing));
        }
        if let wl_pointer::Event::Button {
            serial,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            client.hear(Heard::Pressed { serial });
            if client.options.asking_for_keys {
                client.ask_for_keys(false);
            }
            let popup =
                client.options.menu || client.options.layered.is_some_and(|layered| layered.popup);
            if popup && client.windows.len() == 1 {
                client.open_popup(handle, serial, (0, 0, 20, 20));
            }
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if client.options.stamped
            && let wl_touch::Event::Down { time, .. }
            | wl_touch::Event::Motion { time, .. }
            | wl_touch::Event::Up { time, .. } = event
        {
            client.hear(Heard::Timed {
                device: "touch",
                millis: time,
            });
        }
        if let wl_touch::Event::Up { .. } = event
            && client.options.asking_for_keys
        {
            client.ask_for_keys(true);
        }
        if let (wl_touch::Event::Down { x, .. }, Some(text_input)) = (&event, &client.text_input)
            && client.options.keypad_field
        {
            let hint = if *x >= f64::from(client.options.size.0) / 2.0 {
                zwp_text_input_v3::ContentHint::OnScreenInputProvided
            } else {
                zwp_text_input_v3::ContentHint::None
            };
            text_input.disable();
            text_input.commit();
            text_input.enable();
            text_input.set_content_type(hint, zwp_text_input_v3::ContentPurpose::Normal);
            text_input.commit();
        }
        if let wl_touch::Event::Down { serial, x, y, .. } = event {
            client.hear(Heard::Touched { serial });
            if client.options.touch_context_popup && client.windows.len() == 1 {
                client.open_popup(handle, 0, (x as i32 - 12, y as i32 - 28, 24, 56));
            }
            if client.options.moving_once_dragged {
                client.to_move_by = Some(serial);
            }
            if client.options.moving_on_touch
                && let (Some(seat), Some(Role::Toplevel { toplevel, .. })) = (
                    client.seat.as_ref(),
                    client.windows.first().map(|window| &window.role),
                )
            {
                toplevel._move(seat, serial);
            }
        }
        if let wl_touch::Event::Motion { .. } = event
            && let Some(serial) = client.to_move_by.take()
            && let (Some(seat), Some(Role::Toplevel { toplevel, .. })) = (
                client.seat.as_ref(),
                client.windows.first().map(|window| &window.role),
            )
        {
            toplevel._move(seat, serial);
        }
        if let wl_touch::Event::Motion { x, .. } = event
            && client.options.pointing_popup
        {
            client.point_popup(handle, x as i32);
        }
        if let (wl_touch::Event::Motion { x, .. }, Some(text_input)) = (&event, &client.text_input)
            && client.options.text_cursor_following
        {
            let (_, y, width, height) = client.options.text_cursor;
            text_input.set_cursor_rectangle(*x as i32, y, width, height);
            text_input.commit();
        }
        let touching = match event {
            wl_touch::Event::Down { id, x, y, .. } => Touching::Down { id, x, y },
            wl_touch::Event::Motion { id, x, y, .. } => Touching::Motion { id, x, y },
            wl_touch::Event::Up { id, .. } => Touching::Up { id },
            wl_touch::Event::Cancel => Touching::Cancel,
            _ => return,
        };
        client.hear(Heard::Touch(touching));
    }
}

impl Dispatch<zwp_tablet_seat_v2::ZwpTabletSeatV2, ()> for Client {
    fn event(
        _: &mut Self,
        _: &zwp_tablet_seat_v2::ZwpTabletSeatV2,
        _: zwp_tablet_seat_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Client, zwp_tablet_seat_v2::ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (zwp_tablet_v2::ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (zwp_tablet_tool_v2::ZwpTabletToolV2, ()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (zwp_tablet_pad_v2::ZwpTabletPadV2, ()),
    ]);
}

impl Dispatch<zwp_tablet_tool_v2::ZwpTabletToolV2, ()> for Client {
    fn event(
        client: &mut Self,
        tool: &zwp_tablet_tool_v2::ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        use zwp_tablet_tool_v2::Event;
        let penning = match event {
            Event::ProximityIn { serial, .. } => {
                if let (Some(shape), Some(shapes)) =
                    (client.options.pen_cursor, &client.cursor_shapes)
                {
                    let device = shapes.get_tablet_tool_v2(tool, handle, ());
                    device.set_shape(serial, shape);
                    device.destroy();
                }
                Penning::In
            }
            Event::ProximityOut => Penning::Out,
            Event::Down { .. } => Penning::Down,
            Event::Up => Penning::Up,
            Event::Motion { x, y } => Penning::Motion(x, y),
            Event::Pressure { pressure } => Penning::Pressure(pressure),
            Event::Button { button, state, .. } => Penning::Button {
                button,
                pressed: state == WEnum::Value(zwp_tablet_tool_v2::ButtonState::Pressed),
            },
            _ => return,
        };
        client.hear(Heard::Pen(penning));
    }
}

fn pointing(event: &wl_pointer::Event) -> Option<Pointing> {
    let vertical =
        |axis: &WEnum<wl_pointer::Axis>| *axis == WEnum::Value(wl_pointer::Axis::VerticalScroll);
    Some(match event {
        wl_pointer::Event::Enter {
            surface_x,
            surface_y,
            ..
        }
        | wl_pointer::Event::Motion {
            surface_x,
            surface_y,
            ..
        } => Pointing::Motion(*surface_x, *surface_y),
        wl_pointer::Event::Leave { .. } => Pointing::Left,
        wl_pointer::Event::Button { button, state, .. } => Pointing::Button {
            button: *button,
            pressed: *state == WEnum::Value(wl_pointer::ButtonState::Pressed),
        },
        wl_pointer::Event::Axis { axis, value, .. } => Pointing::Axis {
            vertical: vertical(axis),
            value: *value,
        },
        wl_pointer::Event::AxisStop { axis, .. } => Pointing::AxisStop {
            vertical: vertical(axis),
        },
        wl_pointer::Event::AxisValue120 { axis, value120 } => Pointing::Axis120 {
            vertical: vertical(axis),
            value: *value120,
        },
        _ => return None,
    })
}

impl Dispatch<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => {
                client.hear(Heard::ShortcutsInhibited(true));
            }
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                client.hear(Heard::ShortcutsInhibited(false));
            }
            _ => {}
        }
    }
}

impl Dispatch<meridian_stream_workspace_v1::MeridianStreamWorkspaceV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &meridian_stream_workspace_v1::MeridianStreamWorkspaceV1,
        event: meridian_stream_workspace_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        client.hear(match event {
            meridian_stream_workspace_v1::Event::Shown { shown } => Heard::StreamShown(shown != 0),
            meridian_stream_workspace_v1::Event::Disconnect => Heard::DisconnectAsked,
            meridian_stream_workspace_v1::Event::Connect => Heard::ConnectAsked,
            meridian_stream_workspace_v1::Event::End => Heard::Ended,
            _ => return,
        });
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Client {
            fn event(_: &mut Self, _: &$interface, _: <$interface as wayland_client::Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

impl Client {
    fn take_tablets(&self, globals: &GlobalList, handle: &QueueHandle<Self>) {
        if !self.options.pen {
            return;
        }
        let tablets: zwp_tablet_manager_v2::ZwpTabletManagerV2 = globals
            .bind(handle, 1..=1, ())
            .expect("zwp_tablet_manager_v2");
        tablets.get_tablet_seat(self.seat.as_ref().expect("wl_seat"), handle, ());
    }

    fn hold(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        surface: &wl_surface::WlSurface,
        handle: &QueueHandle<Self>,
    ) {
        let Some(holding) = self.options.holding.filter(|_| !self.holds) else {
            return;
        };
        self.holds = true;
        let constraints = self
            .constraints
            .as_ref()
            .expect("zwp_pointer_constraints_v1");
        let lifetime = zwp_pointer_constraints_v1::Lifetime::Persistent;
        match holding {
            Holding::Locked => {
                constraints.lock_pointer(surface, pointer, None, lifetime, handle, ());
            }
            Holding::LockedDrawingAt(x, y) => {
                let locked = constraints.lock_pointer(surface, pointer, None, lifetime, handle, ());
                locked.set_cursor_position_hint(x, y);
                surface.commit();
            }
            Holding::Confined => {
                constraints.confine_pointer(surface, pointer, None, lifetime, handle, ());
            }
        }
    }
}

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => client.hear(Heard::Held(true)),
            zwp_locked_pointer_v1::Event::Unlocked => client.hear(Heard::Held(false)),
            _ => {}
        }
    }
}

impl Dispatch<zwp_confined_pointer_v1::ZwpConfinedPointerV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        event: zwp_confined_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_confined_pointer_v1::Event::Confined => client.hear(Heard::Held(true)),
            zwp_confined_pointer_v1::Event::Unconfined => client.hear(Heard::Held(false)),
            _ => {}
        }
    }
}

impl Dispatch<zwp_input_timestamps_v1::ZwpInputTimestampsV1, &'static str> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_input_timestamps_v1::ZwpInputTimestampsV1,
        event: zwp_input_timestamps_v1::Event,
        device: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let zwp_input_timestamps_v1::Event::Timestamp {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
        } = event
        else {
            return;
        };
        let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
        client.hear(Heard::Stamped {
            device,
            at: std::time::Duration::new(seconds, tv_nsec),
        });
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            client.hear(Heard::Relative { dx, dy });
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for Client {
    fn event(
        client: &mut Self,
        text_input: &zwp_text_input_v3::ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                text_input.enable();
                let hint = if client.options.own_keys {
                    zwp_text_input_v3::ContentHint::OnScreenInputProvided
                } else {
                    zwp_text_input_v3::ContentHint::None
                };
                text_input.set_content_type(hint, zwp_text_input_v3::ContentPurpose::Normal);
                let (x, y, width, height) = client.options.text_cursor;
                text_input.set_cursor_rectangle(x, y, width, height);
                text_input.commit();
                client.text_input = Some(text_input.clone());
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => client.deleting = Some((before_length, after_length)),
            zwp_text_input_v3::Event::CommitString { text } => client.typing = text,
            zwp_text_input_v3::Event::PreeditString { text, .. } => client.composing = text,
            zwp_text_input_v3::Event::Done { .. } => client.hear_composed(),
            _ => {}
        }
    }
}

impl Dispatch<zwp_text_input_v1::ZwpTextInputV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_text_input_v1::ZwpTextInputV1,
        event: zwp_text_input_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v1::Event::DeleteSurroundingText { index, length } => {
                let before = index.unsigned_abs();
                client.deleting = Some((before, length - before));
            }
            zwp_text_input_v1::Event::CommitString { text, .. } => {
                client.typing = Some(text).filter(|text| !text.is_empty());
                client.hear_composed();
            }
            zwp_text_input_v1::Event::PreeditString { text, .. } => {
                client.composing = Some(text);
                client.hear_composed();
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1,
        event: zwp_pointer_gesture_swipe_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_swipe_v1::Event;
        let heard = match event {
            Event::Begin { fingers, .. } => Gesturing::SwipeBegin { fingers },
            Event::Update { dx, dy, .. } => Gesturing::SwipeUpdate { dx, dy },
            Event::End { cancelled, .. } => Gesturing::SwipeEnd {
                cancelled: cancelled != 0,
            },
            _ => return,
        };
        client.hear(Heard::Gesture(heard));
    }
}

impl Dispatch<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_pinch_v1::Event;
        let heard = match event {
            Event::Begin { fingers, .. } => Gesturing::PinchBegin { fingers },
            Event::Update {
                scale, rotation, ..
            } => Gesturing::PinchUpdate { scale, rotation },
            Event::End { cancelled, .. } => Gesturing::PinchEnd {
                cancelled: cancelled != 0,
            },
            _ => return,
        };
        client.hear(Heard::Gesture(heard));
    }
}

ignore_events!(
    MeridianStreamWorkspacesV1,
    zwp_tablet_manager_v2::ZwpTabletManagerV2,
    zwp_tablet_v2::ZwpTabletV2,
    zwp_tablet_pad_v2::ZwpTabletPadV2,
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_manager_v1::ZwpTextInputManagerV1,
    zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    wp_pointer_warp_v1::WpPointerWarpV1,
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    zwp_input_timestamps_manager_v1::ZwpInputTimestampsManagerV1,
    wp_color_manager_v1::WpColorManagerV1,
    wp_color_management_surface_v1::WpColorManagementSurfaceV1,
    wp_image_description_creator_params_v1::WpImageDescriptionCreatorParamsV1,
    wp_image_description_v1::WpImageDescriptionV1,
    wp_tearing_control_manager_v1::WpTearingControlManagerV1,
    wp_tearing_control_v1::WpTearingControlV1,
    wp_content_type_manager_v1::WpContentTypeManagerV1,
    wp_content_type_v1::WpContentTypeV1,
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    xdg_positioner::XdgPositioner,
    wl_compositor::WlCompositor,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_region::WlRegion,
    xdg_wm_dialog_v1::XdgWmDialogV1,
    xdg_dialog_v1::XdgDialogV1,
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
    zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
    xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1,
    XdgActivationV1,
    xdg_toplevel_icon_v1::XdgToplevelIconV1,
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
    wp_color_representation_manager_v1::WpColorRepresentationManagerV1,
    wp_color_representation_surface_v1::WpColorRepresentationSurfaceV1,
    wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    wp_viewporter::WpViewporter,
    wp_viewport::WpViewport,
    wp_presentation::WpPresentation,
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
    wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
    wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
);

struct Warped;

impl Dispatch<wl_callback::WlCallback, Warped> for Client {
    fn event(
        client: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &Warped,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            client.hear(Heard::Warped);
        }
    }
}

impl Dispatch<wl_callback::WlCallback, usize> for Client {
    fn event(
        client: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        &index: &usize,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { callback_data } = event {
            client.awaiting_frame.retain(|&waiting| waiting != index);
            client.hear(Heard::Framed(callback_data));
            let lagging = client
                .windows
                .first()
                .is_some_and(|window| window.lagged > 0);
            if client.options.playing && client.windows.first().is_some_and(|window| window.drawn) {
                client.windows[0].color ^= 0xFF_FFFF;
                client.draw(0, handle);
            } else if lagging {
                client.draw(0, handle);
            }
        }
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation_feedback::Event::Presented { refresh, .. } = event {
            client.hear(Heard::Presented { refresh });
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Client {
    fn event(
        client: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            client.outputs.push((output.clone(), name));
        }
    }
}

impl Dispatch<wl_surface::WlSurface, Turns> for Client {
    fn event(
        client: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &Turns,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !client.options.scales {
            return;
        }
        match event {
            wl_surface::Event::Enter { .. } => client.hear(Heard::Entered),
            wl_surface::Event::Leave { .. } => client.hear(Heard::Left),
            wl_surface::Event::PreferredBufferScale { factor } => {
                client.hear(Heard::BufferScale(factor));
            }
            _ => {}
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            client.hear(Heard::PreferredScale(scale));
        }
    }
}
