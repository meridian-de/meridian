//! A shot opened to be painted on: pen, highlighter, arrows, boxes and
//! text, then copied or saved over the shot.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use adw::prelude::*;
use gtk::{gdk, graphene, gsk, pango};
use meridian_i18n::{gettext, gettext_noop};

use crate::painted::Painted;

const WIDTH: f32 = 4.0;
const HIGHLIGHTER_WIDTH: f32 = 18.0;
const HIGHLIGHTER_ALPHA: f32 = 0.4;
const ARROW_HEAD: f32 = 4.5;
const ICON_SIZE: i32 = 16;
const TEXT_SIZE: f64 = 22.0;
const COLORS: [(&str, &str); 5] = [
    (gettext_noop("Red"), "#e62d42"),
    (gettext_noop("Yellow"), "#f5c211"),
    (gettext_noop("Green"), "#3a944a"),
    (gettext_noop("Blue"), "#3584e4"),
    (gettext_noop("Black"), "#1c1c20"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Pen,
    Highlighter,
    Arrow,
    Box,
    Text,
}

#[derive(Debug, Clone)]
enum Mark {
    Line {
        points: Vec<(f32, f32)>,
        color: gdk::RGBA,
        width: f32,
    },
    Arrow {
        from: (f32, f32),
        to: (f32, f32),
        color: gdk::RGBA,
        width: f32,
    },
    Box {
        from: (f32, f32),
        to: (f32, f32),
        color: gdk::RGBA,
        width: f32,
    },
    Text {
        at: (f32, f32),
        layout: pango::Layout,
        color: gdk::RGBA,
    },
}

struct Editor {
    window: adw::ApplicationWindow,
    shot: gdk::Texture,
    path: PathBuf,
    canvas: Painted,
    marks: Rc<RefCell<Vec<Mark>>>,
    drawing: Rc<RefCell<Option<Mark>>>,
    tool: Cell<Tool>,
    color: Cell<gdk::RGBA>,
    undo: gtk::Button,
}

/// Opens `shot`, saved at `path`, to be painted on.
pub fn open(application: &adw::Application, shot: &gdk::Texture, path: PathBuf) {
    let marks: Rc<RefCell<Vec<Mark>>> = Rc::default();
    let drawing: Rc<RefCell<Option<Mark>>> = Rc::default();
    let drawn = (shot.clone(), Rc::clone(&marks), Rc::clone(&drawing));
    let canvas = Painted::new(move |_, snapshot, width, height| {
        let (shot, marks, drawing) = &drawn;
        let scale = fit(shot, width, height);
        let (shown_width, shown_height) =
            (shot.width() as f32 * scale, shot.height() as f32 * scale);
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            (width - shown_width) / 2.0,
            (height - shown_height) / 2.0,
        ));
        snapshot.scale(scale, scale);
        paint(
            snapshot,
            shot,
            marks.borrow().iter().chain(drawing.borrow().iter()),
        );
        snapshot.restore();
    });
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);

    let bar = header_bar();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&bar.header);
    view.set_content(Some(&canvas));
    let (width, height) = window_size(shot);
    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title(gettext("Screenshot"))
        .default_width(width)
        .default_height(height)
        .content(&view)
        .build();

    let editor = Rc::new(Editor {
        window,
        shot: shot.clone(),
        path,
        canvas,
        marks,
        drawing,
        tool: Cell::new(Tool::Pen),
        color: Cell::new(color(COLORS[0].1)),
        undo: bar.undo.clone(),
    });
    editor.follow(&bar);
    editor.show_undoable();
    // Everything else holds the editor weakly: it lives as long as its
    // window, whose handlers go when it is destroyed.
    let kept = Rc::clone(&editor);
    editor.window.connect_destroy(move |_| {
        let _ = &kept;
    });
    editor.window.present();
}

fn fit(shot: &gdk::Texture, width: f32, height: f32) -> f32 {
    (width / shot.width().max(1) as f32)
        .min(height / shot.height().max(1) as f32)
        .min(1.0)
}

fn window_size(shot: &gdk::Texture) -> (i32, i32) {
    let scale = (1200.0 / shot.width().max(1) as f32)
        .min(800.0 / shot.height().max(1) as f32)
        .min(1.0);
    (
        ((shot.width() as f32 * scale) as i32).max(480),
        (shot.height() as f32 * scale) as i32 + 48,
    )
}

