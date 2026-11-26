// ANCHOR: all
use meridian_toolkit::prelude::*;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use meridian_toolkit::{
    Align, App, Axis, Body, Context, Insets, MenuItem, Page, Program, Sender, Subscription, Task,
    View, avatar, banner, button, card_list, column, empty_state, entry, entry_row, icon_button,
    index_bar, list_row, overlay, scroll, search_entry, section, sections,
    settings::{Group, Keys, Settings},
    subscription, toast,
};
use serde::{Deserialize, Serialize};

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
/// Where the contacts are kept in `folder`: one a line, the name and the
/// number parted by a tab.
fn file(folder: &Path) -> PathBuf {
    folder.join("contacts.tsv")
}

fn read(file: &Path) -> io::Result<Vec<Contact>> {
    let text = match fs::read_to_string(file) {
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
fn write(file: &Path, lines: &str) -> io::Result<()> {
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
    Draft(Edited),
    Save,
    Cancel,
    Remove,
    Undo,
    Forget,
    Read(Option<Vec<Contact>>),
    Written(bool),
    Changed,
    ShowNumbers(bool),
    Preferred(Preferences),
}
// ANCHOR_END: message

// ANCHOR: draft
/// A contact being added, or changed when it is `of` one in the list.
#[derive(Default)]
struct Draft {
    of: Option<usize>,
    name: String,
    phone: String,
}

/// What its form tells it.
#[derive(Clone)]
enum Edited {
    Name(String),
    Phone(String),
}

impl Draft {
    fn update(&mut self, edited: Edited) {
        match edited {
            Edited::Name(name) => self.name = name,
            Edited::Phone(phone) => self.phone = phone,
        }
    }

    fn form(&self) -> View<Edited> {
        card_list([
            // A new form starts with the name to type.
            entry_row(
                "Name",
                entry(&self.name).on_input(Edited::Name).focus_on_show(),
            ),
            entry_row("Phone", entry(&self.phone).on_input(Edited::Phone)),
        ])
        .into()
    }
}
// ANCHOR_END: draft

// ANCHOR: preferences
/// How the list shows the contacts, kept as the app's preferences.
#[derive(Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
struct Preferences {
    /// Each contact's phone number shows under their name.
    show_numbers: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { show_numbers: true }
    }
}

impl Group for Preferences {
    const NAME: &'static str = "preferences";
}
// ANCHOR_END: preferences

// ANCHOR: state
struct AddressBook {
    contacts: Vec<Contact>,
    open: Option<usize>,
    search: String,
    draft: Option<Draft>,
    removed: Option<Contact>,
    // ANCHOR: stored
    /// Whether the file was read, without which it is never written.
    read: bool,
    reading: Option<Task>,
    writing: Option<Task>,
    /// Whether the contacts changed while they were being written.
    unwritten: bool,
    failed: Option<&'static str>,
    // ANCHOR_END: stored
    /// The file the contacts are kept in.
    file: PathBuf,
    settings: Settings,
    preferences: Preferences,
    sender: Sender<Message>,
}

impl AddressBook {
    /// The address book of the contacts kept in `folder`, its preferences
    /// in `settings`.
    fn new(sender: &Sender<Message>, folder: &Path, settings: Settings) -> Self {
        let file = file(folder);
        let reading = file.clone();
        Self {
            contacts: Vec::new(),
            open: None,
            search: String::new(),
            draft: None,
            removed: None,
            read: false,
            // ANCHOR: reading
            reading: Some(sender.spawn_blocking(move || Message::Read(read(&reading).ok()))),
            // ANCHOR_END: reading
            writing: None,
            unwritten: false,
            failed: None,
            file,
            preferences: settings.get(),
            settings,
            sender: sender.clone(),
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
            empty_state("avatar-default-symbolic", "No Contacts")
                .description("Contacts you add show here.")
                .into()
        } else if found.is_empty() {
            empty_state("system-search-symbolic", "No Results")
                .description("Try another name or number.")
                .into()
        } else {
            self.sections(&found)
        };
        let failed = self.failed.map(|text| {
            banner(text).margin(Insets {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 12.0,
            })
        });
        column![..failed, search, shown]
            .spacing(12.0)
            .expand()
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
            let row = list_row(contact.name.clone());
            let row = if self.preferences.show_numbers {
                row.subtitle(contact.phone.clone())
            } else {
                row
            };
            let row = row
                .prefix(avatar(36.0, &contact.name))
                .on_press(Message::Open(at))
                .list_item(self.open == Some(at))
                .key(at);
            if let Some((_, rows)) = sections.last_mut() {
                rows.push(row.into());
            }
        }
        let letters: Vec<String> = sections.iter().map(|(letter, _)| letter.clone()).collect();
        // ANCHOR: groups
        let groups = column(
            sections
                .into_iter()
                .map(|(letter, rows)| section(letter.clone()).rows(rows).key(letter)),
        )
        .spacing(18.0)
        .margin(Insets {
            top: 0.0,
            right: INDEX_ROOM,
            bottom: 12.0,
            left: 12.0,
        });
        // ANCHOR_END: groups
        // ANCHOR: index
        let list = scroll(Axis::Down, groups).expand();
        // One section needs no index to jump around in.
        if letters.len() < 2 {
            return list.into();
        }
        let index = index_bar(letters.clone(), move |at| {
            Message::Jump(letters[at].clone())
        })
        .align(Align::End, Align::Center);
        overlay![list, index].expand().into()
        // ANCHOR_END: index
    }
}
// ANCHOR_END: list

