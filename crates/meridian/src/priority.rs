//! The app in use put first: the focused window's systemd unit gets more of
//! the CPU and keeps more of the graphics memory than the apps next to it,
//! each as the settings ask and where the system lets it.

use meridian_dmem::Places;
use smithay::reexports::wayland_server::Resource;

use crate::{
    control::{Prioritized, Response},
    cpu::Cpu,
    state::State,
    vram::Vram,
    window::WindowId,
};

pub struct Priority {
    places: Places,
    uid: u32,
    cpu: Option<Cpu>,
    vram: Option<Vram>,
    app: Option<(String, String)>,
}

impl Priority {
    /// Prioritizes apps in `places`, telling systemd on the session bus at
    /// `address`, or Meridian's own with none.
    pub fn start(places: Places, address: Option<String>) -> Self {
        let uid = rustix::process::getuid().as_raw();
        Self {
            cpu: Cpu::start(&places, uid, address),
            vram: Vram::start(&places, uid),
            places,
            uid,
            app: None,
        }
    }

    fn prioritized(&self, supported: bool, on: bool, unit: Option<&str>) -> Prioritized {
        let app = self
            .app
            .as_ref()
            .filter(|(of, _)| Some(of.as_str()) == unit)
            .map(|(_, app)| app.clone());
        Prioritized {
            supported,
            on,
            unit: unit.map(str::to_owned),
            app,
        }
    }
}

impl State {
    pub(crate) fn priority_request(&self) -> Response {
        let behaviour = &self.shell.desktop.behaviour;
        let Some(priority) = &self.priority else {
            return Response::Priority {
                cpu: Prioritized::default(),
                vram: Prioritized::default(),
            };
        };
        let cpu = priority.cpu.as_ref().filter(|cpu| cpu.reachable());
        let vram = priority.vram.as_ref();
        Response::Priority {
            cpu: priority.prioritized(
                cpu.is_some(),
                behaviour.cpu_for_focused_app,
                cpu.and_then(Cpu::weighted),
            ),
            vram: priority.prioritized(
                vram.is_some(),
                behaviour.vram_for_focused_app,
                vram.and_then(Vram::kept_for),
            ),
        }
    }

    pub(crate) fn prioritize(&mut self, focused: Option<WindowId>) {
        let behaviour = &self.shell.desktop.behaviour;
        let (cpu_wanted, vram_wanted) = (
            behaviour.cpu_for_focused_app,
            behaviour.vram_for_focused_app,
        );
        let window = focused.and_then(|id| self.shell.window(id));
        let app = window.map(crate::window::Window::app_id);
        let client =
            window.and_then(|window| self.display.get_client(window.wl_surface().id()).ok());
        let x11 = self
            .x11
            .as_ref()
            .filter(|x11| client.is_some() && x11.satellite == client);
        let pid = match x11 {
            Some(x11) => x11.active_pid,
            None => client
                .and_then(|client| client.get_credentials(&self.display).ok())
                .and_then(|credentials| u32::try_from(credentials.pid).ok()),
        };
        let Some(priority) = &mut self.priority else {
            return;
        };
        // Nothing focused, as over the desktop: the app last used keeps it.
        let unit = match pid {
            Some(pid) => priority.places.app_unit(priority.uid, pid),
            None => priority.app.as_ref().map(|(unit, _)| unit.clone()),
        };
        if let (Some(unit), Some(app)) = (&unit, app) {
            priority.app = Some((unit.clone(), app));
        }
        if let Some(cpu) = &mut priority.cpu {
            cpu.weigh_for(unit.clone().filter(|_| cpu_wanted));
        }
        if let Some(vram) = &mut priority.vram {
            vram.keep_for(unit.filter(|_| vram_wanted));
        }
    }
}
