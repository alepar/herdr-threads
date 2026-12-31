"""Owned stdlib Hermes callback bridge; offered context is not native/model delivery.

Only initialized, already-loaded native APIs are observed. ONE refresh thread
holds the startup identity and registration contextvars for its lifetime. Its
native reads are uncancellable, outside callbacks, and may hang. No replacement
is started while that thread lives, even across native plugin module eviction.
Callbacks read a nonblocking snapshot: pending/failure/unknown/age>5s skips Rust.
Refreshes are at least 1s after completion. Unload invalidates publication and
signals stop, joining for at most 50ms; it cannot claim a blocked native read
stopped. Neither config observations nor source changes refresh startup identity.
"""
from collections import OrderedDict
import contextvars
import hashlib
import json
import logging
import math
import os
from pathlib import Path
import selectors
import shlex
import subprocess
import sys
import threading
import time
import types
import unicodedata
import uuid

# `on_session_end` fires after every turn, so it is deliberately not here: the top-level end event
# is `on_session_finalize` (session teardown). `subagent_start`/`subagent_stop` report a delegate
# child (`session_id` or `child_session_id` is the child, `parent_session_id` its parent).
HOOKS = ("pre_llm_call", "post_tool_call", "on_session_start", "on_session_reset",
         "on_session_finalize", "subagent_start", "subagent_stop")
CHILD_EVENTS = ("subagent_start", "subagent_stop")
IDS = ("platform", "session_id", "parent_session_id", "task_id", "turn_id", "tool_call_id", "api_request_id")
SLOT = "_herdr_threads_hermes_reader_schema1"
LOG = logging.getLogger(__name__)
# Hermes 0.22.1+ filters HERDR_THREADS_CONTINUITY_KEY on both sides, so it stays empty for a gateway session.
PANE_ENV = ("HERDR_PANE_ID", "HERDR_ENV", "HERDR_THREADS_SEAT_NAME", "HERDR_THREADS_SEAT_READONLY",
            "HC_TERMINAL_ID", "HC_TERMINAL_SOCKET", "HERDR_THREADS_CONTINUITY_KEY",
            "HERDR_THREADS_CHILD", "HERDR_THREADS_CHILD_LABEL",
            "SUPER_WF_PARENT", "SUPER_WF_HANDLE")
# The once-per-session notice of a gateway session whose client sent no pane (no hook runs for it).
# Setup helps only a client that runs in a Herdr pane, so the remedy is conditional (114 bytes).
NO_PANE_NOTICE = 'herdr-threads: no pane; in a Herdr pane, ask your user to run "herdr-threads setup hermes" and start a new session'
PROFILE_NAME = frozenset("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-")


def no_pane_notice(profile):
    """NO_PANE_NOTICE for the gateway's profile: the default profile needs no flag, a named one
    names itself (" --profile NAME", 10 bytes plus the name), an unknown one the placeholder
    (" [--profile NAME]", 17 bytes)."""
    if profile == "default":
        return NO_PANE_NOTICE
    flag = (f" --profile {profile}" if isinstance(profile, str) and 0 < len(profile) <= 64
            and set(profile) <= PROFILE_NAME and not profile.startswith("-") else " [--profile NAME]")
    return NO_PANE_NOTICE.replace("setup hermes", "setup hermes" + flag, 1)
CHILD_RESTRICTION = "Subagent session: you may send messages (--parent or --seat for 1:1; pass --as <b_id> when given) and ACK only receipts addressed to your session. Complete hook/inbox deliveries auto-ACK your own receipts only. Seat actions (join, leave, accept, reject, invite, config, retire, handoff, --relays-user) require top-level. Use 1:1 only for replies you will wait on."
# First 16 SHA-256 hex chars of sorted compact JSON of the normalized schema
# declaration in testdata/callbacks.json. This identifies transport, not the
# downstream domain descriptor/qualification or native measurement.
BRIDGE_CONTRACT = "78669955a7b170ed"


def opaque(value, empty=False, limit=256):
    return (isinstance(value, str) and (empty or bool(value))
            and len(value.encode("utf-8")) <= limit
            and not any(unicodedata.category(c) == "Cc" for c in value))


def strict_json(raw):
    def pairs(items):
        result = {}
        for key, value in items:
            if key in result:
                raise ValueError("duplicate field")
            result[key] = value
        return result
    def constant(_):
        raise ValueError("nonfinite JSON")
    return json.loads(raw, object_pairs_hook=pairs, parse_constant=constant)


def origin(module):
    file = getattr(module, "__file__", None)
    spec = getattr(getattr(module, "__spec__", None), "origin", None)
    if not file or not spec or not os.path.isabs(file) or not os.path.isabs(spec):
        raise ValueError("origin_unavailable")
    resolved = Path(file).resolve(strict=True)
    if resolved != Path(spec).resolve(strict=True):
        raise ValueError("origin_mismatch")
    return resolved


