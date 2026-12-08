//! What clients set on their windows, read on the manager's thread and
//! decoded for the loop.

use x11rb::{
    cookie::Cookie,
    errors::{ConnectionError, ReplyError},
    properties::{WmClass, WmHints, WmSizeHints},
    protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, GetPropertyReply, Window as XWindow},
    rust_connection::RustConnection,
};

use super::{Geometry, atoms::Atoms};
use crate::control::Image;

/// The largest of the icons a window sets that is taken.
const LARGEST_ICON: u32 = 256;
/// The most of a window's icons read, 4 MiB: a client appending to them
/// would have the window manager's thread read without end, and all the
/// icons a window really sets, up to one of [`LARGEST_ICON`] and past it,
/// fit many times over.
const MAX_ICON_WORDS: u32 = 1 << 20;
const OPAQUE_RECTANGLES: u32 = 256;

/// What a window says it is, as `_NET_WM_WINDOW_TYPE` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowType {
    Normal,
    Dialog,
    Utility,
    Toolbar,
    Splash,
    Menu,
    DropdownMenu,
    PopupMenu,
    Combo,
    Tooltip,
    Notification,
    Dnd,
    Dock,
    Desktop,
}

/// What the shadows a client draws around its window take of it, in the
/// server's pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extents {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

/// What of a window's properties the loop goes by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Properties {
    pub title: String,
    pub class: String,
    pub min_size: Option<(u32, u32)>,
    pub max_size: Option<(u32, u32)>,
    pub transient_for: Option<XWindow>,
    pub window_type: Option<WindowType>,
    /// Its client asks for no frame, through the Motif hints.
    pub frameless: bool,
    pub frame_extents: Extents,
    /// What of it is opaque, in its own pixels, when it says.
    pub opaque_region: Option<Vec<Geometry>>,
    /// The process its client says it runs in.
    pub pid: Option<u32>,
}

/// How a window takes the keyboard, and whether it can be asked to close,
/// which the manager goes by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Focusing {
    /// It takes the keyboard when given it, as `WM_HINTS` says.
    pub input: bool,
    pub take_focus: bool,
    pub delete_window: bool,
}

impl Default for Focusing {
    fn default() -> Self {
        Self {
            input: true,
            take_focus: false,
            delete_window: false,
        }
    }
}

/// One of the things read from a window's properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Class,
    Hints,
    NormalHints,
    TransientFor,
    WindowType,
    Motif,
    FrameExtents,
    OpaqueRegion,
    Pid,
    Protocols,
}

impl Field {
    pub const ALL: [Self; 11] = [
        Self::Title,
        Self::Class,
        Self::Hints,
        Self::NormalHints,
        Self::TransientFor,
        Self::WindowType,
        Self::Motif,
        Self::FrameExtents,
        Self::OpaqueRegion,
        Self::Pid,
        Self::Protocols,
    ];

    /// The field a property is read into, if any.
    pub fn of(atom: Atom, atoms: &Atoms) -> Option<Self> {
        Some(match atom {
            atom if atom == atoms._NET_WM_NAME || atom == u32::from(AtomEnum::WM_NAME) => {
                Self::Title
            }
            atom if atom == u32::from(AtomEnum::WM_CLASS) => Self::Class,
            atom if atom == u32::from(AtomEnum::WM_HINTS) => Self::Hints,
            atom if atom == u32::from(AtomEnum::WM_NORMAL_HINTS) => Self::NormalHints,
            atom if atom == u32::from(AtomEnum::WM_TRANSIENT_FOR) => Self::TransientFor,
            atom if atom == atoms._NET_WM_WINDOW_TYPE => Self::WindowType,
            atom if atom == atoms._MOTIF_WM_HINTS => Self::Motif,
            atom if atom == atoms._GTK_FRAME_EXTENTS => Self::FrameExtents,
            atom if atom == atoms._NET_WM_OPAQUE_REGION => Self::OpaqueRegion,
            atom if atom == atoms._NET_WM_PID => Self::Pid,
            atom if atom == atoms.WM_PROTOCOLS => Self::Protocols,
            _ => return None,
        })
    }