// ANCHOR: details
fn details(contact: &Contact) -> Page<Message> {
    let phone = list_row(contact.phone.clone()).subtitle("Mobile");
    let content = sections([
        View::from(avatar(96.0, &contact.name).align(Align::Center, Align::Start)),
        section("Phone").rows([phone]).into(),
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
        }
    }

    fn undo(&mut self) {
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
        let (file, lines) = (self.file.clone(), lines(&self.contacts));
        let writing = self
            .sender
            .spawn_blocking(move || Message::Written(write(&file, &lines).is_ok()));
        self.writing = Some(writing);
    }
}
// ANCHOR_END: store

// ANCHOR: form
impl Draft {
    fn page(&self, narrow: bool) -> Page<Message> {
        let title = if self.of.is_some() {
            "Edit Contact"
        } else {
            "New Contact"
        };
        let save = button("Save")
            .suggested()
            .on_press(Message::Save)
            .enabled(!self.name.trim().is_empty());
        let form = self.form().map(Message::Draft);
        let page = Page::scrolled(sections([form])).title(title);
        let page = if narrow {
            page
        } else {
            page.action(button("Cancel").on_press(Message::Cancel))
        };
        page.action(save)
    }
}
// ANCHOR_END: form

impl App for AddressBook {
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
            Message::Jump(letter) => self.sender.reveal(letter),
            Message::Search(text) => self.search = text,
            Message::New => self.draft = Some(Draft::default()),
            Message::Edit => {
                if let Some(contact) = self.open.and_then(|at| self.contacts.get(at)) {
                    self.draft = Some(Draft {
                        of: self.open,
                        name: contact.name.clone(),
                        phone: contact.phone.clone(),
                    });
                }
            }
            Message::Draft(edited) => {
                if let Some(draft) = &mut self.draft {
                    draft.update(edited);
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
            Message::Forget => self.removed = None,
            // ANCHOR: changed
            Message::Changed => {
                if self.writing.is_none() && self.reading.is_none() {
                    let file = self.file.clone();
                    let reading = self
                        .sender
                        .spawn_blocking(move || Message::Read(read(&file).ok()));
                    self.reading = Some(reading);
                }
            }
            // ANCHOR_END: changed
            // ANCHOR: preferred
            Message::ShowNumbers(on) => {
                self.settings
                    .change(|preferences: &mut Preferences| preferences.show_numbers = on);
            }
            Message::Preferred(preferences) => self.preferences = preferences,
            // ANCHOR_END: preferred
            Message::Cancel => self.draft = None,
        }
    }
    // ANCHOR_END: update