class NativeProvider:
    """Observe APIs in the native initialization context, never bootstrap or import.

    API/module references captured before the worker starts. Profile/home and
    origins are observed there; no global HOME/HERMES_HOME or sys.path mutation.
    No plugin discovery, auth/model accessor or prelaunch diagnostic is used.
    """
    def __init__(self, ctx, asset):
        self.asset = asset
        self.captured_home = None
        self.modules = {name: sys.modules.get(name) for name in (
            "hermes_bootstrap", "hermes_constants", "hermes_cli.profiles",
            "hermes_cli.version_info", "hermes_cli.config", "hermes_cli.plugins")}
        plugins = self.modules["hermes_cli.plugins"]
        if (plugins is None or not isinstance(ctx, getattr(plugins, "PluginContext", ()))
                or not callable(getattr(ctx, "register_hook", None))
                or not callable(getattr(ctx, "on_unload", None))):
            raise ValueError("native_context_unavailable")
        self.version_api = getattr(self.modules["hermes_cli.version_info"], "get_version_info", None)
        self.profile_api = getattr(self.modules["hermes_cli.profiles"], "current_profile_name", None)
        self.resolve_profile_api = getattr(self.modules["hermes_cli.profiles"], "resolve_profile_env", None)
        self.home_api = getattr(self.modules["hermes_constants"], "get_hermes_home", None)
        config_module = self.modules["hermes_cli.config"]
        self.config_api = getattr(config_module, "load_config_readonly", None)
        self.failed_type = getattr(config_module, "FailedConfigRead", None)
        if (not all(callable(api) for api in (self.version_api, self.profile_api,
                                             self.resolve_profile_api, self.home_api, self.config_api))
                or not isinstance(self.failed_type, type)):
            raise ValueError("native_api_unavailable")

    def capture(self):
        root = origin(self.modules["hermes_bootstrap"]).parent
        origins = {name: str(origin(module)) for name, module in self.modules.items()}
        for name, path in origins.items():
            expected_parent = root / "hermes_cli" if name.startswith("hermes_cli.") else root
            if Path(path).parent != expected_parent:
                raise ValueError("origin_mismatch")
        if not os.path.isabs(sys.executable):
            raise ValueError("interpreter_unavailable")
        interpreter = str(Path(sys.executable).resolve(strict=True))
        home = self.home_api()
        lexical_home = str(home)
        profile = self.profile_api(default=None)
        if not opaque(profile) or profile == "custom":
            raise ValueError("profile_unavailable")
        resolved_home = self.resolve_profile_api(profile)
        if (not os.path.isabs(lexical_home) or lexical_home != str(resolved_home)
                or Path(home).resolve(strict=True) != self.asset.parent.parent.resolve(strict=True)):
            raise ValueError("profile_mismatch")
        self.captured_home = lexical_home
        info = self.version_api()
        source = getattr(info, "source", None)
        if (not isinstance(source, str) or source not in (
                "build", "commit-build", "ci", "docker", "fallback", "git", "local", "nix")):
            raise ValueError("identity_unavailable")
        descriptor = {"release_version": None, "source": source,
                      "base_version": info.base_version, "derived_version": info.derived_version,
                      "commit": info.commit, "dirty": info.dirty, "distance": info.distance}
        for key in ("base_version", "derived_version"):
            if not opaque(descriptor[key], limit=128):
                raise ValueError("identity_unavailable")
        for key in ("release_version", "commit"):
            value = descriptor[key]
            if value is not None and not opaque(value, limit=128):
                raise ValueError("identity_unavailable")
        commit = descriptor["commit"]
        if source == "git" and (commit is None or descriptor["distance"] is None):
            raise ValueError("identity_unavailable")
        if commit is not None and (len(commit) != 40 or any(c not in "0123456789abcdef" for c in commit)):
            raise ValueError("identity_unavailable")
        if (type(descriptor["dirty"]) is not bool or
                (descriptor["distance"] is not None and
                 (type(descriptor["distance"]) is not int or not 0 <= descriptor["distance"] <= 4294967295))):
            raise ValueError("identity_unavailable")
        canonical = json.dumps({**descriptor, "schema_version": 1}, sort_keys=True,
                               separators=(",", ":"), ensure_ascii=False).encode()
        identity = {"key": "build:" + hashlib.sha256(canonical).hexdigest(), **descriptor}
        return identity, {"identity_provenance": "startup_captured_identity",
                          "api_contract": "initialized_plugin_context_schema1",
                          "interpreter": interpreter, "module_origins": origins,
                          "profile": profile, "lexical_home": lexical_home,
                          "physical_home": str(Path(home).resolve(strict=True))}

    def observe_timeout(self):
        if str(self.home_api()) != self.captured_home:
            return None, "profile_unavailable"
        config = self.config_api()
        if str(self.home_api()) != self.captured_home:
            return None, "profile_unavailable"
        # No raw errors/config leave the API call; fallback provenance is unknown.
        if isinstance(config, self.failed_type):
            return None, "failed_config_read"
        if not isinstance(config, dict):
            return None, "unknown"
        plugins = config.get("plugins")
        raw = plugins.get("hook_callback_timeout") if isinstance(plugins, dict) else None
        if raw is None:
            return 30.0, "ok"
        # Pinned native float/default/clamp semantics, only for a successful read.
        try:
            value = float(raw)
        except (TypeError, ValueError, OverflowError):
            return 30.0, "ok"
        if not math.isfinite(value):
            return None, "unknown"
        if value < 0:
            value = 30.0
        return min(value, 600.0), "ok"


