//! `color-management-v1`: clients say what color space their surfaces are
//! in, from parameters, and learn what outputs show: sRGB, or for one in HDR
//! the PQ signal it takes, SDR white at reference and its peak as target.
//! Each surface is best drawn in the space of the output it shows on most.
//! Surfaces in another space than the output's are converted as they are
//! drawn.

use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use wayland_protocols::wp::color_management::v1::server::{
    wp_color_management_output_v1::{self, WpColorManagementOutputV1},
    wp_color_management_surface_feedback_v1::{self, WpColorManagementSurfaceFeedbackV1},
    wp_color_management_surface_v1::{self, WpColorManagementSurfaceV1},
    wp_color_manager_v1::{self, WpColorManagerV1},
    wp_image_description_creator_params_v1::{self, WpImageDescriptionCreatorParamsV1},
    wp_image_description_info_v1::WpImageDescriptionInfoV1,
    wp_image_description_v1::{self, WpImageDescriptionV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, WEnum, Weak, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use super::{Description, Luminances, NamedPrimaries, OUTPUT, Primaries, TransferFunction};
use crate::{
    compositor::{Cacheable, SurfaceData, with_states},
    dispatch::{Binds, Requests},
    extension::{attach, attached},
    outputs::{Output, WeakOutput},
    render::target::Target,
    state::State,
};

const VERSION: u32 = 2;

const OUTPUT_IDENTITY: u64 = 1;
/// How many outputs' descriptions keep their identities: a peak slid along
/// makes one at each step, and one forgotten only gets a new identity.
const TOLD_KEPT: usize = 16;
static NEXT_IDENTITY: AtomicU64 = AtomicU64::new(OUTPUT_IDENTITY + 1);

/// The color space a surface's content is in, double-buffered with the
/// rest of its state.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SurfaceColor {
    pub description: Option<Description>,
}

impl Cacheable for SurfaceColor {
    fn commit(&mut self) -> Self {
        *self
    }
}

#[derive(Debug, Default)]
struct ShownOn(Mutex<Option<WeakOutput>>);

/// Keeps `output` as the one the surface shows on most.
pub fn shown_on(states: &SurfaceData, output: &Output) {
    let shown = states.data_map.get_or_insert(ShownOn::default);
    let mut kept = shown
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if kept.as_ref().is_none_or(|kept| kept != output) {
        *kept = Some(output.downgrade());
    }
}

fn shown_output(surface: &WlSurface) -> Option<Output> {
    with_states(surface, |states| {
        let shown = states.data_map.get::<ShownOn>()?;
        let kept = shown
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        kept.as_ref()?.upgrade()
    })
}

/// What clients follow of the outputs' color spaces, with the identity of
/// the description each was last told.
#[derive(Debug, Default)]
pub struct Followers {
    outputs: Vec<(WpColorManagementOutputV1, Option<WeakOutput>, u64)>,
    feedbacks: Vec<(WpColorManagementSurfaceFeedbackV1, Weak<WlSurface>, u64)>,
    told: VecDeque<(Description, u64)>,
}

fn identify(told: &mut VecDeque<(Description, u64)>, target: &Target) -> (Description, u64) {
    let description = told_as(target);
    if description == OUTPUT {
        return (description, OUTPUT_IDENTITY);
    }
    if let Some(&(_, identity)) = told.iter().find(|(kept, _)| *kept == description) {
        return (description, identity);
    }
    let identity = NEXT_IDENTITY.fetch_add(1, Ordering::Relaxed);
    if told.len() >= TOLD_KEPT {
        told.pop_front();
    }
    told.push_back((description, identity));
    (description, identity)
}

fn told_as(target: &Target) -> Description {
    if target.sdr.is_none() {
        return OUTPUT;
    }
    let drawn = target.description;
    let Luminances {
        min,
        max,
        reference,
    } = drawn.luminances;
    Description {
        transfer: TransferFunction::St2084Pq,
        // What PQ takes for the maximum, whatever is asked.
        luminances: Luminances::new(min, min + 10_000.0, reference),
        peak: Some(max),
        ..drawn
    }
}

impl State {
    fn target_of(&self, output: Option<&Output>) -> Target {
        output.map_or(Target::SDR, |output| self.backend.target(output))
    }

    pub(crate) fn tell_colors(&mut self) {
        let mut followers = std::mem::take(&mut self.color_followers);
        let Followers {
            outputs,
            feedbacks,
            told,
        } = &mut followers;
        outputs.retain(|(resource, _, _)| resource.is_alive());
        feedbacks.retain(|(resource, _, _)| resource.is_alive());
        for (resource, output, kept) in outputs {
            let output = output.as_ref().and_then(WeakOutput::upgrade);
            let (_, identity) = identify(told, &self.target_of(output.as_ref()));
            if identity == *kept {
                continue;
            }
            *kept = identity;
            resource.image_description_changed();
            if let (Some(output), Some(client)) = (output, resource.client()) {
                for wl_output in output.client_outputs(&client) {
                    if wl_output.version() >= 2 {
                        wl_output.done();
                    }
                }
            }
        }
        for (resource, surface, kept) in feedbacks {
            let output = surface
                .upgrade()
                .ok()
                .and_then(|surface| shown_output(&surface));
            let (_, identity) = identify(told, &self.target_of(output.as_ref()));
            if identity == *kept {
                continue;
            }
            *kept = identity;
            if resource.version() >= 2 {
                resource.preferred_changed2((identity >> 32) as u32, identity as u32);
            } else {
                resource.preferred_changed(identity as u32);
            }
        }
        self.color_followers = followers;
    }
}

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpColorManagerV1, _>(VERSION, ManagerGlobal);
}

