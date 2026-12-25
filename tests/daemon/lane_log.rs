//! ht-p03.11: rate-limited lane logging on a fake clock. Each test names the
//! mutation it kills.
use super::*;
use crate::protocol::{
    results::{ApiError, ErrorCode},
    time::{MonoInstant, UtcMillis},
};
use crate::service::{kicks::Lane, workers::WorkerStatus};
use std::sync::atomic::{AtomicU64, Ordering};

struct FakeClock(AtomicU64);
impl Clock for FakeClock {
    fn utc_now(&self) -> UtcMillis {
        UtcMillis(0)
    }
    fn monotonic_now(&self) -> MonoInstant {
        MonoInstant(self.0.load(Ordering::SeqCst))
    }
}

fn limiter() -> (
    Arc<FakeClock>,
    Arc<RateLimitedLaneLog>,
    Arc<Mutex<Vec<String>>>,
) {
    let clock = Arc::new(FakeClock(AtomicU64::new(0)));
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&lines);
    let log = Arc::new(RateLimitedLaneLog::new(
        clock.clone(),
        Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_owned())),
    ));
    (clock, log, lines)
}

fn at(clock: &FakeClock, ms: u64) {
    clock.0.store(ms, Ordering::SeqCst);
}

/// Kills: logging every failure (100 lines), never summarizing (1 line), a
/// summary that forgets the count, and a window that never restarts.
#[test]
fn first_occurrence_then_one_summary_per_window() {
    let (clock, log, lines) = limiter();
    let error = ApiError::new(ErrorCode::HostUnavailable, "herdr down");
    for i in 0..100u64 {
        at(&clock, i * 95_000 / 99);
        log.record_with_attempt(Lane::Observation, &error, 4);
    }
    let lines = lines.lock().unwrap().clone();
    assert_eq!(
        lines,
        vec![
            "lane observation: HostUnavailable: herdr down".to_owned(),
            "lane observation: HostUnavailable repeated 32 times in the last 30s (attempt 4)"
                .to_owned(),
            "lane observation: HostUnavailable repeated 32 times in the last 30s (attempt 4)"
                .to_owned(),
            "lane observation: HostUnavailable repeated 32 times in the last 30s (attempt 4)"
                .to_owned(),
        ]
    );
}

/// Kills: keying the limiter on the lane alone (a new code would be hidden)
/// or on the code alone (another lane's first line would be hidden).
#[test]
fn different_codes_get_their_own_first_line() {
    let (clock, log, lines) = limiter();
    at(&clock, 10);
    log.record(Lane::Wakes, &ApiError::new(ErrorCode::StoreBusy, "busy"));
    log.record(Lane::Wakes, &ApiError::new(ErrorCode::StoreBusy, "busy"));
    log.record(Lane::Wakes, &ApiError::new(ErrorCode::StoreCorrupt, "bad"));
    log.record(
        Lane::Retention,
        &ApiError::new(ErrorCode::StoreBusy, "busy\nsecond line"),
    );
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            "lane wake: StoreBusy: busy".to_owned(),
            "lane wake: StoreCorrupt: bad".to_owned(),
            "lane retention: StoreBusy: busy second line".to_owned(),
        ]
    );
}

/// Kills: a hook-parse entry that bypasses the limiter, and one that shares a
/// key with another harness.
#[test]
fn hook_parse_failures_are_rate_limited_too() {
    let (clock, log, lines) = limiter();
    for i in 0..61u64 {
        at(&clock, i * 1_000);
        log.record_hook_parse_failure("claude", "unexpected eof");
    }
    log.record_hook_parse_failure("codex", "bad json");
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            "hook claude: parse_failure: unexpected eof".to_owned(),
            "hook claude: parse_failure repeated 30 times in the last 30s (attempt 0)".to_owned(),
            "hook claude: parse_failure repeated 30 times in the last 30s (attempt 0)".to_owned(),
            "hook codex: parse_failure: bad json".to_owned(),
        ]
    );
}