class Reader:
    """Single context-preserving worker; callback snapshots never wait for native I/O."""
    def __init__(self, provider):
        self.provider = provider
        self.lock = threading.Lock()
        self.stop = threading.Event()
        self.wake = threading.Event()
        self.identity = None
        self.identity_provenance = "startup_captured_identity"
        self.startup = None
        self.quality = "unknown"
        self.fallback = None
        self.pending = True
        self.observed_timeout = None
        self.observed_at = 0
        self.next_refresh = 0
        self.valid = True
        self.generation = 1
        native_context = contextvars.copy_context()
        self.thread = threading.Thread(target=native_context.run, args=(self.run,),
                                       name="herdr-threads-hermes-native-reader", daemon=True)

    def run(self):
        try:
            identity, startup = self.provider.capture()
        except Exception:
            with self.lock:
                self.pending = False
                self.quality = "identity_unavailable"
            return
        with self.lock:
            if not self.valid:
                return
            self.identity = identity
            self.startup = startup
        while not self.stop.is_set():
            delay = max(0, self.next_refresh - time.monotonic())
            if delay:
                self.wake.wait(delay)
                self.wake.clear()
                continue
            with self.lock:
                if not self.valid:
                    return
                self.pending = True
                generation = self.generation
            started = time.monotonic()
            try:
                timeout, quality = self.provider.observe_timeout()
            except Exception:
                timeout, quality = None, "read_error"
            finished = time.monotonic()
            with self.lock:
                if not self.valid or generation != self.generation or self.stop.is_set():
                    return
                # A read older than the stale bound cannot become a fresh observation
                # simply because it finally completed; there is no atomic read proof.
                self.observed_at = started
                self.observed_timeout = timeout
                self.quality = quality
                self.pending = False
                self.next_refresh = finished + 1.0

    def snapshot(self):
        if not self.lock.acquire(blocking=False):
            return None
        try:
            age = time.monotonic() - self.observed_at
            if (self.stop.is_set() or not self.valid or self.pending or self.quality != "ok" or self.identity is None
                    or self.observed_timeout is None or age < 0 or age > 5):
                return None
            return {"timeout_seconds": self.observed_timeout,
                    "age_seconds": age, "provenance": "official_effective_config_observation",
                    "identity": self.identity, "generation": self.generation,
                    "startup_capture": self.startup}
        finally:
            self.lock.release()

    def close(self):
        # stop is checked even when publication lock is contended. No unbounded
        # join, forced thread cancellation or replacement of a still-live reader.
        self.stop.set()
        self.wake.set()
        if self.lock.acquire(blocking=False):
            try:
                self.valid = False
                self.generation += 1
            finally:
                self.lock.release()
        if self.thread is not threading.current_thread():
            self.thread.join(.05)


def reserve_reader(provider):
    # An OWNED module namespace survives the native loader evicting its plugin
    # module. No Hermes or stdlib module is modified. Reserve/start under one
    # nonblocking lock so concurrent registers cannot each start a worker.
    candidate = types.ModuleType(SLOT)
    candidate.lock = threading.Lock()
    candidate.reader = None
    slot = sys.modules.setdefault(SLOT, candidate)
    if not slot.lock.acquire(blocking=False):
        return None
    try:
        if slot.reader is not None:
            if slot.reader.thread.is_alive():
                return None
            previous = getattr(slot.reader, "bridge", None)
            if previous is not None:
                if not previous.closed:
                    return None
                if not previous.child_lock.acquire(blocking=False):
                    return None
                try:
                    child = previous.unreaped_child
                    if child is not None and child.poll() is None:
                        return None
                finally:
                    previous.child_lock.release()
        reader = Reader(provider)
        reader.slot = slot
        slot.reader = reader
        reader.thread.start()
        return reader
    finally:
        slot.lock.release()


def read_settings(asset):
    with (asset / "bridge_config.json").open("rb") as stream:
        raw = stream.read(65537)
    if len(raw) > 65536:
        raise ValueError("config_too_large")
    settings = strict_json(raw)
    # foreign_session_env (the other harnesses' session variables) is absent in an older install.
    if (not isinstance(settings, dict) or set(settings) - {"foreign_session_env"} != {
            "schema_version", "rust_executable", "state_root", "host_endpoint",
            "bridge_schema_version", "installation_token"}
            or type(settings["schema_version"]) is not int or settings["schema_version"] != 1
            or type(settings["bridge_schema_version"]) is not int or settings["bridge_schema_version"] != 1
            or not opaque(settings["installation_token"])):
        raise ValueError("config_unavailable")
    for key in ("rust_executable", "state_root", "host_endpoint"):
        if not opaque(settings[key], limit=4096) or not os.path.isabs(settings[key]):
            raise ValueError("config_unavailable")
    foreign = settings.setdefault("foreign_session_env", [])
    if (not isinstance(foreign, list) or len(foreign) > 64
            or any(not opaque(name, limit=128) or name in PANE_ENV or name.upper().startswith("HERMES_")
                   for name in foreign)):
        raise ValueError("config_unavailable")
    return settings


