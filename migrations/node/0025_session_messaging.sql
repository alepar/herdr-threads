-- NodeDelta 25: per-session receipts, ds<10> direct session-pair threads, wake_eligible
-- separation, advisory child labels, and maintained binding last_activity_at (ht-aulh).
--
-- Phase 1 of rebuild (foreign_keys OFF): additive columns on existing tables, new
-- direct_session_threads table, and replacement tables for the five receipt projections.

ALTER TABLE occupant_bindings ADD COLUMN label TEXT
    CHECK(label IS NULL OR (length(CAST(label AS BLOB)) BETWEEN 1 AND 64 AND label NOT GLOB '*[^A-Za-z0-9._-]*'));

ALTER TABLE occupant_bindings ADD COLUMN last_activity_at INTEGER NOT NULL DEFAULT 0;

ALTER TABLE threads ADD COLUMN scope TEXT NOT NULL DEFAULT 'seat'
    CHECK(scope IN ('seat','session_pair'));

ALTER TABLE lazy_recipients ADD COLUMN wake_eligible INTEGER NOT NULL DEFAULT 1
    CHECK(wake_eligible IN (0,1));

ALTER TABLE binding_pending ADD COLUMN wake_eligible INTEGER NOT NULL DEFAULT 1
    CHECK(wake_eligible IN (0,1));

CREATE TABLE direct_session_threads (
    instance_id TEXT NOT NULL REFERENCES local_node(id),
    seat_a TEXT NOT NULL REFERENCES seats(id),
    binding_a TEXT NOT NULL DEFAULT '',
    seat_b TEXT NOT NULL REFERENCES seats(id),
    binding_b TEXT NOT NULL DEFAULT '',
    thread_id TEXT NOT NULL UNIQUE REFERENCES threads(id),
    created_hlc INTEGER NOT NULL,
    created_node TEXT NOT NULL CHECK(length(created_node)=32 AND created_node NOT GLOB '*[^0-9a-f]*'),
    CHECK(seat_a < seat_b OR (seat_a = seat_b AND binding_a < binding_b)),
    CHECK(binding_a <> '' OR binding_b <> ''),
    UNIQUE(instance_id, seat_a, binding_a, seat_b, binding_b)
) STRICT;

CREATE TABLE prepared_recipients_new (
    ordinal INTEGER PRIMARY KEY AUTOINCREMENT,
    preparation_id TEXT NOT NULL REFERENCES send_preparations(id),
    thread_id TEXT NOT NULL REFERENCES threads(id),
    seat_id TEXT NOT NULL REFERENCES seats(id),
    target_binding_id TEXT NOT NULL DEFAULT '',
    receipt_ordinal INTEGER NOT NULL CHECK(receipt_ordinal > 0),
    frozen_duration_ms INTEGER NOT NULL CHECK(frozen_duration_ms > 0),
    eligible_at_snapshot INTEGER NOT NULL CHECK(eligible_at_snapshot IN (0,1)),
    availability_provenance TEXT,
    ack_required INTEGER NOT NULL DEFAULT 1 CHECK(ack_required IN (0,1)),
    UNIQUE(preparation_id, seat_id, target_binding_id),
    UNIQUE(preparation_id, receipt_ordinal)
) STRICT;

CREATE TABLE receipt_state_new (
    message_id TEXT NOT NULL,
    seat_id TEXT NOT NULL REFERENCES seats(id),
    target_binding_id TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL CHECK(state IN ('pending','acked','recipient_retired')),
    available_at INTEGER,
    deadline_at INTEGER,
    ack_actor_seat_id TEXT REFERENCES seats(id),
    ack_generation INTEGER,
    ack_observation TEXT,
    acked_at INTEGER,
    retired_at INTEGER,
    warning_message_id TEXT,
    soft_poked_at INTEGER,
    ack_required INTEGER NOT NULL DEFAULT 1 CHECK(ack_required IN (0,1)),
    ack_binding_id TEXT,
    settle_batch TEXT CHECK(settle_batch IS NULL OR length(settle_batch) <= 64),
    PRIMARY KEY(message_id, seat_id, target_binding_id)
) STRICT;

CREATE TABLE receipt_due_sparse_new (
    ordinal INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL,
    seat_id TEXT NOT NULL REFERENCES seats(id),
    target_binding_id TEXT NOT NULL DEFAULT '',
    deadline_at INTEGER NOT NULL,
    UNIQUE(message_id, seat_id, target_binding_id)
) STRICT;

CREATE TABLE digest_pending_manifest_receipts_new (
    seat_id TEXT NOT NULL,
    preparation_id TEXT NOT NULL,
    target_binding_id TEXT NOT NULL DEFAULT '',
    thread_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    decision_seq INTEGER,
    PRIMARY KEY(seat_id, preparation_id, target_binding_id)
) STRICT;

CREATE TABLE receipt_warning_origins_new (
    ordinal INTEGER PRIMARY KEY AUTOINCREMENT,
    instance_id TEXT NOT NULL REFERENCES local_node(id),
    seat_id TEXT NOT NULL REFERENCES seats(id),
    warning_id TEXT NOT NULL REFERENCES messages(id),
    source_message_id TEXT NOT NULL REFERENCES messages(id),
    origin_binding_id TEXT NOT NULL DEFAULT '',
    target_binding_id TEXT NOT NULL DEFAULT '',
    UNIQUE(warning_id, seat_id, target_binding_id)
) STRICT;
