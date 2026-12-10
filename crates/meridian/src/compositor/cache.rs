//! Double-buffered surface state: what requests set, waiting for a commit;
//! what commits made, waiting to be applied; and what was applied last.

use std::{
    cell::{RefCell, RefMut},
    collections::VecDeque,
};

use super::{subsurface::Stack, surface::SurfaceAttributes};

/// A part of a surface's state that commits take in and applying them lays
/// over what is shown.
pub trait Cacheable: Default {
    /// What a commit takes from the pending state, which is left as the
    /// next commit starts from.
    fn commit(&mut self) -> Self;

    /// Lays a committed state over the current one.
    fn merge_into(self, into: &mut Self) {
        *into = self;
    }
}

/// One part of a surface's state: pending, committed and waiting, and
/// current.
#[derive(Debug, Default)]
pub struct CachedState<T> {
    pending: T,
    committed: VecDeque<(u64, T)>,
    current: T,
}

impl<T: Cacheable> CachedState<T> {
    pub fn pending(&mut self) -> &mut T {
        &mut self.pending
    }

    pub fn current(&mut self) -> &mut T {
        &mut self.current
    }

    fn commit(&mut self, id: u64) {
        let committed = self.pending.commit();
        self.committed.push_back((id, committed));
    }

    fn apply(&mut self, id: u64) {
        while self
            .committed
            .front()
            .is_some_and(|(committed, _)| *committed <= id)
        {
            if let Some((_, committed)) = self.committed.pop_front() {
                committed.merge_into(&mut self.current);
            }
        }
    }

    pub(super) fn each(&mut self, mut f: impl FnMut(&mut T)) {
        f(&mut self.pending);
        for (_, committed) in &mut self.committed {
            f(committed);
        }
        f(&mut self.current);
    }
}

/// A part of a surface's state, found in its [`Cached`] by type.
pub trait Part: Cacheable + Sized {
    fn slot(cached: &Cached) -> &RefCell<CachedState<Self>>;
}

macro_rules! parts {
    ($($field:ident: $part:ty,)*) => {
        /// Every double-buffered part of a surface's state, of the core
        /// protocol and of its extensions.
        #[derive(Debug, Default)]
        pub struct Cached {
            $($field: RefCell<CachedState<$part>>,)*
        }

        impl Cached {
            pub(super) fn commit(&mut self, id: u64) {
                $(self.$field.get_mut().commit(id);)*
            }

            pub(super) fn apply(&mut self, id: u64) {
                $(self.$field.get_mut().apply(id);)*
            }
        }

        $(impl Part for $part {
            fn slot(cached: &Cached) -> &RefCell<CachedState<Self>> {
                &cached.$field
            }
        })*
    };
}

parts! {
    attributes: SurfaceAttributes,
    stack: Stack,
    alpha: crate::alpha_modifier::Multiplier,
    blur: crate::background_effect::Blur,
    canvas: crate::canvas::Edits,
    color: crate::color::management::SurfaceColor,
    color_said: crate::color::representation::Said,
    content: crate::content_type::Content,
    fifo: crate::pacing::fifo::Asked,
    fifo_barrier: crate::pacing::fifo::Raised,
    icon: crate::toplevels::icon::IconState,
    layer: crate::layers::shell::Asked,
    presentation: crate::presentation::Feedbacks,
    read_ahead: crate::shm::ReadAhead,
    release: crate::syncobj::Committed,
    tearing: crate::tearing::Hint,
    viewport: crate::viewporter::Viewport,
    xdg: crate::xdg::surface::Cached,
}

impl Cached {
    /// One part of the state.
    ///
    /// # Panics
    ///
    /// When that part is borrowed already.
    pub fn get<T: Part>(&self) -> RefMut<'_, CachedState<T>> {
        T::slot(self).borrow_mut()
    }

    pub(super) fn stack(&mut self) -> &mut CachedState<Stack> {
        self.stack.get_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq)]
    struct Counted(Vec<u32>);

    impl Cacheable for Counted {
        fn commit(&mut self) -> Self {
            Self(std::mem::take(&mut self.0))
        }

        fn merge_into(self, into: &mut Self) {
            into.0.extend(self.0);
        }
    }

    #[test]
    fn commits_apply_in_order_up_to_the_one_asked() {
        let mut state = CachedState::<Counted>::default();
        for (id, value) in [(1, 10), (2, 20), (3, 30)] {
            state.pending().0.push(value);
            state.commit(id);
        }
        state.apply(2);
        assert_eq!(state.current().0, [10, 20]);
        state.apply(3);
        assert_eq!(state.current().0, [10, 20, 30]);
        assert_eq!(state.pending().0, [] as [u32; 0]);
    }
}
