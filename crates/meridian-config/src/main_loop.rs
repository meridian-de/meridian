//! Following the settings files on the thread's main loop.

use std::os::fd::{AsFd, AsRawFd};

use crate::Store;

impl Store {
    /// Calls `changed` on the main loop with the names of those of
    /// `groups` whose files are written, until the source it gives is
    /// removed; none when the files cannot be watched.
    pub fn follow(
        &self,
        groups: &'static [&'static str],
        mut changed: impl FnMut(&[String]) + 'static,
    ) -> Option<glib::SourceId> {
        self.follow_written(move |written| {
            let written: Vec<String> = written
                .into_iter()
                .filter(|name| groups.contains(&name.as_str()))
                .collect();
            if !written.is_empty() {
                changed(&written);
            }
        })
    }

    /// Calls `changed` on the main loop with the names of the groups whose
    /// files are written, as `follow` does for some.
    pub fn follow_every(
        &self,
        mut changed: impl FnMut(&[String]) + 'static,
    ) -> Option<glib::SourceId> {
        self.follow_written(move |written| {
            if !written.is_empty() {
                changed(&written);
            }
        })
    }

    fn follow_written(
        &self,
        mut written: impl FnMut(Vec<String>) + 'static,
    ) -> Option<glib::SourceId> {
        let mut watcher = self
            .watch()
            .inspect_err(|error| tracing::warn!("the settings files are not followed: {error}"))
            .ok()?;
        Some(glib_unix::unix_fd_add_local(
            watcher.as_fd().as_raw_fd(),
            glib::IOCondition::IN,
            move |_, _| {
                written(watcher.changed());
                glib::ControlFlow::Continue
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use crate::{
        Group, Store,
        groups::{Dock, Windows, Workspaces},
    };

    #[test]
    fn only_the_groups_followed_are_told() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let store = Store::at(root.path());
        // Sources are added to the default context, as on the main thread.
        let context = glib::MainContext::default();
        let _owned = context.acquire().expect("the default context");
        let told = Rc::new(RefCell::new(Vec::new()));
        let source = {
            let told = Rc::clone(&told);
            store.follow(&[Dock::NAME, Windows::NAME], move |changed| {
                told.borrow_mut().push(changed.to_vec());
            })
        }
        .expect("the files watched");
        store
            .update::<Workspaces>(|workspaces| workspaces.dynamic = !workspaces.dynamic)
            .expect("written");
        store
            .update::<Dock>(|dock| dock.icon_size = 64)
            .expect("written");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while told.borrow().is_empty() && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        while context.iteration(false) {}
        assert_eq!(*told.borrow(), [[Dock::NAME.to_owned()]]);
        source.remove();
    }
}
