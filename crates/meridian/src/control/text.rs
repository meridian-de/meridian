//! The control socket's wire format: one request a line, its words split by
//! the unit separator (or spaces, when there is none), and one line of JSON
//! back.

use std::{path::PathBuf, time::Duration};

use serde_json::{Value, json};

use super::{
    KeyAction, LayoutSwitch, PointerAction, Request, Response, SearchSignal, Shot, Switch,
};
use crate::window::WindowId;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
// evdev button codes.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// A request as read off the socket. A screenshot asked for there is written
/// to a file.
#[derive(Debug, PartialEq)]
pub struct Line {
    pub requests: Vec<Request>,
    pub png: Option<PathBuf>,
}

impl Line {
    fn of(request: Request) -> Self {
        Self {
            requests: vec![request],
            png: None,
        }
    }
}

/// A request that does not read as one, saying what it lacks.
#[derive(Debug, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ParseError(String);

impl From<&str> for ParseError {
    fn from(text: &str) -> Self {
        Self(text.to_owned())
    }
}

impl From<String> for ParseError {
    fn from(text: String) -> Self {
        Self(text)
    }
}

pub fn split(line: &str) -> Vec<&str> {
    let separator = if line.contains('\x1f') { '\x1f' } else { ' ' };
    line.split(separator)
        .filter(|word| !word.is_empty())
        .collect()
}

pub fn parse(words: &[&str]) -> Result<Line, ParseError> {
    let (&command, arguments) = words.split_first().ok_or("empty request")?;
    let single = |request| Ok(Line::of(request));
    let window = || -> Result<WindowId, ParseError> {
        arguments
            .first()
            .and_then(|id| id.parse().ok())
            .map(WindowId)
            .ok_or_else(|| format!("{command} needs a window id").into())
    };
    match command {
        "windows" => single(Request::Windows),
        "outputs" => single(Request::Outputs),
        "quit" => single(Request::Quit),
        "plug" => single(Request::Plug),
        "unplug" => match arguments {
            [name] => single(Request::Unplug((*name).to_owned())),
            _ => Err("unplug needs an output name".into()),
        },
        "focus" => single(Request::Focus(window()?)),
        "close" => single(Request::Close(window()?)),
        "maximize" | "minimize" | "fullscreen" | "above" | "sticky" => {
            let id = window()?;
            let switch = match arguments.get(1) {
                None => Switch::Toggle,
                Some(word) => switch(word)?,
            };
            single(match command {
                "maximize" => Request::Maximize(id, switch),
                "minimize" => Request::Minimize(id, switch),
                "above" => Request::Above(id, switch),
                "sticky" => Request::Sticky(id, switch),
                _ => Request::Fullscreen(id, switch),
            })
        }
        "move" | "resize" => {
            let id = window()?;
            let pair = match arguments {
                [_, first, second, ..] => first.parse().ok().zip(second.parse().ok()),
                _ => None,
            };
            let (first, second) = pair.ok_or_else(|| format!("{command} needs two numbers"))?;
            single(if command == "move" {
                Request::Move {
                    window: id,
                    x: first,
                    y: second,
                }
            } else {
                Request::Resize {
                    window: id,
                    width: first,
                    height: second,
                }
            })
        }
        "screenshot" => screenshot(arguments),
        "pointer" => pointer(arguments),
        "key" => key(arguments),
        "type" if arguments.is_empty() => Err("type needs text".into()),
        "type" => single(Request::Type(arguments.join(" "))),
        "wait" => wait(arguments),
        "overview" => match arguments {
            [] => single(Request::Overview(None)),
            [word] => single(Request::Overview(Some(switch(word)?))),
            _ => Err("overview takes on, off or toggle".into()),
        },
        "overview-search" => match arguments {
            ["filled"] => single(Request::OverviewSearch(SearchSignal::Filled)),
            ["emptied"] => single(Request::OverviewSearch(SearchSignal::Emptied)),
            ["ended"] => single(Request::OverviewSearch(SearchSignal::Ended)),
            _ => Err("overview-search takes filled, emptied or ended".into()),
        },
        "workspaces" => workspaces(arguments),
        "layers" => single(Request::Layers),
        "priority" => single(Request::Priority),
        "color" => single(Request::PickColor),
        "dock-reach" => match arguments {
            [pixels] => match pixels.parse::<i32>() {
                Ok(pixels) if pixels >= 0 => single(Request::DockReach(pixels)),
                _ => Err(format!("dock-reach takes a number of pixels, not {pixels}").into()),
            },
            _ => Err("dock-reach takes a number of pixels".into()),
        },
        "keyboard-layouts" => keyboard_layouts(arguments),
        "move-to-workspace" => {
            let id = window()?;
            let workspace = arguments
                .get(1)
                .and_then(|number| number.parse().ok())
                .ok_or("move-to-workspace needs a workspace number")?;
            single(Request::MoveToWorkspace {
                window: id,
                workspace,
            })
        }
        other => Err(format!("unknown request {other}").into()),
    }
}

