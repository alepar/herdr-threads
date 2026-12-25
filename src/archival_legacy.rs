//! Read-only, bounded legacy journal coverage; local records can only veto expiry.
//! Published journal records are immutable and renamed into this directory. Every
//! scan restarts on a directory generation change; no allocator or journal API is used.
use crate::{
    cli::{
        handoff_delivery::MAX_DELIVERY_TERMINAL_BYTES,
        journal::{
            IntentHeader, IntentRef, IntentScope, Journal, MAX_BOOTSTRAP_ORIGIN_BYTES,
            MAX_DELIVERY_ORIGIN_BYTES, SemanticMutation, scope_matches,
        },
        topology_handoff,
    },
    daemon::paths::NodePaths,
    protocol::{
        handoff::{
            BootstrapAttachment, BootstrapIdentity, CompletedBootstrapResult, HandoffIdentity,
            HandoffNamespace,
        },
        ids::ThreadId,
        output::ContinuationContext,
        results::IntentKind,
    },
};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString, OsString},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const ENTRIES_PER_PAGE: usize = 32;
pub const RECORD_CAP: usize = 64 * 1024;
const HEADER_CAP: usize = 4096;
const PAGE_BYTES: usize = 256 * 1024;
/// Scanner-selected namespace, independent of the historical frozen payload.
/// The deciding store checks that this source actually belongs to its database.
pub struct HintSource {
    pub namespace: HandoffNamespace,
    pub database_path: PathBuf,
    /// Local traversal uncertainty only; never a canonical state or permission.
    pub veto: Arc<AtomicBool>,
}
pub enum Hint {
    /// Carries a preceding page's deciding uncertainty on an otherwise empty page.
    Coverage { veto: Arc<AtomicBool> },
    Handoff {
        identity: Box<HandoffIdentity>,
        progress_thread: Option<ThreadId>,
        source: Option<HintSource>,
        retained_completion: Option<crate::protocol::handoff::HandoffResult>,
    },
    Bootstrap {
        identity: Box<BootstrapIdentity>,
        source: HintSource,
        retained_child: Option<Box<(BootstrapAttachment, Option<ThreadId>)>>,
        retained_completion: Option<Box<CompletedBootstrapResult>>,
    },
}
impl Hint {
    pub(crate) fn veto(&self) -> Option<&Arc<AtomicBool>> {
        match self {
            Self::Coverage { veto } => Some(veto),
            Self::Bootstrap { source, .. } => Some(&source.veto),
            Self::Handoff { source, .. } => source.as_ref().map(|source| &source.veto),
        }
    }
}
#[derive(Default)]
pub struct Scan {
    pub hints: Vec<Hint>,
    pub coverage: Option<String>,
    pub pending: bool,
    pub generation_changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LegacyScanFailureKind {
    UnsafeRoot,
    UnsafeInstanceRoot,
    InaccessibleDirectory,
    Io,
}
impl LegacyScanFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsafeRoot => "unsafe_root",
            Self::UnsafeInstanceRoot => "unsafe_instance_root",
            Self::InaccessibleDirectory => "inaccessible_dir",
            Self::Io => "io_error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyScanError {
    Cancelled,
    Failed {
        kind: LegacyScanFailureKind,
        io_kind: Option<io::ErrorKind>,
        detail: String,
    },
}
impl LegacyScanError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
    pub fn kind(&self) -> Option<LegacyScanFailureKind> {
        match self {
            Self::Cancelled => None,
            Self::Failed { kind, .. } => Some(*kind),
        }
    }
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Cancelled => None,
            Self::Failed { io_kind, .. } => *io_kind,
        }
    }
    pub fn detail(&self) -> &str {
        match self {
            Self::Cancelled => "legacy scan cancelled",
            Self::Failed { detail, .. } => detail,
        }
    }
}
impl std::fmt::Display for LegacyScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.detail())
    }
}
impl std::error::Error for LegacyScanError {}

enum OpenDirectory {
    Opened(Directory),
    Vanished,
}

