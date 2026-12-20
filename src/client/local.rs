//! Thin local Unix socket client. A request is sent once; transport never retries.

use crate::{
    daemon::transport::{MAX_FRAME_BYTES, encode_json, read_frame_with_limit},
    ports::LocalClient,
    protocol::{
        capabilities::Capabilities,
        commands::Command,
        output::OutputSpec,
        results::{ApiError, CommandResult, ErrorCode},
        time::{CallBudget, Clock},
        wire::{PROTOCOL_VERSION, WireRequest, WireResponse},
    },
};
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{ffi::OsStrExt, net::UnixStream as StdUnixStream},
    },
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::UnixStream,
};
use uuid::Uuid;

/// Whether a capability read is an answer to keep for the session: a received list, or a
/// definitive no (a daemon that rejects the request as an unknown wire version or unsupported,
/// read as no capabilities). A transport failure or any other error is not.
fn cacheable(result: &Result<CommandResult, ApiError>) -> bool {
    match result {
        Ok(CommandResult::Capabilities(_)) => true,
        Ok(_) => false,
        Err(error) => matches!(
            error.code,
            ErrorCode::UnknownWireVersion | ErrorCode::Unsupported
        ),
    }
}

pub struct LocalSocketClient {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    expected_instance: crate::node::NodeUuid,
    expected_boot: Option<Uuid>,
    capabilities: OnceLock<Capabilities>,
}
impl LocalSocketClient {
    pub fn new(
        path: PathBuf,
        clock: Arc<dyn Clock>,
        expected_instance: crate::node::NodeUuid,
        expected_boot: Option<Uuid>,
    ) -> Self {
        Self {
            path,
            clock,
            expected_instance,
            expected_boot,
            capabilities: OnceLock::new(),
        }
    }

    /// The capabilities this daemon advertises, asked once per session (ht-p03.43).
    /// Any refusal or transport error (an older daemon cannot decode the request and
    /// closes, or answers an error) reads as no capabilities, never as a failure. Only a received
    /// list or a definitive no is kept ([`cacheable`]); any other failure is asked again on the
    /// next read, so a long-lived process (`watch`) is not stuck on one failed read. A caller that
    /// must tell a failed call from an answer without a capability (the `watch` probe) uses
    /// `call_definitive(Command::Capabilities)` instead.
    pub fn capabilities(&self, budget: &CallBudget) -> Capabilities {
        if let Some(capabilities) = self.capabilities.get() {
            return capabilities.clone();
        }
        let result = self.call(Command::Capabilities, budget);
        let keep = cacheable(&result);
        let capabilities = match result {
            Ok(CommandResult::Capabilities(list)) => Capabilities::from_list(list.capabilities),
            _ => Capabilities::none(),
        };
        if keep {
            let _ = self.capabilities.set(capabilities.clone());
        }
        capabilities
    }

    /// Records capabilities another connection to the same daemon already fetched, so this
    /// one does not ask again. A no-op once this client has its own answer.
    pub fn seed_capabilities(&self, capabilities: Capabilities) {
        let _ = self.capabilities.set(capabilities);
    }

    fn error(code: ErrorCode, detail: &str) -> ApiError {
        ApiError::new(code, detail)
    }
    fn remaining(&self, budget: &CallBudget) -> Result<Duration, ApiError> {
        if budget.cancellation.is_cancelled() {
            return Err(Self::error(ErrorCode::Cancelled, "request cancelled"));
        }
        let ms = budget
            .deadline
            .0
            .saturating_sub(self.clock.monotonic_now().0);
        if ms == 0 {
            return Err(Self::error(
                ErrorCode::DeadlineExceeded,
                "request deadline elapsed",
            ));
        }
        Ok(Duration::from_millis(ms))
    }

