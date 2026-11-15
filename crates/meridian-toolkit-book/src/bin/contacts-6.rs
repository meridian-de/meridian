// ANCHOR: all
use meridian_toolkit::prelude::*;
use std::{fs, io, path::PathBuf, time::Duration};

use meridian_toolkit::{
    About, Align, AppWindow, AppWindowMessage, Axis, Body, Component, Context, Display, Insets,
    Page, Program, Sender, Surface, Task, Timer, View, WindowOptions, action_row, avatar, banner,
    boxed_list, button, column, entry, entry_row, icon_button, index_bar, overlay,
    preferences_group, preferences_groups, scroll, search_entry, status_page, toast,
};

const ID: &str = "com.example.AddressBook";
/// How long a removed contact can be brought back.
const UNDO_FOR: Duration = Duration::from_secs(5);
/// Room kept clear beside the list for its index of letters.
const INDEX_ROOM: f32 = 24.0;

// ANCHOR: contact
#[derive(Clone, PartialEq)]
struct Contact {
    name: String,
    phone: String,
}

// ANCHOR: file
/// Where the contacts are kept: one a line, the name and the number
/// parted by a tab.
fn file() -> PathBuf {
    glib::user_data_dir().join(ID).join("contacts.tsv")
}

fn read() -> io::Result<Vec<Contact>> {
    let text = match fs::read_to_string(file()) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut contacts: Vec<Contact> = text
        .lines()
        .filter_map(|line| {
            let (name, phone) = line.split_once('\t')?;
            Some(Contact {
                name: name.to_owned(),
                phone: phone.to_owned(),
            })
        })
        .collect();
    contacts.sort_by_key(|contact| contact.name.to_lowercase());
    Ok(contacts)
}

/// The contacts as the file keeps them, a tab or a line break typed into a
/// name or a number made a space.
fn lines(contacts: &[Contact]) -> String {
    let clean = |text: &str| text.replace(['\t', '\n'], " ");
    let mut lines = String::new();
    for contact in contacts {
        lines.push_str(&clean(&contact.name));
        lines.push('\t');
        lines.push_str(&clean(&contact.phone));
        lines.push('\n');
    }
    lines
}

/// Writes `lines` to a new file beside the old one, then puts it in the old
/// one's place, so the file is never left half written.
fn write(lines: &str) -> io::Result<()> {
    let file = file();
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let written = file.with_extension("tsv.new");
    fs::write(&written, lines)?;
    fs::rename(written, file)
}
// ANCHOR_END: file

// ANCHOR: initial
fn initial(name: &str) -> String {
    name.chars()
        .find(|character| !character.is_whitespace())
        .filter(|character| character.is_alphabetic())
        .map_or_else(|| "#".to_owned(), |letter| letter.to_uppercase().collect())
}
// ANCHOR_END: initial

// ANCHOR: matches
/// Whether `contact` is one searched for with `wanted`, in lower case: by
/// their name, or by the digits of their number.
fn matches(contact: &Contact, wanted: &str) -> bool {
    let digits = |text: &str| -> String { text.chars().filter(char::is_ascii_digit).collect() };
    let wanted_digits = digits(wanted);
    contact.name.to_lowercase().contains(wanted)
        || (!wanted_digits.is_empty() && digits(&contact.phone).contains(&wanted_digits))
}
// ANCHOR_END: matches
// ANCHOR_END: contact

// ANCHOR: message
#[derive(Clone)]
enum Message {
    Open(usize),
    Back,
    Jump(String),
    Search(String),
    New,
    Edit,
    Typed(Field, String),
    Focused(Field, bool),
    Save,
    Cancel,
    Remove,
    Undo,
    Forget,
    Read(Option<Vec<Contact>>),
    Written(bool),
    Window(AppWindowMessage),
    Close,
}
// ANCHOR_END: message

// ANCHOR: draft
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Name,
    Phone,
}