def session_pane():
    """The bound session client's pane values (name -> str, None for a name it did not send), False
    when that client sent no pane, None when no client env is bound (classic CLI, or unbound)."""
    scope = sys.modules.get("agent.session_client_env")
    bound = getattr(scope, "bound_client_env", None)
    client = bound() if callable(bound) else None
    if not isinstance(client, dict):
        return None
    if not (opaque(client.get("HERDR_PANE_ID")) or opaque(client.get("HERDR_THREADS_SEAT_NAME"))
            or (opaque(client.get("HC_TERMINAL_ID")) and opaque(client.get("HC_TERMINAL_SOCKET")))):
        return False
    return {key: client[key] if isinstance(client.get(key), str) else None for key in PANE_ENV}


def pane_env():
    """The hook child's environment: None inherits ours, a dict names the session's pane, False refuses.

    The hook reads its pane only from HERDR_PANE_ID/HERDR_ENV (src/cli/hook.rs HookEnv). A classic
    CLI process is its pane's own, so it passes its environment on. In the shared gateway (Hermes
    0.22.1+) os.environ is the gateway's, inherited from whichever pane started it; there the pane
    (or its named seat, HERDR_THREADS_SEAT_NAME, or its herdr-core terminal,
    HC_TERMINAL_ID with HC_TERMINAL_SOCKET; neither needs a pane) comes only from the session's
    client environment, which Hermes binds for that session's turns
    (agent.session_client_env, carried by terminal.client_env_passthrough). A gateway turn without
    one refuses rather than claim the gateway's pane. The native module is observed, never imported.
    """
    pane = session_pane()
    if pane is False:
        return False
    if pane is not None:
        env = {key: value for key, value in os.environ.items() if key not in PANE_ENV}
        env.update({key: value for key, value in pane.items() if value is not None})
        return env
    if os.environ.get("_HERMES_GATEWAY") == "1":
        return False
    return None


def shape(kwargs):
    def kind(value):
        if value is None: return "null"
        if isinstance(value, str): return "string"
        if isinstance(value, bool): return "boolean"
        if isinstance(value, (int, float)): return "number"
        if isinstance(value, dict): return "object"
        if isinstance(value, (list, tuple)): return "array"
        return "other"
    return {key: {"presence": "present" if key in kwargs else "missing",
                  "type": kind(kwargs[key]) if key in kwargs else "absent"} for key in IDS}


