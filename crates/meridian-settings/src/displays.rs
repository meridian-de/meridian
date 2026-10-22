//! Each display's resolution, refresh rate, scale and orientation, and
//! whether it is used at all. A change asks to be kept, and goes back by
//! itself if it is not, in case it left nothing to see the question on.

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{AsFd, AsRawFd},
    rc::Rc,
    time::Duration,
};

use gio::prelude::*;
use meridian_displays::{
    arrangement::{self, Head, Setup},
    client::Outputs,
    hdr_peak, layouts,
};
use meridian_i18n::{gettext, gettext_f, gettext_noop, ngettext_f};
use meridian_toolkit::{
    Answer, Sender, Steps, Timer, View, action_row, alert, combo_row, preferences_group,
    preferences_page, slider, spin_row, style::Style, switch_row,
};

use crate::{
    arrangement::{self as drawn, Arrangement},
    rows::{Choice, choices, group, installed_settings, switch},
    window::{Message as Shown, Page, Ui},
};

const SECONDS_TO_KEEP: u32 = 20;
const SCALES: [f64; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
const VIRTUAL_SIZES: [(i32, i32); 8] = [
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1600, 900),
    (1366, 768),
    (1280, 800),
    (1280, 720),
    (1024, 768),
];
const ORIENTATIONS: [(u32, &str); 4] = [
    (0, gettext_noop("Landscape")),
    (1, gettext_noop("Portrait Right")),
    (3, gettext_noop("Portrait Left")),
    (2, gettext_noop("Landscape (Flipped)")),
];
const PORTRAIT_ORIENTATIONS: [(u32, &str); 4] = [
    (0, gettext_noop("Portrait")),
    (1, gettext_noop("Landscape Right")),
    (3, gettext_noop("Landscape Left")),
    (2, gettext_noop("Portrait (Flipped)")),
];
const VARIABLE_REFRESH_RATE: &str = "variable-refresh-rate";
const FULL_RATE_POINTER: &str = "full-rate-pointer";
const OVERLAY_PLANES: &str = "overlay-planes";
const SDR_BRIGHTNESS: &str = "sdr-brightness";
const BRIGHTNESS_OFF: &str = "brightness-off";
const LOWEST_BRIGHTNESS: &str = "lowest-brightness";
const NIGHT_LIGHT: &str = "night-light";
const NIGHT_LIGHT_SCHEDULED: &str = "night-light-scheduled";
const NIGHT_LIGHT_TEMPERATURE: &str = "night-light-temperature";
const WARMEST: f64 = 1700.0;
const COOLEST: f64 = 6500.0;
const WARMTH_WIDTH: f32 = 220.0;

fn same_scale(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// A change to a display, by its name.
#[derive(Clone)]
pub enum Change {
    Enabled(bool),
    VariableRefreshRate(bool),
    Hdr(bool),
    TenBit(bool),
    Size(i32, i32),
    Refresh(i32),
    Scale(f64),
    Transform(u32),
}

#[derive(Clone)]
pub enum Message {
    /// The displays changed.
    Changed,
    Change(String, Change),
    Mirror(bool),
    /// The primary display, by its name, or none.
    Primary(Option<String>),
    /// A display's brightness set, or left alone, by its name.
    Brightness(String, bool),
    /// A display's peak brightness, by its name.
    Peak(String, f64),
    Arrangement(drawn::Message),
    /// A second gone of those the change is kept for.
    Tick,
    Keep,
    Revert,
}

struct Keeping {
    previous: Vec<Setup>,
    seconds: u32,
    _tick: Timer,
}

struct Displays {
    sender: Sender<Shown>,
    outputs: Option<Rc<RefCell<Outputs>>>,
    settings: Option<gio::Settings>,
    arrangement: Arrangement,
    can_vary_refresh: HashMap<String, bool>,
    keeping: Option<Keeping>,
    _watch: Option<glib::SourceId>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let outputs = match Outputs::connect() {
        Ok(outputs) => Some(Rc::new(RefCell::new(outputs))),
        Err(error) => {
            tracing::warn!("cannot set up displays: {error}");
            None
        }
    };
    let watch = outputs.as_ref().map(|outputs| {
        let fd = outputs.borrow().as_fd().as_raw_fd();
        let (watched, sender) = (Rc::clone(outputs), sender.clone());
        glib_unix::unix_fd_add_local(
            fd,
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                let changed = watched.borrow_mut().dispatch();
                match changed {
                    Ok(changed) => {
                        if changed {
                            sender.send(Shown::Displays(Message::Changed));
                        }
                        glib::ControlFlow::Continue
                    }
                    Err(error) => {
                        tracing::warn!("cannot follow the displays: {error}");
                        glib::ControlFlow::Break
                    }
                }
            },
        )
    });
    let mut displays = Displays {
        sender: sender.clone(),
        outputs,
        settings: installed_settings(sender, layouts::SCHEMA),
        arrangement: Arrangement::default(),
        can_vary_refresh: HashMap::new(),
        keeping: None,
        _watch: watch,
    };
    displays.changed();
    Box::new(displays)
}

