// ANCHOR: all
use meridian_toolkit::prelude::*;
use meridian_toolkit::{
    About, Align, AppWindow, AppWindowMessage, Axis, Body, Component, Context, Display, Insets,
    Page, Program, Sender, Surface, View, WindowOptions, action_row, avatar, boxed_list, column,
    index_bar, overlay, preferences_group, preferences_groups, scroll, status_page,
};

const ID: &str = "com.example.AddressBook";
/// Room kept clear beside the list for its index of letters.
const INDEX_ROOM: f32 = 24.0;

// ANCHOR: contact
struct Contact {
    name: String,
    phone: String,
}

fn known() -> Vec<Contact> {
    let mut known: Vec<Contact> = [
        ("Ana Lima", "+351 912 345 678"),
        ("Aiko Tanaka", "+81 80 2345 6789"),
        ("Bruno Costa", "+55 11 98765 4321"),
        ("Bea Schmidt", "+49 151 2345 6789"),
        ("Chloé Martin", "+33 6 12 34 56 78"),
        ("Carlos Mendes", "+351 963 210 987"),
        ("Dara Okafor", "+234 803 123 4567"),
        ("Emma Nilsson", "+46 70 123 45 67"),
        ("Elif Yılmaz", "+90 532 123 45 67"),
        ("Farah Aziz", "+60 12 345 6789"),
        ("Hannah Weber", "+43 664 1234567"),
        ("Iris van Dijk", "+31 6 12345678"),
        ("Jonas Berg", "+47 412 34 567"),
        ("Kenji Sato", "+81 90 1234 5678"),
        ("Leila Haddad", "+961 3 123 456"),
        ("Luca Romano", "+39 312 345 6789"),
        ("Maya Cohen", "+972 52 123 4567"),
        ("Nora Lindqvist", "+358 40 123 4567"),
        ("Omar Farouk", "+20 10 1234 5678"),
        ("Priya Nair", "+91 98765 43210"),
        ("Sofia Rossi", "+39 333 123 4567"),
        ("Tomás Ruiz", "+34 612 34 56 78"),
        ("Yusuf Demir", "+90 555 987 65 43"),
        ("Zoe Clarke", "+44 7700 900123"),
    ]
    .into_iter()
    .map(|(name, phone)| Contact {
        name: name.to_owned(),
        phone: phone.to_owned(),
    })
    .collect();
    // ANCHOR: sort
    known.sort_by_key(|contact| contact.name.to_lowercase());
    // ANCHOR_END: sort
    known
}

// ANCHOR: initial
fn initial(name: &str) -> String {
    name.chars()
        .find(|character| !character.is_whitespace())
        .filter(|character| character.is_alphabetic())
        .map_or_else(|| "#".to_owned(), |letter| letter.to_uppercase().collect())
}
// ANCHOR_END: initial
// ANCHOR_END: contact

// ANCHOR: message
#[derive(Clone)]
enum Message {
    Open(usize),
    Back,
    Jump(String),
    Window(AppWindowMessage),
    Close,
}
// ANCHOR_END: message

// ANCHOR: state
struct AddressBook {
    contacts: Vec<Contact>,
    open: Option<usize>,
    jumped: (String, u32),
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
            jumped: (String::new(), 0),
            window: AppWindow::new(display, about, sender, Message::Window),
            closed: false,
        }
    }
}
// ANCHOR_END: state

// ANCHOR: list
impl AddressBook {
    fn list(&self) -> View<Message> {
        let mut sections: Vec<(String, Vec<View<Message>>)> = Vec::new();
        for (at, contact) in self.contacts.iter().enumerate() {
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
            Message::Jump(letter) => self.jumped = (letter, self.jumped.1.wrapping_add(1)),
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
