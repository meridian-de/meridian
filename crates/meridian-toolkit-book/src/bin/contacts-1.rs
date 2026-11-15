// ANCHOR: all
use meridian_toolkit::prelude::*;
use meridian_toolkit::{
    About, Align, AppWindow, AppWindowMessage, Axis, Body, Component, Context, Display, Insets,
    Page, Program, Sender, Surface, View, WindowOptions, action_row, avatar, boxed_list,
    preferences_group, preferences_groups, scroll, status_page,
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
    Window(AppWindowMessage),
    Close,
}
// ANCHOR_END: message

// ANCHOR: state
struct AddressBook {
    contacts: Vec<Contact>,
    open: Option<usize>,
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
            contacts: known(),
            open: None,
            window: AppWindow::new(display, about, sender, Message::Window),
            closed: false,
        }
    }
}
// ANCHOR_END: state

// ANCHOR: list
impl AddressBook {
    fn list(&self) -> View<Message> {
        let rows = self.contacts.iter().enumerate().map(|(at, contact)| {
            action_row(
                contact.name.clone(),
                contact.phone.clone(),
                [avatar(36.0, &contact.name, None)],
                [],
                Some(Message::Open(at)),
            )
            .list_item(self.open == Some(at))
            .key(at)
        });
        scroll(
            Axis::Down,
            boxed_list(false, None, rows)
                .margin(Insets::all(12.0))
                .align(Align::Fill, Align::Start),
        )
        .expand(true, true)
        .into()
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
    Page::scrolled(content).title(contact.name.clone())
}
// ANCHOR_END: details

impl Component for AddressBook {
    type Message = Message;

    // ANCHOR: update
    fn update(&mut self, message: Message) {
        match message {
            Message::Open(at) => self.open = Some(at),
            Message::Back => self.open = None,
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
        let chosen = self.open.and_then(|at| self.contacts.get(at));
        let open = match chosen {
            Some(contact) => Some(details(contact)),
            None if self.window.narrow() => None,
            None => Some(Page::new(status_page(
                "avatar-default-symbolic",
                "No Contact Chosen",
                "Choose one from the list.",
            ))),
        };
        let body = Body::list(self.list(), open, Message::Back);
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