    fn sources(self, atoms: &Atoms) -> Vec<(Atom, Atom, u32)> {
        let any = u32::from(AtomEnum::ANY);
        match self {
            Self::Title => vec![
                (atoms._NET_WM_NAME, any, 2048),
                (AtomEnum::WM_NAME.into(), any, 2048),
            ],
            Self::Class => vec![(AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into(), 2048)],
            Self::Hints => vec![(AtomEnum::WM_HINTS.into(), AtomEnum::WM_HINTS.into(), 9)],
            Self::NormalHints => vec![(
                AtomEnum::WM_NORMAL_HINTS.into(),
                AtomEnum::WM_SIZE_HINTS.into(),
                18,
            )],
            Self::TransientFor => vec![(
                AtomEnum::WM_TRANSIENT_FOR.into(),
                AtomEnum::WINDOW.into(),
                1,
            )],
            Self::WindowType => vec![(atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM.into(), 64)],
            Self::Motif => vec![(atoms._MOTIF_WM_HINTS, any, 5)],
            Self::FrameExtents => vec![(atoms._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL.into(), 4)],
            Self::OpaqueRegion => vec![(
                atoms._NET_WM_OPAQUE_REGION,
                AtomEnum::CARDINAL.into(),
                OPAQUE_RECTANGLES * 4,
            )],
            Self::Pid => vec![(atoms._NET_WM_PID, AtomEnum::CARDINAL.into(), 1)],
            Self::Protocols => vec![(atoms.WM_PROTOCOLS, AtomEnum::ATOM.into(), 64)],
        }
    }
}

/// Reads `fields` of `window` into `properties` and `focusing`, all asked
/// for before any answer is waited for.
pub fn read(
    conn: &RustConnection,
    atoms: &Atoms,
    window: XWindow,
    fields: &[Field],
    properties: &mut Properties,
    focusing: &mut Focusing,
) -> Result<(), ConnectionError> {
    let mut asked = Vec::with_capacity(fields.len() + 1);
    for &field in fields {
        let cookies = field
            .sources(atoms)
            .into_iter()
            .map(|(name, kind, length)| conn.get_property(false, window, name, kind, 0, length))
            .collect::<Result<Vec<_>, _>>()?;
        asked.push((field, cookies));
    }
    for (field, cookies) in asked {
        let mut replies = Vec::with_capacity(cookies.len());
        for cookie in cookies {
            replies.push(answer(cookie)?);
        }
        decode(field, atoms, &replies, properties, focusing);
    }
    Ok(())
}

