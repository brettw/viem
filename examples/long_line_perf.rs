//! Latency probe for documents with one enormous hard line. It opens the
//! fixture, attaches a view, scrolls horizontally (unwrapped) and vertically
//! (wrapped), moves the caret, types and undoes, recording wall time for each
//! operation, plus the time for syntax highlighting to cover the viewport.
//!
//! Usage: long_line_perf <scenario> [line_bytes] [json_out]
//! Scenarios: prose, word, json, js, mixed (short lines around one long line),
//! tail (prose with a final short line for paging across a wrap boundary).
//! Shaping uses the mock provider; results are core costs, not native frames.
//! `VIEM_LLP_MODES=wrapped` (or `unwrapped`) runs one mode,
//! `VIEM_LLP_TYPE_REPEAT=n` repeats the typed text, and `VIEM_PERF_TRACE=1`
//! prints every operation of at least 50 ms.
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use viem_core::command::{InputEvent, Key};
use viem_core::document::measure_document_work;
use viem_core::document::syntax::detection::LanguageSelection;
use viem_core::layout::{
    MeasurementEnvironmentId, MeasurementError, MetricsGeneration, MockTextMeasurementProvider,
    RenderRunPolicy, ShapeRequest, ShapedFragment, TextMeasurementProvider,
};
use viem_core::{Core, CoreEvent, Document, Encoding, Format, ViewId};

#[derive(Default)]
struct Provider {
    inner: MockTextMeasurementProvider,
    bytes: Arc<AtomicUsize>,
}
impl TextMeasurementProvider for Provider {
    fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.inner.measurement_environment_id()
    }
    fn metrics_generation(&self) -> MetricsGeneration {
        self.inner.metrics_generation()
    }
    fn render_run_policy(&self) -> Option<RenderRunPolicy> {
        self.inner.render_run_policy()
    }
    fn shape_batch(
        &mut self,
        requests: &[ShapeRequest<'_>],
    ) -> Result<Vec<ShapedFragment>, MeasurementError> {
        self.bytes.fetch_add(
            requests
                .iter()
                .map(|request| request.text.len())
                .sum::<usize>(),
            Ordering::Relaxed,
        );
        self.inner.shape_batch(requests)
    }
}

// Count all formatted range reads, including repeat visits. Shaping counts
// only provider payloads, excluding the surrounding context.
fn measure<T>(bytes: &AtomicUsize, operation: impl FnOnce() -> T) -> (T, Value) {
    bytes.store(0, Ordering::Relaxed);
    let start = Instant::now();
    let (result, work) = measure_document_work(operation);
    (
        result,
        json!({
            "ms": start.elapsed().as_secs_f64() * 1000.,
            "formatted_bytes_visited": work.formatted_range_bytes_visited,
            "shaped_bytes": bytes.load(Ordering::Relaxed),
        }),
    )
}

type Editor = Core<Provider>;

const WIDTH: f32 = 800.;
const HEIGHT: f32 = 600.;

#[derive(Default)]
struct Series(Vec<f64>);

impl Series {
    fn summary(&self) -> Value {
        let mut sorted = self.0.clone();
        sorted.sort_by(f64::total_cmp);
        let at = |fraction: f64| {
            sorted
                .get(((sorted.len() as f64 - 1.) * fraction).round() as usize)
                .copied()
                .unwrap_or(0.)
        };
        json!({"count": sorted.len(), "p50_ms": at(0.5), "p95_ms": at(0.95),
               "max_ms": sorted.last().copied().unwrap_or(0.), "total_ms": sorted.iter().sum::<f64>()})
    }
}

fn time<T>(series: &mut Series, label: &str, operation: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = operation();
    let ms = started.elapsed().as_secs_f64() * 1000.;
    if ms >= 50. && std::env::var_os("VIEM_PERF_TRACE").is_some() {
        eprintln!("slow {label} #{}: {ms:.1} ms", series.0.len());
    }
    series.0.push(ms);
    result
}

fn key(core: &mut Editor, view: ViewId, key: Key) {
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
        .unwrap_or_else(|error| panic!("{key:?}: {error:?}"));
}

fn text(core: &mut Editor, view: ViewId, text: &str) {
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::text(text)))
        .unwrap_or_else(|error| panic!("typing {text:?}: {error:?}"));
}