fn workspaces(arguments: &[&str]) -> Result<Line, ParseError> {
    match arguments {
        [] => Ok(Line::of(Request::Workspaces(None))),
        [number] => number
            .parse()
            .map(|number| Line::of(Request::Workspaces(Some(number))))
            .map_err(|_| format!("no workspace {number}").into()),
        _ => Err("workspaces takes one workspace number at most".into()),
    }
}

fn keyboard_layouts(arguments: &[&str]) -> Result<Line, ParseError> {
    let switch = match arguments {
        [] => None,
        ["next"] => Some(LayoutSwitch::Next),
        ["prev" | "previous"] => Some(LayoutSwitch::Previous),
        [number] => Some(LayoutSwitch::Number(
            number
                .parse()
                .map_err(|_| format!("no keyboard layout {number}"))?,
        )),
        _ => return Err("keyboard-layouts takes next, prev or a number".into()),
    };
    Ok(Line::of(Request::KeyboardLayouts(switch)))
}

fn switch(word: &str) -> Result<Switch, ParseError> {
    match word {
        "on" | "true" => Ok(Switch::On),
        "off" | "false" => Ok(Switch::Off),
        "toggle" => Ok(Switch::Toggle),
        _ => Err("expected on, off or toggle".into()),
    }
}

fn timeout(word: Option<&&str>) -> Result<Duration, ParseError> {
    word.map_or(Ok(DEFAULT_TIMEOUT), |word| {
        word.parse()
            .map(Duration::from_millis)
            .map_err(|_| "expected a timeout in milliseconds".into())
    })
}

fn key(arguments: &[&str]) -> Result<Line, ParseError> {
    let (keysym, rest) = arguments.split_first().ok_or("key needs a keysym name")?;
    let action = match rest.first() {
        None | Some(&"tap") => KeyAction::Tap,
        Some(&"press") => KeyAction::Press,
        Some(&"release") => KeyAction::Release,
        Some(_) => return Err("expected press, release or tap".into()),
    };
    Ok(Line::of(Request::Key {
        keysym: (*keysym).to_owned(),
        action,
    }))
}

fn wait(arguments: &[&str]) -> Result<Line, ParseError> {
    match arguments {
        ["window", pattern, rest @ ..] => Ok(Line::of(Request::WaitWindow {
            pattern: (*pattern).to_owned(),
            timeout: timeout(rest.first())?,
        })),
        ["window"] => Err("wait window needs a name to match".into()),
        ["idle", rest @ ..] => Ok(Line::of(Request::WaitIdle {
            timeout: timeout(rest.first())?,
        })),
        [other, ..] => Err(format!("unknown wait request {other}").into()),
        [] => Err("wait needs window or idle".into()),
    }
}

