use std::{cell::RefCell, future::Future, io, rc::Rc, time::Duration};

use meridian_loop::Loop;

thread_local! {
    static LOOP: RefCell<Option<Loop>> = const { RefCell::new(None) };
}

/// Runs `body` on a loop of its own, made for this thread as a program's.
pub fn on_loop<T>(body: impl FnOnce() -> T) -> io::Result<T> {
    LOOP.set(Some(Loop::new()?));
    let ran = body();
    LOOP.set(None);
    Ok(ran)
}

/// Runs what is ready on the thread's loop, and what that makes ready,
/// without waiting.
pub fn turn() {
    LOOP.with_borrow_mut(|running| {
        running
            .as_mut()
            .expect("the test runs on_loop")
            .settle()
            .expect("the loop turns");
    });
}

/// Runs one turn of the thread's loop without waiting.
pub fn step() {
    LOOP.with_borrow_mut(|running| {
        running
            .as_mut()
            .expect("the test runs on_loop")
            .turn(Some(Duration::ZERO))
            .expect("the loop turns");
    });
}

fn turn_for(wait: Duration) {
    LOOP.with_borrow_mut(|running| {
        running
            .as_mut()
            .expect("the test runs on_loop")
            .turn(Some(wait))
            .expect("the loop turns");
    });
}

/// Turns the thread's loop until `future` is done.
pub fn block_on<T: 'static>(future: impl Future<Output = T> + 'static) -> T {
    let done = Rc::new(RefCell::new(None));
    let told = Rc::clone(&done);
    meridian_loop::spawn(async move {
        told.replace(Some(future.await));
    });
    loop {
        if let Some(done) = done.take() {
            return done;
        }
        turn_for(Duration::from_millis(10));
    }
}
