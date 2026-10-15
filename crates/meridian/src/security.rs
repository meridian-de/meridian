//! Sandboxed clients, which connect through a security context and are kept
//! from every global that reaches past their own windows.

use std::sync::Arc;

use smithay::{
    reexports::wayland_server::Client,
    wayland::security_context::{
        SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
    },
};
use tracing::warn;

use crate::{
    control::Sandbox,
    state::{ClientState, Counted, State},
};

/// Whether a client may see privileged globals: it did not come through a
/// security context. Every such global Meridian makes is made with this.
pub fn unsandboxed(client: &Client) -> bool {
    sandbox_of(client).is_none()
}

pub fn sandbox_of(client: &Client) -> Option<&SecurityContext> {
    client
        .get_data::<ClientState>()
        .and_then(|data| data.security_context.as_ref())
}

impl From<&SecurityContext> for Sandbox {
    fn from(context: &SecurityContext) -> Self {
        Self {
            engine: context.sandbox_engine.clone(),
            app_id: context.app_id.clone(),
            instance_id: context.instance_id.clone(),
        }
    }
}

impl SecurityContextHandler for State {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        let inserted = self
            .loop_handle
            .insert_source(source, move |stream, (), state| {
                let data = ClientState {
                    security_context: Some(context.clone()),
                    counted: Some(Counted::new(&state.clients)),
                    ..ClientState::default()
                };
                if let Err(error) = state.display.insert_client(stream, Arc::new(data)) {
                    warn!("sandboxed client refused: {error}");
                }
            });
        if let Err(error) = inserted {
            warn!("could not listen on a security context: {error}");
        }
    }
}