fn transfer_functions(
    version: u32,
) -> Vec<(wp_color_manager_v1::TransferFunction, TransferFunction)> {
    use wp_color_manager_v1::TransferFunction as Named;
    let mut named = vec![
        (Named::Bt1886, TransferFunction::Bt1886),
        (Named::Gamma22, TransferFunction::Gamma22),
        (Named::Gamma28, TransferFunction::Gamma28),
        (Named::ExtLinear, TransferFunction::ExtLinear),
        (Named::St2084Pq, TransferFunction::St2084Pq),
    ];
    // The piecewise sRGB curve is named differently since version 2.
    if version >= 2 {
        named.push((Named::CompoundPower24, TransferFunction::CompoundPower24));
    } else {
        named.push((Named::Srgb, TransferFunction::Srgb));
    }
    named
}

fn named_primaries(named: NamedPrimaries) -> wp_color_manager_v1::Primaries {
    use wp_color_manager_v1::Primaries as Named;
    match named {
        NamedPrimaries::Srgb => Named::Srgb,
        NamedPrimaries::PalM => Named::PalM,
        NamedPrimaries::Pal => Named::Pal,
        NamedPrimaries::Ntsc => Named::Ntsc,
        NamedPrimaries::GenericFilm => Named::GenericFilm,
        NamedPrimaries::Bt2020 => Named::Bt2020,
        NamedPrimaries::DciP3 => Named::DciP3,
        NamedPrimaries::DisplayP3 => Named::DisplayP3,
        NamedPrimaries::AdobeRgb => Named::AdobeRgb,
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<WpColorManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpColorManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        use wp_color_manager_v1::Feature;
        let manager = data_init.init(resource, Manager);
        manager.supported_intent(wp_color_manager_v1::RenderIntent::Perceptual);
        for feature in [
            Feature::Parametric,
            Feature::SetPrimaries,
            Feature::SetTfPower,
            Feature::SetLuminances,
            Feature::SetMasteringDisplayPrimaries,
        ] {
            manager.supported_feature(feature);
        }
        for (named, _) in transfer_functions(manager.version()) {
            manager.supported_tf_named(named);
        }
        for named in NamedPrimaries::ALL {
            manager.supported_primaries_named(named_primaries(named));
        }
        manager.done();
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<WpColorManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpColorManagerV1,
        request: wp_color_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use wp_color_manager_v1::Request;
        match request {
            Request::GetOutput { id, output } => {
                let output = Output::from_resource(&output);
                let target = state.target_of(output.as_ref());
                let (_, identity) = identify(&mut state.color_followers.told, &target);
                let resource = data_init.init(id, OutputColor);
                let weak = output.as_ref().map(Output::downgrade);
                state
                    .color_followers
                    .outputs
                    .push((resource, weak, identity));
            }
            Request::GetSurface { id, surface } => {
                let object = data_init.init(id, SurfaceObject(surface.downgrade()));
                if !attach(&surface, &object) {
                    resource.post_error(
                        wp_color_manager_v1::Error::SurfaceExists,
                        "the surface has its color managed already",
                    );
                }
            }
            Request::GetSurfaceFeedback { id, surface } => {
                let target = state.target_of(shown_output(&surface).as_ref());
                let (_, identity) = identify(&mut state.color_followers.told, &target);
                let resource = data_init.init(id, Feedback(surface.downgrade()));
                state
                    .color_followers
                    .feedbacks
                    .push((resource, surface.downgrade(), identity));
            }
            Request::CreateParametricCreator { obj } => {
                data_init.init(obj, Creator(Mutex::new(Params::default())));
            }
            Request::CreateIccCreator { .. } | Request::CreateWindowsScrgb { .. } => {
                resource.post_error(
                    wp_color_manager_v1::Error::UnsupportedFeature,
                    "only parametric image descriptions are supported",
                );
            }
            Request::GetImageDescription {
                image_description, ..
            } => {
                // References come from other extensions, none of which are
                // offered.
                let description = data_init.init(
                    image_description,
                    Record {
                        description: None,
                        informative: false,
                    },
                );
                description.failed(
                    wp_image_description_v1::Cause::Unsupported,
                    "no image description is known by reference".to_owned(),
                );
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct Record {
    description: Option<Description>,
    informative: bool,
}

fn output_description(
    state: &mut State,
    target: &Target,
    data_init: &mut DataInit<'_, State>,
    id: New<WpImageDescriptionV1>,
) {
    let (description, identity) = identify(&mut state.color_followers.told, target);
    let object = data_init.init(
        id,
        Record {
            description: Some(description),
            informative: true,
        },
    );
    ready(&object, identity);
}

fn ready(description: &WpImageDescriptionV1, identity: u64) {
    if description.version() >= 2 {
        description.ready2((identity >> 32) as u32, identity as u32);
    } else {
        description.ready(identity as u32);
    }
}

impl Requests<WpImageDescriptionV1> for Record {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpImageDescriptionV1,
        request: wp_image_description_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_image_description_v1::Request::GetInformation { information } = request else {
            return;
        };
        let Some(description) = self.description.filter(|_| self.informative) else {
            resource.post_error(
                wp_image_description_v1::Error::NoInformation,
                "the image description does not tell what it is",
            );
            return;
        };
        let info = data_init.init(information, Info);
        // Done destroys the object, which may be only once the request that
        // made it is through.
        state
            .loop_handle
            .insert_idle(move |_| tell(&info, &description));
    }
}

#[derive(Debug)]
struct Info;

impl Requests<WpImageDescriptionInfoV1> for Info {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpImageDescriptionInfoV1,
        _request: <WpImageDescriptionInfoV1 as Resource>::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

fn tell(info: &WpImageDescriptionInfoV1, description: &Description) {
    let million = |value: f64| (value * 1_000_000.0).round() as i32;
    let Primaries {
        red,
        green,
        blue,
        white,
    } = description.primaries;
    let [rx, ry, gx, gy, bx, by, wx, wy] = [
        red.0, red.1, green.0, green.1, blue.0, blue.1, white.0, white.1,
    ]
    .map(million);
    info.primaries(rx, ry, gx, gy, bx, by, wx, wy);
    if let Some(named) = description.named {
        info.primaries_named(named_primaries(named));
    }
    if let TransferFunction::Power(exponent) = description.transfer {
        info.tf_power((exponent * 10_000.0).round() as u32);
    } else if let Some((named, _)) = transfer_functions(info.version())
        .into_iter()
        .find(|&(_, transfer)| transfer == description.transfer)
    {
        info.tf_named(named);
    }
    let Luminances {
        min,
        max,
        reference,
    } = description.luminances;
    let min = (min * 10_000.0).round() as u32;
    info.luminances(min, max.round() as u32, reference.round() as u32);
    info.target_primaries(rx, ry, gx, gy, bx, by, wx, wy);
    let peak = description.peak.unwrap_or(max);
    info.target_luminance(min, peak.round() as u32);
    info.done();
}

#[derive(Debug)]
struct OutputColor;

impl Requests<WpColorManagementOutputV1> for OutputColor {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpColorManagementOutputV1,
        request: wp_color_management_output_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let wp_color_management_output_v1::Request::GetImageDescription { image_description } =
            request
        {
            let output = state
                .color_followers
                .outputs
                .iter()
                .find(|(followed, _, _)| followed == resource)
                .and_then(|(_, output, _)| output.as_ref()?.upgrade());
            let target = state.target_of(output.as_ref());
            output_description(state, &target, data_init, image_description);
        }
    }
}

#[derive(Debug)]
struct SurfaceObject(Weak<WlSurface>);

impl Requests<WpColorManagementSurfaceV1> for SurfaceObject {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpColorManagementSurfaceV1,
        request: wp_color_management_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use wp_color_management_surface_v1::{Error, Request};
        let Ok(surface) = self.0.upgrade() else {
            if !matches!(request, Request::Destroy) {
                resource.post_error(Error::Inert, "the surface is gone");
            }
            return;
        };
        let color = match request {
            Request::SetImageDescription {
                image_description,
                render_intent,
            } => {
                if render_intent != WEnum::Value(wp_color_manager_v1::RenderIntent::Perceptual) {
                    resource.post_error(Error::RenderIntent, "only perceptual is supported");
                    return;
                }
                let Some(description) = image_description
                    .data::<Record>()
                    .and_then(|record| record.description)
                else {
                    resource.post_error(Error::ImageDescription, "the image description failed");
                    return;
                };
                SurfaceColor {
                    description: Some(description),
                }
            }
            Request::UnsetImageDescription | Request::Destroy => SurfaceColor::default(),
            _ => return,
        };
        with_states(&surface, |states| {
            *states.cached_state.get::<SurfaceColor>().pending() = color;
        });
    }

    fn destroyed(
        &self,
        _state: &mut State,
        _client: ClientId,
        _resource: &WpColorManagementSurfaceV1,
    ) {
        if let Ok(surface) = self.0.upgrade() {
            with_states(&surface, |states| {
                if attached::<WpColorManagementSurfaceV1>(states).is_none() {
                    *states.cached_state.get::<SurfaceColor>().pending() = SurfaceColor::default();
                }
            });
        }
    }
}

#[derive(Debug)]
struct Feedback(Weak<WlSurface>);

impl Requests<WpColorManagementSurfaceFeedbackV1> for Feedback {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpColorManagementSurfaceFeedbackV1,
        request: wp_color_management_surface_feedback_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use wp_color_management_surface_feedback_v1::{Error, Request};
        let (Request::GetPreferred {
            image_description: id,
        }
        | Request::GetPreferredParametric {
            image_description: id,
        }) = request
        else {
            return;
        };
        let Ok(surface) = self.0.upgrade() else {
            resource.post_error(Error::Inert, "the surface is gone");
            return;
        };
        let target = state.target_of(shown_output(&surface).as_ref());
        output_description(state, &target, data_init, id);
    }
}

#[derive(Debug, Default)]
struct Params {
    transfer: Option<TransferFunction>,
    primaries: Option<(Primaries, Option<NamedPrimaries>)>,
    luminances: Option<Luminances>,
    mastering_primaries: bool,
    mastering_luminance: Option<(f64, f64)>,
    max_cll: Option<u32>,
    max_fall: Option<u32>,
}

impl Params {
    fn set_tf_named(
        &mut self,
        resource: &WpImageDescriptionCreatorParamsV1,
        tf: WEnum<wp_color_manager_v1::TransferFunction>,
    ) {
        if already_set(resource, self.transfer.is_some()) {
            return;
        }
        let found = transfer_functions(resource.version())
            .into_iter()
            .find(|&(named, _)| tf == WEnum::Value(named));
        match found {
            Some((_, transfer)) => self.transfer = Some(transfer),
            None => resource.post_error(
                wp_image_description_creator_params_v1::Error::InvalidTf,
                "that transfer function is not supported",
            ),
        }
    }

    fn set_tf_power(&mut self, resource: &WpImageDescriptionCreatorParamsV1, eexp: u32) {
        if already_set(resource, self.transfer.is_some()) {
            return;
        }
        if (10_000..=100_000).contains(&eexp) {
            self.transfer = Some(TransferFunction::Power(f64::from(eexp) / 10_000.0));
        } else {
            resource.post_error(
                wp_image_description_creator_params_v1::Error::InvalidTf,
                "the exponent is outside 1 to 10",
            );
        }
    }

    fn set_primaries_named(
        &mut self,
        resource: &WpImageDescriptionCreatorParamsV1,
        primaries: WEnum<wp_color_manager_v1::Primaries>,
    ) {
        if already_set(resource, self.primaries.is_some()) {
            return;
        }
        let found = NamedPrimaries::ALL
            .into_iter()
            .find(|&named| primaries == WEnum::Value(named_primaries(named)));
        match found {
            Some(named) => self.primaries = Some((named.primaries(), Some(named))),
            None => resource.post_error(
                wp_image_description_creator_params_v1::Error::InvalidPrimariesNamed,
                "those primaries are not supported",
            ),
        }
    }

    fn set_primaries(
        &mut self,
        resource: &WpImageDescriptionCreatorParamsV1,
        red: (i32, i32),
        green: (i32, i32),
        blue: (i32, i32),
        white: (i32, i32),
    ) {
        if already_set(resource, self.primaries.is_some()) {
            return;
        }
        let primaries = Primaries {
            red: chromaticity(red.0, red.1),
            green: chromaticity(green.0, green.1),
            blue: chromaticity(blue.0, blue.1),
            white: chromaticity(white.0, white.1),
        };
        self.primaries = Some((primaries, None));
    }

    fn set_luminances(
        &mut self,
        resource: &WpImageDescriptionCreatorParamsV1,
        min_lum: u32,
        max_lum: u32,
        reference_lum: u32,
    ) {
        if already_set(resource, self.luminances.is_some()) {
            return;
        }
        let min = f64::from(min_lum) / 10_000.0;
        let (max, reference) = (f64::from(max_lum), f64::from(reference_lum));
        if max <= min || reference <= min {
            resource.post_error(
                wp_image_description_creator_params_v1::Error::InvalidLuminance,
                "the luminances are out of order",
            );
            return;
        }
        self.luminances = Some(Luminances::new(min, max, reference));
    }

    fn set_mastering_luminance(
        &mut self,
        resource: &WpImageDescriptionCreatorParamsV1,
        min_lum: u32,
        max_lum: u32,
    ) {
        if already_set(resource, self.mastering_luminance.is_some()) {
            return;
        }
        let (min, max) = (f64::from(min_lum) / 10_000.0, f64::from(max_lum));
        if max <= min {
            resource.post_error(
                wp_image_description_creator_params_v1::Error::InvalidLuminance,
                "the luminances are out of order",
            );
            return;
        }
        self.mastering_luminance = Some((min, max));
    }

    fn create(
        &self,
        resource: &WpImageDescriptionCreatorParamsV1,
        image_description: New<WpImageDescriptionV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        use wp_image_description_creator_params_v1::Error;
        let (Some(transfer), Some((primaries, named))) = (self.transfer, self.primaries) else {
            resource.post_error(
                Error::IncompleteSet,
                "a transfer function and primaries are needed",
            );
            return;
        };
        if !light_levels_fit(self, resource.version()) {
            resource.post_error(Error::InvalidLuminance, "the light levels are out of order");
            return;
        }
        let mut luminances = self
            .luminances
            .unwrap_or_else(|| transfer.default_luminances());
        // PQ is absolute: its range is ten thousand above its minimum.
        if transfer == TransferFunction::St2084Pq {
            luminances.max = luminances.min + 10_000.0;
        }
        let description = data_init.init(
            image_description,
            Record {
                description: Some(Description {
                    transfer,
                    primaries,
                    named,
                    luminances,
                    peak: self
                        .max_cll
                        .filter(|&cll| cll > 0)
                        .map(f64::from)
                        .or(self.mastering_luminance.map(|(_, max)| max)),
                }),
                informative: false,
            },
        );
        ready(&description, NEXT_IDENTITY.fetch_add(1, Ordering::Relaxed));
    }
}

fn already_set(resource: &WpImageDescriptionCreatorParamsV1, set: bool) -> bool {
    if set {
        resource.post_error(
            wp_image_description_creator_params_v1::Error::AlreadySet,
            "that is set already",
        );
    }
    set
}

fn chromaticity(x: i32, y: i32) -> (f64, f64) {
    (f64::from(x) / 1_000_000.0, f64::from(y) / 1_000_000.0)
}

#[derive(Debug)]
struct Creator(Mutex<Params>);

impl Requests<WpImageDescriptionCreatorParamsV1> for Creator {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpImageDescriptionCreatorParamsV1,
        request: wp_image_description_creator_params_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use wp_image_description_creator_params_v1::Request;
        let mut params = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match request {
            Request::SetTfNamed { tf } => params.set_tf_named(resource, tf),
            Request::SetTfPower { eexp } => params.set_tf_power(resource, eexp),
            Request::SetPrimariesNamed { primaries } => {
                params.set_primaries_named(resource, primaries);
            }
            Request::SetPrimaries {
                r_x,
                r_y,
                g_x,
                g_y,
                b_x,
                b_y,
                w_x,
                w_y,
            } => params.set_primaries(resource, (r_x, r_y), (g_x, g_y), (b_x, b_y), (w_x, w_y)),
            Request::SetLuminances {
                min_lum,
                max_lum,
                reference_lum,
            } => params.set_luminances(resource, min_lum, max_lum, reference_lum),
            Request::SetMasteringDisplayPrimaries { .. } => {
                if !already_set(resource, params.mastering_primaries) {
                    params.mastering_primaries = true;
                }
            }
            Request::SetMasteringLuminance { min_lum, max_lum } => {
                params.set_mastering_luminance(resource, min_lum, max_lum);
            }
            Request::SetMaxCll { max_cll } => {
                if !already_set(resource, params.max_cll.is_some()) {
                    params.max_cll = Some(max_cll);
                }
            }
            Request::SetMaxFall { max_fall } => {
                if !already_set(resource, params.max_fall.is_some()) {
                    params.max_fall = Some(max_fall);
                }
            }
            Request::Create { image_description } => {
                params.create(resource, image_description, data_init);
            }
            _ => {}
        }
    }
}