    /// Each `write` reports its completed byte count. Tokio's single-write
    /// future is cancellation-safe, so an interrupted write cannot hide a
    /// completed frame from this progress count.
    pub(crate) async fn write_request<W: AsyncWrite + Unpin>(
        &self,
        socket: &mut W,
        body: &[u8],
        budget: &CallBudget,
    ) -> Result<(), ApiError> {
        if body.is_empty() || body.len() > MAX_FRAME_BYTES {
            return Err(Self::error(
                ErrorCode::InvalidRequest,
                "invalid request frame length",
            ));
        }
        let remaining = self.remaining(budget)?;
        let deadline = tokio::time::Instant::now() + remaining;
        let prefix = (body.len() as u32).to_be_bytes();
        for mut part in [&prefix[..], body] {
            while !part.is_empty() {
                let wrote = tokio::select! {
                    result = tokio::time::timeout_at(deadline, socket.write(part)) => {
                        result
                            .map_err(|_| Self::error(ErrorCode::HostUnavailable, "incomplete request frame"))?
                            .map_err(|_| Self::error(ErrorCode::HostUnavailable, "incomplete request frame"))?
                    }
                    _ = budget.cancellation.cancelled() => return Err(Self::error(ErrorCode::HostUnavailable, "incomplete request frame")),
                };
                if wrote == 0 {
                    return Err(Self::error(
                        ErrorCode::HostUnavailable,
                        "incomplete request frame",
                    ));
                }
                part = &part[wrote..];
            }
        }
        Ok(())
    }

    pub async fn call_async(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.call_async_selected(command, None, budget).await
    }

    pub async fn call_async_with_output(
        &self,
        command: Command,
        output: &OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.call_async_selected(command, Some(output), budget)
            .await
    }

    async fn call_async_selected(
        &self,
        command: Command,
        output: Option<&OutputSpec>,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.exchange_selected(command, output, budget)
            .await
            .and_then(|result| result)
    }

    fn prepare_request(
        &self,
        command: Command,
        output: Option<&OutputSpec>,
    ) -> Result<(WireRequest, Vec<u8>), ApiError> {
        if let Some(output) = output {
            output
                .validate()
                .map_err(|detail| Self::error(ErrorCode::InvalidRequest, detail))?;
        }
        let request = WireRequest {
            version: PROTOCOL_VERSION,
            request_id: uuid::Uuid::new_v4().to_string(),
            expected_instance: self.expected_instance.to_string(),
            expected_boot: self.expected_boot.map(|boot| boot.to_string()),
            output: output.cloned(),
            command,
        };
        let body = encode_json(&request)
            .map_err(|_| Self::error(ErrorCode::InvalidRequest, "request exceeds frame limit"))?;
        Ok((request, body))
    }

    fn response_limit(command: &Command) -> usize {
        if crate::protocol::wire::automatic_response_request(command) {
            crate::protocol::wire::MAX_AUTOMATIC_RESPONSE_FRAME_BYTES - 4
        } else {
            MAX_FRAME_BYTES
        }
    }

    fn validate_response(
        &self,
        request: &WireRequest,
        response_bytes: &[u8],
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        let response: WireResponse = serde_json::from_slice(response_bytes).map_err(|_| {
            Self::error(
                ErrorCode::UnknownOutcome,
                "unknown outcome after request submission",
            )
        })?;
        if matches!(&request.command, Command::AutomaticBootstrap(_))
            && response.result.is_ok()
            && !crate::protocol::wire::automatic_response_family(&request.command, &response.result)
            || response_bytes.len() > MAX_FRAME_BYTES
                && !crate::protocol::wire::automatic_response_result(&response.result)
        {
            return Err(Self::error(
                ErrorCode::UnknownOutcome,
                "unknown outcome: response family mismatch",
            ));
        }
        if let Command::AutomaticBootstrap(expected) = &request.command {
            let actual = match &response.result {
                Ok(CommandResult::AutomaticBootstrap(result)) => Some(&result.identity),
                Ok(CommandResult::AutomaticBootstrapReserved(result)) => {
                    Some(&result.status.identity)
                }
                _ => None,
            };
            if actual.is_some_and(|actual| {
                match (
                    serde_json::to_vec(actual),
                    serde_json::to_vec(&expected.identity),
                ) {
                    (Ok(actual), Ok(expected)) => actual != expected,
                    _ => true,
                }
            }) {
                return Err(Self::error(
                    ErrorCode::UnknownOutcome,
                    "unknown outcome: automatic original mismatch",
                ));
            }
        }
        if let Err(error) = &response.result
            && error.code == ErrorCode::DaemonBootChanged
            && response.correlates_to(request, None)
        {
            // The daemon refused before dispatch: a definite rejection.
            return Ok(response.result);
        }
        let expected_boot = self.expected_boot.map(|boot| boot.to_string());
        let valid_boot = Uuid::parse_str(&response.daemon_boot)
            .is_ok_and(|boot| boot.to_string() == response.daemon_boot);
        if !valid_boot || !response.correlates_to(request, expected_boot.as_deref()) {
            return Err(Self::error(
                ErrorCode::UnknownOutcome,
                "unknown outcome: response identity mismatch",
            ));
        }
        Ok(response.result)
    }