fn color(spec: &str) -> gdk::RGBA {
    gdk::RGBA::parse(spec).unwrap_or(gdk::RGBA::RED)
}

fn paint<'a>(snapshot: &gtk::Snapshot, shot: &gdk::Texture, marks: impl Iterator<Item = &'a Mark>) {
    snapshot.append_texture(
        shot,
        &graphene::Rect::new(0.0, 0.0, shot.width() as f32, shot.height() as f32),
    );
    for mark in marks {
        paint_mark(snapshot, mark);
    }
}

fn paint_mark(snapshot: &gtk::Snapshot, mark: &Mark) {
    let stroke = |path: &gsk::Path, color: &gdk::RGBA, width: f32| {
        let stroke = gsk::Stroke::new(width);
        stroke.set_line_cap(gsk::LineCap::Round);
        stroke.set_line_join(gsk::LineJoin::Round);
        snapshot.append_stroke(path, &stroke, color);
    };
    match mark {
        Mark::Line {
            points,
            color,
            width,
        } => {
            let Some(&(x, y)) = points.first() else {
                return;
            };
            let builder = gsk::PathBuilder::new();
            builder.move_to(x, y);
            if points.len() == 1 {
                builder.line_to(x, y);
            }
            for &(x, y) in &points[1..] {
                builder.line_to(x, y);
            }
            stroke(&builder.to_path(), color, *width);
        }
        Mark::Arrow {
            from,
            to,
            color,
            width,
        } => {
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let length = dx.hypot(dy).max(1.0);
            let (ux, uy) = (dx / length, dy / length);
            let builder = gsk::PathBuilder::new();
            builder.move_to(from.0, from.1);
            builder.line_to(to.0, to.1);
            for side in [-1.0, 1.0] {
                // Back along the arrow, and out to one side of it.
                let x = to.0 - ARROW_HEAD * width * (ux - side * uy * 0.6);
                let y = to.1 - ARROW_HEAD * width * (uy + side * ux * 0.6);
                builder.move_to(to.0, to.1);
                builder.line_to(x, y);
            }
            stroke(&builder.to_path(), color, *width);
        }
        Mark::Box {
            from,
            to,
            color,
            width,
        } => {
            let builder = gsk::PathBuilder::new();
            builder.add_rect(&graphene::Rect::new(
                from.0.min(to.0),
                from.1.min(to.1),
                (to.0 - from.0).abs(),
                (to.1 - from.1).abs(),
            ));
            stroke(&builder.to_path(), color, *width);
        }
        Mark::Text { at, layout, color } => {
            snapshot.save();
            snapshot.translate(&graphene::Point::new(at.0, at.1));
            snapshot.append_layout(layout, color);
            snapshot.restore();
        }
    }
}

fn tool_icon(tool: Tool) -> Painted {
    let icon = Painted::new(move |icon, snapshot, width, height| {
        let color = icon.color();
        let size = ICON_SIZE as f32;
        let (left, top) = ((width - size) / 2.0, (height - size) / 2.0);
        let at = |x: f32, y: f32| (left + x, top + y);
        let mark = match tool {
            Tool::Pen => Mark::Line {
                points: vec![at(2.0, 13.0), at(6.0, 6.0), at(10.0, 10.0), at(14.0, 3.0)],
                color,
                width: 1.5,
            },
            Tool::Highlighter => Mark::Line {
                points: vec![at(3.0, 8.0), at(13.0, 8.0)],
                color: gdk::RGBA::new(color.red(), color.green(), color.blue(), 0.6),
                width: 6.0,
            },
            Tool::Arrow => Mark::Arrow {
                from: at(3.0, 13.0),
                to: at(13.0, 3.0),
                color,
                width: 1.5,
            },
            Tool::Box => Mark::Box {
                from: at(2.5, 3.5),
                to: at(13.5, 12.5),
                color,
                width: 1.5,
            },
            Tool::Text => {
                let layout = icon.create_pango_layout(Some("A"));
                let mut font = pango::FontDescription::from_string("Sans Bold");
                font.set_absolute_size(14.0 * f64::from(pango::SCALE));
                layout.set_font_description(Some(&font));
                let (_, logical) = layout.pixel_extents();
                Mark::Text {
                    at: (
                        (width - logical.width() as f32) / 2.0,
                        (height - logical.height() as f32) / 2.0,
                    ),
                    layout,
                    color,
                }
            }
        };
        paint_mark(snapshot, &mark);
    });
    icon.set_size_request(ICON_SIZE, ICON_SIZE);
    icon
}

