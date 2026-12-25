//! Criterion benchmarks for the main keyword search paths.
//!
//! Covers a unique-symbol lookup, an unfiltered common-keyword search, and
//! common-keyword searches with language and limit filters. The corpus is
//! indexed once per benchmark run before timings start; see
//! `benches/support/mod.rs`.

mod support;

use std::hint::black_box;
use std::time::Duration;

use aether_core::{SearchFilters, search_symbols};
use criterion::{Criterion, criterion_group, criterion_main};
use support::{bench_config, generate_corpus, open_indexed_database};

const COMMON_QUERY: &str = "rate limiting";

fn bench_search(c: &mut Criterion) {
    let corpus = generate_corpus();
    let config = bench_config();
    eprintln!(
        "benchmark corpus: {} files, {} functions (set {} / {} to scale)",
        corpus.file_count(),
        corpus.function_count(),
        support::FILES_ENV,
        support::FUNCTIONS_ENV
    );
    let (_dir, db) = open_indexed_database(&corpus, &config);

    let mut group = c.benchmark_group("search");
    group.sample_size(30);
    group.measurement_time(Duration::from_secs(5));

    let unique = corpus.unique_rust_symbol.clone();
    group.bench_function("unique_symbol", |b| {
        b.iter(|| {
            let results = search_symbols(&db, &config, &unique, &SearchFilters::default())
                .expect("search unique symbol");
            assert_eq!(results.results.len(), 1);
            black_box(results);
        });
    });

    group.bench_function("common_keyword", |b| {
        b.iter(|| {
            let results = search_symbols(&db, &config, COMMON_QUERY, &SearchFilters::default())
                .expect("search common keyword");
            assert!(!results.results.is_empty());
            black_box(results);
        });
    });

    let rust_filters = SearchFilters {
        language: Some("rust".to_owned()),
        ..SearchFilters::default()
    };
    group.bench_function("common_keyword_rust_filter", |b| {
        b.iter(|| {
            let results = search_symbols(&db, &config, COMMON_QUERY, &rust_filters)
                .expect("search common keyword with Rust filter");
            assert!(!results.results.is_empty());
            black_box(results);
        });
    });

    let python_filters = SearchFilters {
        language: Some("python".to_owned()),
        limit: Some(50),
        ..SearchFilters::default()
    };
    group.bench_function("common_keyword_python_limit_50", |b| {
        b.iter(|| {
            let results = search_symbols(&db, &config, COMMON_QUERY, &python_filters)
                .expect("search common keyword with Python filter and limit");
            black_box(results);
        });
    });

    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().configure_from_args();
    targets = bench_search
}
criterion_main!(benches);