    /// Outer error: the request was not sent, or its outcome is unknown.
    /// Inner result: the daemon's correlated, definitive answer.
    async fn exchange_selected(
        &self,
        command: Command,
        output: Option<&OutputSpec>,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        let (request, body) = self.prepare_request(command, output)?;
        let connect_budget = self.remaining(budget)?.min(Duration::from_secs(2));
        let mut socket = tokio::select! {
            result = tokio::time::timeout(connect_budget, UnixStream::connect(&self.path)) => {
                result.map_err(|_| Self::error(ErrorCode::HostUnavailable, "daemon connect timed out"))?
                    .map_err(|error| super::connect_error(&error, &self.path))?
            }
            _ = budget.cancellation.cancelled() => return Err(Self::error(ErrorCode::Cancelled, "request cancelled before connect")),
        };
        self.write_request(&mut socket, &body, budget).await?;
        let remaining = self.remaining(budget).map_err(|_| {
            Self::error(
                ErrorCode::UnknownOutcome,
                "unknown outcome after request submission",
            )
        })?;
        let deadline = tokio::time::Instant::now() + remaining;
        let response_limit = Self::response_limit(&request.command);
        let read = read_frame_with_limit(&mut socket, response_limit);
        tokio::pin!(read);
        let response_bytes = tokio::select! {
            result = &mut read => result.map_err(|_| Self::error(ErrorCode::UnknownOutcome, "unknown outcome after request submission"))?,
            _ = tokio::time::sleep_until(deadline) => return Err(Self::error(ErrorCode::UnknownOutcome, "unknown outcome after request submission")),
            _ = budget.cancellation.cancelled() => return Err(Self::error(ErrorCode::UnknownOutcome, "unknown outcome after request submission")),
        };
        self.validate_response(&request, &response_bytes)
    }

