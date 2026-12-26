//! Criterion benchmarks for the main indexing paths.
//!
//! Covers a cold index of an empty database, an incremental index with no file
//! changes, and an incremental index after one file changes. The generated
//! corpus is shared with `benches/search.rs`; see `benches/support/mod.rs`.

mod support;

use std::fs;
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use support::{bench_config, generate_corpus, index_once, open_database, open_indexed_database};

static CHANGE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn bench_indexing(c: &mut Criterion) {
    let corpus = generate_corpus();
    let config = bench_config();
    eprintln!(
        "benchmark corpus: {} files, {} functions (set {} / {} to scale)",
        corpus.file_count(),
        corpus.function_count(),
        support::FILES_ENV,
        support::FUNCTIONS_ENV
    );

    let mut group = c.benchmark_group("index");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(5));

    group.bench_function("cold", |b| {
        b.iter_batched(
            || {
                let dir = tempfile::tempdir().expect("create benchmark temp dir");
                let db = open_database(&dir);
                (dir, db)
            },
            |(_dir, mut db)| {
                let report = index_once(&mut db, &config, &corpus.root);
                assert_eq!(report.total_files_indexed() as usize, corpus.file_count());
                black_box(report);
            },
            BatchSize::PerIteration,
        );
    });

    group.bench_function("incremental_unchanged", |b| {
        b.iter_batched(
            || open_indexed_database(&corpus, &config),
            |(_dir, mut db)| {
                let report = index_once(&mut db, &config, &corpus.root);
                let repository = &report.repositories[0];
                assert_eq!(repository.mode, "incremental");
                assert_eq!(repository.files_indexed, 0);
                assert_eq!(repository.files_skipped as usize, corpus.file_count());
                black_box(report);
            },
            BatchSize::PerIteration,
        );
    });

    let first_rust_path = corpus.first_rust_path();
    let original_first_rust =
        fs::read_to_string(&first_rust_path).expect("read original benchmark Rust source file");

    group.bench_function("incremental_one_file_changed", |b| {
        b.iter_batched(
            || {
                fs::write(&first_rust_path, &original_first_rust)
                    .expect("restore original benchmark Rust source file");
                let (dir, db) = open_indexed_database(&corpus, &config);
                let change = CHANGE_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
                let mut content = original_first_rust.clone();
                content.push_str(&format!(
                    "\npub fn benchmark_changed_{change}() -> u64 {{\n    {change}\n}}\n"
                ));
                fs::write(&first_rust_path, content)
                    .expect("write changed benchmark Rust source file");
                (dir, db)
            },
            |(_dir, mut db)| {
                let report = index_once(&mut db, &config, &corpus.root);
                let repository = &report.repositories[0];
                assert_eq!(repository.mode, "incremental");
                assert_eq!(repository.files_indexed, 1);
                assert_eq!(repository.files_skipped as usize, corpus.file_count() - 1);
                assert_eq!(
                    repository.symbols_written,
                    corpus.functions_per_file as u64 + 1
                );
                black_box(report);
            },
            BatchSize::PerIteration,
        );
    });

    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().configure_from_args();
    targets = bench_indexing
}
criterion_main!(benches);
