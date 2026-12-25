//! What logging costs a frame when nothing is logged.
//!
//! [observed: the counters of an instrumented build, 14 runs in cells and towns, 33,016
//! frames, 2026-12-23] a frame made 2,300 checks of `trace!` and `debug!` lines of wgpu and
//! naga, each compared with every directive of the log's filter, and 56 of the game's own
//! spans, each stored, formatted for two log layers, entered, left and removed. Nothing of
//! either was shown.
//!
//! - The `log` crate, which wgpu, naga and others use, has a level of its own, asked before
//!   anything else. Bevy's `LogPlugin` leaves it at "everything". [`LogCrateLevel`] sets it
//!   to the most the filter lets through, `[Log]` in NVForever.ini and `RUST_LOG` included.
//!   Bevy's own filter lets the debug lines of one module through, those of the event loop
//!   under Linux (`calloop::sources`), and so asks for "debug" of everything: [`default_filter`]
//!   leaves it at the level of the rest.
//! - A span (`info_span!`) is read by the span profile only (profile.rs) and by the builds
//!   that send Bevy's spans to a profiler. Without those [`without_spans`] turns them off
//!   where they are made. The log lines written inside one lose its name before their
//!   module's ("INFO ai::think: nvforever::residents: …"); `NVF_LOG_SPANS=1` keeps them.

use bevy::log::tracing::{level_filters::LevelFilter, subscriber::Interest, Metadata};
use bevy::log::tracing_subscriber::{layer::Context, Layer, Registry};
use bevy::log::BoxedLayer;
use bevy::prelude::*;

/// The part of Bevy's filter that turns something up. The rest of it turns modules down.
const TURNED_UP: &str = "calloop::sources=debug,";

/// Bevy's filter without [`TURNED_UP`]: what the game's log starts from.
pub fn default_filter() -> String {
    bevy::log::DEFAULT_FILTER.replace(TURNED_UP, "")
}

/// Added right after Bevy's `LogPlugin`.
pub struct LogCrateLevel;

impl Plugin for LogCrateLevel {
    fn build(&self, _app: &mut App) {
        // What `tracing`'s own macros ask: the most any part of the log wants.
        log::set_max_level(as_log(LevelFilter::current()));
    }
}

fn as_log(level: LevelFilter) -> log::LevelFilter {
    match level {
        LevelFilter::OFF => log::LevelFilter::Off,
        LevelFilter::ERROR => log::LevelFilter::Error,
        LevelFilter::WARN => log::LevelFilter::Warn,
        LevelFilter::INFO => log::LevelFilter::Info,
        LevelFilter::DEBUG => log::LevelFilter::Debug,
        _ => log::LevelFilter::Trace,
    }
}

/// Whether something in this run reads spans, or the log is to show them.
pub fn spans_are_read(profiled: bool) -> bool {
    profiled || cfg!(feature = "profile") || std::env::var("NVF_LOG_SPANS").is_ok_and(|v| v.trim() == "1")
}

/// The log's layers, with no span ever reaching them.
pub fn without_spans(layers: Vec<BoxedLayer>) -> BoxedLayer {
    if layers.is_empty() {
        // An empty list of layers says "never" to every line as well.
        return Box::new(NoSpans);
    }
    Box::new(layers.and_then(NoSpans))
}

/// Says "never" to every span, once for each place that makes one, so that making it is a look
/// at that answer from then on.
struct NoSpans;

