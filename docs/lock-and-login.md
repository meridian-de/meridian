# Lock screen and login screen

The lock screen and the login screen look the same, on every display: the clock
and date at the top; the account picture, the name, the password field with the
keyboard layout beside it and a line for what is going on at the bottom; the
battery, the desktop chooser (login only) and the power menu in the bottom right
corner. The line under the password says "Caps Lock is on" while it is.
On a touchscreen, two quick taps of a finger on an empty part of either screen
turn the displays off until the next touch or key.

They are three programs: `meridian-lock` for the lock screen, `meridian-greeter`
for the login screen, and `mdm`, the display manager, which runs the login
screen and starts sessions. What the two screens share lives in the
`meridian-face` library, so neither carries code it never runs.

## Logging in

mdm offers the people who can log in: not root, and not accounts without a login
shell. Pick yours, type the password and press Enter. The login screen takes
the password alone; a PIN and a finger only unlock the lock screen.

- **Keyboard layouts** are the system's, from systemd-localed, never a user's.
  With more than one, a small pill beside the password field switches them.
- **The desktop chooser** shows only when a desktop other than Meridian is
  installed. mdm remembers each person's last pick and preselects it.
- **The power menu** offers Suspend, Restart and Power Off.

The login screen stays neutral: the same dark style, slate accent and flat
backdrop for everyone, at any hour. Nothing of any user's look, settings or
files is copied out for it.

Its compositor runs no shortcuts; only switching virtual terminals works there.
The power button suspends the computer, or powers it off where
`/etc/meridian/power.toml` sets `power-button = "power-off"`. When the
system refuses, the displays only go dark.

## Locking

The screen locks:

- with Super+L, Lock in the Control Center or Search, or `meridian lock`;
- while Automatic Screen Lock is on (Privacy & Security page): once the lock
  delay has passed after the screen turns off when idle, and before the
  computer sleeps;
- when the session goes to the background, as when you switch to another
  terminal or the login screen, so switching back asks for the password. This
  can be turned off with "Lock When Switching Away" on the Privacy & Security
  page.

The lock shows the blurred wallpaper, or a flat colour without one, and
notifications if Settings > Notifications allows it.

While locked:

- the password unlocks; it is checked through PAM's `meridian-lock` service,
  which also unlocks the login keyring if it was locked;
- a PIN set on the Users page in Settings unlocks too, and is asked for first
  where there is one. mdm keeps it hashed, in a file only root reads, and
  checks it; after five wrong ones in a row only the password unlocks, and the
  password lets the PIN be tried again;
- a finger on the fingerprint reader unlocks, where fprintd has prints of yours
  on its default reader. After three fingers that do not match, only the
  password is left for that lock;
- a PIN or a finger leaves the login keyring as it is: one that was locked
  opens only with the password;
- Escape turns the displays off until the next input. With a menu open,
  Escape closes it; with text typed, the first Escape clears it;
- the power menu offers Suspend only, and a refusal shows on the line under
  the password, as nothing can show over the lock;
- shortcuts do not work, Ctrl+Alt+Backspace does not end the session, and
  only switching virtual terminals works;
- captures of the screen, remote desktop included, see the lock as black.

Unlocking through logind (`loginctl unlock-session`) is obeyed, as other
desktops do.

## The login keyring

At login the password is handed to the keyring, which opens the login keyring
with it; the lock screen does the same if the keyring was locked. See
[keyring](keyring.md).
