// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! A fixed-size queue between exactly two threads, one that only sends and one that only
//! receives, with no lock and no memory allocation after it is created.
//!
//! This is how edits will reach the audio thread: the window pushes, the audio callback pops.
//! Neither side ever waits for the other. If the queue is full, `push` gives the value back and
//! the sender decides what to do (try again next frame); if it is empty, `pop` returns `None`.
//!
//! Things to know:
//! * Values are moved in and out. Dropping a value frees whatever it owns, so a value that owns
//!   memory must not be dropped on the audio thread: send it back to the window to be freed there.
//! * Each end can be used from one thread at a time (`&mut self`), and can be moved to another
//!   thread. That rule is what makes the small amount of `unsafe` below sound.
//! * Whatever is still queued when the last end goes away is dropped then, on that thread.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct Inner<T> {
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    mask: usize,
    /// Count of values taken out so far. Only the receiver writes it. Counts wrap around.
    head: AtomicUsize,
    /// Count of values put in so far. Only the sender writes it.
    tail: AtomicUsize,
}

// SAFETY: a slot is written only by the sender, before it publishes the new `tail` with a release
// store, and read only by the receiver, after it has seen that `tail` with an acquire load. The
// same holds the other way round for `head` (a slot is reused only after the receiver has
// published that it is done with it). So no slot is ever touched by both sides at once.
unsafe impl<T: Send> Sync for Inner<T> {}

impl<T> Inner<T> {
    /// Drops every value still queued. If one destructor panics, the rest are still dropped while
    /// the panic unwinds, as `Vec` does. The cursor moves on before each destructor runs, so no
    /// value is ever dropped twice.
    fn drop_queued(&mut self) {
        /// Only ever dropped while unwinding: it carries on with the values after the one that panicked.
        struct Resume<'a, T>(&'a mut Inner<T>);
        impl<T> Drop for Resume<'_, T> {
            fn drop(&mut self) {
                self.0.drop_queued();
            }
        }
        loop {
            let (head, tail) = (*self.head.get_mut(), *self.tail.get_mut());
            if head == tail {
                break;
            }
            *self.head.get_mut() = head.wrapping_add(1);
            let mask = self.mask;
            let guard = Resume(&mut *self);
            // SAFETY: slots from head to tail hold values that were pushed and not yet popped
            // (this one is now taken off that range, so it is dropped only here), and we have
            // exclusive access because the last handle is being dropped.
            unsafe { guard.0.slots[head & mask].get_mut().assume_init_drop() };
            std::mem::forget(guard); // the destructor did not panic
        }
    }
}

impl<T> Drop for Inner<T> {
    fn drop(&mut self) {
        self.drop_queued();
    }
}

/// The sending end.
pub struct Sender<T> {
    inner: Arc<Inner<T>>,
}

/// The receiving end.
pub struct Receiver<T> {
    inner: Arc<Inner<T>>,
}

/// Makes a queue that holds at least `capacity` values (rounded up to a power of two, and at
/// least 1). All memory is allocated here.
///
/// # Panics
/// If `capacity` is so large that it cannot be rounded up to a power of two (above 2^63 on a
/// 64-bit computer). It panics the same way in every build, rather than making a queue that can
/// hold nothing.
pub fn queue<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
    queue_from(capacity, 0)
}

fn queue_from<T>(capacity: usize, start: usize) -> (Sender<T>, Receiver<T>) {
    let cap = capacity.max(1).checked_next_power_of_two().expect("queue capacity is too large");
    let slots = (0..cap).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect::<Vec<_>>().into_boxed_slice();
    let inner = Arc::new(Inner { slots, mask: cap - 1, head: AtomicUsize::new(start), tail: AtomicUsize::new(start) });
    (Sender { inner: inner.clone() }, Receiver { inner })
}

impl<T> Sender<T> {
    /// Puts a value in. If the queue is full the value is given back.
    pub fn push(&mut self, value: T) -> Result<(), T> {
        let inner = &*self.inner;
        let tail = inner.tail.load(Ordering::Relaxed);
        let head = inner.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) == inner.slots.len() {
            return Err(value);
        }
        // SAFETY: this slot is free (the receiver has moved past it) and only we write slots.
        unsafe { (*inner.slots[tail & inner.mask].get()).write(value) };
        inner.tail.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// How many values the queue can hold.
    pub fn capacity(&self) -> usize {
        self.inner.slots.len()
    }
}