class Sessions:
    """Per-session pane values for the session's tool subprocesses (``ctx.register_session_env``).

    In the gateway every session's tools inherit the gateway's pane, so the resolver gives a session
    the pane its client sent. Hermes calls the resolver inside the executing turn's client env scope
    (the tool spawn's own context), so the bound client env decides first: its pane, or every pane
    name unset when it names none; the resolver records that pane under the id it was asked for, so
    a mid-turn compression's rotated session id resolves later too. Only with no client env bound
    (a background job outside the turn) does the table recorded by the session's hooks answer: a
    delegated child, or a compression or branch successor, resolves to its parent, and a session
    with no recorded pane gets every pane name unset. A classic CLI process is its pane's own:
    nothing is recorded and no pane name is touched. The other harnesses' session variables are
    never a Hermes session's own, so they are always unset.
    """
    LIMIT = 256

    def __init__(self, foreign):
        self.lock = threading.Lock()
        self.panes = OrderedDict()  # top-level session -> pane values
        self.parents = OrderedDict()  # delegated child session -> parent session
        self.noticed = OrderedDict()  # sessions already shown NO_PANE_NOTICE
        self.foreign = tuple(foreign)
        self.names = PANE_ENV + self.foreign

    def put(self, table, key, value):
        with self.lock:
            table[key] = value
            table.move_to_end(key)
            while len(table) > self.LIMIT:
                table.popitem(last=False)

    def observe(self, name, kwargs):
        """Record what a callback says about its session; never raises, never blocks for long."""
        try:
            if name in CHILD_EVENTS:
                child = kwargs.get("child_session_id", kwargs.get("session_id"))
                parent = kwargs.get("parent_session_id")
                if opaque(child) and opaque(parent) and child != parent:
                    if name == "subagent_start":
                        self.put(self.parents, child, parent)
                    else:
                        with self.lock:
                            self.parents.pop(child, None)
                return
            session, platform = kwargs.get("session_id"), kwargs.get("platform")
            if not opaque(session):
                return
            if platform == "subagent":
                parent = kwargs.get("parent_session_id")
                if name == "pre_llm_call" and opaque(parent) and parent != session:
                    self.put(self.parents, session, parent)
            elif platform in (None, "", "cli"):
                if name == "on_session_finalize":
                    with self.lock:
                        self.panes.pop(session, None)
                        self.parents.pop(session, None)
                        self.noticed.pop(session, None)
                    return
                parent = kwargs.get("parent_session_id")
                if name == "pre_llm_call" and opaque(parent) and parent != session:
                    # A compression or branch successor continues its predecessor's session.
                    self.put(self.parents, session, parent)
                pane = session_pane()
                if isinstance(pane, dict):
                    self.put(self.panes, session, pane)
                elif pane is False:
                    # The session's client now sends no pane: never serve the stale one.
                    with self.lock:
                        self.panes.pop(session, None)
        except Exception:
            pass

    def notice(self, session):
        """True only the first time it is asked for a session."""
        with self.lock:
            if session in self.noticed:
                return False
        self.put(self.noticed, session, True)
        return True

    def resolve(self, session_id):
        try:
            values = dict.fromkeys(self.foreign)
            bound = session_pane()
            if bound is False:
                # The executing turn's client sent no pane: never the gateway's or a stale one.
                if opaque(session_id):
                    with self.lock:
                        self.panes.pop(session_id, None)
                values.update(dict.fromkeys(PANE_ENV))
                return values
            if isinstance(bound, dict):
                if opaque(session_id):
                    self.put(self.panes, session_id, bound)
                values.update(bound)
                return values
            with self.lock:
                session, hops = session_id, 0
                while session not in self.panes and session in self.parents and hops < 8:
                    session, hops = self.parents[session], hops + 1
                pane = self.panes.get(session)
            if pane is not None:
                values.update(pane)
            elif os.environ.get("_HERMES_GATEWAY") == "1":
                values.update(dict.fromkeys(PANE_ENV))
            return values
        except Exception:
            return None


