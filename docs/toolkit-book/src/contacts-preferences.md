# Preferences

The main menu gets a check item, Show Numbers. Turned off, the list shows
names alone. The address book keeps the choice as a preference, so it is
the same the next time it opens.

## A group of preferences

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:preferences}}
```

Preferences come in groups, each a struct that serde reads and writes and
that implements `Group` with the name of its file. Deriving `Keys` gives
each key a description, the first paragraph of its doc comment, and a field
can be held within a range with `#[key(range = 8..=72)]`, among words with
`#[key(one_of = ...)]` or to a list's length with `#[key(items = ...)]`: a
value past it is refused when written and read as the default. The toolkit keeps each
group as a TOML file in the app's config folder,
`~/.config/com.example.AddressBook/preferences.toml` on most systems,
holding only what differs from the defaults the struct's `Default` gives.
A new address book has no file at all; once numbers are hidden, the file
holds one line:

```toml
show-numbers = false
```

A person can read and edit the file by hand. A write changes only the keys
that changed, keeps their comments, and replaces the file in one step, so a
crash leaves the old file or the new one. A file that cannot be read leaves
the group on its defaults, and the app says where in its log.

## Reading, changing and following

`Settings::of(ID)` is the app's preferences. The address book reads the
group as it starts, with `settings.get()`, and changes it when the menu item
is pressed:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:preferred}}
```

`ShowNumbers` only writes the file. The address book learns of the new value
the same way it learns of an edit by hand: `settings.followed()` is a
subscription telling the group each time its file is written with other
values, and its `Preferred` message takes the group in. One path for every
change means two windows of the app, or the app and a text editor, never
disagree.

## Next

The next chapter tests the address book.