struct Bar {
    header: adw::HeaderBar,
    tools: Vec<(Tool, gtk::ToggleButton)>,
    colors: Vec<(gdk::RGBA, gtk::ToggleButton)>,
    undo: gtk::Button,
    copy: gtk::Button,
    save: gtk::Button,
}

fn header_bar() -> Bar {
    let header = adw::HeaderBar::builder().show_title(false).build();
    let tool_box = gtk::Box::builder().css_classes(["linked"]).build();
    let mut tools = Vec::new();
    for (tool, name) in [
        (Tool::Pen, gettext("Pen")),
        (Tool::Highlighter, gettext("Highlighter")),
        (Tool::Arrow, gettext("Arrow")),
        (Tool::Box, gettext("Box")),
        (Tool::Text, gettext("Text")),
    ] {
        let button = gtk::ToggleButton::builder()
            .child(&tool_icon(tool))
            .tooltip_text(name)
            .active(tools.is_empty())
            .build();
        if let Some((_, first)) = tools.first() {
            button.set_group(Some(first));
        }
        tool_box.append(&button);
        tools.push((tool, button));
    }
    header.pack_start(&tool_box);

    let color_box = gtk::Box::builder()
        .spacing(4)
        .css_classes(["screenshot-colors"])
        .build();
    let mut colors = Vec::new();
    for (name, spec) in COLORS {
        let swatch = gtk::Box::builder()
            .width_request(16)
            .height_request(16)
            .css_classes([
                "screenshot-swatch",
                &format!("screenshot-{}", name.to_lowercase()),
            ])
            .build();
        let button = gtk::ToggleButton::builder()
            .child(&swatch)
            .tooltip_text(gettext(name))
            .css_classes(["flat", "circular"])
            .active(colors.is_empty())
            .build();
        if let Some((_, first)) = colors.first() {
            button.set_group(Some(first));
        }
        color_box.append(&button);
        colors.push((color(spec), button));
    }
    header.pack_start(&color_box);

    let undo = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text(gettext("Undo"))
        .build();
    header.pack_start(&undo);
    let save = gtk::Button::builder()
        .label(gettext("Save"))
        .css_classes(["suggested-action"])
        .build();
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text(gettext("Copy"))
        .build();
    header.pack_end(&save);
    header.pack_end(&copy);
    Bar {
        header,
        tools,
        colors,
        undo,
        copy,
        save,
    }
}

