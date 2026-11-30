# Keyring

`meridian-keyring` keeps the passwords and secrets apps save, and is the
session's ssh agent. It is Meridian's own and stands alone: it starts empty,
imports nothing from another keyring and relies on no other desktop's daemons.

## What it serves

- **The Secret Service API** (`org.freedesktop.secrets`) on the session bus,
  which browsers, mail clients, `secret-tool` and libsecret use. The `default`
  alias is the login keyring. Sandboxed apps granted direct bus access to
  `org.freedesktop.secrets` are scoped to items tagged with their own app id,
  so they cannot read or delete other apps' secrets, and they are refused on
  `org.meridian.Keyring1`.
- **The Secret portal**, through `xdg-desktop-portal-meridian`, for sandboxed
  apps: each gets a secret of its own, kept in the default keyring, without
  any access to the bus.
- **An ssh agent** on `$XDG_RUNTIME_DIR/meridian/keyring/ssh`, which the
  session sets as `SSH_AUTH_SOCK`.
- **The system prompter interface**, served by the polkit agent, so
  `pinentry-gnome3` and other users of that protocol get Meridian's prompts
  with no configuration.

It runs as the user unit `meridian-keyring`, started by its sockets: by the
session, by the login handing over the password, or by ssh asking for a key.

## Unlocking

- **At login** the keyring's PAM module keeps the password and hands it to
  the keyring at session start, which opens the login keyring with it. The
  first login creates the login keyring with that password.
- **At the lock screen** the same module unlocks the login keyring if
  something locked it.
- **Without a password at login** (fingerprint, autologin) nothing is asked
  until an app wants a secret. Then one prompt unlocks the keyring, or, the
  first time, asks for its password; the login password is the one that makes
  it open at login. An empty password is not offered, and no unencrypted
  keyring is ever made.
- **After the password changed outside Meridian** (`passwd`, an administrator
  resetting it), the first app that wants a secret brings one prompt saying
  the login keyring was locked with the previous password. The old password
  unlocks it and re-wraps it with the current one, so it opens at login
  again. "Start over" moves the old file aside, never deleting it, and makes a
  new empty login keyring.

Once unlocked, a keyring stays so until you log out. The lock screen and suspend
leave it open; apps can still ask to lock it.

## SSH keys

Every key in `~/.ssh` with a `.pub` beside it is offered to ssh at once, from
the `.pub`, with nothing decrypted. Only when ssh signs with a key is its
passphrase asked for; then the key is loaded and the signature goes through.

The passphrase prompt has a "Remember the passphrase" switch, off by default. A
remembered passphrase is kept in the login keyring and later loads its key
without asking, still only on first use. A loaded key stays loaded until logout
or until you lock it in Settings.

The key cryptography is OpenSSH's own: the keyring runs a private `ssh-agent`
and passes the agent protocol through to it, loading keys with `ssh-add`.

## Settings

Settings > Privacy & Security lists:

- the keyrings, each with lock, unlock and Change Password;
- the items saved in the login keyring, with their label, app and date, each
  deletable;
- the ssh keys, and whether each is loaded, with a button to lock a loaded one.

A saved secret is never shown or copied there. Reading one is left to the app
that saved it.

## How secrets are stored

Each keyring is one file, `~/.local/share/meridian/keyrings/<name>.keyring`,
readable by you alone.

- The password goes through Argon2id with a salt of the file's own, giving a
  key that wraps a random 256-bit master key. The keyring's contents are
  sealed under the master key with XChaCha20-Poly1305. Changing the password
  re-wraps the master key and nothing else.
- So that apps can find their items while the keyring is locked, attribute
  values are kept as keyed HMAC-SHA256 digests. As with any keyring, someone
  with the file can test guesses of attribute values, but not read secrets.
- A file is written whole or not at all, and the previous one kept until the
  new one reads back. A file that fails to open is never overwritten or
  deleted: the keyring shows locked and the error names the file.
- In memory, secrets are kept on pages that are never swapped, wiped when no
  longer needed, and the process can neither be dumped nor traced by other
  processes of yours.

## What it protects against, and what not

It protects secrets from other users of the computer, from sandboxed apps
(which reach secrets through the portal, or, when granted direct access to
`org.freedesktop.secrets`, only items tagged with their own app id, while
`org.meridian.Keyring1` refuses sandboxed callers outright), from someone with
your disk but not your password, and from a program trying to fake a prompt:
the prompt is drawn by the session over everything, where an app cannot draw or
grab, and is black in every screen capture. Wrong passwords at a prompt slow
further attempts down.

It cannot protect secrets from a program running unsandboxed as you while the
keyring is unlocked: the Secret Service API has no per-app access control, so
any such program can ask for any item. Nor can it protect against root or the
kernel.