/// A contact being added, or changed when it is `of` one in the list.
#[derive(Default)]
struct Draft {
    of: Option<usize>,
    name: String,
    phone: String,
    focused: Option<Field>,
}
// ANCHOR_END: draft

// ANCHOR: state
struct AddressBook {
    contacts: Vec<Contact>,
    open: Option<usize>,
    jumped: (String, u32),
    search: String,
    draft: Option<Draft>,
    removed: Option<Contact>,
    undo_timer: Option<Timer>,
    // ANCHOR: stored
    /// Whether the file was read, without which it is never written.
    read: bool,
    reading: Option<Task>,
    writing: Option<Task>,
    /// Whether the contacts changed while they were being written.
    unwritten: bool,
    failed: Option<&'static str>,
    // ANCHOR_END: stored
    sender: Sender<Message>,
    window: AppWindow,
    closed: bool,
}

impl AddressBook {
    fn new(sender: &Sender<Message>, display: &Display) -> Self {
        let about = About {
            name: "Address Book".to_owned(),
            ..About::default()
        };
        Self {
            contacts: Vec::new(),
            open: None,
            jumped: (String::new(), 0),
            search: String::new(),
            draft: None,
            removed: None,
            undo_timer: None,
            read: false,
            // ANCHOR: reading
            reading: Some(sender.spawn_blocking(|| Message::Read(read().ok()))),
            // ANCHOR_END: reading
            writing: None,
            unwritten: false,
            failed: None,
            sender: sender.clone(),
            window: AppWindow::new(display, about, sender, Message::Window),
            closed: false,
        }
    }
}
// ANCHOR_END: state

// ANCHOR: list
impl AddressBook {
    // ANCHOR: search
    fn list(&self) -> View<Message> {
        let wanted = self.search.trim().to_lowercase();
        let found: Vec<(usize, &Contact)> = self
            .contacts
            .iter()
            .enumerate()
            .filter(|(_, contact)| matches(contact, &wanted))
            .collect();
        let search =
            search_entry(&self.search, "Search contacts", Message::Search).margin(Insets {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 12.0,
            });
        let shown = if self.reading.is_some() {
            column![].into()
        } else if self.contacts.is_empty() {
            status_page(
                "avatar-default-symbolic",
                "No Contacts",
                "Contacts you add show here.",
            )
        } else if found.is_empty() {
            status_page(
                "system-search-symbolic",
                "No Results",
                "Try another name or number.",
            )
        } else {
            self.sections(&found)
        };
        let failed = self.failed.map(|text| {
            banner(text, None).margin(Insets {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 12.0,
            })
        });
        column![..failed, search, shown]
            .spacing(12.0)
            .expand(true, true)
            .into()
    }
    // ANCHOR_END: search

    fn sections(&self, found: &[(usize, &Contact)]) -> View<Message> {
        let mut sections: Vec<(String, Vec<View<Message>>)> = Vec::new();
        for &(at, contact) in found {
            let letter = initial(&contact.name);
            if sections.last().is_none_or(|(last, _)| *last != letter) {
                sections.push((letter.clone(), Vec::new()));
            }
            let row = action_row(
                contact.name.clone(),
                contact.phone.clone(),
                [avatar(36.0, &contact.name, None)],
                [],
                Some(Message::Open(at)),
            )
            .list_item(self.open == Some(at))
            .key(at);
            if let Some((_, rows)) = sections.last_mut() {
                rows.push(row);
            }
        }
        let letters: Vec<String> = sections.iter().map(|(letter, _)| letter.clone()).collect();
        // ANCHOR: groups
        let (jumped, jumps) = &self.jumped;
        let groups = column(sections.into_iter().map(|(letter, rows)| {
            preferences_group(letter.clone(), "", None, [boxed_list(false, None, rows)]).key(letter)
        }))
        .spacing(18.0)
        .margin(Insets {
            top: 0.0,
            right: INDEX_ROOM,
            bottom: 12.0,
            left: 12.0,
        })
        .reveals(jumped.clone(), *jumps);
        // ANCHOR_END: groups
        // ANCHOR: index
        let list = scroll(Axis::Down, groups).expand(true, true);
        // One section needs no index to jump around in.
        if letters.len() < 2 {
            return list.into();
        }
        let index = index_bar(letters.clone(), move |at| {
            Message::Jump(letters[at].clone())
        })
        .align(Align::End, Align::Center);
        overlay![list, index].expand(true, true)
        // ANCHOR_END: index
    }
}
// ANCHOR_END: list

