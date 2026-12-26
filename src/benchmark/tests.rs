
use std::{
    collections::HashSet,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

use super::*;
use crate::{config::Action, util::thread::ThreadPool};

const SAMPLE_COUNT: u32 = 3;

const SAMPLE_SIZE: u32 = 2;

const THREAD_COUNTS: &[usize] = &[1, 2, 3, 4, 5, 6, 9];

#[test]
#[ignore]
fn deferred_resource_probe() {
    use std::sync::atomic::AtomicU64;
    static DROP_RSS: AtomicU64 = AtomicU64::new(u64::MAX);
    struct DropResources;
    impl Drop for DropResources {
        fn drop(&mut self) {
            let bytes = black_box(vec![42u8; 32 * 1024 * 1024]);
            let snapshot = ProcessResourceSnapshot::capture();
            DROP_RSS.fetch_min(snapshot.memory.rss_bytes.unwrap(), SeqCst);
            std::mem::forget(bytes);
        }
    }
    struct SizedOutput(u8, DropResources);
    for threads in [1, 2] {
        for branch in 0..3 {
            DROP_RSS.store(u64::MAX, SeqCst);
            let options = BenchOptions {
                sample_count: Some(1), sample_size: Some(1),
                ..BenchOptions::default()
            };
            let shared = SharedContext { action: Action::Bench, thread_pool: ThreadPool::new() };
            let mut context = BenchContext::new(&shared, &options, NonZeroUsize::new(threads).unwrap()).unwrap();
            let bencher = Bencher::new(&mut context);
            match branch {
                0 => bencher.bench(|| DropResources),
                1 => bencher.bench(|| SizedOutput(black_box(1), DropResources)),
                2 => bencher.with_inputs(|| SizedOutput(black_box(1), DropResources))
                    .bench_refs(|value| black_box(value.0)),
                _ => unreachable!(),
            }
            let rss = context.samples.process_resources[0].memory.rss_bytes.unwrap();
            assert!(rss + 16 * 1024 * 1024 < DROP_RSS.load(SeqCst), "deferred cleanup included in resources: branch={branch} threads={threads}");
        }
    }
}

#[test]
fn resource_snapshot_precedes_deferred_cleanup_on_every_worker() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "benchmark::tests::deferred_resource_probe", "--ignored", "--nocapture"])
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[track_caller]
fn test_bencher(test: &mut dyn FnMut(Bencher)) {
    let bench_options = BenchOptions {
        sample_count: Some(SAMPLE_COUNT),
        sample_size: Some(SAMPLE_SIZE),
        ..BenchOptions::default()
    };

    for action in [Action::Bench, Action::Test] {
        let shared_context = SharedContext {
            action,
            thread_pool: ThreadPool::new(),
        };

        for &thread_count in THREAD_COUNTS {
            let mut bench_context = BenchContext::new(
                &shared_context,
                &bench_options,
                NonZeroUsize::new(thread_count).unwrap(),
            ).unwrap();

            test(Bencher::new(&mut bench_context));

            assert!(bench_context.did_run);

            let samples = &bench_context.samples;

            if action.is_test() {
                assert_eq!(samples.time_samples.capacity(), 0);
            }
        }
    }
}

fn make_string() -> String {
    ('a'..='z').collect()
}

mod run_count {
    use super::*;

    fn test(run_bench: fn(Bencher, &(dyn Fn() + Sync))) {
        test_with_drop_counter(&AtomicUsize::new(usize::MAX), run_bench);
    }