impl Editor {
    fn follow(self: &Rc<Self>, bar: &Bar) {
        for (tool, button) in &bar.tools {
            let (weak, tool) = (Rc::downgrade(self), *tool);
            button.connect_toggled(move |button| {
                if let (true, Some(editor)) = (button.is_active(), weak.upgrade()) {
                    editor.tool.set(tool);
                }
            });
        }
        for (color, button) in &bar.colors {
            let (weak, color) = (Rc::downgrade(self), *color);
            button.connect_toggled(move |button| {
                if let (true, Some(editor)) = (button.is_active(), weak.upgrade()) {
                    editor.color.set(color);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.undo.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.undo();
            }
        });
        let weak = Rc::downgrade(self);
        bar.copy.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.copy();
            }
        });
        let weak = Rc::downgrade(self);
        bar.save.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.save();
            }
        });
        self.follow_drags();
        self.follow_keys();
    }

    fn follow_drags(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, y| {
            if let Some(editor) = weak.upgrade() {
                editor.begin(editor.in_shot(x, y));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |drag, dx, dy| {
            if let (Some(editor), Some((x, y))) = (weak.upgrade(), drag.start_point()) {
                editor.extend(editor.in_shot(x + dx, y + dy));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(editor) = weak.upgrade() {
                editor.finish();
            }
        });
        self.canvas.add_controller(drag);
    }

    fn follow_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(editor) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            match (control, key.to_lower()) {
                (true, gdk::Key::z) => editor.undo(),
                (true, gdk::Key::c) => editor.copy(),
                (true, gdk::Key::s) => editor.save(),
                (false, gdk::Key::Escape) => editor.window.close(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
    }

    fn in_shot(&self, x: f64, y: f64) -> (f32, f32) {
        let (width, height) = (self.canvas.width() as f32, self.canvas.height() as f32);
        let scale = fit(&self.shot, width, height);
        let left = (width - self.shot.width() as f32 * scale) / 2.0;
        let top = (height - self.shot.height() as f32 * scale) / 2.0;
        ((x as f32 - left) / scale, (y as f32 - top) / scale)
    }

    fn begin(self: &Rc<Self>, at: (f32, f32)) {
        let color = self.color.get();
        let mark = match self.tool.get() {
            Tool::Pen => Mark::Line {
                points: vec![at],
                color,
                width: WIDTH,
            },
            Tool::Highlighter => Mark::Line {
                points: vec![at],
                color: gdk::RGBA::new(color.red(), color.green(), color.blue(), HIGHLIGHTER_ALPHA),
                width: HIGHLIGHTER_WIDTH,
            },
            Tool::Arrow => Mark::Arrow {
                from: at,
                to: at,
                color,
                width: WIDTH,
            },
            Tool::Box => Mark::Box {
                from: at,
                to: at,
                color,
                width: WIDTH,
            },
            Tool::Text => {
                self.ask_text(at);
                return;
            }
        };
        self.drawing.replace(Some(mark));
        self.canvas.queue_draw();
    }

    fn extend(&self, to: (f32, f32)) {
        match self.drawing.borrow_mut().as_mut() {
            Some(Mark::Line { points, .. }) => points.push(to),
            Some(Mark::Arrow { to: end, .. } | Mark::Box { to: end, .. }) => *end = to,
            _ => return,
        }
        self.canvas.queue_draw();
    }

    fn finish(&self) {
        if let Some(mark) = self.drawing.take() {
            self.add(mark);
        }
    }

    fn add(&self, mark: Mark) {
        self.marks.borrow_mut().push(mark);
        self.show_undoable();
        self.canvas.queue_draw();
    }

    fn ask_text(self: &Rc<Self>, at: (f32, f32)) {
        let entry = gtk::Entry::builder()
            .placeholder_text(gettext("Text"))
            .width_chars(18)
            .build();
        let popover = gtk::Popover::builder().child(&entry).build();
        popover.set_parent(&self.canvas);
        let (width, height) = (self.canvas.width() as f32, self.canvas.height() as f32);
        let scale = fit(&self.shot, width, height);
        let left = (width - self.shot.width() as f32 * scale) / 2.0;
        let top = (height - self.shot.height() as f32 * scale) / 2.0;
        popover.set_pointing_to(Some(&gdk::Rectangle::new(
            (left + at.0 * scale) as i32,
            (top + at.1 * scale) as i32,
            1,
            1,
        )));
        let weak = Rc::downgrade(self);
        let shown = popover.clone();
        entry.connect_activate(move |entry| {
            let text = entry.text().trim().to_owned();
            if let (false, Some(editor)) = (text.is_empty(), weak.upgrade()) {
                let layout = editor.canvas.create_pango_layout(Some(&text));
                let mut font = pango::FontDescription::from_string("Sans Bold");
                font.set_absolute_size(TEXT_SIZE * f64::from(pango::SCALE));
                layout.set_font_description(Some(&font));
                editor.add(Mark::Text {
                    at,
                    layout,
                    color: editor.color.get(),
                });
            }
            shown.popdown();
        });
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
        entry.grab_focus();
    }

    fn undo(&self) {
        self.marks.borrow_mut().pop();
        self.show_undoable();
        self.canvas.queue_draw();
    }

    fn show_undoable(&self) {
        self.undo.set_sensitive(!self.marks.borrow().is_empty());
    }

    fn painted(&self) -> Option<gdk::Texture> {
        let snapshot = gtk::Snapshot::new();
        paint(&snapshot, &self.shot, self.marks.borrow().iter());
        let node = snapshot.to_node()?;
        let renderer = self.window.native()?.renderer()?;
        Some(renderer.render_texture(
            &node,
            Some(&graphene::Rect::new(
                0.0,
                0.0,
                self.shot.width() as f32,
                self.shot.height() as f32,
            )),
        ))
    }

    fn copy(&self) {
        if let Some(painted) = self.painted() {
            self.window.clipboard().set_texture(&painted);
        }
    }

    fn save(&self) {
        if let Some(painted) = self.painted() {
            self.window.clipboard().set_texture(&painted);
            let path = self.path.clone();
            glib::spawn_future_local(async move {
                if let Err(error) = super::save(&painted, &path).await {
                    tracing::warn!("{error}");
                }
            });
        }
        self.window.close();
    }
}
