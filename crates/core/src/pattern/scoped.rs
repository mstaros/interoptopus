//! Synchronous access to a native value that borrows from its caller.
//!
//! A generated binding keeps the native value on the factory's stack. Its other entry
//! points send typed requests through a thread-local slot for the duration of the callback.

use std::cell::RefCell;
use std::sync::Mutex;

/// The request may borrow input buffers and a result slot for one dispatch.
#[doc(hidden)]
pub trait Requests {
    type Call<'call>;
}

struct Handler<M: Requests> {
    id: usize,
    owner: *const (),
    data: *mut (),
    invoke: for<'a> unsafe fn(*mut (), M::Call<'a>),
}

/// A thread-local dispatch slot for one family of operations.
#[doc(hidden)]
pub struct Slot<M: Requests>(RefCell<Option<Handler<M>>>);

impl<M: Requests> Default for Slot<M> {
    fn default() -> Self { Self::new() }
}

impl<M: Requests> Slot<M> {
    #[must_use]
    pub const fn new() -> Self { Self(RefCell::new(None)) }

    /// Install a stack-borrowing handler for the duration of `body`.
    ///
    /// # Errors
    /// Returns an error during an overlapping operation or when identifiers are exhausted.
    pub fn enter<F, R>(&self, owner: *const (), mut handler: F, body: impl FnOnce(usize) -> R) -> Result<R, &'static str>
    where
        F: for<'a> FnMut(M::Call<'a>),
    {
        static NEXT: Mutex<usize> = Mutex::new(1);
        unsafe fn invoke<M: Requests, F: for<'a> FnMut(M::Call<'a>)>(data: *mut (), call: M::Call<'_>) {
            // SAFETY: enter installed this exact F. The restore guard bounds its lifetime,
            // and call holds the slot's exclusive borrow through this invocation.
            unsafe { (&mut *data.cast::<F>())(call) };
        }
        struct Restore<'a, M: Requests>(&'a Slot<M>, Option<Handler<M>>);
        impl<M: Requests> Drop for Restore<'_, M> {
            fn drop(&mut self) { self.0.0.replace(self.1.take()); }
        }
        let id = {
            let mut next = NEXT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = *next;
            *next = id.checked_add(1).ok_or("scope identifiers exhausted")?;
            id
        };
        let installed = Handler { id, owner, data: std::ptr::from_mut(&mut handler).cast(), invoke: invoke::<M, F> };
        let previous = self.0.try_borrow_mut().map_err(|_err| "scope is busy")?.replace(installed);
        let _restore = Restore(self, previous);
        Ok(body(id))
    }

    /// Dispatch while the matching scope is active on this thread.
    ///
    /// # Errors
    /// Returns an error if the token or owner differs, the scope ended, or a call is in progress.
    pub fn call(&self, owner: *const (), id: usize, request: M::Call<'_>) -> Result<(), &'static str> {
        let slot = self.0.try_borrow_mut().map_err(|_err| "scope is busy")?;
        let entry = slot.as_ref().filter(|entry| entry.id == id && entry.owner == owner).ok_or("scope is not active for this service on this thread")?;
        // SAFETY: the private slot is thread-confined, enter keeps the handler alive,
        // and the exclusive RefCell borrow rejects re-entry until the operation returns.
        unsafe { (entry.invoke)(entry.data, request) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Counter;
    impl Requests for Counter { type Call<'a> = &'a mut i32; }

    #[test]
    fn nested_and_failed_calls_restore_the_outer_scope() {
        let slot = Slot::<Counter>::new();
        let owner = &1u8 as *const u8 as *const ();
        let other = &2u8 as *const u8 as *const ();
        let token = Cell::new(0);
        let mut count = 0;
        slot.enter(owner, |n| {
            assert!(slot.call(owner, token.get(), &mut 0).is_err());
            assert!(slot.enter(owner, |_| {}, |_| {}).is_err());
            *n += 1;
        }, |id| {
            token.set(id);
            assert!(slot.call(other, id, &mut count).is_err());
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                slot.enter(owner, |_| {}, |inner| {
                    assert_ne!(inner, id);
                    assert!(slot.call(owner, id, &mut count).is_err());
                    panic!("end nested scope");
                }).unwrap();
            }));
            assert!(panic.is_err());
            slot.call(owner, id, &mut count).unwrap();
        }).unwrap();
        assert_eq!(count, 1);
        assert!(slot.call(owner, token.get(), &mut count).is_err());
    }
}
