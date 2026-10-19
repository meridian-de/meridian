//! Each display's resolution, refresh rate, scale and orientation, and
//! whether it is used at all. A change asks to be kept, and goes back by
//! itself if it is not, in case it left nothing to see the question on.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, AsRawFd},
    rc::{Rc, Weak},
    time::Duration,
};

use adw::prelude::*;
use meridian_displays::{
    arrangement::{self, Head, Setup},
    client::Outputs,
    hdr_peak,
    layouts::{self, Identity},
};
use meridian_i18n::{gettext, gettext_f, gettext_noop, ngettext_f};

use crate::{
    arrangement::Arrangement,
    rows::{bind_choices, builder, installed_settings, object},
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
const VARIABLE_REFRESH_RATE: &str = "variable-refresh-rate";
const FULL_RATE_POINTER: &str = "full-rate-pointer";
const OVERLAY_PLANES: &str = "overlay-planes";
const SDR_BRIGHTNESS: &str = "sdr-brightness";
const BRIGHTNESS_OFF: &str = "brightness-off";

type Edit = fn(&mut [Setup], usize, bool);

fn same_scale(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

struct Rows {
    head: RefCell<String>,
    group: adw::PreferencesGroup,
    enabled: adw::SwitchRow,
    resolution: adw::ComboRow,
    refresh: adw::ComboRow,
    variable_refresh_rate: adw::SwitchRow,
    variable_refresh_rate_for: adw::ComboRow,
    full_rate_pointer: adw::SwitchRow,
    hdr: adw::SwitchRow,
    sdr_brightness: adw::SpinRow,
    hdr_peak: adw::SpinRow,
    default_peak: RefCell<Option<(Identity, u32)>>,
    ten_bit: adw::SwitchRow,
    overlay_planes: adw::SwitchRow,
    scale: adw::ComboRow,
    orientation: adw::ComboRow,
    brightness: adw::SwitchRow,
    can_vary_refresh: Cell<Option<bool>>,
    sizes: RefCell<Vec<(i32, i32)>>,
    refreshes: RefCell<Vec<i32>>,
    scales: RefCell<Vec<f64>>,
    transforms: RefCell<Vec<u32>>,
}

struct Displays {
    page: adw::ToastOverlay,
    heads: adw::PreferencesPage,
    arrangement_group: adw::PreferencesGroup,
    layout_group: adw::PreferencesGroup,
    brightness_group: adw::PreferencesGroup,
    night_light_group: adw::PreferencesGroup,
    mirror: adw::SwitchRow,
    primary: adw::ComboRow,
    arrangement: Arrangement,
    settings: Option<gio::Settings>,
    outputs: RefCell<Outputs>,
    rows: RefCell<Vec<Rc<Rows>>>,
    primary_heads: RefCell<Vec<Option<String>>>,
    showing: Cell<bool>,
    countdown: RefCell<Option<glib::SourceId>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("displays");
    let page: adw::ToastOverlay = object(&builder, "page");
    let outputs = match Outputs::connect() {
        Ok(outputs) => outputs,
        Err(error) => {
            tracing::warn!("cannot set up displays: {error}");
            object::<gtk::Widget>(&builder, "unavailable").set_visible(true);
            return page.upcast();
        }
    };

    let displays = Rc::new_cyclic(|weak: &Weak<Displays>| {
        let weak = weak.clone();
        Displays {
            page: page.clone(),
            heads: object(&builder, "heads"),
            arrangement_group: object(&builder, "arrangement"),
            layout_group: object(&builder, "layout"),
            brightness_group: object(&builder, "brightness"),
            night_light_group: object(&builder, "night_light"),
            mirror: object(&builder, "mirror"),
            primary: object(&builder, "primary"),
            arrangement: Arrangement::new(move |setups| {
                if let Some(displays) = weak.upgrade() {
                    let previous = displays.outputs.borrow().setups();
                    displays.apply(&setups, Some(previous));
                }
            }),
            settings: installed_settings(layouts::SCHEMA),
            outputs: RefCell::new(outputs),
            rows: RefCell::default(),
            primary_heads: RefCell::default(),
            showing: Cell::new(false),
            countdown: RefCell::default(),
        }
    });
    displays.arrangement_group.add(&displays.arrangement);
    bind_brightness(&builder, displays.settings.as_ref());
    bind_night_light(&builder, displays.settings.as_ref());
    displays
        .brightness_group
        .set_visible(displays.settings.is_some());

    let weak = Rc::downgrade(&displays);
    displays.mirror.connect_active_notify(move |row| {
        if let Some(displays) = weak.upgrade()
            && !displays.showing.get()
        {
            displays.set_mirrored(row.is_active());
        }
    });
    let weak = Rc::downgrade(&displays);
    displays.primary.connect_selected_notify(move |row| {
        if let Some(displays) = weak.upgrade()
            && !displays.showing.get()
        {
            let chosen = displays
                .primary_heads
                .borrow()
                .get(row.selected() as usize)
                .cloned();
            if let Some(head) = chosen {
                displays.choose_primary(head.as_deref());
            }
        }
    });

    // The page keeps the rest for as long as it is watched.
    let fd = displays.outputs.borrow().as_fd().as_raw_fd();
    let watched = Rc::clone(&displays);
    let watch = glib_unix::unix_fd_add_local(
        fd,
        glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
        move |_, _| {
            let changed = watched.outputs.borrow_mut().dispatch();
            match changed {
                Ok(changed) => {
                    if changed {
                        watched.show_heads();
                    }
                    glib::ControlFlow::Continue
                }
                Err(error) => {
                    tracing::warn!("cannot follow the displays: {error}");
                    glib::ControlFlow::Break
                }
            }
        },
    );
    let watch = RefCell::new(Some(watch));
    page.connect_destroy(move |_| {
        if let Some(watch) = watch.take() {
            watch.remove();
        }
    });
    displays.show_heads();
    page.upcast()
}

fn bind_brightness(builder: &gtk::Builder, settings: Option<&gio::Settings>) {
    let Some(settings) = settings else {
        return;
    };
    for (key, row) in [
        ("external-brightness", "external_brightness"),
        ("same-brightness", "same_brightness"),
    ] {
        settings
            .bind(key, &object::<adw::SwitchRow>(builder, row), "active")
            .build();
    }
    // Kept from 0 to 1, shown in percent.
    settings
        .bind(
            "lowest-brightness",
            &object::<adw::SpinRow>(builder, "lowest_brightness"),
            "value",
        )
        .mapping(|variant, _| Some((variant.get::<f64>()? * 100.0).to_value()))
        .set_mapping(|value, _| Some((value.get::<f64>().ok()? / 100.0).to_variant()))
        .build();
}

fn bind_night_light(builder: &gtk::Builder, settings: Option<&gio::Settings>) {
    let Some(settings) = settings else {
        return;
    };
    object::<gtk::Widget>(builder, "night_light").set_visible(true);
    settings
        .bind(
            "night-light",
            &object::<adw::SwitchRow>(builder, "night_light_on"),
            "active",
        )
        .build();
    settings
        .bind(
            "night-light-scheduled",
            &object::<adw::SwitchRow>(builder, "night_light_scheduled"),
            "active",
        )
        .build();
    for (key, row) in [
        ("night-light-from", "night_light_from"),
        ("night-light-to", "night_light_to"),
    ] {
        settings
            .bind(key, &object::<adw::SpinRow>(builder, row), "value")
            .build();
    }
    settings
        .bind(
            "night-light-temperature",
            &object::<gtk::Scale>(builder, "night_light_warmth").adjustment(),
            "value",
        )
        .build();
    for row in [
        "night_light_scheduled",
        "night_light_from",
        "night_light_to",
        "night_light_warmth_row",
    ] {
        settings
            .bind(
                "night-light",
                &object::<gtk::Widget>(builder, row),
                "sensitive",
            )
            .get()
            .build();
    }
    for row in ["night_light_from", "night_light_to"] {
        settings
            .bind(
                "night-light-scheduled",
                &object::<gtk::Widget>(builder, row),
                "visible",
            )
            .get()
            .build();
    }
}

fn combo_row(title: &str) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&[]))
        .build()
}

