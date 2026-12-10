use std::process::ExitCode;

use meridian_toolkit::{paint, prelude::*};

struct Note {
    title: &'static str,
    tag: Option<&'static str>,
    body: &'static str,
}

const NOTES: &[Note] = &[
    Note {
        title: "Packing List",
        tag: Some("Travel"),
        body: "Charger, notebook, rain jacket, and adapter.",
    },
    Note {
        title: "Weekend Reading",
        tag: Some("Books"),
        body: "Finish the chapters on layout constraints and spring motion.",
    },
    Note {
        title: "Release Checklist",
        tag: Some("Work"),
        body: "Verify examples, check documentation links, and tag the build.",
    },
    Note {
        title: "Quick Scratch",
        tag: None,
        body: "Untagged note shown without a subtitle in the toolbar.",
    },
];

#[derive(Clone)]
enum Message {
    Search(String),
    Select(usize),
    Back,
    ClearSearch,
}

struct NotesApp {
    query: String,
    selected: Option<usize>,
}

impl Default for NotesApp {
    fn default() -> Self {
        Self {
            query: String::new(),
            selected: Some(0),
        }
    }
}

impl NotesApp {
    fn visible_indices(&self) -> Vec<usize> {
        let needle = self.query.trim().to_lowercase();
        NOTES
            .iter()
            .enumerate()
            .filter(|(_, note)| {
                needle.is_empty()
                    || note.title.to_lowercase().contains(&needle)
                    || note.body.to_lowercase().contains(&needle)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn list_panel(&self) -> View<Message> {
        let matches = self.visible_indices();
        let list_body: View<Message> = if matches.is_empty() {
            empty_state("edit-find-symbolic", "No Matching Notes")
                .description("Try a different search term or clear the filter.")
                .action("Clear Search", Message::ClearSearch)
                .into_view()
        } else {
            let rows = matches.into_iter().map(|index| {
                let note = &NOTES[index];
                let active = self.selected == Some(index);
                list_row(note.title)
                    .when_some(note.tag, ListRow::subtitle)
                    .on_press(Message::Select(index))
                    .when(active, |row| row.background(paint::ACCENT_SOFT))
                    .key(index)
            });
            scroll(Axis::Down, card_list(rows).margin(Insets::xy(12, 8)))
                .expand()
                .into_view()
        };

        col![
            search_entry(&self.query, "Filter notes", Message::Search).margin(Insets::xy(12, 8)),
            list_body,
        ]
        .expand()
        .into_view()
    }

    fn detail_page(&self) -> Option<Page<Message>> {
        let index = self.selected?;
        let note = NOTES.get(index)?;
        let content = col![label(note.body).wrap().selectable()]
            .spacing(12)
            .margin(Insets::all(24));

        Some(
            Page::scrolled(content)
                .title(note.title)
                .when_some(note.tag, Page::subtitle)
                .key(index),
        )
    }
}

impl App for NotesApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Search(query) => {
                self.query = query;
                let visible = self.visible_indices();
                if self.selected.is_some_and(|index| !visible.contains(&index)) {
                    self.selected = visible.first().copied();
                }
            }
            Message::Select(index) => self.selected = Some(index),
            Message::Back => self.selected = None,
            Message::ClearSearch => {
                self.query.clear();
                self.selected = Some(0);
            }
        }
    }

    fn body(&self, cx: &Context) -> Body<Message> {
        let detail = self.detail_page().or_else(|| {
            (!cx.narrow()).then(|| {
                Page::new(
                    empty_state("document-edit-symbolic", "Select a Note")
                        .description("Pick a note from the list to read its contents."),
                )
            })
        });
        Body::list(self.list_panel(), detail, Message::Back).list_title("Notes")
    }
}

fn main() -> ExitCode {
    Program::new("com.example.MasterDetail")
        .name("Notes")
        .size(760, 480)
        .run(|_| NotesApp::default())
}