/// Kills: a lane (deadline, wake, retention, admission observer, observation)
/// whose `WorkerStatus` is not wired to the logger, and a status that
/// forgets the Pacer attempt count.
#[test]
fn injected_failure_in_each_lane_lands_rate_limited() {
    use crate::service::pacer::Pacer;
    let (clock, log, lines) = limiter();
    for lane in Lane::WORKERS {
        let status = WorkerStatus::default();
        status.set_error_log(log.clone());
        let pacer = Arc::new(Pacer::new(
            lane.name(),
            clock.clone(),
            crate::protocol::time::Cancellation::default(),
        ));
        status.attach_pacer(Arc::clone(&pacer));
        pacer.on_failure();
        let error = ApiError::new(ErrorCode::StoreBusy, "injected");
        status.record_failure(lane, &error);
        at(&clock, clock.0.load(Ordering::SeqCst) + 1_000);
        status.record_failure(lane, &error);
        at(&clock, clock.0.load(Ordering::SeqCst) + 31_000);
        status.record_failure(lane, &error);
    }
    let lines = lines.lock().unwrap().clone();
    for lane in Lane::WORKERS {
        let first = format!("lane {}: StoreBusy: injected", lane.name());
        let summary = format!(
            "lane {}: StoreBusy repeated 2 times in the last 30s (attempt 1)",
            lane.name()
        );
        assert_eq!(
            lines.iter().filter(|line| **line == first).count(),
            1,
            "{lines:?}"
        );
        assert_eq!(
            lines.iter().filter(|line| **line == summary).count(),
            1,
            "{lines:?}"
        );
    }
    assert_eq!(lines.len(), 2 * Lane::WORKERS.len(), "{lines:?}");
}

/// Kills: an unthrottled verification line (one per wake), a limiter shared
/// between `unsubmitted` and `not_checked` (the second code's first line would
/// be hidden), and a log that reports `Verified` / `Retried` wakes.
#[test]
fn wake_verification_lines_are_rate_limited() {
    use crate::scheduler::SubmissionVerification::{NotChecked, Retried, Unsubmitted, Verified};
    let (clock, log, lines) = limiter();
    let seat = crate::protocol::ids::SeatId::new("seat_1");
    for ms in [0, 10_000, 20_000] {
        at(&clock, ms);
        log.record_wake_verification(&seat, Unsubmitted);
    }
    at(&clock, 31_000);
    log.record_wake_verification(&seat, Unsubmitted);
    log.record_wake_verification(&seat, NotChecked);
    log.record_wake_verification(&seat, Verified);
    log.record_wake_verification(&seat, Retried);
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            "lane wakes: verification unsubmitted: seat seat_1: wake prompt unsubmitted after one submit-key retry".to_owned(),
            "lane wakes: verification unsubmitted repeated 3 times in the last 30s (attempt 0)".to_owned(),
            "lane wakes: verification not_checked: seat seat_1: wake prompt submission not checked".to_owned(),
        ]
    );
}

/// Kills: an unthrottled refusal line (one per backoff step), a limiter shared
/// between seats or between checks (a later, different cause on the same seat
/// would show only a detail-free count), a key that keeps a Herdr error's
/// variable tail, and a line that drops the refusing check's detail.
#[test]
fn wake_refusal_lines_are_rate_limited_per_seat_and_check() {
    let (clock, log, lines) = limiter();
    let (a, b) = (
        crate::protocol::ids::SeatId::new("seat_a"),
        crate::protocol::ids::SeatId::new("seat_b"),
    );
    let nonempty = "wake prompt refused before submission: composer is nonempty";
    for ms in [0, 100, 300, 700] {
        at(&clock, ms);
        log.record_wake_refusal(&a, nonempty);
    }
    log.record_wake_refusal(&b, "identity mismatch");
    log.record_wake_refusal(&a, "identity mismatch");
    let long = "x".repeat(48);
    log.record_wake_refusal(&a, &format!("{long} tail 1"));
    log.record_wake_refusal(&a, &format!("{long} tail 2"));
    at(&clock, 31_000);
    log.record_wake_refusal(&a, nonempty);
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            format!("lane wakes: refused seat_a (composer is nonempty): {nonempty}"),
            "lane wakes: refused seat_b (identity mismatch): identity mismatch".to_owned(),
            "lane wakes: refused seat_a (identity mismatch): identity mismatch".to_owned(),
            format!("lane wakes: refused seat_a ({long}): {long} tail 1"),
            "lane wakes: refused seat_a (composer is nonempty) repeated 4 times in the last 30s (attempt 0)".to_owned(),
        ]
    );
}

/// Kills (ht-162h): a sent wake missing from daemon.log, a line without its seat or transport, and
/// one limiter for both transports (a queue wake would hide a later native one).
#[test]
fn sent_wake_lines_name_seat_transport_and_outcome() {
    use crate::ports::{WakeOutcome, WakeTransport};
    let (_clock, log, lines) = limiter();
    let seat = crate::protocol::ids::SeatId::new("seat_a");
    log.record_wake_sent(&seat, WakeTransport::Queue, WakeOutcome::Submitted);
    log.record_wake_sent(&seat, WakeTransport::Queue, WakeOutcome::Submitted);
    log.record_wake_sent(&seat, WakeTransport::Composer, WakeOutcome::OutcomeUnknown);
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            "lane wakes: woke seat_a via queue: submitted".to_owned(),
            "lane wakes: woke seat_a via composer: outcome unknown".to_owned(),
        ]
    );
}

