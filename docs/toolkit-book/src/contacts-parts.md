# The form as a part

The address book's update has grown an arm for every step of every screen.
The form's fields are a small app of their own: a draft and what typing does
to it. This chapter makes the draft a **part**, with its own messages, its
own update and its own view, and the address book hands it what is meant for
it.

The program is `crates/meridian-toolkit-book/src/bin/contacts-7.rs`, the last
chapter's with this and the next three chapters' changes:

```sh
cargo run -p meridian-toolkit-book --bin contacts-7
```

## A part

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:draft}}
```

- `Edited` is what the form tells: a field's new text. Nothing outside the
  draft needs to know which field there is.
- `update` is the draft's own, and changes only the draft.
- `form` describes the fields, telling `Edited`. It is a `View<Edited>`, not
  a view of the address book's messages: the part does not know the app it
  is in.

## Putting it in

The address book's messages carry the part's in one variant,
`Draft(Edited)`, in place of a variant for each field:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:message}}
```

The form's page turns the part's view into one of the address book's with
`map`, which wraps each message the form tells in `Message::Draft`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:form}}
```

and the address book's update hands those messages to the draft:

```rust,ignore
Message::Draft(edited) => {
    if let Some(draft) = &mut self.draft {
        draft.update(edited);
    }
}
```

A part that starts work of its own takes a sender of its messages, made with
`sender.map(Message::Draft)` from the app's, and its subscriptions are made
the app's with `map` the same way. A part that owns an entire page can
return a `Page<SubMessage>` (including page-scoped dialogs via `Page::dialog`
or overlays via `Page::over`) and convert it with `page.map(Message::Draft)`.

## Next

The next chapter has the address book notice when something other than
itself changes its file.
