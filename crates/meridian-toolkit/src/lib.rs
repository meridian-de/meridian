//! Meridian's own toolkit: an app written as views over its state, its
//! surfaces drawn as canvases. Meridian renders, animates and composites
//! them for the desktop's own parts; any other app, and one sandboxed on
//! Meridian, draws them itself with the same renderer, on any compositor.

mod about;
pub mod accelerator;
mod access;
mod app;
mod app_window;
#[cfg(feature = "audio")]
pub mod audio;
mod avatar;
mod button;
#[cfg(feature = "video")]
pub mod camera;
mod carry;
pub mod clipboard;
mod controls;
mod density;
mod dialog;
mod display;
mod draw;
#[cfg(feature = "own-drawing")]
mod drawing;
mod entry;
mod export;
pub mod files;
mod focus;
mod haptics;
#[cfg(test)]
mod hig;
mod i18n;
mod image;
mod input;
mod launch;
mod layout;
mod lock;
mod menu;
pub mod meridian;
mod navigation;
pub mod notifications;
mod outputs;
pub mod paint;
/// Everything an app built on the toolkit uses, to take in at once with
/// `use meridian_toolkit::prelude::*;`: every widget, type, trait and
/// macro. A name of the app's own shadows the one from here.
///
/// Rust's built-in `std::column!` macro conflicts with glob-imported
/// `column!` (`E0659`); import `use meridian_toolkit::{column, prelude::*};`
/// when calling `column![...]`.
pub mod prelude {
    pub use crate::*;
}
mod picture;
mod portal;
mod preferences;
mod program;
mod protocol;
mod reorder;
mod rows;
mod seat;
pub mod secrets;
mod selection;
mod sender;
pub mod settings;
mod shortcuts;
pub mod subscription;
mod surface;
mod syncobj;
mod table;
pub mod testing;
mod text_input;
pub mod tray;
mod tree;
#[cfg(feature = "video")]
pub mod video;
mod view;
pub mod wallpaper;
mod widgets;
mod window_buttons;
pub mod windowed;

pub use about::{About, about_dialog};
pub use access::{
    AccessHandle, AccessibleTerminal, AccessibleTextPosition, AccessibleTextRun, Role,
};
pub use app::{
    Component, Context, Running, Sender, Surface, Task, Timer, copy, layer, lock_surface, window,
};
pub use app_window::{
    AppWindow, AppWindowMessage, Body, Page, TOOLBAR, ToolbarItem, WindowGeometry, toolbar_height,
};
pub use avatar::{Avatar, avatar};
pub use button::{Button, button, icon_button};
pub use clipboard::{ClipboardFiles, ClipboardImage};
pub use controls::{
    BadgeKind, CardList, Charge, LevelBar, Tint, badge, balance_slider, battery, card_list, check,
    count_badge, level, level_bar, level_slider, progress, radio, slider, swatch, switch, symbol,
    volume_slider,
};
pub use density::{density_sized, touch_density};
pub use dialog::{
    Alert, Answer, Banner, BusyDialog, Dialog, FormDialog, Lightbox, SHEET_RADIUS as DIALOG_RADIUS,
    Toast, alert, banner, busy_dialog, color_chooser, color_of, dialog, form_dialog, hex, lightbox,
    parse_hex, scrim, toast,
};
#[cfg(feature = "own-drawing")]
pub use display::SharedVulkan;
pub use display::{Display, DmabufFeedback, DmabufTranche, Error};
pub use export::Exported;
pub use haptics::Haptic;
pub use image::{
    ColorEncoding, DamageRect, Dmabuf, DmabufPlane, FrameError, FramePusher, FrameSink, FrameSlot,
    Image, OwnedDmabuf, OwnedDmabufPlane, Pixels, YuvMatrix,
};
pub use lock::{Locking, SessionLock};
pub use menu::{
    MenuItem, PADDING as MENU_PADDING, fitted, headed_menu, menu, menu_at, menu_card, submenu,
};
pub use meridian_canvas::{self as canvas, Transform};
pub use meridian_motion::Spring;
pub use meridian_style as style;
pub use meridian_text::{Font, Weight};
pub use navigation::{
    Crumb, EmptyState, PillAction, TabBar, TabItem, action_pill, capsule, empty_state, index_bar,
    list_section, navigation, path_bar, path_bar_with, path_bar_with_menu, pill, tab_bar,
    tab_bar_items, view_switcher,
};
pub use outputs::Output;
pub use picture::KeptPicture;
pub use portal::PortalError;
pub use preferences::{
    ButtonLayout, Following, Section, Sections, SettingsDialog, WindowButton, section, sections,
    settings_dialog, sidebar, sidebar_item, sidebar_title,
};
pub use program::Program;
pub use reorder::{Reorder, ReorderDrop, ReorderEvent, ReorderItem, ReorderTarget, drag_handle};
pub use rows::{
    Choice, ComboRow, Dropdown, EntryRow, ExpanderRow, ListRow, ProgressRow, SearchComboRow,
    SearchEntry, SpinButton, SpinRow, Steps, SwitchRow, TextArea, Toggle, combo_row, dropdown,
    entry_row, expander_row, list_row, log_view, popover_card, popover_menu, progress_row,
    revealer, row_height, search_bar, search_combo_row, search_entry, spin_button, spin_row,
    suffix, switch_row, text_area, toggle_group,
};
pub use selection::Selection;
pub use shortcuts::{ShortcutSection, keycaps, shortcuts_dialog};
pub use subscription::Subscription;
pub use surface::{
    Anchor, CopyError, KeyboardInteractivity, Layer, LayerOptions, LayerSurface, WindowOptions,
    WindowState,
};
pub use table::{ColumnResize, Sorted, Table, TableColumn, TreeRow, table};
#[cfg(feature = "video")]
pub use video::{
    DecodedFrame, EncodedFrame, LiveCodecError, LiveEncoderConfig, LiveVideoDecoder,
    LiveVideoEncoder, PosterFrame, VideoCodec, VideoError, VideoEvent, VideoPlayer, VideoState,
    extract_poster, extract_poster_png, supported_live_encoders, video_player,
};
pub use view::{
    Align, Axis, Band, BoxShadow, Cursor, CursorHandle, Drag, DragData, DragPhase, DragPreview,
    DropAction, DropData, DropEvent, DropPhase, Fellow, Fill, Finger, FrameFit, Glass, ImeEvent,
    ImeHandle, Insets, IntoView, Key, Keystroke, Keysym, Length, Modifiers, Paint, Phase, Pinch,
    Placed, PointerButton, PointerEvent, ScrollBounds, ScrollDelta, ScrollSource, Secret, Segment,
    Side, TextPurpose, TextSpan, Touch, Trace, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, WindowControl, carousel, centered_row,
    column, columns, desktop_icon, empty, entry, first_fitting, fitted_image, fitted_picture,
    fitted_picture_bytes, frame_sink, frame_sink_contain, frame_sink_exact, frame_sink_with, grid,
    icon, image, image_part, into_view, label, lazy_grid, lazy_list, marquee, memo, overlay,
    password_entry, path, picture, picture_bytes, responsive, row, scroll, spinner, stack,
    themed_icon, thumbnail, with_style, wrap_box,
};
pub use wayland_client::protocol::wl_surface::WlSurface;
pub use widgets::{
    Carousel, Column, Columns, Entry, Grid, Icon, Label, LazyGrid, LazyList, Overlay, Row, Scroll,
    Stack, WrapBox,
};
pub use window_buttons::window_buttons;
pub use windowed::{App, ExtraWindow};
