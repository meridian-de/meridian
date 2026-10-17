//! Data modules keep with an object they do not own, one value of each
//! type.

use std::{
    any::Any,
    ops::Deref,
    sync::OnceLock,
    thread::{self, ThreadId},
};

/// Values by type. They are only ever added, so one lent out stays where
/// it is for as long as the map.
#[derive(Default)]
pub struct UserDataMap {
    first: OnceLock<Box<Entry>>,
}

struct Entry {
    value: Box<dyn Any + Send + Sync>,
    next: OnceLock<Box<Entry>>,
}

impl UserDataMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get<T: 'static>(&self) -> Option<&T> {
        std::iter::successors(self.first.get(), |entry| entry.next.get())
            .find_map(|entry| entry.value.downcast_ref())
    }

    /// The `T` kept, inserted from `init` when there is none.
    pub fn get_or_insert<T: Send + Sync + 'static>(&self, init: impl FnOnce() -> T) -> &T {
        self.kept(init).0
    }

    /// Inserts a `T` from `init` when there is none, saying whether it did.
    pub fn insert_if_missing<T: Send + Sync + 'static>(&self, init: impl FnOnce() -> T) -> bool {
        self.kept(init).1
    }

    /// The `T` kept, and whether it is the one made from `init`. A `T`
    /// another insert put first wins, however it raced this one.
    fn kept<T: Send + Sync + 'static>(&self, init: impl FnOnce() -> T) -> (&T, bool) {
        let mut init = Some(init);
        let mut made: Option<Box<Entry>> = None;
        let mut slot = &self.first;
        loop {
            if let Some(entry) = slot.get() {
                if let Some(value) = entry.value.downcast_ref() {
                    return (value, false);
                }
                slot = &entry.next;
                continue;
            }
            let entry = made.take().unwrap_or_else(|| {
                let init = init.take().expect("a value is made once");
                Box::new(Entry {
                    value: Box::new(init()),
                    next: OnceLock::new(),
                })
            });
            // Taken meanwhile, maybe by `init` itself: walk on from it.
            if let Err(entry) = slot.set(entry) {
                made = Some(entry);
                continue;
            }
            let value = slot.get().and_then(|entry| entry.value.downcast_ref());
            return (value.expect("the value just inserted"), true);
        }
    }
}

impl Drop for UserDataMap {
    fn drop(&mut self) {
        // Unlinked one by one, so a long chain does not recurse.
        let mut next = self.first.take();
        while let Some(mut entry) = next {
            next = entry.next.take();
        }
    }
}

impl std::fmt::Debug for UserDataMap {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UserDataMap")
            .finish_non_exhaustive()
    }
}

/// A value only the thread that made it uses, as the renderer's, kept
/// where values must be `Send` and `Sync`: used on another thread it
/// panics, and dropped on one it leaks.
pub struct ThreadBound<T> {
    owner: ThreadId,
    value: Option<T>,
}

#[expect(
    unsafe_code,
    reason = "the value is reached on its owner's thread only"
)]
// SAFETY: the value is reached through `deref` alone, which panics off the
// owner's thread, and dropped on that thread only: elsewhere it is leaked,
// its bytes moved but never read as a `T`.
unsafe impl<T> Send for ThreadBound<T> {}
#[expect(
    unsafe_code,
    reason = "the value is reached on its owner's thread only"
)]
// SAFETY: as for `Send`, a shared reference reaches the value on the
// owner's thread only.
unsafe impl<T> Sync for ThreadBound<T> {}

impl<T> ThreadBound<T> {
    pub fn new(value: T) -> Self {
        Self {
            owner: current_thread(),
            value: Some(value),
        }
    }
}

impl<T> Deref for ThreadBound<T> {
    type Target = T;

    fn deref(&self) -> &T {
        assert_eq!(
            current_thread(),
            self.owner,
            "a value bound to its thread used on another"
        );
        self.value
            .as_ref()
            .expect("a value is taken only when dropped")
    }
}

impl<T> Drop for ThreadBound<T> {
    fn drop(&mut self) {
        if current_thread() != self.owner {
            tracing::error!("a value bound to its thread dropped on another, so leaked");
            std::mem::forget(self.value.take());
        }
    }
}

fn current_thread() -> ThreadId {
    thread_local! {
        static CURRENT: ThreadId = thread::current().id();
    }
    CURRENT.with(|id| *id)
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{
            Arc, Barrier,
            atomic::{AtomicU8, Ordering},
        },
    };

    use super::*;

    #[test]
    fn one_value_of_each_type_is_kept() {
        let map = UserDataMap::new();
        assert!(map.insert_if_missing(|| 1_u32));
        assert!(!map.insert_if_missing(|| 2_u32));
        assert_eq!(*map.get_or_insert(|| "first"), "first");
        assert_eq!(*map.get_or_insert(|| "second"), "first");
        assert_eq!(map.get::<u32>(), Some(&1));
        assert_eq!(map.get::<u64>(), None);
    }

    #[test]
    fn values_lent_out_stay_put_as_more_are_added() {
        let map = UserDataMap::new();
        let first = map.get_or_insert(|| AtomicU8::new(1));
        for value in 0..100_u16 {
            map.insert_if_missing(|| [value; 1]);
        }
        first.store(2, Ordering::Relaxed);
        assert_eq!(
            map.get::<AtomicU8>()
                .map(|value| value.load(Ordering::Relaxed)),
            Some(2)
        );
    }

    #[test]
    fn a_value_inserted_while_one_is_made_wins() {
        let map = UserDataMap::new();
        let inserted = map.insert_if_missing(|| {
            map.insert_if_missing(|| 1_u16);
            map.insert_if_missing(|| 1_u8);
            2_u8
        });
        assert_eq!(
            (inserted, map.get::<u8>(), map.get::<u16>()),
            (false, Some(&1), Some(&1))
        );
    }

    #[test]
    fn of_inserts_racing_one_wins() {
        let map = UserDataMap::new();
        let barrier = Barrier::new(8);
        let won = thread::scope(|scope| {
            let racers: Vec<_> = (0..8_u8)
                .map(|racer| {
                    let (map, barrier) = (&map, &barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        map.insert_if_missing(|| racer)
                    })
                })
                .collect();
            racers
                .into_iter()
                .map(|racer| racer.join().expect("a racer"))
                .filter(|&won| won)
                .count()
        });
        assert_eq!(won, 1);
    }

    #[test]
    fn values_are_dropped_with_the_map() {
        let held = Arc::new(());
        let map = UserDataMap::new();
        map.insert_if_missing(|| Arc::clone(&held));
        drop(map);
        assert_eq!(Arc::strong_count(&held), 1);
    }

    #[test]
    fn a_value_bound_to_its_thread_is_used_there_only() {
        let bound = ThreadBound::new(Cell::new(1));
        bound.set(2);
        let elsewhere = thread::scope(|scope| scope.spawn(|| bound.get()).join());
        assert!(elsewhere.is_err());
        assert_eq!(bound.get(), 2);
    }

    #[test]
    fn a_value_bound_to_its_thread_is_dropped_there_only() {
        let held = Rc::new(());
        drop(ThreadBound::new(Rc::clone(&held)));
        assert_eq!(Rc::strong_count(&held), 1);
        let bound = ThreadBound::new(Rc::clone(&held));
        thread::spawn(move || drop(bound))
            .join()
            .expect("the dropping thread");
        assert_eq!(Rc::strong_count(&held), 2);
    }
}