    // ANCHOR: view
    fn body(&self, cx: &Context) -> Body<Message> {
        let narrow = cx.narrow();
        let chosen = self.open.and_then(|at| self.contacts.get(at));
        let open = match (&self.draft, chosen) {
            (Some(draft), _) => Some(draft.page(narrow)),
            (None, Some(contact)) => Some(details(contact)),
            (None, None) if narrow || self.contacts.is_empty() => None,
            (None, None) => Some(Page::new(
                empty_state("avatar-default-symbolic", "No Contact Chosen")
                    .description("Choose one from the list."),
            )),
        };
        let new = icon_button("list-add-symbolic", "New Contact").on_press(Message::New);
        let shown = self.preferences.show_numbers;
        let numbers = MenuItem::new("Show Numbers", Message::ShowNumbers(!shown)).checked(shown);
        // ANCHOR: toast
        let told = self.removed.as_ref().map(|contact| {
            toast(format!("{} was removed", contact.name), Message::Forget)
                .action("Undo", Message::Undo)
                .timeout(UNDO_FOR)
        });
        Body::list(self.list(), open, Message::Back)
            .action(new)
            .shortcut("<Control>n", Message::New)
            .over(told)
            .menu(vec![vec![numbers]])
        // ANCHOR_END: toast
    }
    // ANCHOR_END: view

    // ANCHOR: subscriptions
    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Message>> {
        let mut listed = vec![self.settings.followed().map(Message::Preferred)];
        // Followed once read, so that what this app writes is never read
        // over what it holds before it has read it.
        if self.read {
            listed.push(subscription::files(vec![self.file.clone()]).map(|_| Message::Changed));
        }
        listed
    }
    // ANCHOR_END: subscriptions
}

fn main() -> std::process::ExitCode {
    Program::new(ID)
        .name("Address Book")
        .size(900, 640)
        .min_size(360, 480)
        .run(|sender| {
            let folder = meridian_toolkit::files::data_folder(ID);
            AddressBook::new(&sender, &folder, Settings::of(ID))
        })
}
// ANCHOR_END: all

// ANCHOR: tests
#[cfg(test)]
mod tests {
    use meridian_toolkit::testing::AppDriver;

    use super::*;

    /// The address book of the contacts in `folder`, read.
    fn address_book(folder: &Path) -> AppDriver<AddressBook> {
        let settings = Settings::in_folder(&folder.join("settings"));
        let mut book = AppDriver::new(|sender| AddressBook::new(&sender, folder, settings));
        book.run_until("the contacts read", |book| book.with(|book| book.read));
        book
    }

    #[test]
    fn a_contact_added_is_listed_and_kept_in_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let mut book = address_book(folder.path());
        assert!(book.shows("No Contacts"));
        book.press("New Contact");
        book.type_into("Name", "Ada Lovelace");
        book.type_into("Phone", "+44 20 7946 0000");
        book.press("Save");
        assert!(book.shows("Ada Lovelace"));
        book.run_until("the file written", |book| {
            book.with(|book| book.writing.is_none())
        });
        let kept = fs::read_to_string(file(folder.path())).unwrap();
        assert_eq!(kept, "Ada Lovelace\t+44 20 7946 0000\n");
    }

    #[test]
    fn contacts_written_to_the_file_by_something_else_are_shown() {
        let folder = tempfile::tempdir().unwrap();
        let mut book = address_book(folder.path());
        write(&file(folder.path()), "Grace Hopper\t+1 202 555 0100\n").unwrap();
        book.run_until("the file read again", |book| book.shows("Grace Hopper"));
    }

    #[test]
    fn numbers_hidden_stay_hidden_the_next_time() {
        let folder = tempfile::tempdir().unwrap();
        write(&file(folder.path()), "Grace Hopper\t+1 202 555 0100\n").unwrap();
        let mut book = address_book(folder.path());
        assert!(book.shows("+1 202 555 0100"));
        book.send(Message::ShowNumbers(false));
        book.run_until("the numbers hidden", |book| !book.shows("+1 202 555 0100"));
        drop(book);
        let book = address_book(folder.path());
        assert!(!book.shows("+1 202 555 0100"));
    }
}
// ANCHOR_END: tests
