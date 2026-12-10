use std::{process::ExitCode, time::Duration};

use meridian_toolkit::{prelude::*, subscription};

const INSPECTOR_KEY: &str = "inspector";

#[derive(Clone)]
enum Message {
    ToggleInspector,
    InspectorClosed,
    ToggleInspectorFullscreen,
    ToastInspector,
    UndoInspectorAction,
    MainGeometry(WindowGeometry),
    InspectorGeometry(WindowGeometry),
    ToggleUnsaved,
    RequestCloseMain,
    DiscardAndClose,
    CancelClose,
    ChannelTick(u32),
    StartBackgroundJob,
    BackgroundDone(String),
}

struct LifecycleApp {
    sender: Sender<Message>,
    inspector_open: bool,
    inspector_fullscreen: bool,
    unsaved: bool,
    confirm_close: bool,
    main_size: (u32, u32),
    inspector_size: (u32, u32),
    channels: Vec<u32>,
    ticks: u32,
    job_result: String,
}

impl LifecycleApp {
    fn new(sender: Sender<Message>) -> Self {
        Self {
            sender,
            inspector_open: false,
            inspector_fullscreen: false,
            unsaved: false,
            confirm_close: false,
            main_size: (600, 400),
            inspector_size: (400, 280),
            channels: vec![1, 2],
            ticks: 0,
            job_result: "No background job run yet".to_owned(),
        }
    }

    // ANCHOR: remote
    fn start_background_job(&self) {
        let remote: RemoteSender<Message> = self.sender.remote();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let _ = remote.send(Message::BackgroundDone("Worker finished".to_owned()));
        });
    }
    // ANCHOR_END: remote
}

impl App for LifecycleApp {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::ToggleInspector => self.inspector_open = !self.inspector_open,
            // ANCHOR: window_controls
            Message::InspectorClosed => {
                self.inspector_open = false;
                self.sender.close_window(INSPECTOR_KEY);
            }
            Message::ToggleInspectorFullscreen => {
                self.inspector_fullscreen = !self.inspector_fullscreen;
                self.sender
                    .fullscreen_window(INSPECTOR_KEY, self.inspector_fullscreen);
            }
            Message::ToastInspector => {
                self.sender.toast_action_on(
                    INSPECTOR_KEY,
                    "Inspector snapshot saved",
                    "Undo",
                    Message::UndoInspectorAction,
                );
            }
            Message::UndoInspectorAction => {
                self.sender.toast_on(INSPECTOR_KEY, "Snapshot reverted");
            }
            Message::RequestCloseMain => {
                if self.unsaved {
                    self.confirm_close = true;
                } else {
                    self.sender.close();
                }
            }
            Message::DiscardAndClose => {
                self.confirm_close = false;
                self.sender.close();
            }
            // ANCHOR_END: window_controls
            Message::CancelClose => self.confirm_close = false,
            Message::MainGeometry(geometry) => {
                self.main_size = (
                    geometry.width.round() as u32,
                    geometry.height.round() as u32,
                );
            }
            Message::InspectorGeometry(geometry) => {
                self.inspector_size = (
                    geometry.width.round() as u32,
                    geometry.height.round() as u32,
                );
            }
            Message::ToggleUnsaved => self.unsaved = !self.unsaved,
            Message::ChannelTick(channel) => {
                self.ticks += 1;
                self.job_result = format!("Tick from channel {channel}");
            }
            Message::StartBackgroundJob => self.start_background_job(),
            Message::BackgroundDone(text) => self.job_result = text,
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let rows = card_list(views![
            list_row("Main Window Size")
                .subtitle(format!("{} × {}", self.main_size.0, self.main_size.1)),
            list_row("Background Worker").subtitle(self.job_result.as_str()),
            list_row("Subscription Ticks").subtitle(self.ticks.to_string()),
            switch_row("Unsaved Changes", self.unsaved, Message::ToggleUnsaved),
        ]);

        let controls = wrap_box![
            button(if self.inspector_open {
                "Close Inspector"
            } else {
                "Open Inspector"
            })
            .suggested()
            .on_press(Message::ToggleInspector),
            button("Toast Inspector")
                .enabled(self.inspector_open)
                .on_press(Message::ToastInspector),
            button("Run Worker").on_press(Message::StartBackgroundJob),
        ]
        .spacing(8);

        let page = Page::new(col![rows, controls].spacing(16).margin(Insets::all(24))).when(
            self.confirm_close,
            |page| {
                page.dialog(
                    alert("Discard Unsaved Changes?")
                        .body("Closing now drops unsaved work.")
                        .answer("Keep Editing", Answer::Plain, Message::CancelClose)
                        .answer("Discard", Answer::Destructive, Message::DiscardAndClose),
                )
            },
        );

        Body::page(page)
            .on_window_change(Message::MainGeometry)
            .on_close(Message::RequestCloseMain)
    }

    // ANCHOR: extra_window
    fn windows(&self) -> Vec<ExtraWindow<Message>> {
        if !self.inspector_open {
            return Vec::new();
        }
        let size = self.inspector_size;
        let fullscreen = self.inspector_fullscreen;
        vec![
            ExtraWindow::new(INSPECTOR_KEY, "Inspector", move |win_cx| {
                let layout_mode = if win_cx.narrow() { "Narrow" } else { "Wide" };
                let content = col![
                    label(format!("Layout: {layout_mode} ({} × {})", size.0, size.1)),
                    row![
                        button(if fullscreen {
                            "Exit Fullscreen"
                        } else {
                            "Fullscreen"
                        })
                        .on_press(Message::ToggleInspectorFullscreen),
                        button("Close").on_press(Message::InspectorClosed),
                    ]
                    .spacing(8),
                ]
                .spacing(12)
                .margin(Insets::all(20));

                Body::page(Page::new(content))
                    .on_window_change(Message::InspectorGeometry)
                    .on_close(Message::InspectorClosed)
            })
            .size(400, 280),
        ]
    }
    // ANCHOR_END: extra_window

    // ANCHOR: subscriptions
    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Message>> {
        self.channels
            .iter()
            .copied()
            .map(|channel_id| {
                subscription::every(Duration::from_secs(2))
                    .map_with(channel_id, |id, _| Message::ChannelTick(*id))
            })
            .collect()
    }
    // ANCHOR_END: subscriptions
}

fn main() -> ExitCode {
    Program::new("com.example.GuideWindows")
        .name("Multi-Window Lifecycle")
        .size(600, 400)
        .run(LifecycleApp::new)
}
