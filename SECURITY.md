# Security

Please report a vulnerability privately instead of opening a public issue: through
[a private advisory](https://github.com/meridian-de/meridian/security/advisories/new) on
GitHub, or by mail to sachesi <xsachesi@pm.me>. Say what you found, how to reproduce it
and which commit you ran; a fix is worked out with you before anything is published.

Meridian has no releases yet; fixes go to `main`.

What counts: anything that lets a user's password, keyring or session reach another
user or another process; logging in or unlocking without the password PAM asks for; a
sandboxed client reaching a Wayland global, portal or screen capture it was not
granted; and a client crashing the compositor or the login screen on purpose, as that
ends or blocks the session.