    fn test_with_drop_counter(
        drop_count: &AtomicUsize,
        run_bench: fn(Bencher, &(dyn Fn() + Sync)),
    ) {
        let test_drop_count = drop_count.load(SeqCst) != usize::MAX;

        let bench_count = AtomicUsize::new(0);
        let test_count = AtomicUsize::new(0);

        let mut thread_counts = HashSet::<u32>::new();
        test_bencher(&mut |bencher| {
            let context = &bencher.context;

            let thread_count = context.thread_count.get();
            thread_counts.insert(thread_count as u32);

            let is_test = context.shared_context.action.is_test();

            let shared_run_count = if is_test { &test_count } else { &bench_count };
            let start_run_count = shared_run_count.load(SeqCst);

            run_bench(bencher, &|| {
                shared_run_count.fetch_add(1, SeqCst);
            });

            let end_run_count = shared_run_count.load(SeqCst);
            let run_count = end_run_count - start_run_count;

            if is_test {
                assert_eq!(run_count, thread_count);
            } else {
                let expected_samples = match SAMPLE_COUNT as usize % thread_count {
                    0 => SAMPLE_COUNT,
                    rem => SAMPLE_COUNT + (thread_count - rem) as u32,
                };

                let expected_iters = (expected_samples * SAMPLE_SIZE) as usize;
                assert_eq!(run_count, expected_iters);
            }
        });

        let thread_count = thread_counts.into_iter().sum::<u32>();

        let bench_count = bench_count.into_inner() as u32;
        let test_count = test_count.into_inner() as u32;

        let total_count = bench_count + test_count;
        assert_ne!(total_count, 0);

        if test_drop_count {
            assert_eq!(drop_count.load(SeqCst), total_count as usize);
        }

        assert_eq!(test_count, thread_count);
    }

    #[test]
    fn bench() {
        struct DroppedZst;

        static ZST_DROP_COUNT: AtomicUsize = AtomicUsize::new(0);

        impl Drop for DroppedZst {
            fn drop(&mut self) {
                ZST_DROP_COUNT.fetch_add(1, SeqCst);
            }
        }

        test(|b, f| b.bench(f));

        test(|b, f| {
            b.bench(|| -> i32 {
                f();
                100i32
            })
        });

        test(|b, f| {
            b.bench(|| -> String {
                f();
                make_string()
            })
        });

        test_with_drop_counter(&ZST_DROP_COUNT, |b, f| {
            b.bench(|| -> DroppedZst {
                f();
                DroppedZst
            })
        });
    }

    #[test]
    fn bench_values() {
        struct DroppedZst;

        static ZST_DROP_COUNT: AtomicUsize = AtomicUsize::new(0);

        impl Drop for DroppedZst {
            fn drop(&mut self) {
                ZST_DROP_COUNT.fetch_add(1, SeqCst);
            }
        }

        let test_zst_drop = |run_bench| {
            ZST_DROP_COUNT.store(0, SeqCst);
            test_with_drop_counter(&ZST_DROP_COUNT, run_bench);
        };

        test(|b, f| b.with_inputs(|| ()).bench_values(|_: ()| -> () { f() }));

        test(|b, f| {
            b.with_inputs(|| ()).bench_values(|_: ()| -> i32 {
                f();
                100i32
            })
        });

        test(|b, f| {
            b.with_inputs(|| ()).bench_values(|_: ()| -> String {
                f();
                make_string()
            })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| ()).bench_values(|_: ()| -> DroppedZst {
                f();
                DroppedZst
            })
        });

        test(|b, f| {
            b.with_inputs(|| 100i32)
                .bench_values(|_: i32| -> () { f() })
        });

        test(|b, f| {
            b.with_inputs(|| 100i32).bench_values(|value: i32| -> i32 {
                f();
                value
            })
        });