/// Kills (ht-kaw9): a refused reconciliation transition that never reaches
/// daemon.log, a line without its seat or reason, and keying the limiter on
/// the lane alone (a second seat's or reason's first line would be hidden).
#[test]
fn reconciliation_refusal_lines_name_seat_and_reason() {
    use crate::ports::StaleReason;
    let (clock, log, lines) = limiter();
    let (a, b) = (
        crate::protocol::ids::SeatId::new("seat_a"),
        crate::protocol::ids::SeatId::new("seat_b"),
    );
    let mismatch = StaleReason::new("structure_binding_evidence_mismatch");
    for ms in [0, 5_000, 10_000] {
        at(&clock, ms);
        log.record_reconciliation_refusal(&a, mismatch);
    }
    log.record_reconciliation_refusal(&b, mismatch);
    log.record_reconciliation_refusal(&a, StaleReason::new("seat_cas_failed"));
    at(&clock, 31_000);
    log.record_reconciliation_refusal(&a, mismatch);
    let detail = "reconciliation transition refused; the seat was skipped";
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            format!("lane observation: refused seat_a (structure_binding_evidence_mismatch): {detail}"),
            format!("lane observation: refused seat_b (structure_binding_evidence_mismatch): {detail}"),
            format!("lane observation: refused seat_a (seat_cas_failed): {detail}"),
            "lane observation: refused seat_a (structure_binding_evidence_mismatch) repeated 3 times in the last 30s (attempt 0)".to_owned(),
        ]
    );
}

/// Kills (gh-5 / ht-uh9m): collapsing distinct legacy journal scan causes into
/// one throttle bucket, dropping the real OS detail on first occurrence, or
/// forgetting the Pacer attempt count on the 30s summary line.
#[test]
fn archival_legacy_scan_failures_are_rate_limited_per_cause_and_io_kind() {
    use crate::archival_legacy::LegacyScanFailureKind;
    use std::io::ErrorKind;

    let (clock, log, lines) = limiter();
    for ms in [0, 2_000, 5_000] {
        at(&clock, ms);
        log.record_archival_legacy_scan_failure(
            LegacyScanFailureKind::InaccessibleDirectory,
            Some(ErrorKind::PermissionDenied),
            "inaccessible legacy directory: Permission denied (os error 13)",
            3,
        );
    }
    // Distinct structural and io::ErrorKind causes inside the same 30s window get their own lines.
    log.record_archival_legacy_scan_failure(
        LegacyScanFailureKind::UnsafeRoot,
        None,
        "unsafe legacy root: symlink",
        4,
    );
    log.record_archival_legacy_scan_failure(
        LegacyScanFailureKind::Io,
        Some(ErrorKind::StorageFull),
        "read legacy directory: No space left on device",
        5,
    );
    log.record_archival_legacy_scan_failure(
        LegacyScanFailureKind::Io,
        Some(ErrorKind::TimedOut),
        "read legacy directory: Connection timed out",
        6,
    );
    log.record_archival_legacy_scan_failure(
        LegacyScanFailureKind::Io,
        None,
        "read legacy directory: synthetic io",
        7,
    );
    at(&clock, 31_000);
    log.record_archival_legacy_scan_failure(
        LegacyScanFailureKind::InaccessibleDirectory,
        Some(ErrorKind::PermissionDenied),
        "inaccessible legacy directory: Permission denied (os error 13)",
        8,
    );
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![
            "lane archival: legacy_scan(inaccessible_dir): inaccessible legacy directory: Permission denied (os error 13)".to_owned(),
            "lane archival: legacy_scan(unsafe_root): unsafe legacy root: symlink".to_owned(),
            "lane archival: legacy_scan(io_error:StorageFull): read legacy directory: No space left on device".to_owned(),
            "lane archival: legacy_scan(io_error:TimedOut): read legacy directory: Connection timed out".to_owned(),
            "lane archival: legacy_scan(io_error): read legacy directory: synthetic io".to_owned(),
            "lane archival: legacy_scan(inaccessible_dir) repeated 3 times in the last 30s (attempt 8)".to_owned(),
        ]
    );
}