impl Layer<Registry> for NoSpans {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        if metadata.is_span() {
            Interest::never()
        } else {
            Interest::always()
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>, _: Context<'_, Registry>) -> bool {
        !metadata.is_span()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::log::tracing::{self, Subscriber};
    use bevy::log::tracing_subscriber::{self, layer::SubscriberExt, EnvFilter};
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The log as `LogPlugin` puts it together: the game's layers, the filter, the console.
    fn log_with(filter: &str, spans: bool) -> (impl Subscriber + Send + Sync, Lines, Lines) {
        let (file, console) = (Lines::default(), Lines::default());
        let (to_file, to_console) = (file.clone(), console.clone());
        let layers: Vec<BoxedLayer> = vec![Box::new(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || to_file.clone()))];
        let custom: Option<BoxedLayer> = Some(if spans { Box::new(layers) } else { without_spans(layers) });
        let subscriber = Registry::default()
            .with(custom)
            .with(EnvFilter::try_new(format!("info,{},{filter}", default_filter())).unwrap())
            .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || to_console.clone()));
        (subscriber, file, console)
    }

    #[test]
    fn the_filter_gives_the_log_crates_level() {
        for (filter, level) in [("", log::LevelFilter::Info), ("nvf_play=debug", log::LevelFilter::Debug), ("wgpu_core=trace", log::LevelFilter::Trace)] {
            for spans in [false, true] {
                let (subscriber, ..) = log_with(filter, spans);
                let hint = Subscriber::max_level_hint(&subscriber);
                assert_eq!(hint.map(as_log), Some(level), "{filter}, spans {spans}");
            }
        }
        assert_eq!(as_log(LevelFilter::OFF), log::LevelFilter::Off);
        assert_eq!(as_log(LevelFilter::ERROR), log::LevelFilter::Error);
        assert_eq!(as_log(LevelFilter::WARN), log::LevelFilter::Warn);
    }

    /// Without a run log and events file only the console is left, and it has its lines.
    #[test]
    fn no_layers_but_the_console_still_show_lines() {
        let console = Lines::default();
        let to = console.clone();
        let subscriber = Registry::default()
            .with(Some(without_spans(Vec::new())))
            .with(EnvFilter::try_new("info").unwrap())
            .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || to.clone()));
        tracing::subscriber::with_default(subscriber, || {
            assert!(tracing::info_span!("a_span").is_disabled());
            tracing::info!("a line");
        });
        assert!(String::from_utf8(console.0.lock().unwrap().clone()).unwrap().contains("a line"));
    }

    #[test]
    fn lines_stay_and_spans_go() {
        for spans in [false, true] {
            let (subscriber, file, console) = log_with("", spans);
            tracing::subscriber::with_default(subscriber, || {
                let span = tracing::info_span!("a_span", of = 1);
                assert_eq!(span.is_disabled(), !spans);
                let _in = span.entered();
                tracing::info!(count = 3, "a line");
                tracing::warn!("another");
                tracing::debug!("not shown");
            });
            for lines in [file, console] {
                let text = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
                let shown: Vec<_> = text.lines().map(|l| l.split_once("Z").unwrap().1.trim_start()).collect();
                let name = if spans { "a_span{of=1}: " } else { "" };
                let module = module_path!();
                assert_eq!(shown, [format!("INFO {name}{module}: a line count=3"), format!("WARN {name}{module}: another")]);
            }
        }
    }

    /// `cargo test --release -p nvforever log_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn time_a_span_and_a_check() {
        for spans in [true, false, true, false] {
            let (subscriber, ..) = log_with("", spans);
            tracing::subscriber::with_default(subscriber, || {
                const TIMES: u32 = 200_000;
                let start = std::time::Instant::now();
                for _ in 0..TIMES {
                    let _span = tracing::info_span!("a_span").entered();
                }
                let span = start.elapsed() / TIMES;
                // What tracing-log asks for a line of the `log` crate.
                static LINE: tracing::Metadata<'static> = tracing::metadata! {
                    name: "log record",
                    target: "wgpu_core::command::render",
                    level: tracing::Level::TRACE,
                    fields: &[],
                    callsite: &CALLSITE,
                    kind: tracing::metadata::Kind::EVENT,
                };
                static CALLSITE: tracing::callsite::DefaultCallsite = tracing::callsite::DefaultCallsite::new(&LINE);
                let start = std::time::Instant::now();
                for _ in 0..TIMES {
                    std::hint::black_box(tracing::dispatcher::get_default(|d| d.enabled(std::hint::black_box(&LINE))));
                }
                println!("spans {}: a span {span:?}, a check {:?}", if spans { "on" } else { "off" }, start.elapsed() / TIMES);
            });
        }
    }
}