fn told(message: Message) -> Shown {
    Shown::Displays(message)
}

fn title_of(head: &Head) -> String {
    if meridian_displays::is_built_in(&head.name) {
        return gettext("Built-in Display");
    }
    let named: Vec<&str> = [head.make.trim(), head.model.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if named.is_empty() {
        head.name.clone()
    } else {
        named.join(" ")
    }
}

impl Page for Displays {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Displays(message) => message,
            Shown::Escape if self.keeping.is_some() => &Message::Revert,
            _ => return,
        };
        match message {
            Message::Changed => self.changed(),
            Message::Change(head, change) => self.change(head, change),
            &Message::Mirror(same) => self.set_mirrored(same),
            Message::Primary(head) => self.choose_primary(head.as_deref()),
            Message::Brightness(head, on) => self.set_brightness_off(head, !on),
            Message::Peak(head, peak) => self.set_peak(head, *peak),
            Message::Arrangement(message) => {
                if let Some(setups) = self.arrangement.update(message) {
                    let previous = self.setups();
                    self.apply(&setups, Some(previous));
                }
            }
            Message::Tick => {
                if let Some(keeping) = &mut self.keeping {
                    keeping.seconds = keeping.seconds.saturating_sub(1);
                    if keeping.seconds == 0 {
                        self.revert();
                    }
                }
            }
            Message::Keep => {
                if self.keeping.take().is_some()
                    && let Some(outputs) = &self.outputs
                {
                    let outputs = outputs.borrow();
                    outputs.keep(outputs.primary().as_deref());
                }
            }
            Message::Revert => self.revert(),
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let Some(outputs) = &self.outputs else {
            return preferences_page([preferences_group(
                "",
                gettext("This session does not let applications set up displays."),
                None,
                [],
            )]);
        };
        let (heads, setups, primary) = {
            let outputs = outputs.borrow();
            (outputs.heads(), outputs.setups(), outputs.primary())
        };
        let enabled = heads.iter().filter(|head| head.enabled).count();
        let same = arrangement::mirrored(&setups);
        let mut groups = Vec::new();
        // Displays that overlap have nowhere to be dragged to.
        if enabled > 1 && !same {
            groups.push(
                preferences_group(
                    gettext("Arrangement"),
                    gettext("Drag the displays to match where they stand"),
                    None,
                    [self
                        .arrangement
                        .view(style, |message| told(Message::Arrangement(message)))],
                )
                .key("arrangement"),
            );
        }
        if enabled > 1 {
            let choices: Vec<Option<String>> = std::iter::once(None)
                .chain(
                    heads
                        .iter()
                        .filter(|head| head.enabled)
                        .map(|head| Some(head.name.clone())),
                )
                .collect();
            let labels: Vec<String> = std::iter::once(gettext("None"))
                .chain(heads.iter().filter(|head| head.enabled).map(title_of))
                .collect();
            let chosen = choices
                .iter()
                .position(|choice| *choice == primary)
                .unwrap_or(0);
            let choices = Rc::new(choices);
            groups.push(
                group(
                    style,
                    if same {
                        gettext("Arrangement")
                    } else {
                        String::new()
                    },
                    "",
                    [
                        switch_row(
                            style,
                            gettext("Mirror"),
                            gettext("Every display shows the same"),
                            same,
                            told(Message::Mirror(!same)),
                        )
                        .key("mirror"),
                        combo_row(
                            style,
                            gettext("Primary Display"),
                            gettext("Where panels and notifications open"),
                            &labels,
                            chosen,
                            ui.is_open("displays:primary"),
                            Shown::Open("displays:primary".to_owned()),
                            move |at| {
                                Shown::Both(Rc::from([
                                    Shown::Dismiss,
                                    told(Message::Primary(choices[at].clone())),
                                ]))
                            },
                            Shown::Dismiss,
                        )
                        .key("primary"),
                    ],
                )
                .key("layout"),
            );
        }
        for head in &heads {
            groups.push(self.head_group(ui, style, head, head.enabled && enabled == 1));
        }
        if let Some(settings) = &self.settings {
            groups.push(brightness_group(ui, style, settings));
            groups.push(night_light_group(ui, style, settings));
        }
        preferences_page(groups)
    }

    fn dialog(&self, _: &Ui, style: &Style) -> Option<View<Shown>> {
        let keeping = self.keeping.as_ref()?;
        Some(alert(
            style,
            gettext("Keep These Display Settings?"),
            ngettext_f(
                "The previous settings come back in {seconds} second",
                "The previous settings come back in {seconds} seconds",
                keeping.seconds,
                &[("seconds", &keeping.seconds.to_string())],
            ),
            None,
            vec![
                (gettext("Revert"), Answer::Plain, told(Message::Revert)),
                (
                    gettext("Keep Changes"),
                    Answer::Suggested,
                    told(Message::Keep),
                ),
            ],
        ))
    }
}

