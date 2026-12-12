# Keyboard shortcuts

These are the shortcuts a new session starts with. Every one can be changed or
turned off on the Keyboard Shortcuts page of Settings, which also takes
shortcuts of your own. `meridian shortcut` prints what is bound right now,
custom and app shortcuts included.

What is changed is kept in `~/.config/meridian/shortcuts.toml`, by the
action's name; an action listed with no shortcuts has none:

    # ~/.config/meridian/shortcuts.toml
    [actions]
    terminal = ["<Super>t"]
    minimize = []

Super is the key with the system's logo. ` is the key above Tab, whatever it
types in your layout.

## The desktop

| Shortcut | Does |
| --- | --- |
| Super+S | Overview |
| Super+X | Search |
| Super+A | The apps, on Search's card |
| Super+D | Show the desktop, or bring the windows back |
| Super+` | Call the scratchpad up, or send it away |
| Super+Shift+` | Send the window into the scratchpad, or back out |
| Super+V | Clipboard history |
| Super+. | Emoji picker |
| Super+Shift+C | Pick a color on the screen |
| Super+L | Lock the screen |
| Super+Return | Open a terminal |
| Super+E | Open the home folder |
| Super+Space, Super+Shift+Space | Next or previous keyboard layout |
| Super+Escape | Take the shortcuts back from an app holding them |
| Super+Shift+F12 | Show how fast frames come |
| Super+Ctrl+T | Switch between the light and dark styles |

## Windows

| Shortcut | Does |
| --- | --- |
| Alt+Tab, Super+Tab | Switch windows; add Shift to go back |
| Alt+` | Switch between the windows of the app in use; add Shift to go back |
| Alt+F4 | Close |
| Super+Up, Alt+F10 | Maximize, or (Alt+F10) put back |
| Super+Down, Alt+F5 | Put back from maximized |
| Super+H | Minimize |
| Super+F | Fullscreen, or put back |
| Super+Left, Super+Right | Tile on the left or right half |

## Workspaces

| Shortcut | Does |
| --- | --- |
| Super+Page Up, Super+Alt+Left, Ctrl+Alt+Left | Previous workspace |
| Super+Page Down, Super+Alt+Right, Ctrl+Alt+Right | Next workspace |
| Super+1 to Super+9, Super+0 | Workspaces 1 to 10 |
| Super+Home | First workspace |
| Super+End | Last workspace |
| Shift with any of the above | Take the focused window there |

## Screenshots and recording

| Shortcut | Does |
| --- | --- |
| Print | Screenshot tool |
| Ctrl+Print | Screenshot of the screen, at once |
| Shift+Print | Screenshot of the window, at once |
| Ctrl+Shift+Print | Start or stop recording the screen |

## Media keys

The volume, microphone mute, brightness, play and pause, next and previous keys
do what they say. With Louder Than 100% turned on in Settings > Sound, the
volume keys go up to 150%.

## The pointer

With Super held:

- Left button drag: move the window
- Right button drag: resize the window by the nearest corner
- Middle button: open the window menu

The Behavior page can swap the right and middle buttons. On a touchpad, three
fingers swiped sideways go between workspaces, and swiped up or down open and
close the overview.

## Shortcuts of your own

The Keyboard Shortcuts page adds shortcuts that run a command, each with a name,
a command run by `/bin/sh`, and the keys.

Apps can ask for shortcuts that work whatever window is in front, through the
global shortcuts portal. The first time an app asks, Meridian asks you which
keys to give it; what you chose is listed on the same page, where it can be
changed or unbound.

When an app holds the shortcuts for itself, as virtual machines and remote
desktops do while they have the keyboard, Super+Escape takes them back.