class Bridge:
    """Metadata/role projection only; Rust owns durable lifecycle and all authority."""
    def __init__(self, settings, reader):
        self.settings = settings
        self.reader = reader
        self.sessions = Sessions(settings.get("foreign_session_env", ()))
        self.role_lock = threading.Lock()
        self.roles = OrderedDict()
        self.entry_lock = threading.Lock()
        self.child_lock = threading.Lock()
        self.sequence = 0
        self.nonce = str(uuid.uuid4())
        self.closed = False
        self.closing = False
        self.unreaped_child = None

    def close(self):
        # A contended launch/child keeps this reservation. Returning False means
        # close is still pending, never that an unresolved spawn has stopped.
        if not self.closing:
            self.closing = True
            if self.reader is not None:
                self.reader.close()
        if self.reader is None:
            self.closed = True
            return True
        slot = self.reader.slot
        if not slot.lock.acquire(blocking=False):
            return False
        try:
            if not self.child_lock.acquire(blocking=False):
                return False
            try:
                child = self.unreaped_child
                if child is not None and child.poll() is None:
                    return False
                self.closed = True
                return True
            finally:
                self.child_lock.release()
        finally:
            slot.lock.release()

    def remember_role(self, session, turn, role, now):
        if not self.role_lock.acquire(blocking=False):
            return False
        try:
            # At most 128 entries; purge is bounded and atomic with insertion.
            for key, (_, last) in list(self.roles.items()):
                if now - last > 600:
                    del self.roles[key]
            key = (session, turn)
            self.roles[key] = (role, now)
            self.roles.move_to_end(key)
            while len(self.roles) > 128:
                self.roles.popitem(last=False)
            return True
        finally:
            self.role_lock.release()

    def associated(self, session, turn, now):
        if not self.role_lock.acquire(blocking=False):
            return False
        try:
            key = (session, turn)
            hit = self.roles.get(key)
            if hit is None or hit[0] != "top" or now - hit[1] > 600:
                self.roles.pop(key, None)
                return False
            self.roles[key] = ("top", now)
            self.roles.move_to_end(key)
            return True
        finally:
            self.role_lock.release()

    def reset_roles(self, session):
        if not self.role_lock.acquire(blocking=False):
            return False
        try:
            for key in list(self.roles):
                if key[0] == session:
                    del self.roles[key]
            return True
        finally:
            self.role_lock.release()

    def pre_llm_call(self, **kwargs):
        return self.callback("pre_llm_call", kwargs)

    def post_tool_call(self, **kwargs):
        return self.callback("post_tool_call", kwargs)

    def on_session_start(self, **kwargs):
        return self.callback("on_session_start", kwargs)

    def on_session_reset(self, **kwargs):
        return self.callback("on_session_reset", kwargs)

    def on_session_finalize(self, **kwargs):
        return self.callback("on_session_finalize", kwargs)

    def subagent_start(self, **kwargs):
        return self.callback("subagent_start", kwargs)

    def subagent_stop(self, **kwargs):
        return self.callback("subagent_stop", kwargs)

    def callback(self, name, kwargs):
        self.sessions.observe(name, kwargs)
        try:
            return self._callback(name, kwargs)
        except Exception:
            return None  # no exception body/config/user/tool content is logged

    def _callback(self, name, kwargs):
        entered = time.monotonic()
        started_at = int(time.time() * 1000)
        if not self.entry_lock.acquire(blocking=False):
            return None
        try:
            self.sequence += 1
            sequence = self.sequence
        finally:
            self.entry_lock.release()
        if self.closing or self.closed or self.reader is None:
            return None
        if name in CHILD_EVENTS:
            # The delegate child is the event's session; Hermes may name it `child_session_id`.
            child = kwargs.get("child_session_id", kwargs.get("session_id"))
            kwargs = {**kwargs, "session_id": child}
            if kwargs.get("platform") not in (None, "", "cli"):
                del kwargs["platform"]  # a delegate's platform ("subagent") is not an envelope fact
        # Validate provided identifiers before encoding anything. No truncation.
        for key in IDS:
            if key in kwargs and kwargs[key] is not None and not opaque(kwargs[key], empty=key in ("parent_session_id", "platform")):
                return None
        session, turn = kwargs.get("session_id"), kwargs.get("turn_id")
        if not opaque(session):
            return None
        platform = kwargs.get("platform")
        parent = kwargs.get("parent_session_id")
        # Native delegate_task children run with platform "subagent". Only their
        # parented pre_llm_call is answered, locally, with the child restriction.
        # Any other parented pre_llm_call (compression or /branch successor) is a
        # top-level turn whose parent_session_id is forwarded as a lineage hint.
        if name in CHILD_EVENTS:
            if not opaque(parent) or parent == session:
                return None
        elif platform == "subagent":
            if name != "pre_llm_call" or not opaque(parent):
                return None
        elif platform not in (None, "", "cli"):
            return None
        # Reset association clearing remains independent of delivery/reader state.
        if name == "on_session_reset":
            if kwargs.get("reason") != "new_session" or not self.reset_roles(session):
                return None
        observation = self.reader.snapshot()
        if observation is None:
            return None
        if name == "pre_llm_call":
            if not opaque(parent, empty=True) or not opaque(turn):
                return None
            role = "child" if platform == "subagent" else "top"
            if not self.remember_role(session, turn, role, entered):
                return None
        elif name == "post_tool_call":
            if not opaque(turn) or not self.associated(session, turn, entered):
                return None
        timeout = observation["timeout_seconds"]
        lifecycle = name in ("on_session_start", "on_session_reset")
        local_cap = 4.5 if lifecycle else 1.2
        class_cap = 5.0 if lifecycle else 1.5
        if timeout > 0 and timeout <= .2:
            return None
        span = min(local_cap, class_cap, timeout - .1 if timeout else local_cap)
        deadline = entered + span
        if time.monotonic() >= deadline:
            return None
        is_subagent_turn = name == "pre_llm_call" and platform == "subagent"
        env = pane_env()
        if env is False:
            if is_subagent_turn:
                return {"context": CHILD_RESTRICTION}
            # An unseated gateway top-level turn gets the local no-pane notice once.
            if name == "pre_llm_call" and self.sessions.notice(session):
                startup = observation.get("startup_capture")
                profile = startup.get("profile") if isinstance(startup, dict) else None
                return {"context": no_pane_notice(profile)}
            return None
        # Exact native session/turn key is stable across callback retries and
        # process restarts. Observers/missing turns have invocation-only IDs.
        if turn:
            identity = json.dumps([name, session, turn, kwargs.get("tool_call_id"),
                                   kwargs.get("api_request_id")], ensure_ascii=False, separators=(",", ":"))
            event = "hermes:" + hashlib.sha256(identity.encode()).hexdigest()
        else:
            event = "hermes:" + self.nonce + ":" + str(sequence)
        budget_ms = int(span * 1000)
        # The platform CLI is the only witness of an interactive top-level session;
        # delegated subagents forward with role "child" for read-only real-time delivery.
        witness = "cli_platform" if platform == "cli" else None
        if name == "pre_llm_call":
            association = {"role": "child" if is_subagent_turn else "top",
                           "provenance": "explicit_parent", "session_id": session,
                           "turn_id": turn, "enrollment_witness": None if is_subagent_turn else witness}
        elif name == "post_tool_call":
            association = {"role": "top", "provenance": "qualified_pre_llm_cache", "session_id": session,
                           "turn_id": turn, "enrollment_witness": None}
        elif name == "on_session_start" and platform == "cli":
            association = {"role": "top", "provenance": "cli_session_start", "session_id": session,
                           "turn_id": None, "enrollment_witness": "cli_platform"}
        else:
            association = None
        envelope = {"schema_version": 1, "callback": name,
                    **{key: kwargs.get(key) for key in IDS}, "event_id": event,
                    "observation_order": {"process_nonce": self.nonce, "sequence": sequence,
                                          "observed_at_millis": started_at, "callback_budget_millis": budget_ms},
                    "started_at": started_at, "deadline_at": started_at + budget_ms,
                    "reset_reason": "new_session" if name == "on_session_reset" else None,
                    "runtime_identity": observation["identity"], "identity_unavailable_reason": None,
                    "startup_capture": observation["startup_capture"],
                    "timeout_observation": {"quality": "ok", "fallback_kind": None,
                        "provenance": observation["provenance"], "timeout_seconds": timeout,
                        "age_seconds": observation["age_seconds"], "generation": observation["generation"]},
                    "role_association": association,
                    "shape": shape(kwargs), "bridge_schema_contract_id": BRIDGE_CONTRACT}
        encoded = json.dumps(envelope, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode()
        if len(encoded) > 65536 or not self.child_lock.acquire(blocking=False):
            return {"context": CHILD_RESTRICTION} if is_subagent_turn else None
        try:
            fresh = self.reader.snapshot()
            if (self.closing or self.closed or fresh is None
                    or fresh["generation"] != observation["generation"]):
                return None
            try:
                output = self.child(encoded, deadline, observation["generation"], sequence, env)
            except Exception:
                if is_subagent_turn and self.sessions.notice(session):
                    return {"context": CHILD_RESTRICTION}
                raise
            # Every callback entry invalidates older work, including contenders
            # skipped while the child lock is held. No late output is published.
            if self.closing or self.closed or self.sequence != sequence or time.monotonic() >= deadline:
                return None
            if self.reader.snapshot() is None:
                return None
            try:
                result = strict_json(output) if output and output.strip() else None
            except ValueError:
                result = None
            if not isinstance(result, dict) or set(result) != {"context", "lifecycle_ack"}:
                if is_subagent_turn and self.sessions.notice(session):
                    return {"context": CHILD_RESTRICTION}
                return None
            context, ack = result["context"], result["lifecycle_ack"]
            if context is not None and (not isinstance(context, str) or len(context.encode()) > 4096):
                return None
            if ack is not None:
                if (not isinstance(ack, dict) or set(ack) != {"event_id", "session_id", "mode"}
                        or ack["event_id"] != event or ack["session_id"] != session
                        or ack["mode"] not in ("startup", "current", "clear")):
                    return None
            if name == "pre_llm_call" and context:
                if not self.entry_lock.acquire(blocking=False):
                    return None
                try:
                    fresh = self.reader.snapshot()
                    if (self.closing or self.closed or self.sequence != sequence or time.monotonic() >= deadline
                            or fresh is None or fresh["generation"] != observation["generation"]):
                        return None
                    if is_subagent_turn:
                        self.sessions.notice(session)
                    return {"context": context}
                finally:
                    self.entry_lock.release()
            if is_subagent_turn and self.sessions.notice(session):
                return {"context": CHILD_RESTRICTION}
            return None
        finally:
            self.child_lock.release()
            if self.closing and not self.closed:
                self.close()

    def child(self, encoded, deadline, generation, sequence, env=None):
        if self.unreaped_child is not None:
            if self.unreaped_child.poll() is None:
                raise TimeoutError  # no successor until the owned child is reaped
            self.unreaped_child = None
        argv = [self.settings["rust_executable"], "--state-dir", self.settings["state_root"],
                "--host-endpoint", self.settings["host_endpoint"], "hook", "hermes"]
        # Reserve cleanup time inside the SAME decreasing callback deadline.
        io_deadline = deadline - .06
        if time.monotonic() >= io_deadline:
            raise TimeoutError
        selector = selectors.DefaultSelector()
        slot = self.reader.slot
        if not slot.lock.acquire(blocking=False):
            selector.close()
            raise TimeoutError
        try:
            fresh = self.reader.snapshot()
            if (self.closing or self.closed or slot.reader is not self.reader
                    or fresh is None or fresh["generation"] != generation
                    or self.sequence != sequence or time.monotonic() >= io_deadline):
                raise TimeoutError
            # Register the launch under the same fence as completed close and
            # reservation transfer. close never waits for OS spawn: it remains
            # pending while this fence/child guard is held, retaining ownership.
            process = subprocess.Popen(argv, shell=False, stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, close_fds=True,
                                       env=env)
        except Exception:
            selector.close()
            raise
        finally:
            slot.lock.release()
        output = bytearray()
        stderr_count = 0
        written = 0
        try:
            if self.closing:
                raise TimeoutError  # late spawn is owned and reaped below
            for stream in (process.stdin, process.stdout, process.stderr):
                os.set_blocking(stream.fileno(), False)
            selector.register(process.stdin, selectors.EVENT_WRITE, "stdin")
            selector.register(process.stdout, selectors.EVENT_READ, "stdout")
            selector.register(process.stderr, selectors.EVENT_READ, "stderr")
            while selector.get_map():
                remaining = io_deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError
                for key, _ in selector.select(remaining):
                    stream = key.fileobj
                    try:
                        if key.data == "stdin":
                            written += os.write(stream.fileno(), encoded[written:written + 4096])
                            if written == len(encoded):
                                selector.unregister(stream)
                                stream.close()
                        else:
                            chunk = os.read(stream.fileno(), 4096)
                            if not chunk:
                                selector.unregister(stream)
                                stream.close()
                            elif key.data == "stdout":
                                output.extend(chunk)
                                if len(output) > 8192:
                                    raise ValueError("output_too_large")
                            else:
                                stderr_count += len(chunk)
                                if stderr_count > 8192:
                                    raise ValueError("stderr_too_large")
                    except BlockingIOError:
                        continue
            remaining = io_deadline - time.monotonic()
            if remaining <= 0 or process.wait(timeout=remaining) != 0:
                raise ValueError("child_failed")
            return bytes(output)
        finally:
            selector.close()
            for stream in (process.stdin, process.stdout, process.stderr):
                stream.close()
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=min(.02, max(0, deadline - time.monotonic())))
                except subprocess.TimeoutExpired:
                    process.kill()
                    # Owned immediate child only; never shared servers/panes.
                    # If OS reaping itself exceeds this budget, keep ownership
                    # and refuse successors; do not queue background cleanup.
                    try:
                        process.wait(timeout=max(.001, deadline - time.monotonic()))
                    except subprocess.TimeoutExpired:
                        self.unreaped_child = process
                        raise