impl Displays {
    fn setups(&self) -> Vec<Setup> {
        self.outputs
            .as_ref()
            .map(|outputs| outputs.borrow().setups())
            .unwrap_or_default()
    }

    fn changed(&mut self) {
        let Some(outputs) = &self.outputs else {
            return;
        };
        let heads = outputs.borrow().heads();
        for head in &heads {
            if head.variable_refresh_rate {
                self.can_vary_refresh.insert(head.name.clone(), true);
            }
            if head.enabled
                && head.current.is_some()
                && !self.can_vary_refresh.contains_key(&head.name)
            {
                let answer = outputs.borrow_mut().can_vary_refresh(head);
                match answer {
                    Ok(can) => {
                        self.can_vary_refresh.insert(head.name.clone(), can);
                    }
                    Err(error) => tracing::warn!("cannot ask about displays: {error}"),
                }
            }
        }
        let (setups, primary) = {
            let outputs = outputs.borrow();
            (outputs.setups(), outputs.primary())
        };
        self.arrangement.show(setups, primary);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a row for each of a display's settings"
    )]
    fn head_group(&self, ui: &Ui, style: &Style, head: &Head, only_enabled: bool) -> View<Shown> {
        let name = head.name.clone();
        let change = {
            let name = name.clone();
            move |change: Change| told(Message::Change(name.clone(), change))
        };
        let has_settings = self.settings.is_some();
        // Turning off the last one would leave nothing to turn it on from.
        let mut rows = vec![
            switch_row(
                style,
                gettext("Turned On"),
                "",
                head.enabled,
                change(Change::Enabled(!head.enabled)),
            )
            .sensitive(!only_enabled)
            .key("enabled"),
        ];
        let combo = |id: &str,
                     title: String,
                     labels: &[String],
                     chosen: Option<usize>,
                     picked: Rc<dyn Fn(usize) -> Shown>| {
            let id = format!("display:{name}:{id}");
            combo_row(
                style,
                title,
                "",
                labels,
                chosen.unwrap_or(usize::MAX),
                ui.is_open(&id),
                Shown::Open(id.clone()),
                move |at| Shown::Both(Rc::from([Shown::Dismiss, picked(at)])),
                Shown::Dismiss,
            )
            .key(id)
        };
        let current = head.current.filter(|_| head.enabled);
        if let Some(current) = current {
            let mut sizes: Vec<(i32, i32)> = head
                .modes
                .iter()
                .map(|mode| (mode.width, mode.height))
                .collect();
            if head.modes.len() <= 1 {
                sizes.extend(VIRTUAL_SIZES);
            }
            sizes.sort_by_key(|&(width, height)| std::cmp::Reverse((width * height, width)));
            sizes.dedup();
            let labels: Vec<String> = sizes
                .iter()
                .map(|&(width, height)| size_label(width, height, head.transform))
                .collect();
            let chosen = sizes
                .iter()
                .position(|size| *size == (current.width, current.height));
            let picked = change.clone();
            rows.push(combo(
                "resolution",
                gettext("Resolution"),
                &labels,
                chosen,
                Rc::new(move |at| {
                    let (width, height) = sizes[at];
                    picked(Change::Size(width, height))
                }),
            ));
            let refreshes = head.refreshes_at(current.width, current.height);
            if refreshes.len() > 1 {
                let labels: Vec<String> = refreshes
                    .iter()
                    .map(|refresh| format!("{:.2} Hz", f64::from(*refresh) / 1000.0))
                    .collect();
                let chosen = refreshes
                    .iter()
                    .position(|refresh| *refresh == current.refresh);
                let picked = change.clone();
                rows.push(combo(
                    "refresh",
                    gettext("Refresh Rate"),
                    &labels,
                    chosen,
                    Rc::new(move |at| picked(Change::Refresh(refreshes[at]))),
                ));
            }
        }
        if head.enabled && self.can_vary_refresh.get(&head.name) == Some(&true) {
            rows.push(
                switch_row(
                    style,
                    gettext("Variable Refresh Rate"),
                    gettext("Refreshes as fast as the picture changes"),
                    head.variable_refresh_rate,
                    change(Change::VariableRefreshRate(!head.variable_refresh_rate)),
                )
                .key("variable-refresh-rate"),
            );
        }
        if let Some(settings) = &self.settings
            && head.enabled
            && head.variable_refresh_rate
        {
            rows.push(choices(
                ui,
                style,
                settings,
                VARIABLE_REFRESH_RATE,
                gettext("Variable Refresh Rate For"),
                gettext("Everything can make some displays flicker"),
                vec![
                    Choice::new("fullscreen", gettext("Fullscreen Windows")),
                    Choice::new("always", gettext("Everything")),
                ],
                None,
            ));
            rows.push(switch(
                style,
                settings,
                FULL_RATE_POINTER,
                gettext("Full Rate Pointer in Games"),
                gettext("Smoother, but can make some displays flicker"),
            ));
        }
        if head.enabled && (head.hdr_capable || head.hdr) {
            rows.push(
                switch_row(
                    style,
                    gettext("HDR"),
                    gettext("Brighter highlights and deeper colors"),
                    head.hdr,
                    change(Change::Hdr(!head.hdr)),
                )
                .key("hdr"),
            );
        }
        if let Some(settings) = &self.settings
            && head.enabled
            && head.hdr
        {
            rows.push(crate::rows::spin(
                ui,
                style,
                settings,
                SDR_BRIGHTNESS,
                gettext("SDR Brightness"),
                gettext("White of what is not made for HDR, in cd/m²"),
                Steps::new(80.0, 480.0, 10.0),
            ));
            if let Some(peak) = head.hdr_peak {
                let id = format!("display:{name}:peak");
                let text = ui
                    .draft(&id)
                    .map_or_else(|| peak.drawn.to_string(), str::to_owned);
                let (typed, set) = (id.clone(), name.clone());
                rows.push(
                    spin_row(
                        style,
                        gettext("Peak Brightness"),
                        if peak.from_edid {
                            gettext_f(
                                "Brightest HDR is drawn, in cd/m²; the display says {peak}",
                                &[("peak", &peak.default.to_string())],
                            )
                        } else {
                            gettext("Brightest HDR is drawn, in cd/m²; the display does not say")
                        },
                        &text,
                        f64::from(peak.drawn),
                        Steps::new(100.0, 10_000.0, 10.0),
                        move |text| Shown::Draft(typed.clone(), text),
                        move |value| {
                            Shown::Both(Rc::from([
                                Shown::Undraft(id.clone()),
                                told(Message::Peak(set.clone(), value)),
                            ]))
                        },
                    )
                    .key("peak"),
                );
            }
        }
        if head.enabled && head.ten_bit_capable {
            // HDR holds it to 10 bits.
            rows.push(
                switch_row(
                    style,
                    gettext("10-Bit Color"),
                    gettext("Smoother gradients; off can help a display that flickers"),
                    head.ten_bit,
                    change(Change::TenBit(!head.ten_bit)),
                )
                .sensitive(!head.hdr)
                .key("ten-bit"),
            );
        }
        if let Some(settings) = &self.settings
            && head.enabled
        {
            rows.push(switch(
                style,
                settings,
                OVERLAY_PLANES,
                gettext("Overlay Planes"),
                gettext(
                    "Videos and games go to the display directly; off can help a display that flickers",
                ),
            ));
        }
        if current.is_some() {
            let mut scales = SCALES.to_vec();
            if !scales.iter().any(|scale| same_scale(*scale, head.scale)) {
                let at = scales.partition_point(|scale| *scale <= head.scale);
                scales.insert(at, head.scale);
            }
            let labels: Vec<String> = scales
                .iter()
                .map(|scale| format!("{}%", (scale * 100.0).round()))
                .collect();
            let chosen = scales
                .iter()
                .position(|scale| same_scale(*scale, head.scale));
            let picked = change.clone();
            rows.push(combo(
                "scale",
                gettext("Scale"),
                &labels,
                chosen,
                Rc::new(move |at| picked(Change::Scale(scales[at]))),
            ));
            let (mut transforms, mut labels): (Vec<u32>, Vec<String>) = orientations(head)
                .iter()
                .map(|(transform, label)| (*transform, gettext(*label)))
                .unzip();
            // Mirrored, which is only ever set elsewhere.
            if head.transform >= 4 {
                transforms.push(head.transform);
                labels.push(gettext("Flipped"));
            }
            let chosen = transforms
                .iter()
                .position(|transform| *transform == head.transform);
            let picked = change.clone();
            rows.push(combo(
                "orientation",
                gettext("Orientation"),
                &labels,
                chosen,
                Rc::new(move |at| picked(Change::Transform(transforms[at]))),
            ));
        }
        if has_settings && head.enabled {
            let on = !self.brightness_off(&head.name);
            rows.push(
                switch_row(
                    style,
                    gettext("Brightness Control"),
                    gettext("Sliders and keys set its brightness"),
                    on,
                    told(Message::Brightness(name.clone(), !on)),
                )
                .key("brightness"),
            );
        }
        group(style, title_of(head), "", rows).key(("display", head.name.clone()))
    }

    fn brightness_off(&self, head: &str) -> bool {
        self.settings.as_ref().is_some_and(|settings| {
            settings
                .strv(BRIGHTNESS_OFF)
                .iter()
                .any(|off| off.as_str() == head)
        })
    }

    fn set_brightness_off(&self, head: &str, off: bool) {
        let Some(settings) = &self.settings else {
            return;
        };
        let mut heads: Vec<String> = settings
            .strv(BRIGHTNESS_OFF)
            .iter()
            .map(ToString::to_string)
            .filter(|kept| kept != head)
            .collect();
        if off {
            heads.push(head.to_owned());
        }
        let heads: Vec<&str> = heads.iter().map(String::as_str).collect();
        if let Err(error) = settings.set_strv(BRIGHTNESS_OFF, heads.as_slice()) {
            tracing::warn!("cannot keep {head}'s brightness off: {error}");
        }
    }

    fn set_peak(&self, head: &str, peak: f64) {
        let Some(head) = self.outputs.as_ref().and_then(|outputs| {
            outputs
                .borrow()
                .heads()
                .into_iter()
                .find(|kept| kept.name == head)
        }) else {
            return;
        };
        if let Some(default) = head.hdr_peak.map(|peak| peak.default) {
            // Its default peak again is no peak of its own.
            let peak = peak.round();
            let own = (peak - f64::from(default)).abs() >= 1.0;
            hdr_peak::save(&head.identity(), own.then_some(peak));
        }
    }

    fn change(&mut self, head: &str, change: &Change) {
        let previous = self.setups();
        let Some(index) = previous.iter().position(|setup| setup.head.name == head) else {
            return;
        };
        let mut setups = previous.clone();
        let before = setups[index].clone();
        let setup = &mut setups[index];
        match *change {
            Change::Enabled(true) => arrangement::turn_on(&mut setups, index),
            Change::Enabled(false) => setup.enabled = false,
            Change::VariableRefreshRate(on) => setup.variable_refresh_rate = on,
            Change::Hdr(on) => setup.hdr = on,
            Change::TenBit(on) => setup.ten_bit = on,
            Change::Size(width, height) => setup.set_size(width, height),
            Change::Refresh(refresh) => setup.refresh = refresh,
            Change::Scale(scale) => setup.scale = scale,
            Change::Transform(transform) => setup.transform = transform,
        }
        let after = setups[index].clone();
        if !arrangement::mirrored(&previous) || !after.enabled {
            arrangement::keep_touching(&mut setups, &before, &after);
        } else {
            // The others go along, so they go on showing the same.
            for (other, setup) in setups.iter_mut().enumerate() {
                if other != index && setup.enabled {
                    setup.set_size(after.width, after.height);
                    setup.scale = after.scale;
                    setup.transform = after.transform;
                }
            }
        }
        self.apply(&setups, Some(previous));
    }

    fn set_mirrored(&mut self, same: bool) {
        let previous = self.setups();
        let mut setups = previous.clone();
        if !same {
            arrangement::join(&mut setups);
        } else if !arrangement::mirror(&mut setups) {
            self.toast(gettext("The displays have no resolution in common"));
            return;
        }
        self.apply(&setups, Some(previous));
    }

    fn choose_primary(&mut self, head: Option<&str>) {
        let Some(outputs) = &self.outputs else {
            return;
        };
        let kept = outputs.borrow().keep(head);
        if !kept {
            self.toast(gettext(
                "There are no settings to keep the primary display in",
            ));
        }
        let setups = outputs.borrow().setups();
        self.arrangement.show(setups, head.map(ToOwned::to_owned));
    }

    fn toast(&self, text: String) {
        self.sender.send(Shown::Toast(text));
    }

    fn apply(&mut self, setups: &[Setup], previous: Option<Vec<Setup>>) {
        let Some(outputs) = &self.outputs else {
            return;
        };
        let applied = outputs.borrow_mut().apply(setups);
        match applied {
            Ok(true) => {
                if let Some(previous) = previous {
                    self.keeping = Some(Keeping {
                        previous,
                        seconds: SECONDS_TO_KEEP,
                        _tick: self
                            .sender
                            .every(Duration::from_secs(1), told(Message::Tick)),
                    });
                }
            }
            Ok(false) => self.toast(gettext("The displays could not be set up that way")),
            Err(error) => tracing::warn!("cannot set up displays: {error}"),
        }
        self.changed();
    }

    fn revert(&mut self) {
        let Some(keeping) = self.keeping.take() else {
            return;
        };
        let mut setups = self.setups();
        for setup in &mut setups {
            if let Some(before) = keeping
                .previous
                .iter()
                .find(|before| before.head.name == setup.head.name)
            {
                *setup = Setup {
                    head: setup.head.clone(),
                    ..before.clone()
                };
            }
        }
        self.apply(&setups, None);
    }
}