/// Poll syntax until the view's visible code is covered, as a frontend
/// waiting for the first colored frame would.
fn settle_visible_syntax(core: &mut Editor, view: ViewId) -> f64 {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(30);
    loop {
        core.poll_syntax();
        let (_, wait) = core.prepare_view_syntax_wait(view, deadline).unwrap();
        match wait {
            None => break,
            Some(wait) => {
                wait.wait_until(deadline);
            }
        }
        if Instant::now() >= deadline {
            eprintln!("visible syntax did not settle");
            break;
        }
    }
    core.poll_syntax();
    started.elapsed().as_secs_f64() * 1000.
}

/// Poll until highlighting stops publishing, bounded.
fn settle_all_syntax(core: &mut Editor) -> (f64, u64) {
    let started = Instant::now();
    let before = core.syntax_statistics().publications;
    let mut idle = 0;
    while started.elapsed() < Duration::from_secs(60) && idle < 500 {
        if core.poll_syntax() {
            idle = 0
        } else {
            idle += 1;
            std::thread::sleep(Duration::from_millis(1))
        }
    }
    (
        started.elapsed().as_secs_f64() * 1000.,
        core.syntax_statistics().publications - before,
    )
}

fn fill(target: usize, mut piece: impl FnMut(usize) -> String) -> String {
    let mut out = String::with_capacity(target + 256);
    let mut i = 0;
    while out.len() < target {
        out.push_str(&piece(i));
        i += 1;
    }
    out
}

fn fixture(scenario: &str, size: usize) -> (String, Format, &'static str) {
    const WORDS: [&str; 12] = [
        "lorem",
        "ipsum",
        "dolor",
        "sit",
        "amet,",
        "consectetur",
        "adipiscing",
        "elit.",
        "Sed",
        "do",
        "eiusmod",
        "tempor",
    ];
    match scenario {
        "prose" | "tail" => (
            fill(size, |i| format!("{} ", WORDS[i % WORDS.len()]))
                + if scenario == "tail" { "\ntail" } else { "\n" },
            Format::PlainText,
            "probe.txt",
        ),
        "word" => ("x".repeat(size) + "\n", Format::PlainText, "probe.txt"),
        "json" => {
            let body = fill(size, |i| {
                format!(
                "{{\"id\":{i},\"name\":\"item {i}\",\"tags\":[\"a\",\"b\"],\"value\":{}.5,\"ok\":true}},", i % 97)
            });
            (format!("[{}{{}}]\n", body), Format::Code, "probe.json")
        }
        "js" => (
            fill(size, |i| {
                format!(
            "function f{i}(a,b){{var s=\"str{i}\";return a+b*{i}/2;}}if(x>{i}){{y=f{i}(x,{i});}}")
            }) + "\n",
            Format::Code,
            "probe.js",
        ),
        "mixed" => {
            let short: String = (0..500)
                .map(|i| format!("const line{i} = {i}; // ordinary\n"))
                .collect();
            let long = fill(size, |i| format!("f{i}(a,b);"));
            (format!("{short}{long}\n{short}"), Format::Code, "probe.js")
        }
        other => panic!("unknown scenario {other}"),
    }
}

