//! Shared terminal, bounded-record, capability, namespace, and output helpers
//! for the handoff, delivery, and topology bootstrap/recovery engines.

use super::{
    RunError,
    journal::{
        IntentRef, Journal, PendingIntent, decode_exact_json, parse_local_ordinal,
        read_bounded_file, sync_private_file, write_exclusive_bytes,
    },
};
use crate::{
    ports::LocalClient,
    protocol::{
        commands::Command,
        handoff::HandoffNamespace,
        ids::{HostLocator, HostTargetId, OperationId},
        output::{ContinuationContext, OutputFormat, OutputSpec},
        results::{CommandResult, ErrorCode},
        time::Clock,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Map bounded-read `InvalidData` validation errors to `invalid_request` while
/// preserving genuine OS I/O errors (`PermissionDenied`, etc.) and JSON `Other` errors.
pub(crate) fn map_bounded_io(error: io::Error) -> RunError {
    if error.kind() == io::ErrorKind::InvalidData {
        super::invalid_request(&error.to_string())
    } else {
        RunError::Io(error)
    }
}

pub(crate) fn read_bounded_bytes_run(
    path: &Path,
    limit: usize,
    label: &str,
) -> Result<Option<Vec<u8>>, RunError> {
    read_bounded_file(path, limit, false, label).map_err(map_bounded_io)
}

pub(crate) fn decode_exact_json_run<T: DeserializeOwned + Serialize>(
    bytes: &[u8],
    limit: usize,
    label: &str,
) -> Result<T, RunError> {
    decode_exact_json(bytes, limit, label).map_err(map_bounded_io)
}

pub(crate) fn read_exact_json_run<T: DeserializeOwned + Serialize>(
    path: &Path,
    limit: usize,
    label: &str,
) -> Result<Option<T>, RunError> {
    let Some(bytes) = read_bounded_bytes_run(path, limit, label)? else {
        return Ok(None);
    };
    decode_exact_json_run(&bytes, limit, label).map(Some)
}

pub(crate) fn save_terminal_exclusive<T: Serialize>(
    journal: &Journal,
    path: &Path,
    temp_prefix: &str,
    max_bytes: usize,
    label: &str,
    terminal: &T,
) -> Result<(), RunError> {
    let bytes = serde_json::to_vec(terminal).map_err(io::Error::other)?;
    if bytes.len() > max_bytes {
        return Err(super::invalid_request(&format!("oversized {label}")));
    }
    write_exclusive_bytes(journal, path, temp_prefix, &bytes)?;
    Ok(())
}

pub(crate) fn sync_terminal(journal: &Journal, path: &Path, label: &str) -> Result<(), RunError> {
    sync_private_file(journal, path, label).map_err(map_bounded_io)
}

pub(crate) fn verify_retained_origin(
    journal: &Journal,
    reference: &IntentRef,
    expected_original: &[u8],
    snapshot: fn(&Journal, &IntentRef) -> io::Result<Vec<u8>>,
    label: &str,
) -> Result<(), RunError> {
    match snapshot(journal, reference) {
        Ok(original) if original != expected_original => Err(super::invalid_request(&format!(
            "{label} origin contradiction"
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn verify_retained_progress<T: DeserializeOwned + Serialize>(
    journal: &Journal,
    reference: &IntentRef,
    limit: usize,
    label: &str,
    expected: &T,
) -> Result<(), RunError> {
    let path = super::handoff::progress_path(journal, reference);
    if path.try_exists()? {
        let Some(bytes) = read_bounded_bytes_run(&path, limit, label)? else {
            return Ok(());
        };
        let saved: T = decode_exact_json_run(&bytes, limit, label)?;
        if !same_record(&saved, expected)? {
            return Err(super::invalid_request(&format!(
                "{label} progress contradiction"
            )));
        }
    }
    Ok(())
}

pub(crate) fn cleanup_completed_files(
    journal: &Journal,
    reference: &IntentRef,
    extra_paths: &[PathBuf],
    ignore_absent_intent: bool,
) -> io::Result<()> {
    use crate::store::connection::DurableSync;
    for path in extra_paths {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    match journal.complete(reference) {
        Ok(()) => {}
        Err(error) if ignore_absent_intent && error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::File::open(journal.root())?.durable_sync()
}

/// Resolve a retained `local:<ordinal>` reference across both `<prefix><ordinal:020>-<op>.terminal`
/// and `<ordinal:020>-<op>.intent`, validating each match with `load_original` and rejecting ambiguity.
pub(crate) fn resolve_terminal_or_intent_ref(
    journal: &Journal,
    value: &str,
    terminal_prefix_stem: &str,
    label: &str,
    load_original: impl Fn(&Journal, &IntentRef) -> Result<PendingIntent, RunError>,
) -> Result<IntentRef, RunError> {
    let ordinal = parse_local_ordinal(value).map_err(map_bounded_io)?;
    let terminal_prefix = format!("{terminal_prefix_stem}-{ordinal:020}-");
    let intent_prefix = format!("{ordinal:020}-");
    let mut found = None;
    for entry in fs::read_dir(journal.root())? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(operation) = name
            .strip_prefix(&terminal_prefix)
            .and_then(|s| s.strip_suffix(".terminal"))
            .or_else(|| {
                name.strip_prefix(&intent_prefix)
                    .and_then(|s| s.strip_suffix(".intent"))
            })
        {
            let reference = IntentRef {
                ordinal,
                operation: OperationId::parse(operation.to_owned())
                    .map_err(super::invalid_request)?,
            };
            load_original(journal, &reference)?;
            if found
                .as_ref()
                .is_some_and(|previous| previous != &reference)
            {
                return Err(super::invalid_request(&format!(
                    "ambiguous {label} reference"
                )));
            }
            found = Some(reference);
        }
    }
    found.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{label} reference not found"),
        )
        .into()
    })
}

pub(crate) fn retained_digest(value: &impl Serialize) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub(crate) fn same_record<T: Serialize>(a: &T, b: &T) -> Result<bool, RunError> {
    Ok(serde_json::to_value(a).map_err(io::Error::other)?
        == serde_json::to_value(b).map_err(io::Error::other)?)
}

pub(crate) fn same_namespace(a: &HandoffNamespace, b: &HandoffNamespace) -> bool {
    a.instance == b.instance
        && a.state_dir.as_os_str() == b.state_dir.as_os_str()
        && a.host_endpoint.as_os_str() == b.host_endpoint.as_os_str()
}

pub(crate) fn require_capability<C: LocalClient + ?Sized>(
    client: &C,
    clock: &dyn Clock,
    capability: &str,
    missing_detail: &str,
) -> Result<(), RunError> {
    match client.call(Command::Capabilities, &super::cooperative_budget(clock)) {
        Ok(CommandResult::Capabilities(list))
            if list.capabilities.iter().any(|name| name == capability) =>
        {
            Ok(())
        }
        Ok(_) => Err(super::unsupported(missing_detail)),
        Err(error) if error.code == ErrorCode::Unsupported => {
            Err(super::unsupported(missing_detail))
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn continuation_context(namespace: &HandoffNamespace) -> ContinuationContext {
    ContinuationContext {
        state_dir: Some(namespace.state_dir.to_string_lossy().into_owned()),
        host: Some(namespace.host_endpoint.to_string_lossy().into_owned()),
    }
}

pub(crate) fn retry_recovery_argv(
    claim_host: &HostLocator,
    claim_target: &HostTargetId,
    context: &ContinuationContext,
    reference: &IntentRef,
) -> Vec<String> {
    let mut retry = vec!["env".to_owned()];
    retry.extend(super::caller_location::claim_recovery_env(
        claim_host,
        claim_target.as_str(),
    ));
    retry.extend(super::hook::cli_prefix(context));
    retry.extend(["retry".into(), reference.recovery_ref()]);
    retry
}

pub(crate) fn format_argv_fields(value: &mut serde_json::Value) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    for (key, field) in map.iter_mut() {
        if key.ends_with("_argv")
            && let Ok(argv) = serde_json::from_value::<Vec<String>>(field.clone())
        {
            *field = crate::protocol::output::format_command_argv(&argv).into();
        } else if field.is_object() {
            format_argv_fields(field);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn write_report_value<W: Write>(
    report: &serde_json::Value,
    json_wrapper: Option<&str>,
    format_argv_in_text: bool,
    max_bytes: Option<usize>,
    max_label: &str,
    output: &OutputSpec,
    writer: &mut W,
) -> Result<(), RunError> {
    let bytes = if output.format == OutputFormat::Json {
        match json_wrapper {
            Some(key) => format!("{}\n", serde_json::json!({ key: report })).into_bytes(),
            None => format!("{report}\n").into_bytes(),
        }
    } else if format_argv_in_text {
        let mut rendered = report.clone();
        format_argv_fields(&mut rendered);
        super::setup::render_text(&rendered).into_bytes()
    } else {
        super::setup::render_text(report).into_bytes()
    };
    if let Some(limit) = max_bytes
        && bytes.len() > limit
    {
        return Err(super::invalid_request(&format!("oversized {max_label}")));
    }
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

pub(crate) fn apply_automatic_launch_presentation(
    journal: &Journal,
    reference: &IntentRef,
    summary: &serde_json::Value,
    target_launch: &mut serde_json::Value,
    target_diagnostics: &mut serde_json::Value,
) {
    if summary["format"] == "automatic_launch_summary_v1" {
        *target_diagnostics =
            super::handoff::automatic_diagnostics_marker(journal, reference, summary);
        *target_launch = super::handoff::automatic_launch_presentation(summary);
    }
}
