//! Each display's resolution, refresh rate, scale and orientation, and
//! whether it is used at all. A change asks to be kept, and goes back by
//! itself if it is not, in case it left nothing to see the question on.

use meridian_locale::{tr, tr_noop};
use std::{cell::RefCell, collections::HashMap, os::fd::AsFd, rc::Rc, time::Duration};

use meridian_config::groups::{self, VariableRefreshRate};
use meridian_displays::{
    arrangement::{self, Head, Setup},
    client::Outputs,
    hdr_peak,
};
use meridian_toolkit::{
    Answer, Sender, Steps, Timer, View, Widget, WidgetInput, alert, combo_row, list_row, section,
    sections, spin_row, switch_row,
};

use crate::{
    arrangement::{self as drawn, Arrangement},
    config,
    rows::{group, hour_picker},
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
    (0, tr_noop!("landscape")),
    (1, tr_noop!("portrait-right")),
    (3, tr_noop!("portrait-left")),
    (2, tr_noop!("landscape-flipped")),
];
const PORTRAIT_ORIENTATIONS: [(u32, &str); 4] = [
    (0, tr_noop!("portrait")),
    (1, tr_noop!("landscape-right")),
    (3, tr_noop!("landscape-left")),
    (2, tr_noop!("portrait-flipped")),
];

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
    arrangement: Arrangement,
    can_vary_refresh: HashMap<String, bool>,
    keeping: Option<Keeping>,
    _watch: Option<meridian_loop::Source>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let outputs = match Outputs::connect() {
        Ok(outputs) => Some(Rc::new(RefCell::new(outputs))),
        Err(error) => {
            tracing::warn!("cannot set up displays: {error}");
            None
        }
    };
    let watch = outputs.as_ref().and_then(|outputs| {
        let (watched, sender) = (Rc::clone(outputs), sender.clone());
        let fd = outputs.borrow().as_fd().try_clone_to_owned();
        fd.and_then(|fd| {
            meridian_loop::readable(fd, move || {
                let changed = watched.borrow_mut().dispatch();
                match changed {
                    Ok(changed) => {
                        if changed {
                            sender.send(Shown::Displays(Message::Changed));
                        }
                        true
                    }
                    Err(error) => {
                        tracing::warn!("cannot follow the displays: {error}");
                        false
                    }
                }
            })
        })
        .inspect_err(|error| tracing::warn!("cannot follow the displays: {error}"))
        .ok()
    });
    let mut displays = Displays {
        sender: sender.clone(),
        outputs,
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
        return tr!("built-in-display");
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
            Message::Brightness(head, on) => Self::set_brightness_off(head, !on),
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

    fn view(&self, ui: &Ui) -> View<Shown> {
        let Some(outputs) = &self.outputs else {
            return sections([
                section("").description(tr!("this-session-does-not-let-applications"))
            ])
            .into();
        };
        let (heads, setups, primary) = {
            let outputs = outputs.borrow();
            (outputs.heads(), outputs.setups(), outputs.primary())
        };
        let enabled = heads.iter().filter(|head| head.enabled).count();
        let same = arrangement::mirrored(&setups);
        let mut groups: Vec<View<_>> = Vec::new();
        // Displays that overlap have nowhere to be dragged to.
        if enabled > 1 && !same {
            groups.push(
                section(tr!("arrangement"))
                    .description(tr!("drag-the-displays-to-match-where"))
                    .content(
                        self.arrangement
                            .view(|message| told(Message::Arrangement(message))),
                    )
                    .key("arrangement")
                    .into(),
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
            let labels: Vec<String> = std::iter::once(tr!("none"))
                .chain(heads.iter().filter(|head| head.enabled).map(title_of))
                .collect();
            let chosen = choices
                .iter()
                .position(|choice| *choice == primary)
                .unwrap_or(0);
            let choices = Rc::new(choices);
            groups.push(
                group(
                    if same {
                        tr!("arrangement")
                    } else {
                        String::new()
                    },
                    "",
                    [
                        View::from(
                            switch_row(tr!("mirror"), same, told(Message::Mirror(!same)))
                                .subtitle(tr!("every-display-shows-the-same"))
                                .key("mirror"),
                        ),
                        combo_row(tr!("primary-display"), &labels, chosen, move |at| {
                            told(Message::Primary(choices[at].clone()))
                        })
                        .subtitle(tr!("where-panels-and-notifications-open"))
                        .key("primary")
                        .into(),
                    ],
                )
                .key("layout"),
            );
        }
        for head in &heads {
            groups.push(self.head_group(head, head.enabled && enabled == 1));
        }
        groups.push(brightness_group());
        groups.push(night_light_group(ui));
        sections(groups).into()
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        let keeping = self.keeping.as_ref()?;
        Some(
            alert(tr!("keep-these-display-settings"))
                .body(tr!(
                    "the-previous-settings-come-back-in",
                    seconds = keeping.seconds
                ))
                .answer(tr!("revert"), Answer::Plain, told(Message::Revert))
                .answer(tr!("keep-changes"), Answer::Suggested, told(Message::Keep))
                .into(),
        )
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

    fn head_group(&self, head: &Head, only_enabled: bool) -> View<Shown> {
        let name = head.name.clone();
        let change: Rc<dyn Fn(Change) -> Shown> = {
            let name = name.clone();
            Rc::new(move |change: Change| told(Message::Change(name.clone(), change)))
        };
        // Turning off the last one would leave nothing to turn it on from.
        let mut enabled_row = switch_row(
            tr!("turned-on"),
            head.enabled,
            change(Change::Enabled(!head.enabled)),
        );
        if only_enabled {
            enabled_row = enabled_row.subtitle(tr!("the-only-active-display-cannot"));
        }
        let mut rows: Vec<View<_>> = vec![enabled_row.enabled(!only_enabled).key("enabled").into()];
        rows.extend(Self::mode_rows(head, &name, &change));
        rows.extend(self.vrr_rows(head, &change));
        rows.extend(Self::hdr_rows(head, &name, &change));
        if head.enabled {
            rows.push(config::switch::<groups::Displays>(
                |displays| &mut displays.overlay_planes,
                "overlay-planes",
                tr!("overlay-planes"),
                tr!("videos-and-games-go-to-the"),
            ));
        }
        if head.current.is_some() && head.enabled {
            rows.extend(Self::scale_and_orientation_rows(head, &name, &change));
        }
        if head.enabled {
            let on = !brightness_off(&head.name);
            rows.push(
                switch_row(
                    tr!("brightness-control"),
                    on,
                    told(Message::Brightness(name, !on)),
                )
                .subtitle(tr!("sliders-and-keys-set-its-brightness"))
                .key(("brightness-control", head.name.clone()))
                .into(),
            );
        }
        group(title_of(head), "", rows).key(("display", head.name.clone()))
    }

    fn display_combo(
        name: &str,
        id: &str,
        title: String,
        labels: &[String],
        chosen: Option<usize>,
        picked: Rc<dyn Fn(usize) -> Shown>,
    ) -> View<Shown> {
        let id = format!("display:{name}:{id}");
        combo_row(title, labels, chosen.unwrap_or(usize::MAX), move |at| {
            picked(at)
        })
        .key(id)
        .into()
    }

    fn mode_rows(
        head: &Head,
        name: &str,
        change: &Rc<dyn Fn(Change) -> Shown>,
    ) -> Vec<View<Shown>> {
        let Some(current) = head.current.filter(|_| head.enabled) else {
            return Vec::new();
        };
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
        let picked = Rc::clone(change);
        let mut rows = vec![Self::display_combo(
            name,
            "resolution",
            tr!("resolution"),
            &labels,
            chosen,
            Rc::new(move |at| {
                let (width, height) = sizes[at];
                picked(Change::Size(width, height))
            }),
        )];
        let refreshes = head.refreshes_at(current.width, current.height);
        if refreshes.len() > 1 {
            let labels: Vec<String> = refreshes
                .iter()
                .map(|refresh| format!("{:.2} Hz", f64::from(*refresh) / 1000.0))
                .collect();
            let chosen = refreshes
                .iter()
                .position(|refresh| *refresh == current.refresh);
            let picked = Rc::clone(change);
            rows.push(Self::display_combo(
                name,
                "refresh",
                tr!("refresh-rate"),
                &labels,
                chosen,
                Rc::new(move |at| picked(Change::Refresh(refreshes[at]))),
            ));
        }
        rows
    }

    fn vrr_rows(&self, head: &Head, change: &Rc<dyn Fn(Change) -> Shown>) -> Vec<View<Shown>> {
        if !head.enabled {
            return Vec::new();
        }
        let mut rows = Vec::new();
        if self.can_vary_refresh.get(&head.name) == Some(&true) {
            rows.push(
                switch_row(
                    tr!("variable-refresh-rate"),
                    head.variable_refresh_rate,
                    change(Change::VariableRefreshRate(!head.variable_refresh_rate)),
                )
                .subtitle(tr!("refreshes-as-fast-as-the-picture"))
                .key("variable-refresh-rate")
                .into(),
            );
        }
        if head.variable_refresh_rate {
            rows.push(config::choices::<groups::Displays, _>(
                |displays| &mut displays.variable_refresh_rate,
                "variable-refresh-rate-for",
                tr!("variable-refresh-rate-for"),
                tr!("everything-can-make-some-displays-flicker"),
                vec![
                    (VariableRefreshRate::Fullscreen, tr!("fullscreen-windows")),
                    (VariableRefreshRate::Always, tr!("everything")),
                ],
            ));
            rows.push(config::switch::<groups::Displays>(
                |displays| &mut displays.full_rate_pointer,
                "full-rate-pointer",
                tr!("full-rate-pointer-in-games"),
                tr!("smoother-but-can-make-some-displays"),
            ));
        }
        rows
    }

    fn hdr_rows(head: &Head, name: &str, change: &Rc<dyn Fn(Change) -> Shown>) -> Vec<View<Shown>> {
        if !head.enabled {
            return Vec::new();
        }
        let mut rows = Vec::new();
        if head.hdr_capable || head.hdr {
            rows.push(
                switch_row(tr!("hdr"), head.hdr, change(Change::Hdr(!head.hdr)))
                    .subtitle(tr!("brighter-highlights-and-deeper-colors"))
                    .key("hdr")
                    .into(),
            );
        }
        if head.hdr {
            let range = groups::Displays::SDR_BRIGHTNESS;
            rows.push(
                spin_row(
                    tr!("sdr-brightness"),
                    config::get::<groups::Displays>().sdr_brightness,
                    Steps::new(*range.start(), *range.end(), 10.0),
                    |value| {
                        config::changing::<groups::Displays>(move |displays| {
                            displays.sdr_brightness = value;
                        })
                    },
                )
                .subtitle(tr!("white-of-what-is-not-made"))
                .key("sdr-brightness")
                .into(),
            );
            if let Some(peak) = head.hdr_peak {
                let set = name.to_owned();
                rows.push(
                    spin_row(
                        tr!("peak-brightness"),
                        f64::from(peak.drawn),
                        Steps::new(100.0, 10_000.0, 10.0),
                        move |value| told(Message::Peak(set.clone(), value)),
                    )
                    .subtitle(if peak.from_edid {
                        tr!(
                            "brightest-hdr-is-drawn-in-cd",
                            peak = &peak.default.to_string()
                        )
                    } else {
                        tr!("brightest-hdr-is-drawn-in-cd-2")
                    })
                    .key("peak")
                    .into(),
                );
            }
        }
        if head.ten_bit_capable {
            // HDR holds it to 10 bits.
            rows.push(
                switch_row(
                    tr!("n-10-bit-color"),
                    head.ten_bit,
                    change(Change::TenBit(!head.ten_bit)),
                )
                .subtitle(if head.hdr {
                    tr!("required-while-hdr-is-on")
                } else {
                    tr!("smoother-gradients-off-can-help-a")
                })
                .enabled(!head.hdr)
                .key("ten-bit")
                .into(),
            );
        }
        rows
    }

    fn scale_and_orientation_rows(
        head: &Head,
        name: &str,
        change: &Rc<dyn Fn(Change) -> Shown>,
    ) -> [View<Shown>; 2] {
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
        let picked = Rc::clone(change);
        let scale_row = Self::display_combo(
            name,
            "scale",
            tr!("scale"),
            &labels,
            chosen,
            Rc::new(move |at| picked(Change::Scale(scales[at]))),
        );
        let (mut transforms, mut labels): (Vec<u32>, Vec<String>) = orientations(head)
            .iter()
            .map(|(transform, label)| (*transform, tr!(*label)))
            .unzip();
        // Mirrored, which is only ever set elsewhere.
        if head.transform >= 4 {
            transforms.push(head.transform);
            labels.push(tr!("flipped"));
        }
        let chosen = transforms
            .iter()
            .position(|transform| *transform == head.transform);
        let picked = Rc::clone(change);
        let orientation_row = Self::display_combo(
            name,
            "orientation",
            tr!("orientation"),
            &labels,
            chosen,
            Rc::new(move |at| picked(Change::Transform(transforms[at]))),
        );
        [scale_row, orientation_row]
    }

    fn set_brightness_off(head: &str, off: bool) {
        let head = head.to_owned();
        config::change::<groups::Displays>(move |displays| {
            displays.brightness_off.retain(|kept| *kept != head);
            if off {
                displays.brightness_off.push(head);
            }
        });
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
            self.toast(tr!("the-displays-have-no-resolution-in"));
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
            self.toast(tr!("there-are-no-settings-to-keep"));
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
            Ok(false) => self.toast(tr!("the-displays-could-not-be-set")),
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

fn brightness_off(head: &str) -> bool {
    config::get::<groups::Displays>()
        .brightness_off
        .iter()
        .any(|off| off == head)
}

fn brightness_group() -> View<Shown> {
    // Kept from 0 to 0.5, shown in percent.
    let lowest = config::get::<groups::Displays>().lowest_brightness * 100.0;
    group(
        tr!("brightness"),
        "",
        [
            config::switch::<groups::Displays>(
                |displays| &mut displays.external_brightness,
                "external-brightness",
                tr!("displays-plugged-in-by-cable"),
                tr!("set-their-brightness-too-for-those"),
            ),
            config::switch::<groups::Displays>(
                |displays| &mut displays.same_brightness,
                "same-brightness",
                tr!("same-brightness-everywhere"),
                tr!("setting-one-display-sets-every-other"),
            ),
            spin_row(
                tr!("lowest-brightness"),
                lowest,
                Steps::new(0.0, groups::Displays::MAX_LOWEST_BRIGHTNESS * 100.0, 5.0),
                |value| {
                    config::changing::<groups::Displays>(move |displays| {
                        displays.lowest_brightness = value / 100.0;
                    })
                },
            )
            .subtitle(tr!("in-percent-sliders-and-keys-stop"))
            .key("lowest-brightness")
            .into(),
        ],
    )
    .key("brightness")
}

fn night_light_group(ui: &Ui) -> View<Shown> {
    let displays = config::get::<groups::Displays>();
    let on = displays.night_light;
    let mut rows = vec![
        config::switch::<groups::Displays>(
            |displays| &mut displays.night_light,
            "night-light",
            tr!("night-light"),
            tr!("warmer-colours-with-less-blue-easier"),
        ),
        config::switch::<groups::Displays>(
            |displays| &mut displays.night_light_scheduled,
            "night-light-scheduled",
            tr!("only-at-night"),
            tr!("between-the-hours-below-fading-in"),
        )
        .enabled(on),
    ];
    if displays.night_light_scheduled {
        rows.push(night_light_hour(
            |displays| &mut displays.night_light_from,
            "night-light-from",
            tr!("from"),
            on,
        ));
        rows.push(night_light_hour(
            |displays| &mut displays.night_light_to,
            "night-light-to",
            tr!("until"),
            on,
        ));
    }
    let temperatures = groups::Displays::NIGHT_LIGHT_TEMPERATURES;
    // Warmer to the right.
    rows.push(
        config::scale::<groups::Displays, _>(
            ui,
            |displays| &mut displays.night_light_temperature,
            "night-light-temperature",
            tr!("warmth"),
            "",
            (
                f64::from(*temperatures.end()),
                f64::from(*temperatures.start()),
            ),
        )
        .enabled(on),
    );
    group(tr!("night-light"), "", rows).key("night-light")
}

fn night_light_hour(
    field: fn(&mut groups::Displays) -> &mut u32,
    key: &'static str,
    title: String,
    on: bool,
) -> View<Shown> {
    let set = *field(&mut config::get::<groups::Displays>());
    let locked = config::locked::<groups::Displays>(|displays| {
        *field(displays) = (set + 1) % (groups::Displays::LAST_HOUR + 1);
    });
    let picker = hour_picker(set, move |hour| {
        config::changing::<groups::Displays>(move |displays| *field(displays) = hour)
    });
    list_row(title)
        .subtitle(config::subtitle_of(locked, ""))
        .suffix(picker)
        .key(key)
        .enabled(on && !locked)
        .into()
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
        assert_eq!(named(&tablet), "landscape-left");
        assert_eq!(size_label(1800, 2880, tablet.transform), "2880 × 1800");
        assert_eq!(named(&panel(1800, 2880, 0)), "portrait");
    }

    #[test]
    fn a_landscape_monitor_turned_a_quarter_is_in_portrait() {
        let monitor = panel(2560, 1440, 1);
        assert_eq!(named(&monitor), "portrait-right");
        assert_eq!(size_label(2560, 1440, monitor.transform), "1440 × 2560");
        assert_eq!(size_label(2560, 1440, 0), "2560 × 1440");
    }

    struct RevealHarness {
        sender: Sender<Shown>,
        displays: Displays,
        head: Head,
        scrolled: Rc<std::cell::Cell<f32>>,
    }

    impl meridian_toolkit::App for RevealHarness {
        type Message = Shown;

        fn update(&mut self, message: Self::Message) {
            if let Shown::Choose(run) = message {
                run();
            }
        }

        fn body(&self, _cx: &meridian_toolkit::Context) -> meridian_toolkit::Body<Self::Message> {
            use meridian_toolkit::WidgetLayout;

            let scrolled = Rc::clone(&self.scrolled);
            let content = sections([
                meridian_toolkit::empty().min_size(0.0, 400.0),
                self.displays.head_group(&self.head, true),
                meridian_toolkit::empty().min_size(0.0, 1200.0),
                brightness_group(),
            ])
            .scrolled()
            .on_scrolled(move |offset| {
                let scrolled = Rc::clone(&scrolled);
                Shown::Choose(Rc::new(move || scrolled.set(offset)))
            });
            meridian_toolkit::Body::page(meridian_toolkit::Page::new(content))
        }
    }

    #[test]
    fn revealing_brightness_scrolls_to_brightness_section_past_display_controls() {
        let scrolled = Rc::new(std::cell::Cell::new(0.0));
        let scrolled_in_harness = Rc::clone(&scrolled);
        let mut app = meridian_toolkit::testing::AppDriver::new(|sender| {
            let mut head = panel(1920, 1080, 0);
            head.name = "DP-1".to_owned();
            head.enabled = true;
            RevealHarness {
                displays: Displays {
                    sender: sender.clone(),
                    outputs: None,
                    arrangement: Arrangement::default(),
                    can_vary_refresh: HashMap::new(),
                    keeping: None,
                    _watch: None,
                },
                sender,
                head,
                scrolled: scrolled_in_harness,
            }
        });
        // Zero height resets `was_laid` so the reveal applies its scroll offset
        // immediately on resize instead of starting an unstepped spring glide.
        app.resize(800.0, 0.0);
        let sender = app.with(|harness| harness.sender.clone());
        sender.reveal_centered("brightness");
        app.send(Shown::Refresh);
        app.resize(800.0, 600.0);
        let offset = scrolled.get();
        assert!(
            offset > 1400.0,
            "revealing \"brightness\" scrolled to {offset}, not the Brightness section"
        );
    }
}