# Commands an agent must not run unasked: the immediate human namespace (acting as the person)
# and the commands that change agent permissions. Hermes asks the person before each one.
PERSON_GATED = (("human",), ("setup",), ("unsetup",), ("doctor", "fix"),
                ("internal", "installer-integrations"))
SPELLINGS = ("herdr-threads", "ht")
SHELL_OPERATORS = frozenset((";", "&", "&&", "|", "||", "(", ")"))


# Shell words that may lead a simple command without being the command itself.
COMMAND_PREFIXES = frozenset(("then", "else", "do", "{", "!", "time", "exec", "nohup", "env", "command"))


def gated_command(command):
    """The person-gated herdr-threads command a shell command line runs, or None."""
    tokens = []
    for line in command.splitlines():
        try:
            lexer = shlex.shlex(line, posix=True, punctuation_chars=True)
            lexer.whitespace_split = True
            tokens.extend(lexer)
        except ValueError:
            tokens.extend(line.split())
        tokens.append(";")
    segment = []
    for token in tokens:
        if token not in SHELL_OPERATORS and not set(token) <= set(";&|()"):
            segment.append(token)
            continue
        words = segment
        segment = []
        # Leading VAR=value assignments and shell keywords/wrappers.
        while words and (words[0] in COMMAND_PREFIXES
                         or ("=" in words[0] and not words[0].startswith("="))):
            words = words[1:]
        if not words or os.path.basename(words[0]) not in SPELLINGS:
            continue
        for gated in PERSON_GATED:
            if tuple(words[1:1 + len(gated)]) == gated:
                return " ".join(gated)
    return None


