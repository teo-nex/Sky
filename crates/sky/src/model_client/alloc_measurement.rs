// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

// Test-only allocation counter demonstrating the bytes-copied reduction of the
// direct request serializer. The counting allocator delegates everything to
// the system allocator and is transparent to other tests; per-thread
// const-initialized counters do not allocate on access, so the hook cannot
// recurse, and tests running on other threads never share the measurement.
use super::tests::{legacy_chat_body, synthetic_history, synthetic_tools};
use super::{calculate_request_body_size, serialize_chat_body_into};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOC_EVENTS: Cell<u64> = const { Cell::new(0) };
    static ALLOC_BYTE_TOTAL: Cell<u64> = const { Cell::new(0) };
    static ALLOC_TRACKING: Cell<bool> = const { Cell::new(false) };
}

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_TRACKING.with(|t| {
                if t.get() {
                    ALLOC_EVENTS.with(|c| c.set(c.get() + 1));
                    ALLOC_BYTE_TOTAL.with(|b| b.set(b.get() + layout.size() as u64));
                }
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAllocator = CountingAllocator;

fn measured_alloc<T>(f: impl FnOnce() -> T) -> (T, u64, u64) {
    // Warm up the thread-locals outside the measured region, then count
    // only allocations performed on this thread while producing the value.
    ALLOC_TRACKING.with(|_| {});
    ALLOC_EVENTS.with(|_| {});
    ALLOC_BYTE_TOTAL.with(|_| {});
    ALLOC_EVENTS.with(|c| c.set(0));
    ALLOC_BYTE_TOTAL.with(|b| b.set(0));
    ALLOC_TRACKING.with(|t| t.set(true));
    let value = f();
    ALLOC_TRACKING.with(|t| t.set(false));
    let events = ALLOC_EVENTS.with(|c| c.get());
    let bytes = ALLOC_BYTE_TOTAL.with(|b| b.get());
    (value, events, bytes)
}

#[test]
fn direct_body_allocation_reduction_fifty_turns() {
    let messages = synthetic_history(50);
    let tools = synthetic_tools();
    // Inputs stay alive outside the measured regions; only the assembly
    // and serialization work is counted.
    let (legacy_body, legacy_events, legacy_bytes) =
        measured_alloc(|| legacy_chat_body("bench-model", &messages, &tools, 4096, Some("low")));
    let (direct_body, direct_events, direct_bytes) = measured_alloc(|| {
        // The production path: exact-size precomputation, one exact
        // capacity allocation, streaming serialization by reference.
        let size = calculate_request_body_size("bench-model", &messages, &tools, 4096, Some("low"))
            .unwrap();
        let mut out = String::with_capacity(size);
        serialize_chat_body_into(
            &mut out,
            "bench-model",
            &messages,
            &tools,
            4096,
            Some("low"),
        );
        out
    });
    assert_eq!(legacy_body, direct_body, "wire bytes diverged");
    // Wall-clock evidence only, never asserted: allocation counts above
    // are the deterministic proof.
    let rounds = 200;
    let legacy_start = std::time::Instant::now();
    for _ in 0..rounds {
        std::hint::black_box(legacy_chat_body(
            "bench-model",
            &messages,
            &tools,
            4096,
            Some("low"),
        ));
    }
    let legacy_elapsed = legacy_start.elapsed();
    let direct_start = std::time::Instant::now();
    for _ in 0..rounds {
        let size = calculate_request_body_size("bench-model", &messages, &tools, 4096, Some("low"))
            .unwrap();
        let mut out = String::with_capacity(size);
        serialize_chat_body_into(
            &mut out,
            "bench-model",
            &messages,
            &tools,
            4096,
            Some("low"),
        );
        std::hint::black_box(out);
    }
    let direct_elapsed = direct_start.elapsed();
    eprintln!(
        "alloc-measure 50-turn history: legacy_events={legacy_events} legacy_bytes={legacy_bytes} direct_events={direct_events} direct_bytes={direct_bytes} body_len={} legacy_time={legacy_elapsed:?} direct_time={direct_elapsed:?} rounds={rounds}",
        direct_body.len()
    );
    // The legacy path deep-clones every message and tool node and
    // allocates a temporary per scalar and per object key: thousands of
    // events for a 50-turn history. The direct path is essentially the
    // one exact-capacity output buffer.
    assert!(
        direct_events <= 8,
        "direct path allocates too much: {direct_events}"
    );
    assert!(
        legacy_events >= 20 * direct_events,
        "expected at least 20x allocation event reduction, got {legacy_events} vs {direct_events}"
    );
    assert!(
        legacy_bytes >= 2 * direct_bytes,
        "expected at least 2x allocated-bytes reduction, got {legacy_bytes} vs {direct_bytes}"
    );
}