fn screenshot(arguments: &[&str]) -> Result<Line, ParseError> {
    let (shot, rest) = match arguments {
        ["--output", name, rest @ ..] => (Shot::Output((*name).to_owned()), rest),
        ["--window-at", x, y, rest @ ..] => {
            let at = |value: &str| value.parse().map_err(|_| format!("{value} is no place"));
            (Shot::WindowAt(at(x)?, at(y)?), rest)
        }
        ["--window", id, rest @ ..] => (
            Shot::Window(WindowId(
                id.parse().map_err(|_| format!("no window with id {id}"))?,
            )),
            rest,
        ),
        rest => (Shot::Screen, rest),
    };
    let path = rest.first().ok_or("screenshot needs a file to write")?;
    Ok(Line {
        requests: vec![Request::Screenshot(shot)],
        png: Some(PathBuf::from(path)),
    })
}

fn pointer(arguments: &[&str]) -> Result<Line, ParseError> {
    let number = |word: &str| word.parse::<f64>().ok();
    let requests = match arguments {
        ["move", x, y] => {
            let (Some(x), Some(y)) = (number(x), number(y)) else {
                return Err("pointer move needs x and y".into());
            };
            vec![PointerAction::MoveTo { x, y }]
        }
        ["move-by", dx, dy] => {
            let (Some(dx), Some(dy)) = (number(dx), number(dy)) else {
                return Err("pointer move-by needs dx and dy".into());
            };
            vec![PointerAction::MoveBy { dx, dy }]
        }
        ["scroll", dx, dy] => {
            let (Some(dx), Some(dy)) = (number(dx), number(dy)) else {
                return Err("pointer scroll needs dx and dy".into());
            };
            vec![PointerAction::Scroll { dx, dy }]
        }
        ["swipe", fingers, dx, dy] => {
            let (Ok(fingers), Some(dx), Some(dy)) = (fingers.parse(), number(dx), number(dy))
            else {
                return Err("pointer swipe needs fingers, dx and dy".into());
            };
            vec![PointerAction::Swipe { fingers, dx, dy }]
        }
        ["swipe-begin", fingers] => {
            let Ok(fingers) = fingers.parse() else {
                return Err("pointer swipe-begin needs fingers".into());
            };
            vec![PointerAction::SwipeBegin { fingers }]
        }
        ["swipe-by", dx, dy] => {
            let (Some(dx), Some(dy)) = (number(dx), number(dy)) else {
                return Err("pointer swipe-by needs dx and dy".into());
            };
            vec![PointerAction::SwipeBy { dx, dy }]
        }
        ["swipe-end"] => vec![PointerAction::SwipeEnd { cancelled: false }],
        ["swipe-cancel"] => vec![PointerAction::SwipeEnd { cancelled: true }],
        ["scroll-fingers", dx, dy] => {
            let (Some(dx), Some(dy)) = (number(dx), number(dy)) else {
                return Err("pointer scroll-fingers needs dx and dy".into());
            };
            vec![PointerAction::ScrollFingers { dx, dy }]
        }
        ["scroll-lifted"] => vec![PointerAction::ScrollLifted],
        ["pinch", fingers, scale, rotation] => {
            let (Ok(fingers), Some(scale), Some(rotation)) =
                (fingers.parse(), number(scale), number(rotation))
            else {
                return Err("pointer pinch needs fingers, scale and rotation".into());
            };
            vec![PointerAction::Pinch {
                fingers,
                scale,
                rotation,
            }]
        }
        ["button", name, rest @ ..] => {
            let button = match *name {
                "left" => BTN_LEFT,
                "right" => BTN_RIGHT,
                "middle" => BTN_MIDDLE,
                code => code
                    .parse()
                    .ok()
                    .filter(|&code| code != 0)
                    .ok_or(format!("unknown button {code}"))?,
            };
            match rest.first().copied().unwrap_or("click") {
                "press" => vec![PointerAction::Press(button)],
                "release" => vec![PointerAction::Release(button)],
                "click" => vec![PointerAction::Press(button), PointerAction::Release(button)],
                _ => return Err("expected press, release or click".into()),
            }
        }
        ["button"] => return Err("pointer button needs a button name".into()),
        [other, ..] => return Err(format!("unknown pointer request {other}").into()),
        [] => {
            return Err("pointer needs move, move-by, button, scroll, swipe or pinch".into());
        }
    };
    Ok(Line {
        requests: requests.into_iter().map(Request::Pointer).collect(),
        png: None,
    })
}