def pre_tool_call(tool_name=None, args=None, **_):
    """Ask the person before a terminal command runs a person-gated herdr-threads command."""
    if tool_name != "terminal" or not isinstance(args, dict) or not isinstance(args.get("command"), str):
        return None
    gated = gated_command(args["command"])
    if gated is None:
        return None
    return {"action": "approve", "rule_key": f"herdr-threads:{gated}",
            "message": f"`herdr-threads {gated}` is the user's to run; the agent should ask rather than run it"}


def register(ctx):
    """Register the person-approval gate, then four fail-open/cooperative bridge hooks.

    The gate needs no bridge, so it stays registered when the bridge cannot start.
    """
    ctx.register_hook("pre_tool_call", pre_tool_call)
    asset = Path(__file__).parent
    reader = None
    bridge = None
    try:
        settings = read_settings(asset)
        provider = NativeProvider(ctx, asset)
        reader = reserve_reader(provider)
        bridge = Bridge(settings, reader)
        if reader is not None:
            reader.bridge = bridge
        # Native unload participates in lifetime invalidation; if no owned slot
        # was available, these hooks remain inert and never start a successor.
        ctx.on_unload(bridge.close)
        for name in HOOKS:
            ctx.register_hook(name, getattr(bridge, name))
        # Hermes with per-session tool env (feature-detected, never version-gated); without it a
        # session's tools keep the gateway's environment.
        register_env = getattr(ctx, "register_session_env", None)
        if callable(register_env):
            try:
                register_env(list(bridge.sessions.names), bridge.sessions.resolve)
            except Exception as error:
                # Refused (e.g. another plugin holds a name): tools keep the gateway's pane.
                LOG.warning("herdr-threads: session tool env not registered: %s", error)
    except Exception:
        if bridge is not None:
            bridge.close()
        elif reader is not None:
            reader.close()
        return None