/// The reply to `cookie`, or none when the server refused it, as it does
/// for a window destroyed meanwhile.
pub fn answer<R>(cookie: Cookie<'_, RustConnection, R>) -> Result<Option<R>, ConnectionError>
where
    R: x11rb::x11_utils::TryParse,
{
    match cookie.reply() {
        Ok(reply) => Ok(Some(reply)),
        Err(
            ReplyError::X11Error(_) | ReplyError::ConnectionError(ConnectionError::ParseError(_)),
        ) => Ok(None),
        Err(ReplyError::ConnectionError(error)) => Err(error),
    }
}

fn decode(
    field: Field,
    atoms: &Atoms,
    replies: &[Option<GetPropertyReply>],
    properties: &mut Properties,
    focusing: &mut Focusing,
) {
    let first = replies
        .first()
        .and_then(Option::as_ref)
        .filter(|reply| is_set(reply));
    match field {
        Field::Title => {
            properties.title = replies
                .iter()
                .flatten()
                .filter(|reply| is_set(reply))
                .find_map(|reply| text(reply, atoms))
                .unwrap_or_default();
        }
        Field::Class => {
            properties.class = first
                .and_then(|reply| WmClass::from_reply(reply.clone()).ok().flatten())
                .map(|class| latin1(class.class()))
                .unwrap_or_default();
        }
        Field::Hints => {
            let hints = first.and_then(|reply| WmHints::from_reply(reply).ok().flatten());
            focusing.input = hints.and_then(|hints| hints.input).unwrap_or(true);
        }
        Field::NormalHints => {
            let hints = first.and_then(|reply| WmSizeHints::from_reply(reply).ok().flatten());
            let size = |size: Option<(i32, i32)>| {
                size.and_then(|(width, height)| {
                    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
                })
                .filter(|&(width, height)| width > 0 || height > 0)
            };
            properties.min_size = size(hints.as_ref().and_then(|hints| hints.min_size));
            properties.max_size = size(hints.as_ref().and_then(|hints| hints.max_size));
        }
        Field::TransientFor => {
            properties.transient_for = first
                .and_then(|reply| reply.value32()?.next())
                .filter(|&window| window != x11rb::NONE);
        }
        Field::WindowType => {
            properties.window_type = first
                .and_then(|reply| reply.value32())
                .and_then(|mut types| types.find_map(|atom| window_type(atom, atoms)));
        }
        Field::Motif => properties.frameless = first.is_some_and(frameless),
        Field::FrameExtents => properties.frame_extents = first.map(extents).unwrap_or_default(),
        Field::OpaqueRegion => properties.opaque_region = first.and_then(region),
        Field::Pid => {
            properties.pid = first
                .and_then(|reply| reply.value32()?.next())
                .filter(|&pid| pid != 0);
        }
        Field::Protocols => {
            let protocols: Vec<u32> = first
                .and_then(|reply| reply.value32())
                .map(Iterator::collect)
                .unwrap_or_default();
            focusing.take_focus = protocols.contains(&atoms.WM_TAKE_FOCUS);
            focusing.delete_window = protocols.contains(&atoms.WM_DELETE_WINDOW);
        }
    }
}

fn frameless(reply: &GetPropertyReply) -> bool {
    const DECORATIONS: u32 = 1 << 1;
    let hints: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();
    match hints[..] {
        [flags, _, decorations, ..] => flags & DECORATIONS != 0 && decorations == 0,
        _ => false,
    }
}

fn extents(reply: &GetPropertyReply) -> Extents {
    let values: Vec<u32> = reply.value32().map(Iterator::collect).unwrap_or_default();
    match values[..] {
        [left, right, top, bottom] => Extents {
            left,
            right,
            top,
            bottom,
        },
        _ => Extents::default(),
    }
}

fn region(reply: &GetPropertyReply) -> Option<Vec<Geometry>> {
    let values: Vec<u32> = reply.value32()?.collect();
    let rects = values.chunks_exact(4).filter_map(|rect| {
        let [x, y, width, height] = *rect else {
            return None;
        };
        (width > 0 && height > 0).then(|| Geometry {
            x: x.cast_signed(),
            y: y.cast_signed(),
            width,
            height,
        })
    });
    Some(rects.collect())
}

fn is_set(reply: &GetPropertyReply) -> bool {
    reply.type_ != u32::from(AtomEnum::NONE)
}

fn text(reply: &GetPropertyReply, atoms: &Atoms) -> Option<String> {
    // A NUL ends the text, as it ends the C strings that Wayland events and
    // the titlebar take it in.
    let bytes: Vec<u8> = reply.value8()?.take_while(|&byte| byte != 0).collect();
    match reply.type_ {
        kind if kind == atoms.UTF8_STRING => String::from_utf8(bytes).ok(),
        kind if kind == u32::from(AtomEnum::STRING) => Some(latin1(&bytes)),
        _ if !bytes.contains(&0x1b) => Some(latin1(&bytes)),
        _ => None,
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

fn window_type(atom: Atom, atoms: &Atoms) -> Option<WindowType> {
    Some(match atom {
        atom if atom == atoms._NET_WM_WINDOW_TYPE_NORMAL => WindowType::Normal,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_DIALOG => WindowType::Dialog,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_UTILITY => WindowType::Utility,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_TOOLBAR => WindowType::Toolbar,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_SPLASH => WindowType::Splash,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_MENU => WindowType::Menu,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_DROPDOWN_MENU => WindowType::DropdownMenu,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_POPUP_MENU => WindowType::PopupMenu,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_COMBO => WindowType::Combo,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_TOOLTIP => WindowType::Tooltip,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_NOTIFICATION => WindowType::Notification,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_DND => WindowType::Dnd,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_DOCK => WindowType::Dock,
        atom if atom == atoms._NET_WM_WINDOW_TYPE_DESKTOP => WindowType::Desktop,
        _ => return None,
    })
}

/// The icon a window sets itself, as Wine gives a program's windows the one
/// in its executable.
pub fn read_icon(
    conn: &RustConnection,
    atoms: &Atoms,
    window: XWindow,
) -> Result<Option<Image>, ConnectionError> {
    let cookie = conn.get_property(
        false,
        window,
        atoms._NET_WM_ICON,
        AtomEnum::CARDINAL,
        0,
        MAX_ICON_WORDS,
    )?;
    Ok(answer(cookie)?.and_then(|reply| largest_icon(&reply.value32()?.collect::<Vec<u32>>())))
}

/// The process of a window's client, as the server knows it: asked for
/// with the cookie [`ask_pid`] gave.
pub fn ask_pid(
    conn: &RustConnection,
    window: XWindow,
) -> Result<Cookie<'_, RustConnection, x11rb::protocol::res::QueryClientIdsReply>, ConnectionError>
{
    use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
    conn.res_query_client_ids(&[ClientIdSpec {
        client: window,
        mask: ClientIdMask::LOCAL_CLIENT_PID,
    }])
}

pub fn pid_of(reply: &x11rb::protocol::res::QueryClientIdsReply) -> Option<i32> {
    reply
        .ids
        .first()?
        .value
        .first()
        .copied()
        .filter(|&pid| pid != 0)
        .and_then(|pid| i32::try_from(pid).ok())
}

/// The largest of the icons in `_NET_WM_ICON`'s numbers no larger than
/// [`LARGEST_ICON`]: each its width, height and that many ARGB pixels.
pub fn largest_icon(numbers: &[u32]) -> Option<Image> {
    let mut icons = Vec::new();
    let mut rest = numbers;
    while let [width, height, after @ ..] = rest {
        // A read cut at MAX_ICON_WORDS ends in an icon cut short.
        let Some(pixels) = width
            .checked_mul(*height)
            .and_then(|count| usize::try_from(count).ok())
            .and_then(|count| after.get(..count))
        else {
            break;
        };
        let count = pixels.len();
        icons.push((*width, *height, pixels));
        rest = &after[count..];
    }
    let (width, height, pixels) = icons
        .into_iter()
        .filter(|&(width, height, _)| {
            width > 0 && height > 0 && width <= LARGEST_ICON && height <= LARGEST_ICON
        })
        .max_by_key(|&(width, height, _)| width * height)?;
    let pixels = pixels
        .iter()
        .flat_map(|&argb| {
            let [alpha, red, green, blue] = argb.to_be_bytes();
            let times = |channel: u8| (u16::from(channel) * u16::from(alpha) / 255) as u8;
            [times(red), times(green), times(blue), alpha]
        })
        .collect();
    Some(Image {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::largest_icon;

    #[test]
    fn the_largest_icon_within_bounds_is_taken() {
        let numbers = [1, 1, 0xff00_00ff, 2, 1, 0x8000_ff00, 0xff00_0000];
        let icon = largest_icon(&numbers).expect("an icon");
        assert_eq!((icon.width, icon.height), (2, 1));
        assert_eq!(icon.pixels, [0, 0x80, 0, 0x80, 0, 0, 0, 0xff]);
    }

    #[test]
    fn a_short_icon_is_none() {
        assert!(largest_icon(&[4, 4, 0, 0]).is_none());
    }

    #[test]
    fn the_whole_icons_before_one_cut_short_are_taken() {
        let numbers = [2, 1, 0xff00_0000, 0xff00_0000, 4, 4, 0, 0];
        let icon = largest_icon(&numbers).expect("an icon");
        assert_eq!((icon.width, icon.height), (2, 1));
    }

    #[test]
    fn zero_height_icon_is_ignored() {
        assert!(largest_icon(&[16, 0]).is_none());
        assert!(largest_icon(&[0, 16]).is_none());
        let numbers = [16, 0, 2, 1, 0xff00_00ff, 0xff00_ff00];
        let icon = largest_icon(&numbers).expect("a valid icon after zero-height");
        assert_eq!((icon.width, icon.height), (2, 1));
    }
}
