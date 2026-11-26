// ANCHOR: all
use meridian_toolkit::prelude::*;
use meridian_toolkit::{
    Align, App, Axis, Body, Context, Insets, Page, Program, View, avatar, card_list, empty_state,
    list_row, scroll, section, sections,
};

const ID: &str = "com.example.AddressBook";

// ANCHOR: contact
struct Contact {
    name: String,
    phone: String,
}

fn known() -> Vec<Contact> {
    [
        ("Ana Lima", "+351 912 345 678"),
        ("Bruno Costa", "+55 11 98765 4321"),
        ("Chloé Martin", "+33 6 12 34 56 78"),
        ("Emma Nilsson", "+46 70 123 45 67"),
        ("Kenji Sato", "+81 90 1234 5678"),
        ("Leila Haddad", "+961 3 123 456"),
        ("Tomás Ruiz", "+34 612 34 56 78"),
    ]
    .into_iter()
    .map(|(name, phone)| Contact {
        name: name.to_owned(),
        phone: phone.to_owned(),
    })
    .collect()
}
// ANCHOR_END: contact

// ANCHOR: message
#[derive(Clone)]
enum Message {
    Open(usize),
    Back,
}
// ANCHOR_END: message

// ANCHOR: state
struct AddressBook {
    contacts: Vec<Contact>,
    open: Option<usize>,
}

impl AddressBook {
    fn new() -> Self {
        Self {
            contacts: known(),
            open: None,
        }
    }
}
// ANCHOR_END: state

// ANCHOR: list
impl AddressBook {
    fn list(&self) -> View<Message> {
        let rows = self.contacts.iter().enumerate().map(|(at, contact)| {
            list_row(contact.name.clone())
                .subtitle(contact.phone.clone())
                .prefix(avatar(36.0, &contact.name))
                .on_press(Message::Open(at))
                .list_item(self.open == Some(at))
                .key(at)
        });
        scroll(
            Axis::Down,
            card_list(rows)
                .margin(Insets::all(12.0))
                .align(Align::Fill, Align::Start),
        )
        .expand()
        .into()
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
    Page::scrolled(content).title(contact.name.clone())
}
// ANCHOR_END: details

impl App for AddressBook {
    type Message = Message;

    // ANCHOR: update
    fn update(&mut self, message: Message) {
        match message {
            Message::Open(at) => self.open = Some(at),
            Message::Back => self.open = None,
        }
    }
    // ANCHOR_END: update

    // ANCHOR: view
    fn body(&self, cx: &Context) -> Body<Message> {
        let chosen = self.open.and_then(|at| self.contacts.get(at));
        let open = match chosen {
            Some(contact) => Some(details(contact)),
            None if cx.narrow() => None,
            None => Some(Page::new(
                empty_state("avatar-default-symbolic", "No Contact Chosen")
                    .description("Choose one from the list."),
            )),
        };
        Body::list(self.list(), open, Message::Back)
    }
    // ANCHOR_END: view
}

fn main() -> std::process::ExitCode {
    Program::new(ID)
        .name("Address Book")
        .size(900, 640)
        .min_size(360, 480)
        .run(|_| AddressBook::new())
}
// ANCHOR_END: all