fn main() {
    std::env::set_var("VIEM_SHADOW_PROJECTION", "off");
    let args: Vec<String> = std::env::args().collect();
    let scenario = args.get(1).map(String::as_str).unwrap_or("prose");
    let size: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1 << 20);
    let (source, format, filename) = fixture(scenario, size);
    let long_line = if scenario == "mixed" { 500 } else { 0 };
    let source_bytes = source.len();
    let syntax = format.is_code();
    let mut report = serde_json::Map::new();
    let total = Instant::now();

    let started = Instant::now();
    let document = Document::from_bytes(source.into_bytes(), Encoding::Utf8, format).unwrap();
    report.insert(
        "open_ms".into(),
        json!(started.elapsed().as_secs_f64() * 1000.),
    );
    let mut core = Core::new(document);
    core.initialize_code_detection(filename, false).unwrap();
    if !syntax {
        core.set_code_language(LanguageSelection::None);
    }

    let modes = std::env::var("VIEM_LLP_MODES").unwrap_or_else(|_| "unwrapped,wrapped".into());
    for wrap in [false, true] {
        let mode = if wrap { "wrapped" } else { "unwrapped" };
        if !modes.split(',').any(|m| m == mode) {
            continue;
        }
        let mut section = serde_json::Map::new();
        let started = Instant::now();
        let provider = Provider::default();
        let bytes = provider.bytes.clone();
        let (view, first) = measure(&bytes, || {
            let view = core.add_view(provider, WIDTH, HEIGHT);
            if !wrap {
                core.handle(view, CoreEvent::SetWrap(false)).unwrap();
            }
            if long_line > 0 {
                key(&mut core, view, Key::Char(':'));
                text(&mut core, view, &(long_line + 1).to_string());
                key(&mut core, view, Key::Enter);
            }
            view
        });
        section.insert("first_view_work".into(), first);
        section.insert(
            "first_view_ms".into(),
            json!(started.elapsed().as_secs_f64() * 1000.),
        );
        if syntax {
            section.insert(
                "first_visible_syntax_ms".into(),
                json!(settle_visible_syntax(&mut core, view)),
            );
        }

        if !wrap {
            // Wheel steps from the line start, then distant jumps by scrollbar.
            let mut wheel = Series::default();
            let mut left = 0.;
            for _ in 0..300 {
                left += 60.;
                time(&mut wheel, "wheel", || {
                    core.handle(view, CoreEvent::SetViewportOrigin { left, top: None })
                        .unwrap()
                });
            }
            section.insert("horizontal_wheel".into(), wheel.summary());
            let state = core.viewport_state(view).unwrap();
            let maximum = state
                .maximum_left()
                .unwrap_or(state.estimated_maximum_left());
            section.insert("maximum_left".into(), json!(maximum));
            section.insert(
                "maximum_left_exact".into(),
                json!(state.maximum_left().is_some()),
            );
            let mut jumps = Series::default();
            let mut visible_syntax = Series::default();
            let mut jump_work = Vec::new();
            for fraction in [0.5, 1.0, 0.25, 0.75, 0.0, 1.0] {
                let left = maximum * fraction;
                let (_, work) = measure(&bytes, || {
                    time(&mut jumps, "scrollbar jump", || {
                        core.handle(view, CoreEvent::SetViewportOrigin { left, top: None })
                            .unwrap()
                    })
                });
                jump_work.push(work);
                if syntax {
                    visible_syntax
                        .0
                        .push(settle_visible_syntax(&mut core, view));
                }
            }
            section.insert("jump_work".into(), json!(jump_work));
            section.insert("horizontal_jump".into(), jumps.summary());
            if syntax {
                section.insert("jump_visible_syntax".into(), visible_syntax.summary());
            }
            // Wheel steps near the end of the line.
            let mut wheel_end = Series::default();
            let mut left = maximum;
            for _ in 0..100 {
                left -= 60.;
                time(&mut wheel_end, "wheel end", || {
                    core.handle(view, CoreEvent::SetViewportOrigin { left, top: None })
                        .unwrap()
                });
            }
            section.insert("horizontal_wheel_near_end".into(), wheel_end.summary());
        } else {
            let mut wheel = Series::default();
            let mut top = 0.;
            for _ in 0..300 {
                top += 60.;
                time(&mut wheel, "wheel", || {
                    core.handle(
                        view,
                        CoreEvent::SetViewportOrigin {
                            left: 0.,
                            top: Some(top),
                        },
                    )
                    .unwrap()
                });
            }
            section.insert("vertical_wheel".into(), wheel.summary());
            let state = core.viewport_state(view).unwrap();
            let maximum = state.maximum_top().unwrap_or(state.estimated_maximum_top());
            section.insert("maximum_top".into(), json!(maximum));
            section.insert(
                "maximum_top_exact".into(),
                json!(state.maximum_top().is_some()),
            );
            let mut jumps = Series::default();
            let mut jump_work = Vec::new();
            for fraction in [0.5, 1.0, 0.25, 0.75, 0.0, 1.0] {
                let top = maximum * fraction;
                let (_, work) = measure(&bytes, || {
                    time(&mut jumps, "scrollbar jump", || {
                        core.handle(
                            view,
                            CoreEvent::SetViewportOrigin {
                                left: 0.,
                                top: Some(top),
                            },
                        )
                        .unwrap()
                    })
                });
                jump_work.push(work);
            }
            section.insert("jump_work".into(), json!(jump_work));
            section.insert("vertical_jump".into(), jumps.summary());
            let (_, end) = measure(&bytes, || {
                key(&mut core, view, Key::Char('G'));
                key(&mut core, view, Key::Char('$'));
            });
            section.insert("to_end".into(), end);
            let (_, past) = measure(&bytes, || key(&mut core, view, Key::Ctrl('f')));
            section.insert("page_past_end".into(), past);
            let mut back = Vec::new();
            for _ in 0..3 {
                let (_, work) = measure(&bytes, || key(&mut core, view, Key::Ctrl('b')));
                back.push(work);
            }
            section.insert("page_back_from_end".into(), json!(back));
            let mut page = Series::default();
            key(&mut core, view, Key::Char('g'));
            key(&mut core, view, Key::Char('g'));
            for _ in 0..30 {
                time(&mut page, "page", || key(&mut core, view, Key::Ctrl('f')));
            }
            section.insert("page_down".into(), page.summary());
        }

        // Caret motions within the long line.
        let mut motions = Series::default();
        for k in [Key::Char('0'), Key::Char('$'), Key::Char('0')] {
            time(&mut motions, "motion", || key(&mut core, view, k));
        }
        section.insert("line_start_end".into(), motions.summary());
        let mut words = Series::default();
        for _ in 0..100 {
            time(&mut words, "w", || key(&mut core, view, Key::Char('w')));
        }
        section.insert("word_motion".into(), words.summary());
        let mut chars = Series::default();
        for _ in 0..100 {
            time(&mut chars, "l", || key(&mut core, view, Key::Char('l')));
        }
        section.insert("char_motion".into(), chars.summary());
        if wrap {
            let mut rows = Series::default();
            for _ in 0..50 {
                time(&mut rows, "gj", || {
                    key(&mut core, view, Key::Char('g'));
                    key(&mut core, view, Key::Char('j'))
                });
            }
            section.insert("row_motion".into(), rows.summary());
        }

        // Typing near the middle of the line and at its end.
        let mut typing = Series::default();
        let mut typing_end = Series::default();
        key(&mut core, view, Key::Char('0'));
        let middle = (size / 2 / 10).to_string();
        // Move to the middle with a counted `l` (bounded by layout demands).
        text(&mut core, view, &middle);
        key(&mut core, view, Key::Char('0'));
        key(&mut core, view, Key::Char('i'));
        let repeat = std::env::var("VIEM_LLP_TYPE_REPEAT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        for character in "quick brown fox ".repeat(repeat).chars() {
            time(&mut typing, "type", || {
                text(&mut core, view, &character.to_string())
            });
        }
        key(&mut core, view, Key::Escape);
        key(&mut core, view, Key::Char('A'));
        for character in "jumps over ".repeat(repeat).chars() {
            time(&mut typing_end, "type end", || {
                text(&mut core, view, &character.to_string())
            });
        }
        key(&mut core, view, Key::Escape);
        section.insert("type_line_start".into(), typing.summary());
        section.insert("type_line_end".into(), typing_end.summary());
        if syntax {
            section.insert(
                "edit_visible_syntax_ms".into(),
                json!(settle_visible_syntax(&mut core, view)),
            );
        }
        let mut undo = Series::default();
        for _ in 0..2 {
            time(&mut undo, "undo", || key(&mut core, view, Key::Char('u')));
        }
        section.insert("undo".into(), undo.summary());
        report.insert(mode.into(), Value::Object(section));
        core.remove_view(view).ok();
    }
    if syntax {
        let (ms, publications) = settle_all_syntax(&mut core);
        report.insert(
            "syntax_settle_all".into(),
            json!({"ms": ms, "publications": publications}),
        );
        let statistics = core.syntax_statistics();
        report.insert("syntax_statistics".into(), json!({"requests": statistics.requests,
            "publications": statistics.publications, "stale_rejections": statistics.stale_rejections}));
    }
    let output = serde_json::to_string_pretty(&json!({
        "scenario": scenario, "source_bytes": source_bytes,
        "total_ms": total.elapsed().as_secs_f64() * 1000., "results": report,
    }))
    .unwrap();
    if let Some(path) = args.get(3) {
        std::fs::write(path, &output).unwrap();
    }
    println!("{output}");
}