pub fn encode(response: &Response) -> Value {
    match response {
        Response::Done => json!({ "ok": true }),
        Response::Windows(windows) => json!({ "ok": true, "windows": windows }),
        Response::Window(window) => json!({ "ok": true, "window": window }),
        Response::Outputs(outputs) => json!({ "ok": true, "outputs": outputs }),
        Response::Output(output) => json!({ "ok": true, "output": output }),
        Response::Screenshot(image) => {
            json!({ "ok": true, "width": image.width, "height": image.height })
        }
        Response::Overview {
            active,
            selected,
            places,
        } => json!({ "ok": true, "active": active, "selected": selected, "places": places }),
        Response::Workspaces { count, active } => {
            json!({ "ok": true, "count": count, "active": active })
        }
        Response::Layers(layers) => json!({ "ok": true, "layers": layers }),
        Response::Priority { cpu, vram } => {
            json!({ "ok": true, "priority": { "cpu": cpu, "vram": vram } })
        }
        Response::KeyboardLayouts { names, active } => {
            json!({ "ok": true, "layouts": names, "active": active })
        }
        Response::Color([red, green, blue]) => {
            json!({ "ok": true, "color": format!("#{red:02x}{green:02x}{blue:02x}") })
        }
        Response::Error(message) => json!({ "ok": false, "error": message }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requests(line: &str) -> Vec<Request> {
        parse(&split(line)).unwrap().requests
    }

    #[test]
    fn words_split_on_the_unit_separator_when_there_is_one() {
        assert_eq!(
            split("wait\x1fwindow\x1fa title\x1f500"),
            ["wait", "window", "a title", "500"]
        );
        assert_eq!(split("windows"), ["windows"]);
        assert_eq!(split("focus  3"), ["focus", "3"]);
    }

    #[test]
    fn a_colour_picked_is_told_as_hex() {
        assert_eq!(requests("color"), [Request::PickColor]);
        assert_eq!(
            encode(&Response::Color([0x12, 0xAB, 0])),
            json!({ "ok": true, "color": "#12ab00" })
        );
    }

    #[test]
    fn a_click_is_a_press_and_a_release() {
        assert_eq!(
            requests("pointer button left"),
            [
                Request::Pointer(PointerAction::Press(BTN_LEFT)),
                Request::Pointer(PointerAction::Release(BTN_LEFT))
            ]
        );
    }

    #[test]
    fn a_state_without_a_switch_toggles() {
        assert_eq!(
            requests("maximize 4"),
            [Request::Maximize(WindowId(4), Switch::Toggle)]
        );
        assert_eq!(
            requests("fullscreen 4 off"),
            [Request::Fullscreen(WindowId(4), Switch::Off)]
        );
        assert_eq!(
            requests("above 4 on"),
            [Request::Above(WindowId(4), Switch::On)]
        );
        assert_eq!(
            requests("sticky 4"),
            [Request::Sticky(WindowId(4), Switch::Toggle)]
        );
    }

    #[test]
    fn a_screenshot_is_written_where_asked() {
        let line = parse(&split("screenshot --window 2 /tmp/shot.png")).unwrap();
        assert_eq!(
            line.requests,
            [Request::Screenshot(Shot::Window(WindowId(2)))]
        );
        assert_eq!(line.png, Some(PathBuf::from("/tmp/shot.png")));
        let line = parse(&split("screenshot --window-at 40 -8 /tmp/shot.png")).unwrap();
        assert_eq!(line.requests, [Request::Screenshot(Shot::WindowAt(40, -8))]);
    }

    #[test]
    fn mistakes_are_named() {
        assert_eq!(
            parse(&split("focus")).unwrap_err().to_string(),
            "focus needs a window id"
        );
        assert_eq!(
            parse(&split("move 1 2")).unwrap_err().to_string(),
            "move needs two numbers"
        );
        assert_eq!(
            parse(&split("fly")).unwrap_err().to_string(),
            "unknown request fly"
        );
        assert_eq!(
            parse(&split("key a hold")).unwrap_err().to_string(),
            "expected press, release or tap"
        );
        assert_eq!(
            parse(&split("type")).unwrap_err().to_string(),
            "type needs text"
        );
    }

    #[test]
    fn a_key_is_tapped_unless_said_otherwise() {
        assert_eq!(
            parse(&split("key Control_L press")).unwrap().requests,
            [Request::Key {
                keysym: "Control_L".to_owned(),
                action: KeyAction::Press
            }]
        );
        assert_eq!(
            parse(&split("key F4")).unwrap().requests,
            [Request::Key {
                keysym: "F4".to_owned(),
                action: KeyAction::Tap
            }]
        );
    }

    #[test]
    fn workspaces_are_named_by_number() {
        assert_eq!(requests("workspaces"), [Request::Workspaces(None)]);
        assert_eq!(requests("workspaces 2"), [Request::Workspaces(Some(2))]);
        assert_eq!(
            requests("move-to-workspace 4 2"),
            [Request::MoveToWorkspace {
                window: WindowId(4),
                workspace: 2
            }]
        );
        assert_eq!(
            parse(&split("move-to-workspace 4"))
                .unwrap_err()
                .to_string(),
            "move-to-workspace needs a workspace number"
        );
    }

    #[test]
    fn keyboard_layouts_go_by_number_or_in_turn() {
        assert_eq!(
            requests("keyboard-layouts"),
            [Request::KeyboardLayouts(None)]
        );
        assert_eq!(
            requests("keyboard-layouts 2"),
            [Request::KeyboardLayouts(Some(LayoutSwitch::Number(2)))]
        );
        assert_eq!(
            requests("keyboard-layouts prev"),
            [Request::KeyboardLayouts(Some(LayoutSwitch::Previous))]
        );
        assert_eq!(
            parse(&split("keyboard-layouts sideways"))
                .unwrap_err()
                .to_string(),
            "no keyboard layout sideways"
        );
    }

    #[test]
    fn the_pointer_moves_to_a_point_or_by_an_amount() {
        assert_eq!(
            requests("pointer move-by -3 4.5"),
            [Request::Pointer(PointerAction::MoveBy {
                dx: -3.0,
                dy: 4.5
            })]
        );
        assert_eq!(
            requests("pointer move 3 4"),
            [Request::Pointer(PointerAction::MoveTo { x: 3.0, y: 4.0 })]
        );
    }

    #[test]
    fn a_touchpad_swipes_and_pinches() {
        assert_eq!(
            requests("pointer swipe 3 40 -10"),
            [Request::Pointer(PointerAction::Swipe {
                fingers: 3,
                dx: 40.0,
                dy: -10.0
            })]
        );
        assert_eq!(
            requests("pointer pinch 2 1.5 10"),
            [Request::Pointer(PointerAction::Pinch {
                fingers: 2,
                scale: 1.5,
                rotation: 10.0
            })]
        );
        assert_eq!(
            requests("pointer swipe-begin 3"),
            [Request::Pointer(PointerAction::SwipeBegin { fingers: 3 })]
        );
        assert_eq!(
            requests("pointer swipe-by 12 -4"),
            [Request::Pointer(PointerAction::SwipeBy {
                dx: 12.0,
                dy: -4.0
            })]
        );
        assert_eq!(
            requests("pointer swipe-cancel"),
            [Request::Pointer(PointerAction::SwipeEnd {
                cancelled: true
            })]
        );
        assert_eq!(
            requests("pointer scroll-fingers 30 0"),
            [Request::Pointer(PointerAction::ScrollFingers {
                dx: 30.0,
                dy: 0.0
            })]
        );
        assert_eq!(
            requests("pointer scroll-lifted"),
            [Request::Pointer(PointerAction::ScrollLifted)]
        );
        assert_eq!(
            parse(&split("pointer swipe three 1 1"))
                .unwrap_err()
                .to_string(),
            "pointer swipe needs fingers, dx and dy"
        );
    }

    #[test]
    fn typed_words_keep_their_spaces() {
        assert_eq!(
            parse(&split("type hello world")).unwrap().requests,
            [Request::Type("hello world".to_owned())]
        );
    }
}