// ANCHOR: details
fn details(contact: &Contact) -> Page<Message> {
    let phone = action_row(contact.phone.clone(), "Mobile", [], [], None);
    let content = preferences_groups([
        avatar(96.0, &contact.name, None).align(Align::Center, Align::Start),
        preferences_group("Phone", "", None, [boxed_list(false, None, [phone])]),
    ]);
    Page::scrolled(content)
        .title(contact.name.clone())
        .action(button("Remove").destructive().on_press(Message::Remove))
        .action(button("Edit").on_press(Message::Edit))
}
// ANCHOR_END: details

// ANCHOR: save
impl AddressBook {
    fn save(&mut self) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        let saved = Contact {
            name: draft.name.trim().to_owned(),
            phone: draft.phone.trim().to_owned(),
        };
        match draft.of.and_then(|at| self.contacts.get_mut(at)) {
            Some(contact) => *contact = saved.clone(),
            None => self.contacts.push(saved.clone()),
        }
        self.contacts
            .sort_by_key(|contact| contact.name.to_lowercase());
        self.open = self.contacts.iter().position(|contact| *contact == saved);
    }
}
// ANCHOR_END: save

// ANCHOR: remove
impl AddressBook {
    fn remove(&mut self) {
        let Some(at) = self.open.take() else {
            return;
        };
        if at < self.contacts.len() {
            self.removed = Some(self.contacts.remove(at));
            self.undo_timer = Some(self.sender.after(UNDO_FOR, Message::Forget));
        }
    }

    fn undo(&mut self) {
        self.undo_timer = None;
        let Some(contact) = self.removed.take() else {
            return;
        };
        self.contacts.push(contact.clone());
        self.contacts.sort_by_key(|known| known.name.to_lowercase());
        self.open = self.contacts.iter().position(|known| *known == contact);
    }
}
// ANCHOR_END: remove

// ANCHOR: store
impl AddressBook {
    /// Writes the contacts to their file, one write at a time: changed while
    /// one runs, they are written again once it is done.
    fn store(&mut self) {
        if !self.read {
            return;
        }
        if self.writing.is_some() {
            self.unwritten = true;
            return;
        }
        let lines = lines(&self.contacts);
        let writing = self
            .sender
            .spawn_blocking(move || Message::Written(write(&lines).is_ok()));
        self.writing = Some(writing);
    }
}
// ANCHOR_END: store

// ANCHOR: form
impl Draft {
    fn page(&self, narrow: bool) -> Page<Message> {
        let field = |title: &str, field: Field, text: &str| {
            let input = entry(text).on_input(move |text| Message::Typed(field, text));
            // A new form starts with the name to type.
            let input = if field == Field::Name {
                input.focus_on_show("name")
            } else {
                input
            };
            entry_row(
                title,
                self.focused == Some(field),
                text.is_empty(),
                input,
                [],
            )
            .on_focus(move |focused| Message::Focused(field, focused))
            .key(title)
        };
        let rows = [
            field("Name", Field::Name, &self.name),
            field("Phone", Field::Phone, &self.phone),
        ];
        let title = if self.of.is_some() {
            "Edit Contact"
        } else {
            "New Contact"
        };
        let save = button("Save")
            .suggested()
            .on_press(Message::Save)
            .enabled(!self.name.trim().is_empty());
        let page = Page::scrolled(preferences_groups([boxed_list(false, None, rows)])).title(title);
        let page = if narrow {
            page
        } else {
            page.action(button("Cancel").on_press(Message::Cancel))
        };
        page.action(save)
    }
}
// ANCHOR_END: form