    fn connect_sync(
        &self,
        budget: &CallBudget,
        cancel_pipe: &WakePipe,
    ) -> Result<StdUnixStream, ApiError> {
        let connect_budget = self.remaining(budget)?.min(Duration::from_secs(2));
        let deadline = Instant::now() + connect_budget;
        let path_bytes = self.path.as_os_str().as_bytes();
        // SAFETY: an all-zero `sockaddr_un` is a valid initial value.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        if path_bytes.is_empty()
            || path_bytes.contains(&0)
            || path_bytes.len() >= addr.sun_path.len()
        {
            return Err(super::connect_error(
                &io::Error::from(io::ErrorKind::InvalidInput),
                &self.path,
            ));
        }
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (slot, byte) in addr.sun_path.iter_mut().zip(path_bytes) {
            *slot = *byte as libc::c_char;
        }
        // SAFETY: `socket(2)` takes no pointers; ownership passes to `OwnedFd` right after.
        let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        if raw < 0 {
            return Err(super::connect_error(
                &io::Error::last_os_error(),
                &self.path,
            ));
        }
        // SAFETY: `raw` is a fresh descriptor nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        set_nonblocking_cloexec(fd.as_raw_fd())
            .map_err(|error| super::connect_error(&error, &self.path))?;
        let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        loop {
            if budget.cancellation.is_cancelled() {
                return Err(Self::error(
                    ErrorCode::Cancelled,
                    "request cancelled before connect",
                ));
            }
            // SAFETY: `addr` is a valid `sockaddr_un` of `len` bytes for the call's duration.
            let rc = unsafe { libc::connect(fd.as_raw_fd(), (&raw const addr).cast(), len) };
            if rc == 0 {
                return Ok(StdUnixStream::from(fd));
            }
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EISCONN) => return Ok(StdUnixStream::from(fd)),
                Some(libc::EINTR) => continue,
                Some(libc::EINPROGRESS | libc::EALREADY) => {
                    match poll_fd(
                        fd.as_raw_fd(),
                        libc::POLLOUT,
                        cancel_pipe.read_fd(),
                        deadline,
                        &budget.cancellation,
                    )
                    .map_err(|error| super::connect_error(&error, &self.path))?
                    {
                        PollOutcome::Cancelled => {
                            return Err(Self::error(
                                ErrorCode::Cancelled,
                                "request cancelled before connect",
                            ));
                        }
                        PollOutcome::TimedOut => {
                            return Err(Self::error(
                                ErrorCode::HostUnavailable,
                                "daemon connect timed out",
                            ));
                        }
                        PollOutcome::Ready => {
                            let mut so_error: libc::c_int = 0;
                            let mut opt_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                            // SAFETY: `so_error` and `opt_len` are valid writable pointers.
                            let rc = unsafe {
                                libc::getsockopt(
                                    fd.as_raw_fd(),
                                    libc::SOL_SOCKET,
                                    libc::SO_ERROR,
                                    (&raw mut so_error).cast(),
                                    &raw mut opt_len,
                                )
                            };
                            if rc != 0 {
                                return Err(super::connect_error(
                                    &io::Error::last_os_error(),
                                    &self.path,
                                ));
                            }
                            if so_error == 0 {
                                return Ok(StdUnixStream::from(fd));
                            }
                            return Err(super::connect_error(
                                &io::Error::from_raw_os_error(so_error),
                                &self.path,
                            ));
                        }
                    }
                }
                // Linux answers a full `AF_UNIX` listen backlog with `EAGAIN`: wait briefly on the
                // cancellation pipe and retry until the connect budget expires.
                Some(libc::EAGAIN) => {
                    let retry_until = (Instant::now() + Duration::from_millis(10)).min(deadline);
                    if wait_cancel_until(cancel_pipe.read_fd(), retry_until, &budget.cancellation) {
                        return Err(Self::error(
                            ErrorCode::Cancelled,
                            "request cancelled before connect",
                        ));
                    }
                    if Instant::now() >= deadline {
                        return Err(Self::error(
                            ErrorCode::HostUnavailable,
                            "daemon connect timed out",
                        ));
                    }
                }
                _ => return Err(super::connect_error(&err, &self.path)),
            }
        }
    }

    fn write_request_sync(
        &self,
        socket: &mut StdUnixStream,
        body: &[u8],
        budget: &CallBudget,
        cancel_pipe: &WakePipe,
    ) -> Result<(), ApiError> {
        if body.is_empty() || body.len() > MAX_FRAME_BYTES {
            return Err(Self::error(
                ErrorCode::InvalidRequest,
                "invalid request frame length",
            ));
        }
        let remaining = self.remaining(budget)?;
        let deadline = Instant::now() + remaining;
        let prefix = (body.len() as u32).to_be_bytes();
        let raw = socket.as_raw_fd();
        for mut part in [&prefix[..], body] {
            while !part.is_empty() {
                if budget.cancellation.is_cancelled() {
                    return Err(Self::error(
                        ErrorCode::HostUnavailable,
                        "incomplete request frame",
                    ));
                }
                match socket.write(part) {
                    Ok(0) => {
                        return Err(Self::error(
                            ErrorCode::HostUnavailable,
                            "incomplete request frame",
                        ));
                    }
                    Ok(wrote) => part = &part[wrote..],
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        match poll_fd(
                            raw,
                            libc::POLLOUT,
                            cancel_pipe.read_fd(),
                            deadline,
                            &budget.cancellation,
                        ) {
                            Ok(PollOutcome::Ready) => continue,
                            _ => {
                                return Err(Self::error(
                                    ErrorCode::HostUnavailable,
                                    "incomplete request frame",
                                ));
                            }
                        }
                    }
                    Err(_) => {
                        return Err(Self::error(
                            ErrorCode::HostUnavailable,
                            "incomplete request frame",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn read_frame_sync(
        &self,
        socket: &mut StdUnixStream,
        limit: usize,
        budget: &CallBudget,
        cancel_pipe: &WakePipe,
    ) -> Result<Vec<u8>, ApiError> {
        let remaining = self.remaining(budget).map_err(|_| {
            Self::error(
                ErrorCode::UnknownOutcome,
                "unknown outcome after request submission",
            )
        })?;
        let deadline = Instant::now() + remaining;
        let mut len_buf = [0u8; 4];
        read_exact_sync(
            socket,
            &mut len_buf,
            cancel_pipe.read_fd(),
            deadline,
            &budget.cancellation,
        )?;
        let length = u32::from_be_bytes(len_buf) as usize;
        if length == 0 || length > limit {
            return Err(Self::error(
                ErrorCode::UnknownOutcome,
                "unknown outcome after request submission",
            ));
        }
        let mut body = vec![0u8; length];
        read_exact_sync(
            socket,
            &mut body,
            cancel_pipe.read_fd(),
            deadline,
            &budget.cancellation,
        )?;
        Ok(body)
    }

    fn exchange_selected_sync(
        &self,
        command: Command,
        output: Option<&OutputSpec>,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        let (request, body) = self.prepare_request(command, output)?;
        let cancel_pipe = Arc::new(WakePipe::new().map_err(|_| {
            Self::error(ErrorCode::HostUnavailable, "client cancel pipe unavailable")
        })?);
        let _cancel_sub = budget.cancellation.on_cancel(Arc::new({
            let pipe = Arc::clone(&cancel_pipe);
            move || pipe.wake()
        }));
        let mut socket = self.connect_sync(budget, &cancel_pipe)?;
        self.write_request_sync(&mut socket, &body, budget, &cancel_pipe)?;
        let response_limit = Self::response_limit(&request.command);
        let response_bytes =
            self.read_frame_sync(&mut socket, response_limit, budget, &cancel_pipe)?;
        self.validate_response(&request, &response_bytes)
    }

    /// Like `call_with_output`, but keeps a correlated daemon rejection
    /// (inner `Err`) distinct from a transport failure or unknown outcome.
    pub fn call_with_output_definitive(
        &self,
        command: Command,
        output: &OutputSpec,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        self.exchange_selected_sync(command, Some(output), budget)
    }

    /// Like `call`, but keeps a correlated daemon rejection distinct from a
    /// transport failure or unknown outcome.
    pub fn call_definitive(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        self.exchange_selected_sync(command, None, budget)
    }

    pub fn call_with_output(
        &self,
        command: Command,
        output: &OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        self.exchange_selected_sync(command, Some(output), budget)
            .and_then(|result| result)
    }
}
impl LocalClient for LocalSocketClient {
    fn supports_capability(&self, name: &str, budget: &CallBudget) -> bool {
        self.capabilities(budget).supports(name)
    }
    fn call(&self, command: Command, budget: &CallBudget) -> Result<CommandResult, ApiError> {
        self.exchange_selected_sync(command, None, budget)
            .and_then(|result| result)
    }
    fn call_with_output(
        &self,
        command: Command,
        output: &OutputSpec,
        budget: &CallBudget,
    ) -> Result<CommandResult, ApiError> {
        LocalSocketClient::call_with_output(self, command, output, budget)
    }
    fn call_definitive(
        &self,
        command: Command,
        budget: &CallBudget,
    ) -> Result<Result<CommandResult, ApiError>, ApiError> {
        LocalSocketClient::call_definitive(self, command, budget)
    }
}

struct WakePipe {
    read: OwnedFd,
    write: OwnedFd,
}
impl WakePipe {
    fn new() -> io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-int buffer for `pipe(2)`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe(2)` returned two fresh descriptors nothing else owns.
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        set_nonblocking_cloexec(read.as_raw_fd())?;
        set_nonblocking_cloexec(write.as_raw_fd())?;
        Ok(Self { read, write })
    }
    fn read_fd(&self) -> RawFd {
        self.read.as_raw_fd()
    }
    fn wake(&self) {
        let byte = [1u8; 1];
        loop {
            // SAFETY: `byte` is 1 readable byte and `self.write` is open while `self` is alive.
            let rc = unsafe { libc::write(self.write.as_raw_fd(), byte.as_ptr().cast(), 1) };
            if rc >= 0 {
                break;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
    }
}

fn set_nonblocking_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl` on an owned descriptor takes no pointers.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags < 0 || libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

enum PollOutcome {
    Ready,
    TimedOut,
    Cancelled,
}

fn poll_timeout_ms(deadline: Instant) -> Option<libc::c_int> {
    let now = Instant::now();
    if now >= deadline {
        return None;
    }
    let remaining_ms = deadline.duration_since(now).as_millis();
    Some(if remaining_ms == 0 {
        1
    } else {
        remaining_ms.min(libc::c_int::MAX as u128) as libc::c_int
    })
}

fn poll_fd(
    fd: RawFd,
    events: libc::c_short,
    cancel_fd: RawFd,
    deadline: Instant,
    cancellation: &crate::protocol::time::Cancellation,
) -> io::Result<PollOutcome> {
    loop {
        if cancellation.is_cancelled() {
            return Ok(PollOutcome::Cancelled);
        }
        let Some(timeout_ms) = poll_timeout_ms(deadline) else {
            return Ok(PollOutcome::TimedOut);
        };
        let mut fds = [
            libc::pollfd {
                fd,
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: cancel_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` points to 2 valid `pollfd` entries for the duration of `poll`.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            if Instant::now() >= deadline {
                return Ok(PollOutcome::TimedOut);
            }
            continue;
        }
        if cancellation.is_cancelled() || fds[1].revents != 0 {
            return Ok(PollOutcome::Cancelled);
        }
        if fds[0].revents != 0 {
            return Ok(PollOutcome::Ready);
        }
    }
}

fn wait_cancel_until(
    cancel_fd: RawFd,
    deadline: Instant,
    cancellation: &crate::protocol::time::Cancellation,
) -> bool {
    loop {
        if cancellation.is_cancelled() {
            return true;
        }
        let Some(timeout_ms) = poll_timeout_ms(deadline) else {
            return false;
        };
        let mut pfd = libc::pollfd {
            fd: cancel_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid `pollfd` for the duration of `poll`.
        let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
        if rc < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return cancellation.is_cancelled() || (rc > 0 && pfd.revents != 0);
    }
}

fn read_exact_sync(
    socket: &mut StdUnixStream,
    mut dst: &mut [u8],
    cancel_fd: RawFd,
    deadline: Instant,
    cancellation: &crate::protocol::time::Cancellation,
) -> Result<(), ApiError> {
    let unknown = || {
        ApiError::new(
            ErrorCode::UnknownOutcome,
            "unknown outcome after request submission",
        )
    };
    let raw = socket.as_raw_fd();
    while !dst.is_empty() {
        if cancellation.is_cancelled() {
            return Err(unknown());
        }
        match socket.read(dst) {
            Ok(0) => return Err(unknown()),
            Ok(read) => dst = &mut dst[read..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                match poll_fd(raw, libc::POLLIN, cancel_fd, deadline, cancellation) {
                    Ok(PollOutcome::Ready) => continue,
                    _ => return Err(unknown()),
                }
            }
            Err(_) => return Err(unknown()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::results::CapabilityList;

    // Kills: a cache that keeps a failed first read, so a long-lived process never sees the
    // daemon's capabilities, or one that drops a definitive no and asks on every call.
    #[test]
    fn only_a_list_or_a_definitive_no_is_cached() {
        let list = Ok(CommandResult::Capabilities(CapabilityList {
            capabilities: Vec::new(),
        }));
        assert!(cacheable(&list));
        for code in [ErrorCode::UnknownWireVersion, ErrorCode::Unsupported] {
            assert!(cacheable(&Err(ApiError::new(code, "old"))));
        }
        for code in [
            ErrorCode::HostUnavailable,
            ErrorCode::DeadlineExceeded,
            ErrorCode::ServiceBusy,
            ErrorCode::UnknownOutcome,
        ] {
            assert!(!cacheable(&Err(ApiError::new(code, "failed"))));
        }
        assert!(!cacheable(&Ok(CommandResult::SeatResolved(
            crate::protocol::ids::SeatId::new("s")
        ))));
    }

    #[cfg(feature = "test-support")]
    mod sync_transport_tests {
        use super::*;
        use crate::app::SystemClock;
        use crate::protocol::time::{Cancellation, MonoInstant};
        use std::os::unix::net::UnixListener as StdUnixListener;

        #[tokio::test]
        async fn sync_call_works_inside_tokio_runtime_without_nested_panic() {
            let dir = crate::test_support::scratch::temp_path(format!(
                "ht-local-sync-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("d.sock");
            let listener = StdUnixListener::bind(&path).unwrap();
            let instance = crate::node::NodeUuid::new_v4();
            let boot = Uuid::new_v4();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut len_buf = [0u8; 4];
                stream.read_exact(&mut len_buf).unwrap();
                let len = u32::from_be_bytes(len_buf) as usize;
                let mut req_buf = vec![0u8; len];
                stream.read_exact(&mut req_buf).unwrap();
                let req = WireRequest::decode(&req_buf).unwrap();
                let resp = WireResponse {
                    version: PROTOCOL_VERSION,
                    request_id: req.request_id,
                    instance: instance.to_string(),
                    daemon_boot: boot.to_string(),
                    result: Ok(CommandResult::Capabilities(CapabilityList {
                        capabilities: vec!["test.cap".into()],
                    })),
                };
                let body = serde_json::to_vec(&resp).unwrap();
                stream
                    .write_all(&(body.len() as u32).to_be_bytes())
                    .unwrap();
                stream.write_all(&body).unwrap();
            });
            let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
            let client = LocalSocketClient::new(path.clone(), clock.clone(), instance, Some(boot));
            let budget = CallBudget {
                deadline: MonoInstant(clock.monotonic_now().0 + 2_000),
                cancellation: Cancellation::default(),
            };
            // Direct sync call inside #[tokio::test] must not panic from nested runtime construction.
            let result = client
                .call_definitive(Command::Capabilities, &budget)
                .unwrap()
                .unwrap();
            assert!(matches!(
                result,
                CommandResult::Capabilities(list) if list.capabilities == vec!["test.cap".to_string()]
            ));
            server.join().unwrap();
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn sync_cancellation_before_connect_and_during_read() {
            let dir = crate::test_support::scratch::temp_path(format!(
                "ht-local-cancel-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("d.sock");
            let listener = StdUnixListener::bind(&path).unwrap();
            let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
            let client = LocalSocketClient::new(
                path.clone(),
                clock.clone(),
                crate::node::NodeUuid::new_v4(),
                None,
            );

            let pre_cancelled = Cancellation::default();
            pre_cancelled.cancel();
            let pre_err = client
                .call_definitive(
                    Command::Health,
                    &CallBudget {
                        deadline: MonoInstant(clock.monotonic_now().0 + 2_000),
                        cancellation: pre_cancelled,
                    },
                )
                .unwrap_err();
            assert_eq!(pre_err.code, ErrorCode::Cancelled);

            let cancellation = Cancellation::default();
            let cancel_trigger = cancellation.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut len_buf = [0u8; 4];
                stream.read_exact(&mut len_buf).unwrap();
                let len = u32::from_be_bytes(len_buf) as usize;
                let mut req_buf = vec![0u8; len];
                stream.read_exact(&mut req_buf).unwrap();
                tx.send(()).unwrap();
                // Hold stream open briefly while client observes cancellation.
                std::thread::sleep(Duration::from_millis(150));
                drop(stream);
            });
            let canceller = std::thread::spawn(move || {
                rx.recv().unwrap();
                cancel_trigger.cancel();
            });
            let started = Instant::now();
            let err = client
                .call_definitive(
                    Command::Health,
                    &CallBudget {
                        deadline: MonoInstant(clock.monotonic_now().0 + 5_000),
                        cancellation,
                    },
                )
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::UnknownOutcome);
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "cancellation during read took too long: {:?}",
                started.elapsed()
            );
            canceller.join().unwrap();
            server.join().unwrap();
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn sync_incomplete_write_is_pre_submission_error() {
            let (mut writer, reader) = StdUnixStream::pair().unwrap();
            set_nonblocking_cloexec(writer.as_raw_fd()).unwrap();
            let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
            let client = LocalSocketClient::new(
                PathBuf::new(),
                clock.clone(),
                crate::node::NodeUuid::new_v4(),
                None,
            );
            let cancellation = Cancellation::default();
            let budget = CallBudget {
                deadline: MonoInstant(clock.monotonic_now().0 + 2_000),
                cancellation: cancellation.clone(),
            };
            let cancel_pipe = Arc::new(WakePipe::new().unwrap());
            let _sub = cancellation.on_cancel(Arc::new({
                let pipe = Arc::clone(&cancel_pipe);
                move || pipe.wake()
            }));
            let mut reader = reader;
            let body = vec![b'x'; MAX_FRAME_BYTES];
            let canceller = std::thread::spawn(move || {
                // Wait until write_request_sync has put an incomplete frame prefix on the wire
                // before cancelling, and keep the peer open until after the write returns.
                let mut prefix_and_one = [0u8; 5];
                reader.read_exact(&mut prefix_and_one).unwrap();
                cancellation.cancel();
                reader
            });
            let started = Instant::now();
            let err = client
                .write_request_sync(&mut writer, &body, &budget, &cancel_pipe)
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::HostUnavailable);
            assert!(started.elapsed() < Duration::from_secs(1));
            let reader = canceller.join().unwrap();
            drop(reader);
        }
    }
}
