//! Growing the arena asks the provider for a block (a GPU allocation in
//! the Metal backend). That must not stop the rest of the arena.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, Block, Blocks, HeapBlocks, Range};
use ev_draw::instance::Instance;

const SLEEP: Duration = Duration::from_millis(50);

/// Creates its first block at once and every later one slowly.
struct Slow {
    heap: HeapBlocks,
    sleeping: AtomicBool,
    created: AtomicU32,
}

impl Blocks for Slow {
    fn new_block(&self, id: u16, capacity: u32) -> Box<dyn Block> {
        if id > 0 {
            self.sleeping.store(true, Ordering::SeqCst);
            std::thread::sleep(SLEEP);
            self.sleeping.store(false, Ordering::SeqCst);
        }
        self.created.fetch_add(1, Ordering::SeqCst);
        self.heap.new_block(id, capacity)
    }
}

fn instances(n: usize) -> Vec<Instance> {
    vec![Instance::default(); n]
}

#[test]
fn operations_do_not_wait_for_a_slow_provider() {
    let slow = Arc::new(Slow {
        heap: HeapBlocks::new(),
        sleeping: AtomicBool::new(false),
        created: AtomicU32::new(0),
    });
    let arena = Arena::new(slow.clone(), 1000);
    // block 0 holds 900 free instances; the grower asks for 950
    let first = arena.upload(&instances(100));
    let started = Arc::new(Barrier::new(2));
    let grower = {
        let (arena, started) = (arena.clone(), started.clone());
        std::thread::spawn(move || {
            started.wait();
            let at = Instant::now();
            let range = arena.upload(&instances(950));
            (range, at.elapsed())
        })
    };
    started.wait();
    while !slow.sleeping.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }

    // while the provider sleeps, other threads do everything but grow
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (arena, slow) = (arena.clone(), slow.clone());
            std::thread::spawn(move || {
                let (mut ops, mut worst) = (0u32, Duration::ZERO);
                let mut held: Vec<Range> = Vec::new();
                while slow.sleeping.load(Ordering::SeqCst) {
                    let at = Instant::now();
                    held.push(arena.upload(&instances(1)));
                    arena.release(held.swap_remove(0));
                    let frame = arena.begin_frame();
                    arena.collect(frame);
                    let _ = arena.stats();
                    worst = worst.max(at.elapsed());
                    ops += 1;
                }
                (ops, worst)
            })
        })
        .collect();
    for worker in workers {
        let (ops, worst) = worker.join().unwrap();
        assert!(ops > 100, "only {ops} rounds while the provider slept");
        assert!(
            worst < SLEEP / 2,
            "a round took {worst:?} while a block was being created"
        );
    }

    let (range, waited) = grower.join().unwrap();
    assert!(waited >= SLEEP, "the grower really waited: {waited:?}");
    assert_eq!(range.block, 1);
    assert_eq!(slow.created.load(Ordering::SeqCst), 2);
    assert_eq!(arena.stats().blocks, 2);
    arena.release(first);
}

#[test]
fn threads_that_all_need_a_block_open_one_block_at_a_time() {
    let slow = Arc::new(Slow {
        heap: HeapBlocks::new(),
        sleeping: AtomicBool::new(false),
        created: AtomicU32::new(0),
    });
    let arena = Arena::new(slow.clone(), 100);
    arena.upload(&instances(100));
    let ranges: Vec<Range> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| arena.upload(&instances(100))))
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let mut blocks: Vec<u16> = ranges.iter().map(|r| r.block).collect();
    blocks.sort_unstable();
    assert_eq!(blocks, vec![1, 2, 3, 4], "each took a block of its own");
    assert_eq!(slow.created.load(Ordering::SeqCst), 5);
}

#[test]
fn a_fully_free_block_is_reused_before_a_new_one_opens() {
    let slow = Arc::new(Slow {
        heap: HeapBlocks::new(),
        sleeping: AtomicBool::new(false),
        created: AtomicU32::new(0),
    });
    let arena = Arena::new(slow.clone(), 100);
    let a = arena.upload(&instances(100));
    let b = arena.upload(&instances(100));
    assert_eq!((a.block, b.block), (0, 1));
    arena.release(a);
    let frame = arena.begin_frame();
    arena.collect(frame);
    assert_eq!(arena.upload(&instances(100)).block, 0);
    assert_eq!(arena.stats().blocks, 2, "no third block");
}
