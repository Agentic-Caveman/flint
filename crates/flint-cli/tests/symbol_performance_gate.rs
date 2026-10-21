//! F06 warm-project latency gate (specification Section 24.1).
//!
//! Six p95 targets on a warm indexed representative project, excluding first
//! install. Activation/indexing time is reported separately and is never folded
//! into tool latency.
//!
//! Only two targets are defined as *cached* (document overview and exact symbol
//! lookup); those repeat one identical request. The other four are measured
//! with a distinct symbol per iteration so every sample is a real tool-cache
//! miss and therefore real server work. Measuring a repeated request there
//! would report cache latency and understate the operation.
//!
//! Enforcement is opt-in, matching the specification: a shared runner collects
//! measurements, a controlled release runner enforces them. Set
//! `FLINT_ENFORCE_SYMBOL_PERF=1` to fail on a missed target. Operational errors
//! always fail regardless of that flag.
//!
//! Run:
//!   FLINT_RUN_SYMBOL_PERF=1 FLINT_TEST_SYMBOL_STATE=<state> \
//!     cargo test -p flint-cli --all-features --test symbol_performance_gate \
//!     -- --ignored --nocapture --test-threads=1
//!
//! `FLINT_PERF_LANGUAGE` selects `rust` (default), `go`, `typescript`,
//! `python`, or `all`.
use flint_cli::open_symbols_context_with_policy;
use flint_runtime::production_host::{HostPolicyConfig, PolicyProfile};
use flint_symbols::{
    FindReferencesQuery, FindReferencesRequest, FindSymbolQuery, FindSymbolRequest, LanguageKey,
    MatchMode, OverviewQuery, OverviewRequest, RenameSymbolRequest, SymbolCancellation,
    SymbolTarget,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Distinct files used for the uncached-overview measurement.
const MODULES: usize = 20;
/// Call sites of the target symbol, so references has real work to do.
const CALLERS: usize = 20;
/// Extra declarations so the project is not trivially small.
const FILLERS: usize = 80;
/// Iterations for the two cached targets.
const CACHED_ITERATIONS: usize = 30;
/// Iterations for the four uncached targets; each uses a distinct symbol.
const SLOW_ITERATIONS: usize = 10;

/// One addressable symbol in the generated project.
#[derive(Clone)]
struct PerfSymbol {
    file: String,
    line: u32,
    column: u32,
    name: String,
}

struct Plan {
    language: LanguageKey,
    label: &'static str,
    files: Vec<(String, String)>,
    /// Distinct symbols; index 0 is the primary target.
    symbols: Vec<PerfSymbol>,
    module_files: Vec<String>,
}

fn plan_for(language: &str) -> Plan {
    match language {
        "go" => go_plan(),
        "typescript" => typescript_plan(),
        "python" => python_plan(),
        _ => rust_plan(),
    }
}

fn rust_plan() -> Plan {
    let mut lib = String::new();
    lib.push_str("pub fn perf_target(x: i32) -> i32 { x + 1 }\n");
    for index in 0..CALLERS {
        lib.push_str(&format!(
            "pub fn caller_{index}() -> i32 {{ perf_target({index}) }}\n"
        ));
    }
    for index in 0..FILLERS {
        lib.push_str(&format!("pub fn filler_{index}() -> i32 {{ {index} }}\n"));
    }
    // Declared after the target so line 1 keeps the measured address, and so
    // each module file belongs to the crate graph instead of being opened as a
    // detached document.
    for index in 0..MODULES {
        lib.push_str(&format!("mod mod_{index};\n"));
    }

    let mut files = vec![
        (
            "Cargo.toml".to_string(),
            "[package]\nname = \"perf_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\npath = \"lib.rs\"\n\n[workspace]\n".to_string(),
        ),
        ("lib.rs".to_string(), lib),
    ];
    let mut module_files = Vec::new();
    for index in 0..MODULES {
        let name = format!("mod_{index}.rs");
        let mut body = String::new();
        for inner in 0..5 {
            body.push_str(&format!(
                "pub fn module_{index}_fn_{inner}() -> i32 {{ {inner} }}\n"
            ));
        }
        files.push((name.clone(), body));
        module_files.push(name);
    }

    let mut symbols = vec![PerfSymbol {
        file: "lib.rs".to_string(),
        line: 1,
        column: 8,
        name: "perf_target".to_string(),
    }];
    for index in 0..CALLERS {
        symbols.push(PerfSymbol {
            file: "lib.rs".to_string(),
            line: 2 + index as u32,
            column: 8,
            name: format!("caller_{index}"),
        });
    }
    for index in 0..FILLERS {
        symbols.push(PerfSymbol {
            file: "lib.rs".to_string(),
            line: 2 + CALLERS as u32 + index as u32,
            column: 8,
            name: format!("filler_{index}"),
        });
    }

    Plan {
        language: LanguageKey::Rust,
        label: "rust",
        files,
        symbols,
        module_files,
    }
}

fn go_plan() -> Plan {
    let mut main = String::from("package perf\n\n");
    main.push_str("func PerfTarget(x int) int { return x + 1 }\n\n");
    for index in 0..CALLERS {
        main.push_str(&format!(
            "func Caller{index}() int {{ return PerfTarget({index}) }}\n\n"
        ));
    }
    for index in 0..FILLERS {
        main.push_str(&format!(
            "func Filler{index}() int {{ return {index} }}\n\n"
        ));
    }

    let mut files = vec![
        (
            "go.mod".to_string(),
            "module example.com/perf\n\ngo 1.26.0\n".to_string(),
        ),
        ("main.go".to_string(), main),
    ];
    let mut module_files = Vec::new();
    for index in 0..MODULES {
        let name = format!("mod_{index}.go");
        let mut body = String::from("package perf\n\n");
        for inner in 0..5 {
            body.push_str(&format!(
                "func Module{index}Fn{inner}() int {{ return {inner} }}\n\n"
            ));
        }
        files.push((name.clone(), body));
        module_files.push(name);
    }

    let mut symbols = vec![PerfSymbol {
        file: "main.go".to_string(),
        line: 3,
        column: 6,
        name: "PerfTarget".to_string(),
    }];
    for index in 0..CALLERS {
        symbols.push(PerfSymbol {
            file: "main.go".to_string(),
            line: 5 + 2 * index as u32,
            column: 6,
            name: format!("Caller{index}"),
        });
    }
    for index in 0..FILLERS {
        symbols.push(PerfSymbol {
            file: "main.go".to_string(),
            line: 5 + 2 * CALLERS as u32 + 2 * index as u32,
            column: 6,
            name: format!("Filler{index}"),
        });
    }

    Plan {
        language: LanguageKey::Go,
        label: "go",
        files,
        symbols,
        module_files,
    }
}

fn typescript_plan() -> Plan {
    let mut main = String::new();
    main.push_str("export function perfTarget(x: number): number { return x + 1; }\n");
    for index in 0..CALLERS {
        main.push_str(&format!(
            "export function caller{index}(): number {{ return perfTarget({index}); }}\n"
        ));
    }
    for index in 0..FILLERS {
        main.push_str(&format!(
            "export function filler{index}(): number {{ return {index}; }}\n"
        ));
    }

    let mut files = vec![
        (
            "package.json".to_string(),
            "{\"name\":\"perf-fixture\",\"private\":true}\n".to_string(),
        ),
        (
            "tsconfig.json".to_string(),
            "{\"compilerOptions\":{\"target\":\"ES2020\",\"strict\":true},\"include\":[\"*.ts\"]}\n"
                .to_string(),
        ),
        ("main.ts".to_string(), main),
    ];
    let mut module_files = Vec::new();
    for index in 0..MODULES {
        let name = format!("mod_{index}.ts");
        let mut body = String::new();
        for inner in 0..5 {
            body.push_str(&format!(
                "export function module{index}Fn{inner}(): number {{ return {inner}; }}\n"
            ));
        }
        files.push((name.clone(), body));
        module_files.push(name);
    }

    let mut symbols = vec![PerfSymbol {
        file: "main.ts".to_string(),
        line: 1,
        column: 17,
        name: "perfTarget".to_string(),
    }];
    for index in 0..CALLERS {
        symbols.push(PerfSymbol {
            file: "main.ts".to_string(),
            line: 2 + index as u32,
            column: 17,
            name: format!("caller{index}"),
        });
    }
    for index in 0..FILLERS {
        symbols.push(PerfSymbol {
            file: "main.ts".to_string(),
            line: 2 + CALLERS as u32 + index as u32,
            column: 17,
            name: format!("filler{index}"),
        });
    }

    Plan {
        language: LanguageKey::TypeScript,
        label: "typescript",
        files,
        symbols,
        module_files,
    }
}

fn python_plan() -> Plan {
    let mut main = String::new();
    main.push_str("def perf_target(x: int) -> int:\n    return x + 1\n\n");
    for index in 0..CALLERS {
        main.push_str(&format!(
            "def caller_{index}() -> int:\n    return perf_target({index})\n\n"
        ));
    }
    for index in 0..FILLERS {
        main.push_str(&format!(
            "def filler_{index}() -> int:\n    return {index}\n\n"
        ));
    }

    let mut files = vec![
        (
            "pyproject.toml".to_string(),
            "[project]\nname = \"perf-fixture\"\nversion = \"0.1.0\"\n".to_string(),
        ),
        ("main.py".to_string(), main),
    ];
    let mut module_files = Vec::new();
    for index in 0..MODULES {
        let name = format!("mod_{index}.py");
        let mut body = String::new();
        for inner in 0..5 {
            body.push_str(&format!(
                "def module_{index}_fn_{inner}() -> int:\n    return {inner}\n\n"
            ));
        }
        files.push((name.clone(), body));
        module_files.push(name);
    }

    let mut symbols = vec![PerfSymbol {
        file: "main.py".to_string(),
        line: 1,
        column: 5,
        name: "perf_target".to_string(),
    }];
    for index in 0..CALLERS {
        symbols.push(PerfSymbol {
            file: "main.py".to_string(),
            line: 4 + 3 * index as u32,
            column: 5,
            name: format!("caller_{index}"),
        });
    }
    for index in 0..FILLERS {
        symbols.push(PerfSymbol {
            file: "main.py".to_string(),
            line: 4 + 3 * CALLERS as u32 + 3 * index as u32,
            column: 5,
            name: format!("filler_{index}"),
        });
    }

    Plan {
        language: LanguageKey::Python,
        label: "python",
        files,
        symbols,
        module_files,
    }
}

/// Nearest-rank p95.
fn p95(samples: &mut [Duration]) -> Duration {
    samples.sort();
    let count = samples.len();
    let rank = ((count as f64) * 0.95).ceil() as usize;
    samples[rank.saturating_sub(1).min(count - 1)]
}

fn millis(value: Duration) -> f64 {
    value.as_secs_f64() * 1000.0
}

struct Measurement {
    name: &'static str,
    target: Duration,
    observed: Duration,
    samples: usize,
}

impl Measurement {
    fn passed(&self) -> bool {
        self.observed <= self.target
    }
}

#[tokio::test]
#[ignore = "requires FLINT_RUN_SYMBOL_PERF=1 and a prepared component state"]
async fn six_warm_project_latency_targets_hold() {
    assert_eq!(
        std::env::var("FLINT_RUN_SYMBOL_PERF").as_deref(),
        Ok("1"),
        "set FLINT_RUN_SYMBOL_PERF=1 to run the warm-project latency gate"
    );
    let enforce = std::env::var("FLINT_ENFORCE_SYMBOL_PERF").as_deref() == Ok("1");

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let state = std::env::var_os("FLINT_TEST_SYMBOL_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("target/f05-state"));
    assert!(
        state.is_dir(),
        "prepared component state missing at {}; run the F05 conformance fixture first",
        state.display()
    );

    let selection = std::env::var("FLINT_PERF_LANGUAGE").unwrap_or_else(|_| "rust".to_string());
    let languages: Vec<String> = if selection == "all" {
        ["rust", "go", "typescript", "python"]
            .iter()
            .map(|value| value.to_string())
            .collect()
    } else {
        vec![selection]
    };

    let mut failures: Vec<String> = Vec::new();

    for language in &languages {
        let plan = plan_for(language);
        assert!(
            plan.symbols.len() > SLOW_ITERATIONS,
            "{} fixture needs more than {SLOW_ITERATIONS} distinct symbols",
            plan.label
        );
        let project = repo.join(format!("target/perf-project-{}", plan.label));
        if project.exists() {
            std::fs::remove_dir_all(&project).unwrap();
        }
        std::fs::create_dir_all(&project).unwrap();
        for (path, bytes) in &plan.files {
            std::fs::write(project.join(path), bytes).unwrap();
        }

        let policy =
            HostPolicyConfig::load(PolicyProfile::TrustedWorkspace, None, &project, &state)
                .expect("host policy config");
        let context =
            open_symbols_context_with_policy(&project, state.clone(), false, None, policy)
                .await
                .expect("open symbols context");

        // Activation is indexing: reported separately, never inside tool latency.
        let activation_started = Instant::now();
        let status = context
            .symbols
            .activate(vec![plan.language])
            .await
            .expect("activate");
        let activation = activation_started.elapsed();
        for entry in &status.languages {
            assert!(
                entry.error.is_none(),
                "activation failed for {:?}: {:?}",
                entry.language,
                entry.error
            );
        }
        eprintln!(
            "[{}] activation/indexing: {:.1} ms (reported separately)",
            plan.label,
            millis(activation)
        );

        let primary = plan.symbols[0].clone();

        let overview_request = |path: &str| OverviewRequest {
            queries: vec![OverviewQuery {
                path: PathBuf::from(path),
                depth: 1,
                kinds: None,
                limit: 100,
                cursor: None,
            }],
        };

        // Warm the document so the first measurement is not a cold open.
        context
            .symbols
            .overview(overview_request(&primary.file), SymbolCancellation::new())
            .await
            .expect("warm overview");

        let mut measurements: Vec<Measurement> = Vec::new();

        // 1. cached document overview — p95 under 50 ms. Same request repeated.
        let mut samples = Vec::with_capacity(CACHED_ITERATIONS);
        for _ in 0..CACHED_ITERATIONS {
            let started = Instant::now();
            context
                .symbols
                .overview(overview_request(&primary.file), SymbolCancellation::new())
                .await
                .expect("cached overview");
            samples.push(started.elapsed());
        }
        measurements.push(Measurement {
            name: "cached document overview",
            target: Duration::from_millis(50),
            observed: p95(&mut samples),
            samples: CACHED_ITERATIONS,
        });

        // 2. cached exact symbol lookup — p95 under 50 ms. Same request repeated.
        let exact_find = || FindSymbolRequest {
            queries: vec![FindSymbolQuery {
                name_path: primary.name.clone(),
                path: Some(PathBuf::from(&primary.file)),
                match_mode: MatchMode::Exact,
                depth: 1,
                include_body: false,
                kinds: None,
                limit: 100,
                cursor: None,
            }],
        };
        context
            .symbols
            .find(exact_find(), SymbolCancellation::new())
            .await
            .expect("warm exact find");
        let mut samples = Vec::with_capacity(CACHED_ITERATIONS);
        for _ in 0..CACHED_ITERATIONS {
            let started = Instant::now();
            context
                .symbols
                .find(exact_find(), SymbolCancellation::new())
                .await
                .expect("cached exact find");
            samples.push(started.elapsed());
        }
        measurements.push(Measurement {
            name: "cached exact symbol lookup",
            target: Duration::from_millis(50),
            observed: p95(&mut samples),
            samples: CACHED_ITERATIONS,
        });

        // 3. warm uncached document overview — p95 under 750 ms. Each module is
        //    queried exactly once, so every sample is a tool-cache miss.
        let mut samples = Vec::with_capacity(plan.module_files.len());
        for module in &plan.module_files {
            let started = Instant::now();
            context
                .symbols
                .overview(overview_request(module), SymbolCancellation::new())
                .await
                .unwrap_or_else(|error| panic!("uncached overview {module}: {error:?}"));
            samples.push(started.elapsed());
        }
        measurements.push(Measurement {
            name: "warm uncached document overview",
            target: Duration::from_millis(750),
            observed: p95(&mut samples),
            samples: plan.module_files.len(),
        });

        // Distinct symbols for the remaining targets: one per iteration, so no
        // sample can be served from the semantic cache.
        let distinct: Vec<PerfSymbol> = plan
            .symbols
            .iter()
            .skip(1)
            .take(SLOW_ITERATIONS)
            .cloned()
            .collect();

        // 4. warm workspace symbol lookup — p95 under 2 s. A different name each
        //    time, with no path, so each is a real workspace search.
        //
        //    Some servers do not implement workspace-wide symbol search. Probe
        //    once against a symbol that a path-scoped lookup proved exists: if
        //    the workspace answer is empty, record a capability gap instead of
        //    reporting a latency for work the server never performed.
        let probe = &distinct[0];
        let scoped = context
            .symbols
            .find(
                FindSymbolRequest {
                    queries: vec![FindSymbolQuery {
                        name_path: probe.name.clone(),
                        path: Some(PathBuf::from(&probe.file)),
                        match_mode: MatchMode::Exact,
                        depth: 1,
                        include_body: false,
                        kinds: None,
                        limit: 100,
                        cursor: None,
                    }],
                },
                SymbolCancellation::new(),
            )
            .await
            .unwrap_or_else(|error| panic!("scoped find {}: {error:?}", probe.name));
        assert!(
            !scoped.results[0].items.is_empty(),
            "{}: scoped find for {} returned nothing; the fixture is wrong",
            plan.label,
            probe.name
        );
        let workspace_probe = context
            .symbols
            .find(
                FindSymbolRequest {
                    queries: vec![FindSymbolQuery {
                        name_path: probe.name.clone(),
                        path: None,
                        match_mode: MatchMode::Exact,
                        depth: 1,
                        include_body: false,
                        kinds: None,
                        limit: 100,
                        cursor: None,
                    }],
                },
                SymbolCancellation::new(),
            )
            .await
            .unwrap_or_else(|error| panic!("workspace probe {}: {error:?}", probe.name));

        if workspace_probe.results[0].items.is_empty() {
            eprintln!(
                "[{}] gap: server returns no workspace symbols, so 'warm workspace symbol lookup' is not measured",
                plan.label
            );
        } else {
            let mut samples = Vec::with_capacity(distinct.len());
            for symbol in &distinct {
                let request = FindSymbolRequest {
                    queries: vec![FindSymbolQuery {
                        name_path: symbol.name.clone(),
                        path: None,
                        match_mode: MatchMode::Exact,
                        depth: 1,
                        include_body: false,
                        kinds: None,
                        limit: 100,
                        cursor: None,
                    }],
                };
                let started = Instant::now();
                let result = context
                    .symbols
                    .find(request, SymbolCancellation::new())
                    .await
                    .unwrap_or_else(|error| panic!("workspace find {}: {error:?}", symbol.name));
                assert!(
                    !result.results[0].items.is_empty(),
                    "workspace find {} returned nothing after a successful probe",
                    symbol.name
                );
                samples.push(started.elapsed());
            }
            measurements.push(Measurement {
                name: "warm workspace symbol lookup",
                target: Duration::from_secs(2),
                observed: p95(&mut samples),
                samples: distinct.len(),
            });
        }

        // 5. warm references — p95 under 5 s. A different target each time.
        let mut samples = Vec::with_capacity(distinct.len());
        for symbol in &distinct {
            let request = FindReferencesRequest {
                queries: vec![FindReferencesQuery {
                    target: SymbolTarget::Position {
                        path: PathBuf::from(&symbol.file),
                        line: symbol.line,
                        column: symbol.column,
                    },
                    include_declaration: true,
                    scope_path: None,
                    context_lines: 0,
                    limit: 100,
                    cursor: None,
                }],
            };
            let started = Instant::now();
            context
                .symbols
                .references(request, SymbolCancellation::new())
                .await
                .unwrap_or_else(|error| panic!("references {}: {error:?}", symbol.name));
            samples.push(started.elapsed());
        }
        measurements.push(Measurement {
            name: "warm references",
            target: Duration::from_secs(5),
            observed: p95(&mut samples),
            samples: distinct.len(),
        });

        // 6. rename preparation affecting fewer than 100 files — p95 under 10 s.
        //    A different target each time, so each is a real preparation.
        let mut samples = Vec::with_capacity(distinct.len());
        for (index, symbol) in distinct.iter().enumerate() {
            let request = RenameSymbolRequest {
                target: SymbolTarget::Position {
                    path: PathBuf::from(&symbol.file),
                    line: symbol.line,
                    column: symbol.column,
                },
                new_name: format!("perf_renamed_{index}"),
                preview_only: true,
            };
            let started = Instant::now();
            let prepared = context
                .symbols
                .prepare_rename(request, SymbolCancellation::new())
                .await
                .unwrap_or_else(|error| panic!("rename preparation {}: {error:?}", symbol.name));
            assert!(
                prepared.files.len() < 100,
                "rename preparation touched {} files, outside the target's scope",
                prepared.files.len()
            );
            samples.push(started.elapsed());
        }
        measurements.push(Measurement {
            name: "rename preparation (<100 files)",
            target: Duration::from_secs(10),
            observed: p95(&mut samples),
            samples: distinct.len(),
        });

        eprintln!(
            "\n[{}] warm-project latency (p95, {})\n\
             {:<38} {:>10} {:>10} {:>7}",
            plan.label,
            if enforce { "ENFORCED" } else { "collect-only" },
            "operation",
            "p95",
            "target",
            "n"
        );
        for measurement in &measurements {
            eprintln!(
                "{:<38} {:>8.1}ms {:>8.0}ms {:>7} {}",
                measurement.name,
                millis(measurement.observed),
                millis(measurement.target),
                measurement.samples,
                if measurement.passed() { "ok" } else { "MISS" }
            );
            if !measurement.passed() {
                failures.push(format!(
                    "{}: {} p95 {:.1}ms exceeds {:.0}ms",
                    plan.label,
                    measurement.name,
                    millis(measurement.observed),
                    millis(measurement.target)
                ));
            }
        }

        context.symbols.deactivate().await.expect("deactivate");
    }

    if enforce {
        assert!(
            failures.is_empty(),
            "warm-project latency targets missed:\n{}",
            failures.join("\n")
        );
    } else if !failures.is_empty() {
        eprintln!(
            "\ncollect-only: {} target(s) missed; set FLINT_ENFORCE_SYMBOL_PERF=1 to gate on them:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}