impl Component for AddressBook {
    type Message = Message;

    // ANCHOR: update
    fn update(&mut self, message: Message) {
        match message {
            Message::Open(at) => self.open = Some(at),
            Message::Back => {
                if self.draft.take().is_none() {
                    self.open = None;
                }
            }
            Message::Jump(letter) => self.jumped = (letter, self.jumped.1.wrapping_add(1)),
            Message::Search(text) => self.search = text,
            Message::New => self.draft = Some(Draft::default()),
            Message::Edit => {
                if let Some(contact) = self.open.and_then(|at| self.contacts.get(at)) {
                    self.draft = Some(Draft {
                        of: self.open,
                        name: contact.name.clone(),
                        phone: contact.phone.clone(),
                        focused: None,
                    });
                }
            }
            Message::Typed(field, text) => {
                if let Some(draft) = &mut self.draft {
                    match field {
                        Field::Name => draft.name = text,
                        Field::Phone => draft.phone = text,
                    }
                }
            }
            Message::Focused(field, focused) => {
                if let Some(draft) = &mut self.draft {
                    if focused {
                        draft.focused = Some(field);
                    } else if draft.focused == Some(field) {
                        draft.focused = None;
                    }
                }
            }
            Message::Save => {
                self.save();
                self.store();
            }
            Message::Remove => {
                self.remove();
                self.store();
            }
            Message::Undo => {
                self.undo();
                self.store();
            }
            // ANCHOR: heard
            Message::Read(read) => {
                self.reading = None;
                match read {
                    Some(contacts) => {
                        self.contacts = contacts;
                        self.read = true;
                    }
                    None => self.failed = Some("The contacts cannot be read"),
                }
            }
            Message::Written(written) => {
                self.writing = None;
                self.failed = (!written).then_some("The contacts cannot be saved");
                if self.unwritten {
                    self.unwritten = false;
                    self.store();
                }
            }
            // ANCHOR_END: heard
            Message::Forget => {
                self.removed = None;
                self.undo_timer = None;
            }
            Message::Cancel => self.draft = None,
            Message::Window(message) => self.window.update(message),
            Message::Close => self.closed = true,
        }
    }
    // ANCHOR_END: update

    // ANCHOR: view
    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if self.closed {
            return Vec::new();
        }
        let narrow = self.window.narrow();
        let chosen = self.open.and_then(|at| self.contacts.get(at));
        let open = match (&self.draft, chosen) {
            (Some(draft), _) => Some(draft.page(narrow)),
            (None, Some(contact)) => Some(details(contact)),
            (None, None) if narrow || self.contacts.is_empty() => None,
            (None, None) => Some(Page::new(status_page(
                "avatar-default-symbolic",
                "No Contact Chosen",
                "Choose one from the list.",
            ))),
        };
        let new = icon_button("list-add-symbolic", "New Contact").on_press(Message::New);
        // ANCHOR: toast
        let told = self.removed.as_ref().map(|contact| {
            toast(
                format!("{} was removed", contact.name),
                Some(("Undo".to_owned(), Message::Undo)),
                Message::Forget,
            )
        });
        let body = Body::list(self.list(), open, Message::Back)
            .action(new)
            .shortcut("<Control>n", Message::New)
            .over(told);
        // ANCHOR_END: toast
        let options = WindowOptions {
            title: "Address Book".to_owned(),
            app_id: ID.to_owned(),
            size: (900, 640),
            least: (360, 480),
            ..WindowOptions::default()
        };
        vec![self.window.window(
            "address-book",
            options,
            body,
            Message::Window,
            Message::Close,
        )]
    }
    // ANCHOR_END: view
}

fn main() -> glib::ExitCode {
    Program::new(ID).run(|sender, display| AddressBook::new(&sender, display))
}
// ANCHOR_END: all