fn brightness_group(ui: &Ui, style: &Style, settings: &gio::Settings) -> View<Shown> {
    // Kept from 0 to 1, shown in percent.
    let lowest = settings.double(LOWEST_BRIGHTNESS) * 100.0;
    let text = ui
        .draft(LOWEST_BRIGHTNESS)
        .map_or_else(|| format!("{lowest:.0}"), str::to_owned);
    let written = settings.clone();
    group(
        style,
        gettext("Brightness"),
        "",
        [
            switch(
                style,
                settings,
                "external-brightness",
                gettext("Displays Plugged In by Cable"),
                gettext("Set their brightness too, for those that take it"),
            ),
            switch(
                style,
                settings,
                "same-brightness",
                gettext("Same Brightness Everywhere"),
                gettext("Setting one display sets every other"),
            ),
            spin_row(
                style,
                gettext("Lowest Brightness"),
                gettext("In percent; sliders and keys stop there"),
                &text,
                lowest,
                Steps::new(0.0, 50.0, 5.0),
                |text| Shown::Draft(LOWEST_BRIGHTNESS.to_owned(), text),
                move |value| {
                    Shown::Write(
                        written.clone(),
                        LOWEST_BRIGHTNESS,
                        (value / 100.0).to_variant(),
                    )
                },
            )
            .key(LOWEST_BRIGHTNESS),
        ],
    )
    .key("brightness")
}