fn classify_dir_io(context: &str, error: io::Error) -> LegacyScanError {
    let io_kind = Some(error.kind());
    if error.kind() == io::ErrorKind::PermissionDenied {
        LegacyScanError::Failed {
            kind: LegacyScanFailureKind::InaccessibleDirectory,
            io_kind,
            detail: format!("inaccessible legacy directory: {error}"),
        }
    } else {
        LegacyScanError::Failed {
            kind: LegacyScanFailureKind::Io,
            io_kind,
            detail: format!("{context}: {error}"),
        }
    }
}
fn stamp(meta: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}
struct Directory {
    file: File,
    entries: *mut libc::DIR,
    #[cfg(test)]
    reads: std::cell::Cell<[usize; 3]>,
}
// Directory and its cursor have a single owner; no concurrent readdir access.
unsafe impl Send for Directory {}
impl Drop for Directory {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.entries);
        }
    }
}
impl Directory {
    fn open(path: &std::path::Path) -> Result<OpenDirectory, LegacyScanError> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(OpenDirectory::Vanished);
            }
            Err(error)
                if matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
                    || error.kind() == io::ErrorKind::NotADirectory =>
            {
                return Err(LegacyScanError::Failed {
                    kind: LegacyScanFailureKind::UnsafeRoot,
                    io_kind: Some(error.kind()),
                    detail: format!("unsafe legacy root: {error}"),
                });
            }
            Err(error) => return Err(classify_dir_io("open legacy directory", error)),
        };
        let metadata = file
            .metadata()
            .map_err(|error| classify_dir_io("stat legacy directory", error))?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o400 == 0 {
            return Err(LegacyScanError::Failed {
                kind: LegacyScanFailureKind::InaccessibleDirectory,
                io_kind: None,
                detail: "inaccessible legacy directory".to_owned(),
            });
        }
        let duplicate = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if duplicate < 0 {
            return Err(classify_dir_io(
                "duplicate legacy directory fd",
                io::Error::last_os_error(),
            ));
        }
        let entries = unsafe { libc::fdopendir(duplicate) };
        if entries.is_null() {
            let error = io::Error::last_os_error();
            unsafe { libc::close(duplicate) };
            return Err(classify_dir_io("fdopendir legacy directory", error));
        }
        Ok(OpenDirectory::Opened(Self {
            file,
            entries,
            #[cfg(test)]
            reads: std::cell::Cell::new([0; 3]),
        }))
    }
    fn next(&mut self) -> Result<Option<OsString>, LegacyScanError> {
        loop {
            #[cfg(target_os = "macos")]
            let errno = unsafe { libc::__error() };
            #[cfg(not(target_os = "macos"))]
            let errno = unsafe { libc::__errno_location() };
            unsafe { *errno = 0 };
            let entry = unsafe { libc::readdir(self.entries) };
            if entry.is_null() {
                if unsafe { *errno } == 0 {
                    return Ok(None);
                }
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(classify_dir_io("read legacy directory", error));
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            return Ok(Some(OsString::from_vec(name.to_bytes().to_vec())));
        }
    }
    fn read(&self, name: &std::ffi::OsStr, cap: usize) -> io::Result<Option<Vec<u8>>> {
        let name = CString::new(name.as_bytes()).map_err(io::Error::other)?;
        let fd = loop {
            let fd = unsafe {
                libc::openat(
                    self.file.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return if error.kind() == io::ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            break fd;
        };
        let mut file = unsafe { File::from_raw_fd(fd) };
        let before = file.metadata()?;
        if !before.is_file()
            || before.uid() != unsafe { libc::geteuid() }
            || before.mode() & 0o400 == 0
            || before.len() > cap as u64
        {
            return Err(io::Error::other("unsafe or oversized legacy record"));
        }
        // Allocate only the metadata length plus one growth sentinel. A growing
        // file is rejected; read_to_end must not geometrically expand capacity.
        let mut bytes = vec![0; before.len() as usize + 1];
        let mut used = 0;
        while used < bytes.len() {
            let read = match file.read(&mut bytes[used..]) {
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if read == 0 {
                break;
            }
            used += read;
        }
        bytes.truncate(used);
        #[cfg(test)]
        {
            let mut counts = self.reads.get();
            counts[0] += 1;
            counts[1] += bytes.len();
            counts[2] += bytes.capacity();
            self.reads.set(counts);
        }
        if bytes.len() > before.len() as usize || stamp(&before) != stamp(&file.metadata()?) {
            return Err(io::Error::other("legacy record changed"));
        }
        Ok(Some(bytes))
    }
}
// Metadata-only equality with the selected namespace. These paths must never
// become journal/data sources: all records still come from the pinned directory.
// Resolve endpoint parents, not the socket itself, matching RuntimeContext even
// while the host socket is absent. Missing paths/context cannot establish equality.
fn namespace(context: &ContinuationContext) -> io::Result<(PathBuf, PathBuf)> {
    let directory = |path: &Path| -> io::Result<PathBuf> {
        if !path.is_absolute() {
            return Err(io::Error::other("unknown legacy namespace"));
        }
        let canonical = fs::canonicalize(path)?;
        let metadata = fs::metadata(&canonical)?;
        if !metadata.is_dir() || metadata.mode() & 0o111 == 0 {
            return Err(io::Error::other("inaccessible legacy namespace"));
        }
        Ok(canonical)
    };
    let state = context
        .state_dir
        .as_deref()
        .ok_or_else(|| io::Error::other("unknown legacy state directory"))?;
    let endpoint = Path::new(
        context
            .host
            .as_deref()
            .ok_or_else(|| io::Error::other("unknown legacy endpoint"))?,
    );
    let parent = endpoint
        .parent()
        .ok_or_else(|| io::Error::other("unknown legacy endpoint parent"))?;
    let name = endpoint
        .file_name()
        .ok_or_else(|| io::Error::other("unknown legacy endpoint name"))?;
    Ok((directory(Path::new(state))?, directory(parent)?.join(name)))
}
struct ChildLookup {
    operation: crate::protocol::ids::OperationId,
    directory: Directory,
    reference: Option<IntentRef>,
    parent_name: Option<OsString>,
}
fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), LegacyScanError> {
    if cancelled() {
        Err(LegacyScanError::Cancelled)
    } else {
        Ok(())
    }
}

enum EntryError {
    Cancelled,
    Veto,
}
impl EntryError {
    fn veto(_reason: &'static str) -> Self {
        Self::Veto
    }
}
impl From<io::Error> for EntryError {
    fn from(_: io::Error) -> Self {
        Self::Veto
    }
}
impl From<serde_json::Error> for EntryError {
    fn from(_: serde_json::Error) -> Self {
        Self::Veto
    }
}
fn intent_name(reference: &IntentRef) -> OsString {
    format!(
        "{:020}-{}.intent",
        reference.ordinal,
        reference.operation.as_str()
    )
    .into()
}
fn bootstrap_name(reference: &IntentRef) -> OsString {
    format!(
        "bootstrap-{:020}-{}.terminal",
        reference.ordinal,
        reference.operation.as_str()
    )
    .into()
}
fn bootstrap_parent_reference(text: &str) -> io::Result<IntentRef> {
    let terminal = text.starts_with("bootstrap-");
    let stem = if terminal {
        text.strip_prefix("bootstrap-")
            .and_then(|v| v.strip_suffix(".terminal"))
    } else {
        text.strip_suffix(".intent")
    }
    .ok_or_else(|| io::Error::other("invalid bootstrap parent filename"))?;
    let (ordinal, operation) = stem
        .split_once('-')
        .ok_or_else(|| io::Error::other("invalid bootstrap parent filename"))?;
    let reference = IntentRef {
        ordinal: ordinal.parse().map_err(io::Error::other)?,
        operation: crate::protocol::ids::OperationId::parse(operation.to_owned())
            .map_err(io::Error::other)?,
    };
    if reference.ordinal == 0
        || uuid::Uuid::parse_str(reference.operation.as_str()).is_err()
        || text
            != if terminal {
                bootstrap_name(&reference)
            } else {
                intent_name(&reference)
            }
            .to_string_lossy()
    {
        return Err(io::Error::other("noncanonical bootstrap parent filename"));
    }
    Ok(reference)
}
struct BundleBudget<'a> {
    cancelled: &'a dyn Fn() -> bool,
    deadline: Instant,
    elapsed: bool,
}
impl BundleBudget<'_> {
    fn check(&mut self) -> Result<(), EntryError> {
        if (self.cancelled)() {
            return Err(EntryError::Cancelled);
        }
        self.elapsed |= Instant::now() >= self.deadline;
        Ok(())
    }
}
fn bundle_read(
    dir: &Directory,
    name: &std::ffi::OsStr,
    cap: usize,
    bytes: &mut usize,
    budget: &mut BundleBudget<'_>,
) -> Result<Option<Vec<u8>>, EntryError> {
    budget.check()?;
    // Elapsed cooperative time stops the next entry, never truncates this bundle.
    let data = dir.read(name, cap)?;
    if let Some(data) = &data {
        *bytes += data.len();
    }
    budget.check()?;
    Ok(data)
}
#[allow(clippy::too_many_arguments)]
fn bootstrap_hint(
    dir: &Directory,
    reference: &IntentRef,
    original: Option<Vec<u8>>,
    terminal: Option<topology_handoff::BootstrapTerminal>,
    bytes: &mut usize,
    budget: &mut BundleBudget<'_>,
    instance: &str,
    context: &ContinuationContext,
    database_path: &Path,
    veto: Arc<AtomicBool>,
) -> Result<Hint, EntryError> {
    let terminal = match terminal {
        Some(terminal) => Some(terminal),
        None => bundle_read(
            dir,
            &bootstrap_name(reference),
            topology_handoff::MAX_BOOTSTRAP_TERMINAL_BYTES,
            bytes,
            budget,
        )?
        .map(|data| {
            topology_handoff::decode_bootstrap_terminal(reference, &data)
                .map_err(|_| EntryError::Veto)
        })
        .transpose()?,
    };
    let original = match original {
        Some(original) => Some(original),
        None => bundle_read(
            dir,
            &intent_name(reference),
            MAX_BOOTSTRAP_ORIGIN_BYTES,
            bytes,
            budget,
        )?,
    };
    if original
        .as_ref()
        .zip(terminal.as_ref())
        .is_some_and(|(original, terminal)| original.as_slice() != terminal.original.as_bytes())
    {
        return Err(EntryError::veto(
            "bootstrap surviving original contradiction",
        ));
    }
    let origin = original
        .as_deref()
        .or_else(|| {
            terminal
                .as_ref()
                .map(|terminal| terminal.original.as_bytes())
        })
        .ok_or_else(|| EntryError::veto("bootstrap origin missing"))?;
    let pending = Journal::decode_bootstrap_origin(reference, origin)?;
    let SemanticMutation::Frozen { claim, mutation } = pending.semantic else {
        return Err(EntryError::veto("bootstrap not frozen"));
    };
    let SemanticMutation::HandoffBootstrap(plan) = *mutation else {
        return Err(EntryError::veto("bootstrap original shape"));
    };
    let identity = BootstrapIdentity {
        compound: plan.payload.handoff.keys.compound.clone(),
        scope: pending.header.scope,
        claim,
        digest: pending.header.semantic_digest,
        payload: plan.payload,
    };
    identity.validate().map_err(|_| EntryError::Veto)?;
    let selected = namespace(context)?;
    let runtime = crate::daemon::paths::RuntimeContext::explicit(
        selected.0.clone(),
        selected.1.clone(),
        None,
    )?;
    if identity.claim.instance != instance
        || namespace(&crate::archival_legacy::context(
            &identity.payload.handoff.namespace,
        ))? != selected
        || NodePaths::resolve_read_only(&runtime.state_dir)?.database_path != database_path
    {
        return Err(EntryError::veto("bootstrap selected namespace mismatch"));
    }
    let progress = bundle_read(
        dir,
        &OsString::from(format!("handoff-{}.progress", reference.operation.as_str())),
        topology_handoff::MAX_BOOTSTRAP_PROGRESS,
        bytes,
        budget,
    )?
    .map(|progress| validate_bootstrap_progress(&progress, &identity))
    .transpose()?;
    let child = bundle_read(
        dir,
        &OsString::from(format!(
            "bootstrap-child-{}.progress",
            reference.operation.as_str()
        )),
        topology_handoff::MAX_LINKED_LOCAL_BYTES,
        bytes,
        budget,
    )?
    .map(|data| topology_handoff::decode_child_progress(&data).map_err(|_| EntryError::Veto))
    .transpose()?;
    if let Some(child) = &child {
        if serde_json::to_value(&child.identity)? != serde_json::to_value(&identity)? {
            return Err(EntryError::veto("bootstrap child original mismatch"));
        }
        if let Some(terminal) = &terminal
            && (serde_json::to_value(&child.attachment)?
                != serde_json::to_value(&terminal.completed.attachment)?
                || child.progress.thread.as_ref() != Some(&terminal.completed.retained.thread)
                || child.progress.launch.as_ref() != Some(&terminal.completed.retained.report))
        {
            return Err(EntryError::veto("bootstrap terminal child contradiction"));
        }
    }
    if let Some(progress) = &progress {
        let attachment = terminal
            .as_ref()
            .map(|terminal| &terminal.completed.attachment)
            .or_else(|| child.as_ref().map(|child| &child.attachment));
        if let Some(attachment) = attachment {
            let matching_creation = match &progress.creation {
                None => true,
                Some(created) => {
                    serde_json::to_value(created)? == serde_json::to_value(&attachment.created)?
                }
            };
            if progress.attempt != attachment.attempt
                || progress.not_submitted
                || !matching_creation
            {
                return Err(EntryError::veto(
                    "bootstrap surviving submission contradiction",
                ));
            }
        }
    }
    budget.check()?;
    Ok(Hint::Bootstrap {
        identity: Box::new(identity),
        source: HintSource {
            namespace: HandoffNamespace {
                instance: instance.into(),
                state_dir: selected.0,
                host_endpoint: selected.1,
            },
            database_path: database_path.into(),
            veto,
        },
        retained_child: child.map(|child| Box::new((child.attachment, child.progress.thread))),
        retained_completion: terminal.map(|terminal| Box::new(terminal.completed)),
    })
}
pub struct Source {
    root: PathBuf,
    instance: String,
    context: ContinuationContext,
    database_path: PathBuf,
    directory: Option<Directory>,
    generation: Option<String>,
    veto: bool,
    deciding_veto: Arc<AtomicBool>,
    has_hints: bool,
    child_lookup: Option<ChildLookup>,
    #[cfg(test)]
    pub(crate) last_reads: [usize; 3],
}
impl Source {
    pub fn new(paths: &NodePaths, instance: String, context: ContinuationContext) -> Self {
        Self {
            root: paths.node_dir.join("intents"),
            instance,
            context,
            database_path: paths.database_path.clone(),
            directory: None,
            generation: None,
            veto: false,
            deciding_veto: Arc::new(AtomicBool::new(false)),
            has_hints: false,
            child_lookup: None,
            #[cfg(test)]
            last_reads: [0; 3],
        }
    }
    fn generation(&self) -> Result<String, LegacyScanError> {
        match fs::symlink_metadata(&self.root) {
            Ok(meta) if meta.is_dir() => Ok(stamp(&meta)),
            Ok(meta) => Err(LegacyScanError::Failed {
                kind: LegacyScanFailureKind::UnsafeRoot,
                io_kind: None,
                detail: if meta.file_type().is_symlink() {
                    "unsafe legacy root: symlink".to_owned()
                } else {
                    "unsafe legacy root: not a directory".to_owned()
                },
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let Some(parent_path) = self.root.parent() else {
                    return Err(LegacyScanError::Failed {
                        kind: LegacyScanFailureKind::UnsafeInstanceRoot,
                        io_kind: None,
                        detail: "unsafe instance root".to_owned(),
                    });
                };
                let parent = fs::symlink_metadata(parent_path)
                    .map_err(|err| classify_dir_io("stat legacy instance directory", err))?;
                if !parent.is_dir() {
                    return Err(LegacyScanError::Failed {
                        kind: LegacyScanFailureKind::UnsafeInstanceRoot,
                        io_kind: None,
                        detail: "unsafe instance root".to_owned(),
                    });
                }
                Ok(format!("absent:{}", stamp(&parent)))
            }
            Err(e) => Err(classify_dir_io("stat legacy directory", e)),
        }
    }
    pub fn validate(&self, coverage: &str) -> bool {
        self.generation().is_ok_and(|current| current == coverage)
    }
    pub fn abort_traversal(&mut self) {
        self.directory = None;
        self.child_lookup = None;
        self.generation = None;
        self.has_hints = false;
        self.veto = true;
        self.deciding_veto.store(true, Ordering::Release);
    }
    fn aborted_generation_change(&mut self) -> Scan {
        self.abort_traversal();
        Scan {
            hints: Vec::new(),
            coverage: None,
            pending: false,
            generation_changed: true,
        }
    }
    /// A consumed page that never reaches a deciding store is still uncertain.
    /// Preserve its cursor and marker; only a fresh traversal can clear the veto.
    pub(crate) fn veto_traversal(&self) {
        self.deciding_veto.store(true, Ordering::Release);
    }
    /// Revalidate outside writer ownership before each coverage consumer. A
    /// deciding store can veto an already sampled coverage stamp through the Arc.
    pub(crate) fn filter_coverage(&self, coverage: Option<String>) -> Option<String> {
        coverage.filter(|stamp| !self.deciding_veto.load(Ordering::Acquire) && self.validate(stamp))
    }
    pub fn scan(&mut self, cancelled: impl Fn() -> bool) -> Result<Scan, LegacyScanError> {
        #[cfg(test)]
        {
            self.last_reads = [0; 3];
        }
        let result = self.scan_page(&cancelled);
        if result.is_err() {
            self.abort_traversal();
        }
        result
    }
    fn scan_page(&mut self, cancelled: &impl Fn() -> bool) -> Result<Scan, LegacyScanError> {
        check_cancelled(cancelled)?;
        let generation = self.generation()?;
        if self.generation.as_ref() != Some(&generation) {
            self.directory = None;
            self.child_lookup = None;
            self.generation = Some(generation.clone());
            self.veto = false;
            self.deciding_veto = Arc::new(AtomicBool::new(false));
            self.has_hints = false;
        }
        if generation.starts_with("absent:") {
            // Each absence sample completes a fresh traversal. Keep delayed
            // samples' old Arc intact while replacing current uncertainty.
            self.deciding_veto = Arc::new(AtomicBool::new(false));
            self.veto = false;
            self.has_hints = false;
            return Ok(Scan {
                coverage: Some(generation),
                ..Scan::default()
            });
        }
        if self.directory.is_none() {
            let OpenDirectory::Opened(directory) = Directory::open(&self.root)? else {
                return Ok(self.aborted_generation_change());
            };
            self.directory = Some(directory);
            self.veto = false;
            self.deciding_veto = Arc::new(AtomicBool::new(false));
            self.has_hints = false;
        }
        let deadline = Instant::now() + Duration::from_millis(10);
        let deferred = if let Some(lookup) = self.child_lookup.as_mut() {
            let lookup_meta =
                lookup.directory.file.metadata().map_err(|error| {
                    classify_dir_io("stat legacy child lookup directory", error)
                })?;
            if stamp(&lookup_meta) != generation {
                return Ok(self.aborted_generation_change());
            }
            let mut finished = false;
            let mut lookup_veto = false;
            for _ in 0..ENTRIES_PER_PAGE {
                check_cancelled(cancelled)?;
                if Instant::now() >= deadline {
                    break;
                }
                let Some(name) = lookup.directory.next()? else {
                    finished = true;
                    break;
                };
                let Some(text) = name.to_str() else {
                    continue;
                };
                let matched = text.ends_with(&format!("-{}.intent", lookup.operation.as_str()))
                    || text.ends_with(&format!("-{}.terminal", lookup.operation.as_str()))
                        && text.starts_with("bootstrap-");
                if !matched {
                    continue;
                }
                let Ok(reference) = bootstrap_parent_reference(text) else {
                    lookup_veto = true;
                    break;
                };
                if lookup
                    .reference
                    .as_ref()
                    .is_some_and(|previous| previous != &reference)
                {
                    lookup_veto = true;
                    break;
                }
                lookup.reference = Some(reference);
                lookup.parent_name = Some(name);
            }
            if self.generation()? != generation {
                return Ok(self.aborted_generation_change());
            }
            if lookup_veto {
                self.child_lookup = None;
                self.veto = true;
                None
            } else if !finished {
                return Ok(Scan {
                    pending: true,
                    hints: if self.has_hints {
                        vec![Hint::Coverage {
                            veto: self.deciding_veto.clone(),
                        }]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                });
            } else {
                let lookup = self.child_lookup.take().unwrap();
                match lookup.parent_name {
                    Some(name) => Some(name),
                    None => {
                        self.veto = true;
                        None
                    }
                }
            }
        } else {
            None
        };
        let dir = self.directory.as_mut().unwrap();
        #[cfg(test)]
        dir.reads.set([0; 3]);
        let dir_meta = dir
            .file
            .metadata()
            .map_err(|error| classify_dir_io("stat legacy directory", error))?;
        if stamp(&dir_meta) != generation {
            return Ok(self.aborted_generation_change());
        }
        let mut result = Scan {
            pending: true,
            ..Scan::default()
        };
        let mut bytes = 0;
        let mut bundle_budget = BundleBudget {
            cancelled,
            deadline,
            elapsed: false,
        };
        let associated = deferred.is_some();
        let mut deferred = deferred;
        for _ in 0..if associated { 1 } else { ENTRIES_PER_PAGE } {
            check_cancelled(cancelled)?;
            if ((Instant::now() >= deadline || bundle_budget.elapsed) && deferred.is_none())
                || bytes >= PAGE_BYTES
            {
                break;
            }
            let Some(name) = (if let Some(name) = deferred.take() {
                Some(name)
            } else {
                dir.next()?
            }) else {
                result.pending = false;
                break;
            };
            let Some(text) = name.to_str() else {
                self.veto = true;
                continue;
            };
            if harmless(text) {
                continue;
            }
            if text.starts_with("bootstrap-child-") {
                let Some(operation) = text
                    .strip_prefix("bootstrap-child-")
                    .and_then(|v| v.strip_suffix(".progress"))
                    .filter(|v| uuid::Uuid::parse_str(v).is_ok())
                else {
                    self.veto = true;
                    break;
                };
                match Directory::open(&self.root)? {
                    OpenDirectory::Opened(directory) => {
                        self.child_lookup = Some(ChildLookup {
                            operation: crate::protocol::ids::OperationId::new(operation),
                            directory,
                            reference: None,
                            parent_name: None,
                        });
                    }
                    OpenDirectory::Vanished => return Ok(self.aborted_generation_change()),
                }
                break;
            }
            if !text.ends_with(".intent")
                && !text.starts_with("delivery-")
                && !text.starts_with("bootstrap-")
            {
                self.veto = true;
                continue;
            }
            // Read and validate the complete capped record before classifying it;
            // never trust a header discriminator alone.
            let parsed = (|| -> Result<Option<Hint>, EntryError> {
                if text.starts_with("bootstrap-") {
                    let reference = bootstrap_parent_reference(text)?;
                    let data = bundle_read(
                        dir,
                        &name,
                        topology_handoff::MAX_BOOTSTRAP_TERMINAL_BYTES,
                        &mut bytes,
                        &mut bundle_budget,
                    )?
                    .ok_or_else(|| EntryError::veto("bootstrap terminal vanished"))?;
                    let terminal = topology_handoff::decode_bootstrap_terminal(&reference, &data)
                        .map_err(|_| EntryError::Veto)?;
                    return bootstrap_hint(
                        dir,
                        &reference,
                        None,
                        Some(terminal),
                        &mut bytes,
                        &mut bundle_budget,
                        &self.instance,
                        &self.context,
                        &self.database_path,
                        self.deciding_veto.clone(),
                    )
                    .map(Some);
                }
                let terminal_reference = terminal_reference(text)?;
                let (data, terminal) = if let Some(reference) = &terminal_reference {
                    let data = dir
                        .read(&name, MAX_DELIVERY_TERMINAL_BYTES)?
                        .ok_or_else(|| EntryError::veto("legacy terminal vanished"))?;
                    bytes += data.len();
                    let terminal = read_terminal(dir, reference, &data, &mut bytes)?;
                    (terminal.original.as_bytes().to_vec(), Some(terminal))
                } else {
                    let data = dir
                        .read(&name, MAX_BOOTSTRAP_ORIGIN_BYTES)?
                        .ok_or_else(|| EntryError::veto("legacy intent vanished"))?;
                    bytes += data.len();
                    (data, None)
                };
                let split = data
                    .iter()
                    .position(|b| *b == b'\n')
                    .ok_or_else(|| EntryError::veto("legacy header cap"))?;
                let header: IntentHeader = serde_json::from_slice(&data[..split])?;
                if header.kind == IntentKind::HandoffBootstrap {
                    if text != intent_name(&header.reference).to_string_lossy() {
                        return Err(EntryError::veto("bootstrap filename mismatch"));
                    }
                    return bootstrap_hint(
                        dir,
                        &header.reference,
                        Some(data),
                        None,
                        &mut bytes,
                        &mut bundle_budget,
                        &self.instance,
                        &self.context,
                        &self.database_path,
                        self.deciding_veto.clone(),
                    )
                    .map(Some);
                }
                let record_cap = match header.kind {
                    IntentKind::Handoff
                    | IntentKind::HandoffDelivery
                    | IntentKind::SendMessage
                    | IntentKind::DirectSend => MAX_DELIVERY_ORIGIN_BYTES,
                    _ => RECORD_CAP,
                };
                if data.len() > record_cap || split > HEADER_CAP {
                    return Err(EntryError::veto("legacy record or header cap"));
                }
                if terminal_reference
                    .as_ref()
                    .is_some_and(|reference| reference != &header.reference)
                    || (terminal_reference.is_none()
                        && text
                            != format!(
                                "{:020}-{}.intent",
                                header.reference.ordinal,
                                header.reference.operation.as_str()
                            ))
                {
                    return Err(EntryError::veto("legacy filename mismatch"));
                }
                if header.kind != IntentKind::Handoff
                    && (header.reference.ordinal == 0
                        || uuid::Uuid::parse_str(header.reference.operation.as_str()).is_err())
                {
                    return Err(EntryError::veto("invalid modern journal reference"));
                }
                let semantic: SemanticMutation = serde_json::from_slice(&data[split + 1..])?;
                semantic.validate()?;
                if semantic.kind() != header.kind
                    || semantic.thread() != header.thread.as_ref()
                    || format!("{:x}", Sha256::digest(serde_json::to_vec(&semantic)?))
                        != header.semantic_digest
                    || !scope_matches(&header.scope, &semantic)
                    || header.scope.instance() != self.instance
                {
                    return Err(EntryError::veto("legacy digest or shape mismatch"));
                }
                if header.kind != IntentKind::Handoff
                    && (serde_json::from_slice::<serde_json::Value>(&data[..split])?
                        != serde_json::to_value(&header)?
                        || serde_json::from_slice::<serde_json::Value>(&data[split + 1..])?
                            != serde_json::to_value(&semantic)?)
                {
                    return Err(EntryError::veto("unexpected legacy compound fields"));
                }
                if terminal_reference.is_none() && !semantic.is_compound() {
                    return Ok(None);
                }
                let SemanticMutation::Frozen { claim, mutation } = semantic else {
                    return Err(EntryError::veto("legacy compound is not frozen"));
                };
                if header.scope
                    != (IntentScope::Cooperative {
                        instance: self.instance.clone(),
                        host: claim.host.clone(),
                        seat: claim.seat.clone(),
                    })
                    || claim.instance != self.instance
                {
                    return Err(EntryError::veto("legacy original scope mismatch"));
                }
                let selected = namespace(&self.context)?;
                let runtime = crate::daemon::paths::RuntimeContext::explicit(
                    selected.0.clone(),
                    selected.1.clone(),
                    None,
                )?;
                if NodePaths::resolve_read_only(&runtime.state_dir)?.database_path
                    != self.database_path
                {
                    return Err(EntryError::veto("legacy selected source paths mismatch"));
                }
                let source = HintSource {
                    namespace: HandoffNamespace {
                        instance: self.instance.clone(),
                        state_dir: selected.0,
                        host_endpoint: selected.1,
                    },
                    database_path: self.database_path.clone(),
                    veto: self.deciding_veto.clone(),
                };
                let frozen_context = match mutation.as_ref() {
                    SemanticMutation::Handoff(plan) => plan.context.clone(),
                    SemanticMutation::HandoffBootstrap(plan) => {
                        context(&plan.payload.handoff.namespace)
                    }
                    SemanticMutation::HandoffDelivery(plan) => context(&plan.payload.namespace),
                    _ => return Err(EntryError::veto("legacy compound shape")),
                };
                if namespace(&frozen_context)? != namespace(&self.context)? {
                    return Err(EntryError::veto("legacy namespace mismatch"));
                }
                let progress_name = OsString::from(format!(
                    "handoff-{}.progress",
                    header.reference.operation.as_str()
                ));
                let progress = dir.read(
                    &progress_name,
                    if header.kind == IntentKind::HandoffBootstrap {
                        topology_handoff::MAX_BOOTSTRAP_PROGRESS
                    } else {
                        RECORD_CAP
                    },
                )?;
                if let Some(data) = &progress {
                    bytes += data.len();
                }
                match *mutation {
                    SemanticMutation::Handoff(plan) => {
                        let progress = progress
                            .as_deref()
                            .map(serde_json::from_slice::<LegacyProgress>)
                            .transpose()?;
                        Ok(Some(Hint::Handoff {
                            identity: Box::new(HandoffIdentity {
                                compound: header.reference.operation,
                                digest: header.semantic_digest,
                                claim,
                                thread: plan.request.thread,
                                recipient: plan.recipient,
                                create_key: plan.create_key,
                                invite_key: plan.invite_key,
                                send_key: plan.send_key,
                            }),
                            progress_thread: progress.and_then(|p| p.thread),
                            source: Some(source),
                            retained_completion: None,
                        }))
                    }
                    SemanticMutation::HandoffDelivery(plan) => {
                        let terminal = if let Some(terminal) = terminal {
                            Some(terminal)
                        } else {
                            let name = terminal_name(&header.reference);
                            dir.read(&name, MAX_DELIVERY_TERMINAL_BYTES)?
                                .map(|data| {
                                    bytes += data.len();
                                    read_terminal(dir, &header.reference, &data, &mut bytes)
                                })
                                .transpose()?
                        };
                        let progress = if let Some(terminal) = &terminal {
                            Some(strict::<DeliveryProgress>(&serde_json::to_vec(
                                &terminal.progress,
                            )?)?)
                        } else {
                            progress
                                .as_deref()
                                .map(strict::<DeliveryProgress>)
                                .transpose()?
                        };
                        Ok(Some(Hint::Handoff {
                            identity: Box::new(HandoffIdentity {
                                compound: plan.payload.keys.compound,
                                digest: header.semantic_digest,
                                claim,
                                thread: plan.payload.channel.thread().cloned(),
                                recipient: plan.recipient,
                                create_key: plan.payload.keys.create,
                                invite_key: plan.payload.keys.invite,
                                send_key: plan.payload.keys.send,
                            }),
                            progress_thread: progress.and_then(|p| p.staged.thread),
                            source: Some(source),
                            retained_completion: terminal.map(|t| t.completed),
                        }))
                    }
                    _ => Err(EntryError::veto("legacy compound shape")),
                }
            })();
            match parsed {
                Ok(Some(hint)) => {
                    self.has_hints = true;
                    result.hints.push(hint);
                }
                Ok(None) => {}
                Err(EntryError::Cancelled) => return Err(LegacyScanError::Cancelled),
                Err(EntryError::Veto) => self.veto = true,
            }
        }
        #[cfg(test)]
        {
            self.last_reads = dir.reads.get();
        }
        check_cancelled(cancelled)?;
        if self.generation()? != generation {
            return Ok(self.aborted_generation_change());
        }
        if !result.pending {
            self.directory = None;
            if !self.veto && !self.deciding_veto.load(Ordering::Acquire) {
                result.coverage = Some(generation);
            }
        }
        // No record cache: this constant-memory marker prevents an empty later
        // page (including an already queued final page) from forgetting failure.
        if result.hints.is_empty() && self.has_hints {
            result.hints.push(Hint::Coverage {
                veto: self.deciding_veto.clone(),
            });
        }
        Ok(result)
    }
}
fn harmless(name: &str) -> bool {
    matches!(
        name,
        "." | ".." | "allocator.lock" | "journal-format" | "next-ordinal"
    ) || name.starts_with(".intent-")
        || name.starts_with(".counter-")
        || name.starts_with(".handoff-")
        || name.starts_with(".display-")
        || name.starts_with(".delivery-terminal-")
        || name.starts_with(".bootstrap-terminal-")
        || ((name.starts_with("handoff-") || name.starts_with("display-"))
            && (name.ends_with(".progress") || name.ends_with(".lock")))
}

fn context(namespace: &HandoffNamespace) -> ContinuationContext {
    ContinuationContext {
        state_dir: Some(namespace.state_dir.to_string_lossy().into()),
        host: Some(namespace.host_endpoint.to_string_lossy().into()),
    }
}
fn strict<T: serde::de::DeserializeOwned + serde::Serialize>(bytes: &[u8]) -> io::Result<T> {
    let value: T = serde_json::from_slice(bytes)?;
    if serde_json::from_slice::<serde_json::Value>(bytes)? != serde_json::to_value(&value)? {
        return Err(io::Error::other("unexpected legacy progress fields"));
    }
    Ok(value)
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyProgress {
    thread: Option<ThreadId>,
    #[serde(rename = "invitation")]
    _invitation: Option<crate::protocol::results::CommandResult>,
    #[serde(rename = "message")]
    _message: Option<crate::protocol::results::CommandResult>,
    #[serde(rename = "possible_start")]
    _possible_start: bool,
    #[serde(rename = "launch")]
    _launch: Option<serde_json::Value>,
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct DeliveryProgress {
    staged: crate::cli::handoff::StagedWork,
    report: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report_digest: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct DeliveryTerminal {
    version: u32,
    original: String,
    completed: crate::protocol::handoff::HandoffResult,
    progress: DeliveryProgress,
    progress_digest: String,
}
fn terminal_reference(name: &str) -> io::Result<Option<crate::cli::journal::IntentRef>> {
    if !name.starts_with("delivery-") {
        return Ok(None);
    }
    let (ordinal, operation) = name
        .strip_prefix("delivery-")
        .and_then(|s| s.strip_suffix(".terminal"))
        .and_then(|s| s.split_once('-'))
        .ok_or_else(|| io::Error::other("unknown delivery record"))?;
    let ordinal: u64 = ordinal.parse().map_err(io::Error::other)?;
    let operation =
        crate::protocol::ids::OperationId::parse(operation.to_owned()).map_err(io::Error::other)?;
    let reference = crate::cli::journal::IntentRef { ordinal, operation };
    if name != terminal_name(&reference).to_string_lossy() {
        return Err(io::Error::other("legacy terminal filename mismatch"));
    }
    Ok(Some(reference))
}
fn terminal_name(reference: &crate::cli::journal::IntentRef) -> OsString {
    format!(
        "delivery-{:020}-{}.terminal",
        reference.ordinal,
        reference.operation.as_str()
    )
    .into()
}
fn digest(value: &impl serde::Serialize) -> io::Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}
fn read_terminal(
    dir: &Directory,
    reference: &crate::cli::journal::IntentRef,
    data: &[u8],
    bytes: &mut usize,
) -> io::Result<DeliveryTerminal> {
    use crate::cli::journal::Journal;
    use crate::protocol::{handoff::HandoffState, results::CommandResult};
    let terminal: DeliveryTerminal = strict(data)?;
    if terminal.version != 1 || terminal.progress_digest != digest(&terminal.progress)? {
        return Err(io::Error::other("legacy delivery terminal digest mismatch"));
    }
    let pending = Journal::decode_delivery_origin(reference, terminal.original.as_bytes())?;
    let SemanticMutation::Frozen { mutation, .. } = pending.semantic else {
        return Err(io::Error::other("delivery original not frozen"));
    };
    let SemanticMutation::HandoffDelivery(plan) = *mutation else {
        return Err(io::Error::other("delivery original shape"));
    };
    let staged = &terminal.progress.staged;
    let report = terminal
        .progress
        .report
        .as_ref()
        .ok_or_else(|| io::Error::other("delivery report missing"))?;
    let participation = report["participation"]
        .as_str()
        .ok_or_else(|| io::Error::other("delivery participation missing"))?;
    if terminal.progress.report_digest.as_deref() != Some(digest(report)?.as_str())
        || terminal.completed.state != HandoffState::Completed
        || terminal.completed.compound != plan.payload.keys.compound
        || terminal.completed.thread.is_none()
        || terminal.completed.thread != staged.thread
        || plan
            .payload
            .channel
            .thread()
            .is_some_and(|thread| Some(thread) != staged.thread.as_ref())
        || !matches!(&staged.message, Some(CommandResult::MessageSent(id)) if !id.as_str().is_empty())
        || !matches!(
            participation,
            "joined" | "invited_pending" | "staged_unbound"
        )
        || match &staged.invitation {
            Some(CommandResult::Invitation(id)) => {
                !staged.invitation_attempted || id.as_str().is_empty()
            }
            Some(CommandResult::AlreadyJoined(joined)) => {
                Some(&joined.thread) != staged.thread.as_ref() || joined.seat != plan.recipient
            }
            _ => true,
        }
        || report
            != &serde_json::json!({"compound":plan.payload.keys.compound,"thread":staged.thread,"recipient":plan.recipient,"participation":participation,"outcome":"staged","invitation":staged.invitation,"message":staged.message,"recovery_ref":reference.recovery_ref()})
    {
        return Err(io::Error::other("invalid retained delivery report"));
    }
    let original_name = OsString::from(format!(
        "{:020}-{}.intent",
        reference.ordinal,
        reference.operation.as_str()
    ));
    if let Some(original) = dir.read(&original_name, MAX_DELIVERY_ORIGIN_BYTES)? {
        *bytes += original.len();
        if original != terminal.original.as_bytes() {
            return Err(io::Error::other("delivery original contradiction"));
        }
    }
    let progress_name =
        OsString::from(format!("handoff-{}.progress", reference.operation.as_str()));
    if let Some(progress) = dir.read(&progress_name, RECORD_CAP)? {
        *bytes += progress.len();
        let progress: DeliveryProgress = strict(&progress)?;
        if serde_json::to_value(&progress)? != serde_json::to_value(&terminal.progress)? {
            return Err(io::Error::other("delivery progress contradiction"));
        }
    }
    Ok(terminal)
}

fn validate_bootstrap_progress(
    bytes: &[u8],
    identity: &BootstrapIdentity,
) -> io::Result<topology_handoff::BootstrapProgress> {
    let progress: topology_handoff::BootstrapProgress = strict(bytes)?;
    progress.identity.validate().map_err(io::Error::other)?;
    if progress.version != 1
        || serde_json::to_vec(&progress.identity)? != serde_json::to_vec(identity)?
        || (!progress.possible_creation
            && (progress.request.is_some()
                || progress.creation.is_some()
                || progress.not_submitted))
        || (progress.not_submitted && progress.creation.is_some())
        || (progress.not_submitted && progress.request.is_none())
    {
        return Err(io::Error::other(
            "legacy bootstrap progress identity or phase mismatch",
        ));
    }
    if let Some(request) = &progress.request
        && (request.workspace != identity.payload.workspace
            || request.cwd.as_os_str() != identity.payload.cwd.as_os_str()
            || request.label != identity.payload.label
            || request.focus != identity.payload.focus
            || request.env != identity.payload.env
            || request.expected_witness.endpoint.as_os_str()
                != identity.payload.handoff.namespace.host_endpoint.as_os_str())
    {
        return Err(io::Error::other("legacy bootstrap request mismatch"));
    }
    if let Some(created) = &progress.creation {
        created.validate().map_err(io::Error::other)?;
        if created.workspace != identity.payload.workspace
            || created.witness.endpoint.as_os_str()
                != identity.payload.handoff.namespace.host_endpoint.as_os_str()
            || progress.request.as_ref().is_some_and(|request| {
                request.correlation != created.correlation
                    || request.expected_witness != created.witness
            })
        {
            return Err(io::Error::other("legacy bootstrap evidence mismatch"));
        }
    }
    Ok(progress)
}
