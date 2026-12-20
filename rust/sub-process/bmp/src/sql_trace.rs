//! Profile only the original SQL template. Expanded SQL contains bound route attributes.
use rusqlite::{
    hooks::Action,
    trace::{TraceEvent, TraceEventCodes},
    Connection,
};
use std::{cell::RefCell, time::Instant};

const MAX_SQL_CHARS: usize = 1_200;
const TARGET: &str = "netnexus_sqlite";

// A query may run another statement while visiting a row. BMP executes each
// statement synchronously, on the thread that owns its SQLite connection.
struct Sample {
    started: Instant,
    rows: u64,
    updates: u64,
}

thread_local! {
    static SAMPLES: RefCell<Vec<Sample>> = const { RefCell::new(Vec::new()) };
}

fn updated(_: Action, _: &str, _: &str, _: i64) {
    SAMPLES.with_borrow_mut(|samples| {
        if let Some(sample) = samples.last_mut() {
            sample.updates += 1;
        }
    });
}

fn template(sql: &str) -> String {
    let mut text = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = text.char_indices().nth(MAX_SQL_CHARS - 1) {
        if text[end..].chars().nth(1).is_some() {
            text.truncate(end);
            text.push('…');
        }
    }
    text
}

fn profile(event: TraceEvent<'_>) {
    match event {
        // SQLite emits additional STMT comments for trigger bodies. They share
        // the outer statement's PROFILE event and must not start a new sample.
        TraceEvent::Stmt(stmt, sql) if !sql.starts_with("-- ") || sql == stmt.sql() => {
            SAMPLES.with_borrow_mut(|samples| {
                samples.push(Sample {
                    started: Instant::now(),
                    rows: 0,
                    updates: 0,
                })
            });
        }
        TraceEvent::Row(_) => SAMPLES.with_borrow_mut(|samples| {
            if let Some(sample) = samples.last_mut() {
                sample.rows += 1;
            }
        }),
        TraceEvent::Profile(stmt, _) => {
            if let Some(sample) = SAMPLES.with_borrow_mut(Vec::pop) {
                tracing::debug!(
                    target: TARGET,
                    elapsed_us = sample.started.elapsed().as_micros() as u64,
                    rows = sample.rows,
                    row_updates = sample.updates,
                    sql = %template(&stmt.sql()),
                );
            }
        }
        _ => {}
    }
}

pub(super) fn enabled() -> bool {
    tracing::event_enabled!(target: TARGET, tracing::Level::DEBUG)
}

pub(super) fn configure(db: &Connection) -> bool {
    let active = enabled();
    if active {
        db.update_hook(Some(updated));
        db.trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT
                | TraceEventCodes::SQLITE_TRACE_ROW
                | TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(profile),
        );
    } else {
        db.trace_v2(TraceEventCodes::empty(), None);
        db.update_hook(None::<fn(Action, &str, &str, i64)>);
    }
    active
}