fn night_light_group(ui: &Ui, style: &Style, settings: &gio::Settings) -> View<Shown> {
    let on = settings.boolean(NIGHT_LIGHT);
    let mut rows = vec![
        switch(
            style,
            settings,
            NIGHT_LIGHT,
            gettext("Night Light"),
            gettext("Warmer colours, with less blue, easier on the eyes at night"),
        ),
        switch(
            style,
            settings,
            NIGHT_LIGHT_SCHEDULED,
            gettext("Only at Night"),
            gettext("Between the hours below, fading in and out; otherwise all the time"),
        )
        .sensitive(on),
    ];
    if settings.boolean(NIGHT_LIGHT_SCHEDULED) {
        for (key, title, subtitle) in [
            (
                "night-light-from",
                gettext("From"),
                gettext("The hour it starts"),
            ),
            ("night-light-to", gettext("To"), gettext("The hour it ends")),
        ] {
            rows.push(
                crate::rows::spin(
                    ui,
                    style,
                    settings,
                    key,
                    title,
                    subtitle,
                    Steps::new(0.0, 23.0, 1.0),
                )
                .sensitive(on),
            );
        }
    }
    let temperature = f64::from(settings.uint(NIGHT_LIGHT_TEMPERATURE));
    // Warmer to the right.
    #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
    let share = ((COOLEST - temperature) / (COOLEST - WARMEST)) as f32;
    let written = settings.clone();
    rows.push(
        action_row(
            style,
            gettext("Warmth"),
            "",
            [],
            [slider(
                style,
                share,
                ui.is_held(NIGHT_LIGHT_TEMPERATURE),
                move |share, held| {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a temperature within the slider's ends"
                    )]
                    let temperature =
                        (COOLEST - f64::from(share) * (COOLEST - WARMEST)).round() as u32;
                    Shown::Slide(
                        written.clone(),
                        NIGHT_LIGHT_TEMPERATURE,
                        temperature.to_variant(),
                        held,
                    )
                },
            )
            .least(WARMTH_WIDTH, 0.0)],
            None,
        )
        .sensitive(on)
        .key(NIGHT_LIGHT_TEMPERATURE),
    );
    group(style, gettext("Night Light"), "", rows).key("night-light")
}