impl<T> Receiver<T> {
    /// Takes the oldest value out, or `None` if the queue is empty.
    pub fn pop(&mut self) -> Option<T> {
        let inner = &*self.inner;
        let head = inner.head.load(Ordering::Relaxed);
        let tail = inner.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        // SAFETY: the sender has published this slot (we saw its tail) and only we read slots.
        let value = unsafe { (*inner.slots[head & inner.mask].get()).assume_init_read() };
        inner.head.store(head.wrapping_add(1), Ordering::Release);
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    #[test]
    fn values_come_out_in_the_order_they_went_in() {
        let (mut tx, mut rx) = queue(8);
        assert_eq!(rx.pop(), None);
        for i in 0..5 {
            tx.push(i).unwrap();
        }
        assert_eq!((0..5).map(|_| rx.pop().unwrap()).collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
        assert_eq!(rx.pop(), None);
    }

    #[test]
    fn a_full_queue_gives_the_value_back_and_room_returns_after_a_pop() {
        let (mut tx, mut rx) = queue(4);
        assert_eq!(tx.capacity(), 4);
        for i in 0..4 {
            tx.push(i).unwrap();
        }
        assert_eq!(tx.push(99), Err(99));
        assert_eq!(rx.pop(), Some(0));
        tx.push(99).unwrap();
        assert_eq!((0..4).map(|_| rx.pop().unwrap()).collect::<Vec<_>>(), [1, 2, 3, 99]);
    }

    #[test]
    fn the_capacity_is_rounded_up_to_a_power_of_two() {
        assert_eq!(queue::<u8>(0).0.capacity(), 1);
        assert_eq!(queue::<u8>(5).0.capacity(), 8);
        assert_eq!(queue::<u8>(8).0.capacity(), 8);
    }

    #[test]
    fn it_keeps_working_after_the_counters_wrap_around() {
        let (mut tx, mut rx) = queue_from(4, usize::MAX - 2);
        for round in 0..20u32 {
            for k in 0..3 {
                tx.push(round * 10 + k).unwrap();
            }
            for k in 0..3 {
                assert_eq!(rx.pop(), Some(round * 10 + k));
            }
        }
        // full and empty are still told apart across the wrap
        for i in 0..4 {
            tx.push(i).unwrap();
        }
        assert!(tx.push(4).is_err());
    }

    #[test]
    #[should_panic(expected = "queue capacity is too large")]
    fn a_capacity_that_cannot_be_rounded_up_is_refused_in_every_build() {
        let _ = queue::<u8>(usize::MAX);
    }

    /// A value whose destructor panics (after counting itself), for the test below.
    struct Bomb(Arc<AtomicUsize>);
    impl Drop for Bomb {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
            if !thread::panicking() {
                panic!("destructor failed");
            }
        }
    }

    #[test]
    fn a_panicking_destructor_does_not_stop_the_rest_from_being_dropped_or_drop_any_twice() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let bombs = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let (mut tx, rx) = queue_from(8, usize::MAX - 1); // also across the wrap
        tx.push(Box::new(Bomb(bombs.clone())) as Box<dyn std::any::Any>).ok().unwrap();
        for _ in 0..3 {
            tx.push(Box::new(Counted(drops.clone())) as Box<dyn std::any::Any>).ok().unwrap();
        }
        drop(tx);
        let result = catch_unwind(AssertUnwindSafe(|| drop(rx)));
        assert!(result.is_err(), "the panic should reach the caller");
        assert_eq!(bombs.load(Ordering::SeqCst), 1, "the panicking value is dropped once");
        assert_eq!(drops.load(Ordering::SeqCst), 3, "the values after it are still dropped, once each");
    }

    /// Counts how many of its kind are dropped.
    #[derive(Debug)]
    struct Counted(Arc<AtomicUsize>);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn values_left_in_the_queue_are_dropped_exactly_once() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (mut tx, mut rx) = queue_from(8, usize::MAX - 1); // also across the wrap
        for _ in 0..5 {
            tx.push(Counted(drops.clone())).ok().unwrap();
        }
        drop(rx.pop()); // one taken out and dropped by us
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        drop(tx);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "the receiver still owns the queue");
        drop(rx);
        assert_eq!(drops.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn a_value_that_does_not_fit_is_not_dropped_by_the_queue() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (mut tx, rx) = queue(1);
        tx.push(Counted(drops.clone())).ok().unwrap();
        let back = tx.push(Counted(drops.clone())).expect_err("the queue is full");
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(back);
        drop(tx);
        drop(rx);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn two_threads_see_every_value_once_and_in_order() {
        const N: u64 = 300_000;
        let (mut tx, mut rx) = queue(64);
        let sender = thread::spawn(move || {
            for i in 0..N {
                let mut v = i;
                while let Err(back) = tx.push(v) {
                    v = back;
                    thread::yield_now();
                }
            }
        });
        let mut next = 0;
        while next < N {
            match rx.pop() {
                Some(v) => {
                    assert_eq!(v, next);
                    next += 1;
                }
                None => thread::yield_now(),
            }
        }
        sender.join().unwrap();
        assert_eq!(rx.pop(), None);
    }

    #[test]
    fn two_threads_can_pass_values_that_own_memory() {
        const N: usize = 20_000;
        let (mut tx, mut rx) = queue::<Vec<usize>>(16);
        let sender = thread::spawn(move || {
            for i in 0..N {
                let mut v = vec![i; 3];
                while let Err(back) = tx.push(v) {
                    v = back;
                    thread::yield_now();
                }
            }
        });
        let mut next = 0;
        while next < N {
            match rx.pop() {
                Some(v) => {
                    assert_eq!(v, vec![next; 3]);
                    next += 1;
                }
                None => thread::yield_now(),
            }
        }
        sender.join().unwrap();
    }
}
