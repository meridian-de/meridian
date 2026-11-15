# Adding and editing a contact

The address book gets a button for a new contact, and each contact's page an
Edit button. Both open a form: a contact's name and number in fields, kept
with Save. While a contact is filled in, it is a **draft**, kept apart from
the contacts until it is saved, so letting it go leaves the list as it was.

<img src="images/form-wide-light.png" alt="A new contact being filled in beside the list, with Cancel and Save at the top, in the light style" width="49%">
<img src="images/form-wide-dark.png" alt="The same form in the dark style" width="49%">

The program is `crates/meridian-toolkit-book/src/bin/contacts-3.rs`:

```sh
cargo run -p meridian-toolkit-book --bin contacts-3
```

## The draft

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:draft}}
```

A draft holds what is typed so far and which contact it changes (none for a
new one). Which field has the keyboard is not the app's to keep: a field's
title moves above the field while it has the focus, and the toolkit
follows the focus for that itself.

The state gains `draft: Option<Draft>`, and the messages gain the steps of
filling one in:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:message}}
```

## Update

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:update}}
```

- `New` starts an empty draft; `Edit` starts one from the contact open,
  remembering its place.
- `Typed` writes what a field holds into the draft, at every key.
- `Cancel` drops the draft. `Back` drops it too, and goes back to the list
  only when there was none: from a contact's form on a narrow window, back
  is the contact's page.

## The form

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:form}}
```

- `entry` is a text field holding the draft's text; `on_input` names the
  message told with the new text each time it is edited.
- `entry_row` puts a field in a row under its title. The title stands in the
  field while it is empty, and moves above it once it holds text or has
  the focus. A pencil marks the row while the focus is elsewhere. An app
  that has to know when the focus comes and goes asks with `on_focus`; this
  one does not.
- `focus_on_show` gives the name's field the keyboard as the form comes onto
  the window, so typing starts at once. It goes on the field itself: the
  field is what takes keys.
- Save is the suggested action. `enabled(false)` fades it and keeps it
  from being pressed while the draft has no name.
- On a wide window, Cancel stands beside Save. On a narrow one, the page's
  back button lets the draft go, so Cancel would be a second way to do the
  same thing and is left out.

<img src="images/form-narrow-light.png" alt="The form on a narrow window, with a back button and Save, in the light style" width="24%">
<img src="images/form-narrow-dark.png" alt="The form on a narrow window in the dark style" width="24%">

## Saving

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:save}}
```

The draft becomes a contact, with the spaces typed around its name and
number taken off. It replaces the contact it was made from, or joins the
list. The list is sorted again, since a new name can belong anywhere in it,
and the saved contact's page opens, found by its new place.

## The buttons

A contact's page has Edit among its actions:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:details}}
```

The window's new-contact button and its shortcut go on the body:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-3.rs:view}}
```

`action` puts a button on the panel's top row, beside the main menu, where
it stays whatever page is open. A button showing only a symbol has a name,
here "New Contact", which assistive technologies read out and its tooltip
shows. `shortcut` makes Ctrl+N do the same from anywhere in the window.

The page the window shows is now the draft's form while there is a draft,
else the open contact's page, else the empty state on a wide window.

## Next

The list is long enough now that finding a name by scrolling, even with the
index, is slower than typing it. The next chapter adds a search field over
the list.