fn set_items(row: &adw::ComboRow, labels: &[String], selected: Option<usize>) {
    if let Some(list) = row.model().and_downcast::<gtk::StringList>() {
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        list.splice(0, list.n_items(), &labels);
    }
    row.set_selected(
        selected
            .and_then(|selected| u32::try_from(selected).ok())
            .unwrap_or(gtk::INVALID_LIST_POSITION),
    );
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

impl Displays {
    fn show_heads(self: &Rc<Self>) {
        let heads = self.outputs.borrow().heads();
        self.rows.borrow_mut().retain(|rows| {
            let kept = heads.iter().any(|head| *rows.head.borrow() == head.name);
            if !kept {
                self.heads.remove(&rows.group);
            }
            kept
        });
        let enabled = heads.iter().filter(|head| head.enabled).count();
        let setups = self.outputs.borrow().setups();
        let same = arrangement::mirrored(&setups);
        let primary = self.outputs.borrow().primary();
        // Displays that overlap have nowhere to be dragged to.
        self.arrangement_group.set_visible(enabled > 1 && !same);
        self.layout_group.set_visible(enabled > 1);
        self.layout_group.set_title(&if same {
            gettext("Arrangement")
        } else {
            String::new()
        });
        self.arrangement.show(setups, primary.clone());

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
        let selected = choices.iter().position(|choice| *choice == primary);
        self.primary_heads.replace(choices);
        self.showing.set(true);
        self.mirror.set_active(same);
        set_items(&self.primary, &labels, selected);
        self.showing.set(false);

        for head in &heads {
            let existing = self
                .rows
                .borrow()
                .iter()
                .find(|rows| *rows.head.borrow() == head.name)
                .cloned();
            let rows = existing.unwrap_or_else(|| self.add_rows(head));
            self.showing.set(true);
            self.show(&rows, head, head.enabled && enabled == 1);
            self.showing.set(false);
        }
    }

    fn add_rows(self: &Rc<Self>, head: &Head) -> Rc<Rows> {
        let rows = Rc::new(Rows {
            head: RefCell::new(head.name.clone()),
            group: adw::PreferencesGroup::new(),
            enabled: adw::SwitchRow::builder()
                .title(gettext("Turned On"))
                .build(),
            resolution: combo_row(&gettext("Resolution")),
            refresh: combo_row(&gettext("Refresh Rate")),
            variable_refresh_rate: adw::SwitchRow::builder()
                .title(gettext("Variable Refresh Rate"))
                .subtitle(gettext("Refreshes as fast as the picture changes"))
                .build(),
            variable_refresh_rate_for: combo_row(&gettext("Variable Refresh Rate For")),
            full_rate_pointer: adw::SwitchRow::builder()
                .title(gettext("Full Rate Pointer in Games"))
                .subtitle(gettext("Smoother, but can make some displays flicker"))
                .build(),
            hdr: adw::SwitchRow::builder()
                .title(gettext("HDR"))
                .subtitle(gettext("Brighter highlights and deeper colors"))
                .build(),
            sdr_brightness: adw::SpinRow::builder()
                .title(gettext("SDR Brightness"))
                .subtitle(gettext("White of what is not made for HDR, in cd/m²"))
                .adjustment(&gtk::Adjustment::new(80.0, 80.0, 480.0, 10.0, 10.0, 0.0))
                .build(),
            hdr_peak: adw::SpinRow::builder()
                .title(gettext("Peak Brightness"))
                .adjustment(&gtk::Adjustment::new(
                    400.0, 100.0, 10_000.0, 10.0, 100.0, 0.0,
                ))
                .build(),
            default_peak: RefCell::default(),
            ten_bit: adw::SwitchRow::builder()
                .title(gettext("10-Bit Color"))
                .subtitle(gettext(
                    "Smoother gradients; off can help a display that flickers",
                ))
                .build(),
            overlay_planes: adw::SwitchRow::builder()
                .title(gettext("Overlay Planes"))
                .subtitle(gettext(
                    "Videos and games go to the display directly; off can help a display that flickers",
                ))
                .build(),
            scale: combo_row(&gettext("Scale")),
            orientation: combo_row(&gettext("Orientation")),
            brightness: adw::SwitchRow::builder()
                .title(gettext("Brightness Control"))
                .subtitle(gettext("Sliders and keys set its brightness"))
                .build(),
            can_vary_refresh: Cell::default(),
            sizes: RefCell::default(),
            refreshes: RefCell::default(),
            scales: RefCell::default(),
            transforms: RefCell::default(),
        });
        set_items(
            &rows.variable_refresh_rate_for,
            &[gettext("Fullscreen Windows"), gettext("Everything")],
            Some(0),
        );
        rows.variable_refresh_rate_for
            .set_subtitle(&gettext("Everything can make some displays flicker"));
        self.bind_shared(&rows);
        let widgets: [&gtk::Widget; 14] = [
            rows.enabled.upcast_ref(),
            rows.resolution.upcast_ref(),
            rows.refresh.upcast_ref(),
            rows.variable_refresh_rate.upcast_ref(),
            rows.variable_refresh_rate_for.upcast_ref(),
            rows.full_rate_pointer.upcast_ref(),
            rows.hdr.upcast_ref(),
            rows.sdr_brightness.upcast_ref(),
            rows.hdr_peak.upcast_ref(),
            rows.ten_bit.upcast_ref(),
            rows.overlay_planes.upcast_ref(),
            rows.scale.upcast_ref(),
            rows.orientation.upcast_ref(),
            rows.brightness.upcast_ref(),
        ];
        for widget in widgets {
            rows.group.add(widget);
        }
        self.heads.add(&rows.group);
        for last in [&self.brightness_group, &self.night_light_group] {
            self.heads.remove(last);
            self.heads.add(last);
        }
        self.connect_rows(&rows);
        self.rows.borrow_mut().push(Rc::clone(&rows));
        rows
    }

    fn bind_shared(&self, rows: &Rows) {
        let Some(settings) = &self.settings else {
            return;
        };
        bind_choices(
            &rows.variable_refresh_rate_for,
            settings,
            VARIABLE_REFRESH_RATE,
            vec!["fullscreen".to_variant(), "always".to_variant()],
            None,
        );
        settings
            .bind(SDR_BRIGHTNESS, &rows.sdr_brightness, "value")
            .build();
        settings
            .bind(FULL_RATE_POINTER, &rows.full_rate_pointer, "active")
            .build();
        settings
            .bind(OVERLAY_PLANES, &rows.overlay_planes, "active")
            .build();
    }

    fn connect_rows(self: &Rc<Self>, rows: &Rc<Rows>) {
        let switches: [(&adw::SwitchRow, Edit); 4] = [
            (&rows.enabled, |setups, index, on| {
                if on {
                    arrangement::turn_on(setups, index);
                } else {
                    setups[index].enabled = false;
                }
            }),
            (&rows.variable_refresh_rate, |setups, index, on| {
                setups[index].variable_refresh_rate = on;
            }),
            (&rows.hdr, |setups, index, on| setups[index].hdr = on),
            (&rows.ten_bit, |setups, index, on| {
                setups[index].ten_bit = on;
            }),
        ];
        for (switch, edit) in switches {
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(rows));
            switch.connect_active_notify(move |switch| {
                if let (Some(displays), Some(rows)) = (weak.upgrade(), owner.upgrade())
                    && !displays.showing.get()
                {
                    let on = switch.is_active();
                    let head = rows.head.borrow().clone();
                    displays.change(&head, |setups, index| edit(setups, index, on));
                }
            });
        }
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(rows));
        rows.hdr_peak.connect_value_notify(move |row| {
            if let (Some(displays), Some(rows)) = (weak.upgrade(), owner.upgrade())
                && !displays.showing.get()
                && let Some((identity, default)) = &*rows.default_peak.borrow()
            {
                // Its default peak again is no peak of its own.
                let peak = row.value().round();
                let own = (peak - f64::from(*default)).abs() >= 1.0;
                hdr_peak::save(identity, own.then_some(peak));
            }
        });
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(rows));
        rows.brightness.connect_active_notify(move |switch| {
            if let (Some(displays), Some(rows)) = (weak.upgrade(), owner.upgrade())
                && !displays.showing.get()
            {
                displays.set_brightness_off(&rows.head.borrow(), !switch.is_active());
            }
        });
        for combo in [
            &rows.resolution,
            &rows.refresh,
            &rows.scale,
            &rows.orientation,
        ] {
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(rows));
            combo.connect_selected_notify(move |combo| {
                if let (Some(displays), Some(rows)) = (weak.upgrade(), owner.upgrade())
                    && !displays.showing.get()
                {
                    displays.select(&rows, combo);
                }
            });
        }
    }

    fn show_color(&self, rows: &Rows, head: &Head) {
        rows.hdr.set_active(head.hdr);
        rows.hdr
            .set_visible(head.enabled && (head.hdr_capable || head.hdr));
        rows.sdr_brightness
            .set_visible(head.enabled && head.hdr && self.settings.is_some());
        if let Some(peak) = head.hdr_peak {
            rows.hdr_peak.set_value(f64::from(peak.drawn));
            rows.hdr_peak.set_subtitle(&if peak.from_edid {
                gettext_f(
                    "Brightest HDR is drawn, in cd/m²; the display says {peak}",
                    &[("peak", &peak.default.to_string())],
                )
            } else {
                gettext("Brightest HDR is drawn, in cd/m²; the display does not say")
            });
        }
        rows.default_peak
            .replace(head.hdr_peak.map(|peak| (head.identity(), peak.default)));
        rows.hdr_peak.set_visible(
            head.enabled && head.hdr && head.hdr_peak.is_some() && self.settings.is_some(),
        );
        rows.ten_bit.set_active(head.ten_bit);
        rows.ten_bit
            .set_visible(head.enabled && head.ten_bit_capable);
        // HDR holds it to 10 bits.
        rows.ten_bit.set_sensitive(!head.hdr);
    }

    fn show(&self, rows: &Rows, head: &Head, only_enabled: bool) {
        rows.group.set_title(&title_of(head));
        rows.enabled.set_active(head.enabled);
        // Turning off the last one would leave nothing to turn it on from.
        rows.enabled.set_sensitive(!only_enabled);
        let has_mode = head.enabled && head.current.is_some();
        for row in [
            &rows.resolution,
            &rows.refresh,
            &rows.scale,
            &rows.orientation,
        ] {
            row.set_visible(has_mode);
        }
        if head.variable_refresh_rate {
            rows.can_vary_refresh.set(Some(true));
        }
        if has_mode && rows.can_vary_refresh.get().is_none() {
            let answer = self.outputs.borrow_mut().can_vary_refresh(head);
            match answer {
                Ok(can) => rows.can_vary_refresh.set(Some(can)),
                Err(error) => tracing::warn!("cannot ask about displays: {error}"),
            }
        }
        rows.variable_refresh_rate
            .set_active(head.variable_refresh_rate);
        rows.variable_refresh_rate
            .set_visible(head.enabled && rows.can_vary_refresh.get() == Some(true));
        rows.variable_refresh_rate_for
            .set_visible(head.enabled && head.variable_refresh_rate && self.settings.is_some());
        rows.full_rate_pointer
            .set_visible(head.enabled && head.variable_refresh_rate && self.settings.is_some());
        rows.overlay_planes
            .set_visible(head.enabled && self.settings.is_some());
        self.show_color(rows, head);
        rows.brightness
            .set_visible(head.enabled && self.settings.is_some());
        rows.brightness.set_active(!self.brightness_off(&head.name));
        let Some(current) = head.current.filter(|_| head.enabled) else {
            return;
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
            .map(|(width, height)| format!("{width} × {height}"))
            .collect();
        let selected = sizes
            .iter()
            .position(|size| *size == (current.width, current.height));
        rows.sizes.replace(sizes);
        set_items(&rows.resolution, &labels, selected);

        let refreshes = head.refreshes_at(current.width, current.height);
        let labels: Vec<String> = refreshes
            .iter()
            .map(|refresh| format!("{:.2} Hz", f64::from(*refresh) / 1000.0))
            .collect();
        let selected = refreshes
            .iter()
            .position(|refresh| *refresh == current.refresh);
        rows.refresh.set_visible(refreshes.len() > 1);
        rows.refreshes.replace(refreshes);
        set_items(&rows.refresh, &labels, selected);

        let mut scales = SCALES.to_vec();
        if !scales.iter().any(|scale| same_scale(*scale, head.scale)) {
            let at = scales.partition_point(|scale| *scale <= head.scale);
            scales.insert(at, head.scale);
        }
        let labels: Vec<String> = scales
            .iter()
            .map(|scale| format!("{}%", (scale * 100.0).round()))
            .collect();
        let selected = scales
            .iter()
            .position(|scale| same_scale(*scale, head.scale));
        rows.scales.replace(scales);
        set_items(&rows.scale, &labels, selected);

        let (mut transforms, mut labels): (Vec<u32>, Vec<String>) = ORIENTATIONS
            .iter()
            .map(|(transform, label)| (*transform, gettext(*label)))
            .unzip();
        // Mirrored, which is only ever set elsewhere.
        if head.transform >= 4 {
            transforms.push(head.transform);
            labels.push(gettext("Flipped"));
        }
        let selected = transforms
            .iter()
            .position(|transform| *transform == head.transform);
        rows.transforms.replace(transforms);
        set_items(&rows.orientation, &labels, selected);
    }

    /// A choice in one of the rows. The rows are filled in again once the
    /// displays change, so what the choice stands for is read out first.
    fn select(self: &Rc<Self>, rows: &Rows, row: &adw::ComboRow) {
        let selected = row.selected() as usize;
        let head = rows.head.borrow().clone();
        let edit: Box<dyn FnOnce(&mut Setup)> = if row == &rows.resolution {
            let Some((width, height)) = rows.sizes.borrow().get(selected).copied() else {
                return;
            };
            Box::new(move |setup| setup.set_size(width, height))
        } else if row == &rows.refresh {
            let Some(refresh) = rows.refreshes.borrow().get(selected).copied() else {
                return;
            };
            Box::new(move |setup| setup.refresh = refresh)
        } else if row == &rows.scale {
            let Some(scale) = rows.scales.borrow().get(selected).copied() else {
                return;
            };
            Box::new(move |setup| setup.scale = scale)
        } else {
            let Some(transform) = rows.transforms.borrow().get(selected).copied() else {
                return;
            };
            Box::new(move |setup| setup.transform = transform)
        };
        self.change(&head, |setups, index| edit(&mut setups[index]));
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

    fn change(self: &Rc<Self>, head: &str, edit: impl FnOnce(&mut [Setup], usize)) {
        let previous = self.outputs.borrow().setups();
        let Some(index) = previous.iter().position(|setup| setup.head.name == head) else {
            return;
        };
        let mut setups = previous.clone();
        let before = setups[index].clone();
        edit(&mut setups, index);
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

    fn set_mirrored(self: &Rc<Self>, same: bool) {
        let previous = self.outputs.borrow().setups();
        let mut setups = previous.clone();
        if !same {
            arrangement::join(&mut setups);
        } else if !arrangement::mirror(&mut setups) {
            self.toast(&gettext("The displays have no resolution in common"));
            self.show_heads();
            return;
        }
        self.apply(&setups, Some(previous));
    }

    fn choose_primary(&self, head: Option<&str>) {
        let outputs = self.outputs.borrow();
        if !outputs.keep(head) {
            self.toast(&gettext(
                "There are no settings to keep the primary display in",
            ));
        }
        self.arrangement
            .show(outputs.setups(), head.map(ToOwned::to_owned));
    }

    fn toast(&self, title: &str) {
        self.page.add_toast(adw::Toast::new(title));
    }

    fn apply(self: &Rc<Self>, setups: &[Setup], previous: Option<Vec<Setup>>) {
        let applied = self.outputs.borrow_mut().apply(setups);
        match applied {
            Ok(true) => {
                if let Some(previous) = previous {
                    self.ask_to_keep(previous);
                }
            }
            Ok(false) => self.toast(&gettext("The displays could not be set up that way")),
            Err(error) => tracing::warn!("cannot set up displays: {error}"),
        }
        self.show_heads();
    }

    fn ask_to_keep(self: &Rc<Self>, previous: Vec<Setup>) {
        let dialog = adw::AlertDialog::new(Some(&gettext("Keep These Display Settings?")), None);
        dialog.add_responses(&[
            ("revert", &gettext("Revert")),
            ("keep", &gettext("Keep Changes")),
        ]);
        dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("revert");
        let show_countdown = |dialog: &adw::AlertDialog, seconds: u32| {
            dialog.set_body(&ngettext_f(
                "The previous settings come back in {seconds} second",
                "The previous settings come back in {seconds} seconds",
                seconds,
                &[("seconds", &seconds.to_string())],
            ));
        };
        show_countdown(&dialog, SECONDS_TO_KEEP);

        let seconds = Cell::new(SECONDS_TO_KEEP);
        let counted = dialog.downgrade();
        let countdown = glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(dialog) = counted.upgrade() else {
                return glib::ControlFlow::Break;
            };
            seconds.set(seconds.get() - 1);
            if seconds.get() > 0 {
                show_countdown(&dialog, seconds.get());
            } else {
                // Which answers Revert, and that removes this source.
                dialog.close();
            }
            glib::ControlFlow::Continue
        });
        if let Some(stale) = self.countdown.replace(Some(countdown)) {
            stale.remove();
        }

        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            let Some(displays) = weak.upgrade() else {
                return;
            };
            if let Some(countdown) = displays.countdown.take() {
                countdown.remove();
            }
            if response != "revert" {
                let outputs = displays.outputs.borrow();
                outputs.keep(outputs.primary().as_deref());
                return;
            }
            // Displays that came since are left as they are, and those
            // that went are left out. Each is compared with what it is now.
            let mut setups = displays.outputs.borrow().setups();
            for setup in &mut setups {
                if let Some(before) = previous
                    .iter()
                    .find(|before| before.head.name == setup.head.name)
                {
                    *setup = Setup {
                        head: setup.head.clone(),
                        ..before.clone()
                    };
                }
            }
            displays.apply(&setups, None);
        });
        dialog.present(Some(&self.page));
    }
}
