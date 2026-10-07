//! criterion 微基准（阶段 1 机制验证）。
//!
//! criterion 给的是**吞吐量与回归曲线**，`ime-bench run` 给的是**延迟分布**，
//! 两者互补：前者防「代码变慢」，后者防「尾部抖动」。
#![allow(missing_docs)] // criterion_group! 宏会生成一个无法写文档的公开函数。

use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion};
use ime_bench::fixture;
use ime_core::ImeEngine;

fn bench_process_key(c: &mut Criterion) {
    let mut group = c.benchmark_group("ime_engine_placeholder");
    for page in [1usize, 7, 9] {
        group.bench_with_input(BenchmarkId::new("process_key", page), &page, |b, &page| {
            let mut engine = fixture::PlaceholderEngine::new(page);
            b.iter(|| {
                let out = engine.process_key(black_box(fixture::sample_event(0)));
                black_box(&out);
            });
        });
    }
    group.finish();
}

fn bench_collector(c: &mut Criterion) {
    use ime_bench::collector::LatencyCollector;
    let mut collector = LatencyCollector::new(4096);
    c.bench_function("latency_collector_record", |b| {
        b.iter(|| collector.record(black_box(1234u64)))
    });
}

criterion_group!(benches, bench_process_key, bench_collector);
criterion_main!(benches);
