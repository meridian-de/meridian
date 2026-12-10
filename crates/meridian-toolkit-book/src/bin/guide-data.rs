use std::{collections::HashSet, process::ExitCode};

use meridian_toolkit::{paint, prelude::*};

#[derive(Clone)]
struct TreeEntry {
    id: u32,
    name: &'static str,
    size_kb: u32,
    depth: usize,
    has_children: bool,
}

#[derive(Clone, PartialEq)]
struct SummaryData {
    total_rows: usize,
    selected: Option<usize>,
}

#[derive(Clone)]
enum SummaryAction {
    ClearSelection,
}

#[derive(Clone)]
enum Message {
    Sort(Sorted),
    SelectRow(usize),
    ToggleBranch(u32),
    Reorder(ReorderEvent<u32>),
    Summary(SummaryAction),
}

struct DataViewsApp {
    entries: Vec<TreeEntry>,
    expanded: HashSet<u32>,
    sorted: Sorted,
    selected: Option<usize>,
    order: Vec<u32>,
    reorder: Reorder<u32>,
}

impl Default for DataViewsApp {
    fn default() -> Self {
        Self {
            entries: vec![
                TreeEntry {
                    id: 1,
                    name: "src",
                    size_kb: 42,
                    depth: 0,
                    has_children: true,
                },
                TreeEntry {
                    id: 2,
                    name: "main.rs",
                    size_kb: 8,
                    depth: 1,
                    has_children: false,
                },
                TreeEntry {
                    id: 3,
                    name: "view.rs",
                    size_kb: 34,
                    depth: 1,
                    has_children: false,
                },
                TreeEntry {
                    id: 4,
                    name: "Cargo.toml",
                    size_kb: 2,
                    depth: 0,
                    has_children: false,
                },
            ],
            expanded: HashSet::from([1]),
            sorted: Sorted {
                column: 0,
                ascending: true,
            },
            selected: Some(0),
            order: vec![1, 2, 3],
            reorder: Reorder::new(),
        }
    }
}

// ANCHOR: memo
fn render_summary(data: &SummaryData) -> View<SummaryAction> {
    let text = match data.selected {
        Some(row) => format!("{} rows (row {} selected)", data.total_rows, row + 1),
        None => format!("{} rows", data.total_rows),
    };
    row![
        label(text).expand_width(),
        ..data.selected.map(|_| button("Clear")
            .flat()
            .on_press(SummaryAction::ClearSelection)),
    ]
    .spacing(8)
    .align(Align::Fill, Align::Center)
    .into_view()
}
// ANCHOR_END: memo

impl DataViewsApp {
    fn visible_entries(&self) -> Vec<TreeEntry> {
        let mut rows = Vec::new();
        let mut hide_below: Option<usize> = None;
        for entry in &self.entries {
            if let Some(limit) = hide_below {
                if entry.depth > limit {
                    continue;
                }
                hide_below = None;
            }
            rows.push(entry.clone());
            if entry.has_children && !self.expanded.contains(&entry.id) {
                hide_below = Some(entry.depth);
            }
        }
        rows
    }

    // ANCHOR: table_tree
    fn tree_table(&self) -> View<Message> {
        let rows = self.visible_entries();
        let cell_rows = rows.clone();
        let tree_rows = rows.clone();
        let expanded = self.expanded.clone();
        let selected = self.selected;

        let columns = [
            TableColumn::new("Name").fill(),
            TableColumn::new("Size")
                .width(96)
                .align(Align::End)
                .sort_desc_first(),
        ];

        table(columns, rows.len(), move |row, col| {
            let entry = &cell_rows[row];
            match col {
                0 => label(entry.name),
                _ => label(format!("{} KB", entry.size_kb)),
            }
        })
        .sorted(Some(self.sorted), Message::Sort)
        .row_selected(move |row| selected == Some(row))
        .on_press(|row, _| Message::SelectRow(row))
        .tree(move |row| {
            let entry = &tree_rows[row];
            if entry.has_children {
                TreeRow::branch(
                    entry.depth,
                    expanded.contains(&entry.id),
                    Message::ToggleBranch(entry.id),
                )
            } else {
                TreeRow::leaf(entry.depth)
            }
        })
        .min_size(0, 180)
        .expand_width()
        .into_view()
    }
    // ANCHOR_END: table_tree

    // ANCHOR: lazy_scroll
    fn virtualized_feed() -> View<Message> {
        let rows = lazy_list(500, 36, |index| {
            label(format!("Log entry #{index}")).margin(Insets::xy(12, 6))
        });

        let tiles = lazy_grid(4, 120, (120.0, 56.0), |index| {
            overlay![label(format!("Tile {index}")).align(Align::Center, Align::Center)]
                .background(paint::CARD)
                .radius(8)
        })
        .fit_columns(2, 6)
        .spacing(8);

        scroll(
            Axis::Down,
            col![
                label("Virtualized list and grid in one scroll container").font(Font::HEADING),
                rows,
                tiles,
            ]
            .spacing(12)
            .margin(Insets::all(12)),
        )
        .min_size(0, 180)
        .expand()
        .into_view()
    }
    // ANCHOR_END: lazy_scroll

    fn reorder_row(id: u32) -> View<Message> {
        list_row(format!("Stage {id}"))
            .prefix(drag_handle())
            .into_view()
    }

    // ANCHOR: reorder
    fn reorder_card(&self) -> View<Message> {
        let items = self
            .order
            .iter()
            .copied()
            .map(|id| (id, Self::reorder_row(id)));
        self.reorder.card(0, items, Message::Reorder)
    }

    fn apply_reorder(&mut self, event: &ReorderEvent<u32>) {
        if let Some(drop) = self.reorder.update_list(event, &self.order)
            && let ReorderTarget::Slot { index, .. } = drop.target
            && let Some(from) = self.order.iter().position(|id| *id == drop.item)
        {
            let moved = self.order.remove(from);
            self.order.insert(index.min(self.order.len()), moved);
        }
    }
    // ANCHOR_END: reorder
}

impl App for DataViewsApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Sort(sorted) => {
                self.sorted = sorted;
                self.entries.sort_by(|left, right| {
                    let ordering = match sorted.column {
                        1 => left.size_kb.cmp(&right.size_kb),
                        _ => left.name.cmp(right.name),
                    };
                    if sorted.ascending {
                        ordering
                    } else {
                        ordering.reverse()
                    }
                });
            }
            Message::SelectRow(row) => self.selected = Some(row),
            Message::ToggleBranch(id) => {
                if !self.expanded.remove(&id) {
                    self.expanded.insert(id);
                }
            }
            Message::Reorder(event) => self.apply_reorder(&event),
            Message::Summary(SummaryAction::ClearSelection) => self.selected = None,
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        // ANCHOR: memo_call
        let summary_data = SummaryData {
            total_rows: self.visible_entries().len(),
            selected: self.selected,
        };
        let summary = memo(summary_data, render_summary)
            .map(Message::Summary)
            .key("summary");
        // ANCHOR_END: memo_call

        let content = col![
            summary,
            self.tree_table(),
            self.reorder_card(),
            Self::virtualized_feed(),
        ]
        .spacing(16)
        .margin(Insets::all(20));

        let lifted = self.reorder.lifted(|id| Self::reorder_row(*id));
        let page = Page::new(content).when_some(lifted, |page, view| page.over([view]));
        Body::page(page)
    }
}

fn main() -> ExitCode {
    Program::new("com.example.GuideData")
        .name("Data Views")
        .size(720, 620)
        .run(|_| DataViewsApp::default())
}
