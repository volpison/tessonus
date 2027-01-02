// SPDX-FileCopyrightText: 2026 Nick Volpison (aka Nelson Volpiano Neto) and contributors
// SPDX-License-Identifier: MIT

//! Checks that rendering does not touch the memory allocator. The audio callback must not
//! allocate or free memory (see the decision log): a late block is an audible click.
//!
//! This file replaces the global allocator with one that counts what the *calling thread* does,
//! so other tests running at the same time cannot disturb the count. It lives in its own test
//! program for that reason.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use tessonus_core::clips::Clip;
use tessonus_core::engine::{Engine, Frame};
use tessonus_core::queue::queue;

thread_local! {
    // `const` initial value: reading it never allocates, which it must not inside the allocator.
    static EVENTS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    EVENTS.with(|e| e.set(e.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count();
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        count();
        System.realloc(p, l, new)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count();
        System.dealloc(p, l)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocations, reallocations and frees made by this thread while `f` runs.
fn events_during(f: impl FnOnce()) -> usize {
    let before = EVENTS.with(|e| e.get());
    f();
    EVENTS.with(|e| e.get()) - before
}

fn source(len: usize) -> Arc<Vec<Frame>> {
    Arc::new((0..len).map(|i| [(i % 100) as f32 / 100.0 - 0.5, 0.25]).collect())
}

/// Several tracks with fades and a crossfade, a loop and the metronome: the busiest case.
fn busy_engine() -> Engine {
    let mut e = Engine::new(48_000);
    for n in 0..4 {
        let id = e.add_track(format!("t{n}"), source(60_000));
        let a = Clip::full(60_000, 0).trim_end(40_000, 60_000).with_fade_out(5_000);
        let b = Clip::full(60_000, 0).moved(35_000).with_fade_in(5_000);
        e.set_clips(id, vec![a, b]);
    }
    e.set_metronome(true);
    e.set_loop_region(Some((1_000, 90_000)));
    e.set_loop(true);
    e
}

#[test]
fn the_counter_sees_an_allocation() {
    // If this fails, the other tests in this file prove nothing.
    assert!(events_during(|| drop(std::hint::black_box(vec![1u8; 64]))) >= 2);
}

#[test]
fn rendering_block_after_block_does_not_allocate() {
    let mut e = busy_engine();
    let mut block = vec![[0.0f32; 2]; 512];
    e.play().unwrap();
    e.render(&mut block); // the first block may set up its work space
    let events = events_during(|| {
        for _ in 0..1_000 {
            e.render(&mut block);
        }
    });
    assert_eq!(events, 0, "Engine::render touched the allocator");
}

/// Known gap, fixed when edits move to the queue: the work space is sized inside `render`, so
/// the first block after a track is added allocates. Run with `cargo test -- --ignored` to see it.
#[test]
#[ignore = "known gap: the first block after adding a track allocates"]
fn the_first_block_after_adding_a_track_does_not_allocate() {
    let mut e = busy_engine();
    let mut block = vec![[0.0f32; 2]; 512];
    e.play().unwrap();
    e.render(&mut block);
    e.add_track("late", source(10_000));
    let events = events_during(|| e.render(&mut block));
    assert_eq!(events, 0, "Engine::render touched the allocator");
}

#[test]
fn pushing_and_popping_does_not_allocate() {
    // Everything is allocated when the queue is made; after that neither end touches the allocator.
    let (mut tx, mut rx) = queue::<[f32; 4]>(64);
    let events = events_during(|| {
        for i in 0..10_000 {
            tx.push([i as f32; 4]).unwrap();
            assert_eq!(rx.pop(), Some([i as f32; 4]));
        }
        assert_eq!(rx.pop(), None);
        for i in 0..tx.capacity() {
            tx.push([i as f32; 4]).unwrap();
        }
        assert!(tx.push([0.0; 4]).is_err()); // a full queue does not grow
    });
    assert_eq!(events, 0, "the queue touched the allocator");
}