fn light_levels_fit(params: &Params, version: u32) -> bool {
    if let (Some(cll), Some(fall)) = (params.max_cll, params.max_fall)
        && fall > cll
    {
        return false;
    }
    if version >= 2 {
        return true;
    }
    let Some((min, max)) = params.mastering_luminance else {
        return true;
    };
    [params.max_cll, params.max_fall]
        .into_iter()
        .flatten()
        .all(|level| f64::from(level) > min && f64::from(level) <= max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_in_hdr_is_told_as_pq_with_its_peak_as_target() {
        let target = Target::of(Description::hdr(0.013, 427.0, 203.0));
        let told = told_as(&target);
        assert_eq!(told.transfer, TransferFunction::St2084Pq);
        assert_eq!(told.named, Some(NamedPrimaries::Bt2020));
        assert!((told.luminances.reference - 203.0).abs() < 1e-9);
        assert_eq!(told.peak, Some(427.0));
        // Drawn in the space it is told as, a surface is not tone mapped:
        // 400 cd/m² shows as 400.
        let conversion = target.conversion(Some(&told)).expect("PQ is converted");
        let encoded = super::super::pq_encoded(400.0 / 10_000.0) as f32;
        let shown = conversion.apply([encoded, encoded, encoded, 1.0])[0];
        let light = 0.013 + (427.0 - 0.013) * f64::from(shown).powf(2.2);
        assert!((light - 400.0).abs() < 2.0, "{light}");
    }

    #[test]
    fn the_same_description_keeps_its_identity_and_sdr_has_its_own() {
        let mut told = VecDeque::new();
        let hdr = Target::of(Description::hdr(0.0, 600.0, 203.0));
        let first = identify(&mut told, &hdr).1;
        assert_eq!(identify(&mut told, &hdr).1, first);
        assert_ne!(first, OUTPUT_IDENTITY);
        assert_eq!(identify(&mut told, &Target::SDR).1, OUTPUT_IDENTITY);
        for peak in 0..40 {
            identify(
                &mut told,
                &Target::of(Description::hdr(0.0, f64::from(peak) + 300.0, 203.0)),
            );
        }
        assert_eq!(told.len(), TOLD_KEPT);
    }

    #[test]
    fn the_oldest_told_description_is_evicted_first() {
        let mut told = VecDeque::new();
        let target = |peak: u32| Target::of(Description::hdr(0.0, f64::from(peak) + 300.0, 203.0));
        let ids: Vec<u64> = (0..=TOLD_KEPT)
            .map(|peak| identify(&mut told, &target(peak as u32)).1)
            .collect();
        assert_eq!(told.len(), TOLD_KEPT);
        for (offset, &expected) in ids[1..].iter().enumerate() {
            assert_eq!(
                identify(&mut told, &target((offset + 1) as u32)).1,
                expected
            );
        }
        assert_ne!(identify(&mut told, &target(0)).1, ids[0]);
    }
}