        test(|b, f| {
            b.with_inputs(|| 100i32).bench_values(|_: i32| -> String {
                f();
                make_string()
            })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| 100i32)
                .bench_values(|_: i32| -> DroppedZst {
                    f();
                    DroppedZst
                })
        });

        test(|b, f| {
            b.with_inputs(make_string)
                .bench_values(|_: String| -> () { f() })
        });

        test(|b, f| {
            b.with_inputs(make_string).bench_values(|_: String| -> i32 {
                f();
                100i32
            })
        });

        test(|b, f| {
            b.with_inputs(make_string)
                .bench_values(|value: String| -> String {
                    f();
                    value
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(make_string)
                .bench_values(|_: String| -> DroppedZst {
                    f();
                    DroppedZst
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_values(|_: DroppedZst| -> () { f() })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_values(|_: DroppedZst| -> i32 {
                    f();
                    100i32
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_values(|_: DroppedZst| -> String {
                    f();
                    make_string()
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_values(|value: DroppedZst| -> DroppedZst {
                    f();
                    value
                })
        });
    }

    #[test]
    fn bench_refs() {
        struct DroppedZst;

        static ZST_DROP_COUNT: AtomicUsize = AtomicUsize::new(0);

        impl Drop for DroppedZst {
            fn drop(&mut self) {
                ZST_DROP_COUNT.fetch_add(1, SeqCst);
            }
        }

        let test_zst_drop = |run_bench| {
            ZST_DROP_COUNT.store(0, SeqCst);
            test_with_drop_counter(&ZST_DROP_COUNT, run_bench);
        };

        test(|b, f| b.with_inputs(|| ()).bench_refs(|_: &mut ()| -> () { f() }));

        test(|b, f| {
            b.with_inputs(|| ()).bench_refs(|_: &mut ()| -> i32 {
                f();
                100i32
            })
        });

        test(|b, f| {
            b.with_inputs(|| ()).bench_refs(|_: &mut ()| -> String {
                f();
                make_string()
            })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| ()).bench_refs(|_: &mut ()| -> DroppedZst {
                f();
                DroppedZst
            })
        });

        test(|b, f| {
            b.with_inputs(|| 100i32)
                .bench_refs(|_: &mut i32| -> () { f() })
        });

        test(|b, f| {
            b.with_inputs(|| 100i32)
                .bench_refs(|value: &mut i32| -> i32 {
                    f();
                    *value
                })
        });

        test(|b, f| {
            b.with_inputs(|| 100i32)
                .bench_refs(|_: &mut i32| -> String {
                    f();
                    make_string()
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| 100i32)
                .bench_refs(|_: &mut i32| -> DroppedZst {
                    f();
                    DroppedZst
                })
        });

        test(|b, f| {
            b.with_inputs(make_string)
                .bench_refs(|_: &mut String| -> () { f() })
        });

        test(|b, f| {
            b.with_inputs(make_string)
                .bench_refs(|_: &mut String| -> i32 {
                    f();
                    100i32
                })
        });

        test(|b, f| {
            b.with_inputs(make_string)
                .bench_refs(|value: &mut String| -> String {
                    f();
                    value.clone()
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(make_string)
                .bench_refs(|_: &mut String| -> DroppedZst {
                    f();
                    DroppedZst
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_refs(|_: &mut DroppedZst| -> () { f() })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_refs(|_: &mut DroppedZst| -> i32 {
                    f();
                    100i32
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| DroppedZst)
                .bench_refs(|_: &mut DroppedZst| -> String {
                    f();
                    make_string()
                })
        });

        test_zst_drop(|b, f| {
            b.with_inputs(|| {
                ZST_DROP_COUNT.fetch_sub(1, SeqCst);

                DroppedZst
            })
            .bench_refs(|_: &mut DroppedZst| -> DroppedZst {
                f();
                DroppedZst
            })
        });
    }
}

#[test]
fn setup_cost_bounds_tuned_sample_size() {
    _ = crate::time::bench_overheads();
    _ = crate::time::timer_precision();

    let bench_options = BenchOptions {
        sample_count: Some(1),
        ..BenchOptions::default()
    };
    let shared_context = SharedContext {
        action: Action::Bench,
        thread_pool: ThreadPool::new(),
    };
    let mut bench_context = BenchContext::new(
        &shared_context,
        &bench_options,
        NonZeroUsize::new(1).unwrap(),
    ).unwrap();

    Bencher::new(&mut bench_context)
        .with_inputs(|| vec![0u8; 4 * 1024 * 1024])
        .bench_refs(|buffer: &mut Vec<u8>| buffer.len());

    assert!(
        bench_context.samples.sample_size <= 8,
        "retained {} generated inputs; setup and drop cost should bound tuning",
        bench_context.samples.sample_size,
    );
}

#[test]
fn worker_panic_releases_peers() {
    use std::{sync::mpsc, time::Duration};

    let (result_tx, result_rx) = mpsc::channel();

    std::thread::Builder::new()
        .name("rustybench-panic-test".into())
        .spawn(move || {
            let bench_options = BenchOptions {
                sample_count: Some(SAMPLE_COUNT),
                sample_size: Some(SAMPLE_SIZE),
                ..BenchOptions::default()
            };

            let shared_context = SharedContext {
                action: Action::Bench,
                thread_pool: ThreadPool::new(),
            };

            let mut bench_context = BenchContext::new(
                &shared_context,
                &bench_options,
                NonZeroUsize::new(2).unwrap(),
            ).unwrap();

            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Bencher::new(&mut bench_context).bench(|| {
                    if std::thread::current().name() == Some("rustybench-1") {
                        panic!("intentional benchmark panic");
                    }
                });
            }))
            .is_err();

            _ = result_tx.send(panicked);
        })
        .unwrap();

    match result_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(panicked) => assert!(panicked, "benchmark ended without reporting the worker panic"),
        Err(_) => panic!("benchmark workers stayed blocked; the sample barrier did not cancel"),
    }
}

#[test]
fn alloc_median_follows_allocation_order_not_time_order() {
    let bench_options = BenchOptions::default();
    let shared_context = SharedContext {
        action: Action::Bench,
        thread_pool: ThreadPool::new(),
    };
    let mut bench_context = BenchContext::new(
        &shared_context,
        &bench_options,
        NonZeroUsize::new(1).unwrap(),
    ).unwrap();

    bench_context.samples.sample_size = 2;

    let synthetic: [(u128, u64, u64); 3] = [
        (600, 10, 10),
        (200, 1000, 1000),
        (400, 5, 5),
    ];

    for (index, &(duration_picos, max_count, max_size)) in synthetic.iter().enumerate() {
        bench_context.samples.time_samples.push(TimeSample {
            duration: FineDuration {
                picos: duration_picos,
            },
        });
        bench_context.samples.alloc_info_by_sample.insert(
            index as u32,
            ThreadAllocInfo {
                tallies: AllocOpMap {
                    values: AllocOp::ALL.map(|op| {
                        if op == AllocOp::Alloc {
                            AllocTally {
                                count: max_count,
                                size: max_size,
                            }
                        } else {
                            AllocTally::default()
                        }
                    }),
                },
                max_count: max_count as i64,
                max_size: max_size as i64,
                ..Default::default()
            },
        );
    }

    let stats = bench_context.compute_stats().unwrap();
    let record = crate::report::BenchmarkRecord::from_stats("synthetic", &stats);

    assert_eq!(stats.time.fastest.picos, 100);
    assert_eq!(stats.time.median.picos, 200);
    assert_eq!(stats.time.slowest.picos, 300);
    assert_eq!(record.alloc_count, 5);
    assert_eq!(record.alloc_bytes, 5);
    assert_eq!(record.max_alloc_count, 10);
    assert_eq!(record.max_alloc_bytes, 10);

    // The slowest sample allocated 10 objects/bytes over two iterations.
    let slowest_alloc = stats.alloc_tallies.get(AllocOp::Alloc);
    assert_eq!(slowest_alloc.count.slowest, 5.0);
    assert_eq!(slowest_alloc.size.slowest, 5.0);

    bench_context.samples.time_samples.push(TimeSample { duration: FineDuration { picos: 800 } });
    let stats = bench_context.compute_stats().unwrap();
    assert_eq!(stats.time.median.picos, 250);
}

#[test]
fn sample_stats_keep_time_order_counters_and_allocation_order_distinct() {
    let options = BenchOptions::default();
    let shared = SharedContext {
        action: Action::Bench,
        thread_pool: ThreadPool::new(),
    };
    let mut context = BenchContext::new(
        &shared,
        &options,
        NonZeroUsize::new(1).unwrap(),
    ).unwrap();
    assert!(matches!(
        context.compute_stats(),
        Err("benchmark collected no samples; increase the maximum time")
    ));

    context.samples.sample_size = 2;
    context.counters.set_counter(AnyCounter::bytes(12));
    context.counters.set_input_counter(|value: &u64| ItemsCount::new(*value));
    // Chronological order deliberately differs from timing and allocation order.
    let rows = [
        (600, Some((10, 50, 4, 40, 2, 20)), 90),
        (200, Some((1000, 10000, 8, 80, 6, 60)), 10),
        (400, Some((5, 150, 2, 200, 4, 8)), 30),
        (1000, None, 50),
    ];
    for (index, (duration, alloc, items)) in rows.into_iter().enumerate() {
        context.samples.time_samples.push(TimeSample {
            duration: FineDuration { picos: duration },
        });
        context.counters.push_counter(AnyCounter::items(items));
        if let Some((peak_count, peak_size, count, size, freed_count, freed_size)) = alloc {
            context.samples.alloc_info_by_sample.insert(
                index as u32,
                ThreadAllocInfo {
                    tallies: AllocOpMap {
                        values: AllocOp::ALL.map(|op| match op {
                            AllocOp::Alloc => AllocTally { count, size },
                            AllocOp::Dealloc => AllocTally { count: freed_count, size: freed_size },
                            _ => AllocTally::default(),
                        }),
                    },
                    max_count: peak_count,
                    max_size: peak_size,
                    ..Default::default()
                },
            );
        }
    }

    let stats = context.compute_stats().unwrap();
    assert_eq!((stats.sample_count, stats.iter_count), (4, 8));
    assert_eq!(
        (stats.time.fastest.picos, stats.time.slowest.picos, stats.time.median.picos, stats.time.mean.picos),
        (100, 500, 250, 275),
    );

    let values = |set: &StatsSet<f64>| (set.fastest, set.slowest, set.median, set.mean);
    assert_eq!(values(&stats.max_alloc.count), (1000.0, 0.0, 7.5, 253.75));
    assert_eq!(values(&stats.max_alloc.size), (10000.0, 0.0, 100.0, 2550.0));
    let alloc = stats.alloc_tallies.get(AllocOp::Alloc);
    assert_eq!(values(&alloc.count), (4.0, 0.0, 1.5, 1.75));
    assert_eq!(values(&alloc.size), (40.0, 0.0, 30.0, 40.0));
    let freed = stats.alloc_tallies.get(AllocOp::Dealloc);
    assert_eq!(values(&freed.count), (3.0, 0.0, 1.5, 1.5));
    assert_eq!(values(&freed.size), (30.0, 0.0, 7.0, 11.0));
    for op in [AllocOp::Grow, AllocOp::Shrink] {
        let tally = stats.alloc_tallies.get(op);
        assert_eq!(values(&tally.count), (0.0, 0.0, 0.0, 0.0));
        assert_eq!(values(&tally.size), (0.0, 0.0, 0.0, 0.0));
    }

    let counter = |kind| {
        let counts = stats.get_counts(kind).unwrap();
        (counts.fastest, counts.slowest, counts.median, counts.mean)
    };
    assert_eq!(counter(KnownCounterKind::Bytes), (12, 12, 12, 12));
    assert_eq!(counter(KnownCounterKind::Items), (10, 50, 60, 45));
    assert!(stats.get_counts(KnownCounterKind::Chars).is_none());
    assert!(stats.get_counts(KnownCounterKind::Cycles).is_none());
}

#[test]
fn max_alloc_bytes_stays_the_sample_peak() {
    const ALLOC_BYTES: usize = 1 << 20;
    const PEAK_SAMPLE_SIZE: u32 = 100;
    const PEAK_SAMPLE_COUNT: u32 = 3;

    let bench_options = BenchOptions {
        sample_count: Some(PEAK_SAMPLE_COUNT),
        sample_size: Some(PEAK_SAMPLE_SIZE),
        ..BenchOptions::default()
    };
    let shared_context = SharedContext {
        action: Action::Bench,
        thread_pool: ThreadPool::new(),
    };
    let mut bench_context = BenchContext::new(
        &shared_context,
        &bench_options,
        NonZeroUsize::new(1).unwrap(),
    ).unwrap();

    Bencher::new(&mut bench_context).bench(|| {
        let buffer = Vec::<u8>::with_capacity(ALLOC_BYTES);
        black_box_drop(buffer);
    });

    let stats = bench_context.compute_stats().unwrap();
    let record = crate::report::BenchmarkRecord::from_stats("peak", &stats);
    let alloc_bytes = ALLOC_BYTES as u64;
    let divided = alloc_bytes / u64::from(PEAK_SAMPLE_SIZE);

    assert!(
        record.alloc_bytes >= alloc_bytes / 2 && record.alloc_bytes <= alloc_bytes * 2,
        "alloc_bytes {} left the per-iteration median of {alloc_bytes}",
        record.alloc_bytes,
    );
    assert!(
        record.max_alloc_bytes >= alloc_bytes / 2 && record.max_alloc_bytes <= alloc_bytes * 2,
        "max_alloc_bytes {} is not on the order of the {alloc_bytes} byte allocation",
        record.max_alloc_bytes,
    );
    assert!(
        record.max_alloc_bytes > divided * 8,
        "max_alloc_bytes {} matches {alloc_bytes} divided by sample_size {PEAK_SAMPLE_SIZE}",
        record.max_alloc_bytes,
    );
}

mod no_input {
    use super::*;

    #[test]
    fn string_output() {
        test_bencher(&mut |b| b.bench(make_string));
    }

    #[test]
    fn no_output() {
        test_bencher(&mut |b| b.bench(|| black_box_drop(make_string())));
    }
}

mod string_input {
    use super::*;

    #[test]
    fn string_output() {
        test_bencher(&mut |b| {
            b.with_inputs(make_string)
                .bench_values(|s| s.to_ascii_uppercase())
        });
    }

    #[test]
    fn no_output() {
        test_bencher(&mut |b| {
            b.with_inputs(make_string)
                .bench_refs(|s| s.make_ascii_uppercase())
        });
    }
}

mod zst_input {
    use super::*;

    #[test]
    fn zst_output() {
        struct DroppedZst;

        static ZST_COUNT: AtomicUsize = AtomicUsize::new(0);

        impl Drop for DroppedZst {
            fn drop(&mut self) {
                ZST_COUNT.fetch_sub(1, SeqCst);
            }
        }

        test_bencher(&mut |b| {
            b.with_inputs(|| {
                ZST_COUNT.fetch_add(1, SeqCst);
                DroppedZst
            })
            .bench_values(black_box);
        });

        assert_eq!(ZST_COUNT.load(SeqCst), 0);
    }

    #[test]
    fn no_output() {
        struct DroppedZst;

        static ZST_COUNT: AtomicUsize = AtomicUsize::new(0);

        impl Drop for DroppedZst {
            fn drop(&mut self) {
                ZST_COUNT.fetch_sub(1, SeqCst);
            }
        }

        test_bencher(&mut |b| {
            b.with_inputs(|| {
                ZST_COUNT.fetch_add(1, SeqCst);
                DroppedZst
            })
            .bench_values(drop);
        });

        assert_eq!(ZST_COUNT.load(SeqCst), 0);
    }
}

#[test]
fn zero_sampling_budgets_are_rejected_before_execution() {
    for options in [
        BenchOptions { sample_count: Some(0), ..BenchOptions::default() },
        BenchOptions { sample_size: Some(0), ..BenchOptions::default() },
        BenchOptions { max_time: Some(std::time::Duration::ZERO), ..BenchOptions::default() },
    ] {
        let shared = SharedContext { action: Action::Bench, thread_pool: ThreadPool::new() };
        assert!(BenchContext::new(&shared, &options, NonZeroUsize::MIN).is_err());
    }
}

#[test]
fn empty_samples_return_an_explicit_error() {
    let shared = SharedContext { action: Action::Bench, thread_pool: ThreadPool::new() };
    let options = BenchOptions::default();
    let context = BenchContext::new(&shared, &options, NonZeroUsize::MIN).unwrap();
    assert!(context.compute_stats().is_err());
}