fn orientations(head: &Head) -> &'static [(u32, &'static str); 4] {
    let native = head
        .modes
        .iter()
        .find(|mode| mode.preferred)
        .or(head.current.as_ref());
    if native.is_some_and(|mode| mode.height > mode.width) {
        &PORTRAIT_ORIENTATIONS
    } else {
        &ORIENTATIONS
    }
}

fn size_label(width: i32, height: i32, transform: u32) -> String {
    let (width, height) = if transform % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    };
    format!("{width} × {height}")
}

#[cfg(test)]
mod tests {
    use meridian_displays::arrangement::Mode;

    use super::*;

    fn panel(width: i32, height: i32, transform: u32) -> Head {
        let mode = Mode {
            width,
            height,
            refresh: 60_000,
            preferred: true,
        };
        Head {
            modes: vec![mode],
            current: Some(mode),
            transform,
            ..Head::default()
        }
    }

    fn named(head: &Head) -> &'static str {
        orientations(head)
            .iter()
            .find(|(transform, _)| *transform == head.transform)
            .map(|(_, name)| *name)
            .unwrap_or_default()
    }

    #[test]
    fn a_portrait_panel_turned_a_quarter_is_in_landscape() {
        let tablet = panel(1800, 2880, 3);
        assert_eq!(named(&tablet), "Landscape Left");
        assert_eq!(size_label(1800, 2880, tablet.transform), "2880 × 1800");
        assert_eq!(named(&panel(1800, 2880, 0)), "Portrait");
    }

    #[test]
    fn a_landscape_monitor_turned_a_quarter_is_in_portrait() {
        let monitor = panel(2560, 1440, 1);
        assert_eq!(named(&monitor), "Portrait Right");
        assert_eq!(size_label(2560, 1440, monitor.transform), "1440 × 2560");
        assert_eq!(size_label(2560, 1440, 0), "2560 × 1440");
    }
}
