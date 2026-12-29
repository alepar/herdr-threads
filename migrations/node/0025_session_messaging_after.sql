-- NodeDelta 25 phase 2 (DDL after row copy): swap rebuilt tables, recreate indexes and
-- triggers, add presence/ds indexes, and update lazy-view triggers for session_pair + wake_eligible.

-- Drop cross-table triggers that reference the rebuilt tables before DROP/RENAME, so SQLite's
-- ALTER TABLE RENAME validation never sees a temporarily missing target table.
DROP TRIGGER IF EXISTS wake_batches_clear_invitation;
DROP TRIGGER IF EXISTS lazy_manifest_source;
DROP TRIGGER IF EXISTS archival_fence_seats_update;
DROP TRIGGER IF EXISTS archival_fence_occupant_bindings_insert;
DROP TRIGGER IF EXISTS archival_fence_occupant_bindings_update;
DROP TRIGGER IF EXISTS digest_physical_receipt_settled;
DROP TRIGGER IF EXISTS wake_batches_clear_receipt;
DROP TRIGGER IF EXISTS receipt_warning_origin_receipts_insert;
DROP TRIGGER IF EXISTS receipt_warning_origin_receipts_update;
DROP TRIGGER IF EXISTS receipt_warning_origin_condition;
DROP TRIGGER IF EXISTS receipt_warning_origin_clear;

DROP TABLE receipt_warning_origins;
DROP TABLE digest_pending_manifest_receipts;
DROP TABLE receipt_due_sparse;
DROP TABLE receipt_state;
DROP TABLE prepared_recipients;

ALTER TABLE prepared_recipients_new RENAME TO prepared_recipients;
ALTER TABLE receipt_state_new RENAME TO receipt_state;
ALTER TABLE receipt_due_sparse_new RENAME TO receipt_due_sparse;
ALTER TABLE digest_pending_manifest_receipts_new RENAME TO digest_pending_manifest_receipts;
ALTER TABLE receipt_warning_origins_new RENAME TO receipt_warning_origins;

-- Recreate cross-table triggers dropped above
CREATE TRIGGER wake_batches_clear_invitation
AFTER DELETE ON digest_pending_invitations
WHEN NOT EXISTS(SELECT 1 FROM digest_pending_invitations WHERE seat_id=OLD.seat_id)
      AND NOT EXISTS(SELECT 1 FROM digest_pending_manifest_receipts WHERE seat_id=OLD.seat_id)
      AND NOT EXISTS(SELECT 1 FROM receipts WHERE seat_id=OLD.seat_id AND state='pending' AND ack_required=1)
BEGIN DELETE FROM wake_batches WHERE seat_id=OLD.seat_id; END;

CREATE TRIGGER lazy_manifest_source BEFORE INSERT ON send_manifests
BEGIN
    SELECT RAISE(ABORT, 'lazy manifest source mismatch') WHERE
        (SELECT delivery_mode FROM send_preparations WHERE id=NEW.preparation_id) IS NOT (SELECT delivery_mode FROM messages WHERE id=NEW.message_id)
        OR (SELECT priority FROM send_preparations WHERE id=NEW.preparation_id) IS NOT (SELECT priority FROM messages WHERE id=NEW.message_id)
        OR (((SELECT delivery_mode FROM send_preparations WHERE id=NEW.preparation_id)='lazy' OR EXISTS(SELECT 1 FROM lazy_recipients WHERE preparation_id=NEW.preparation_id)) AND NEW.message_id IS NOT CASE WHEN substr(NEW.preparation_id,1,5)='prep-' AND length(NEW.preparation_id)>5 THEN 'msg-'||substr(NEW.preparation_id,6) WHEN length(NEW.preparation_id)=12 AND substr(NEW.preparation_id,1,1)='p' AND substr(NEW.preparation_id,2) NOT GLOB '*[^A-Za-z0-9]*' THEN 'm'||substr(NEW.preparation_id,2) ELSE NULL END)
        OR (NEW.warning_count<>0 AND (SELECT priority FROM messages WHERE id=NEW.message_id)>=1 AND NOT EXISTS(SELECT 1 FROM prepared_recipients WHERE preparation_id=NEW.preparation_id));
END;

CREATE TRIGGER archival_fence_seats_update AFTER UPDATE OF state,retired_at,target_id ON seats
WHEN EXISTS(SELECT 1 FROM memberships WHERE seat_id=NEW.id AND state='joined')
  OR EXISTS(SELECT 1 FROM invitations WHERE seat_id=NEW.id AND state='pending')
  OR EXISTS(SELECT 1 FROM receipts WHERE seat_id=NEW.id AND state='pending')
  OR EXISTS(SELECT 1 FROM prepared_recipients WHERE seat_id=NEW.id)
BEGIN
 UPDATE archival_instances SET mutation_revision=mutation_revision+1 WHERE instance_id=NEW.instance_id;
END;

CREATE TRIGGER archival_fence_occupant_bindings_insert AFTER INSERT ON occupant_bindings
WHEN EXISTS(SELECT 1 FROM memberships WHERE seat_id=NEW.seat_id AND state='joined')
  OR EXISTS(SELECT 1 FROM invitations WHERE seat_id=NEW.seat_id AND state='pending')
  OR EXISTS(SELECT 1 FROM receipts WHERE seat_id=NEW.seat_id AND state='pending')
  OR EXISTS(SELECT 1 FROM prepared_recipients WHERE seat_id=NEW.seat_id)
BEGIN
 UPDATE archival_instances SET mutation_revision=mutation_revision+1 WHERE instance_id=(SELECT instance_id FROM seats WHERE id=NEW.seat_id);
END;

CREATE TRIGGER archival_fence_occupant_bindings_update AFTER UPDATE OF liveness,ended_at ON occupant_bindings
WHEN EXISTS(SELECT 1 FROM memberships WHERE seat_id=NEW.seat_id AND state='joined')
  OR EXISTS(SELECT 1 FROM invitations WHERE seat_id=NEW.seat_id AND state='pending')
  OR EXISTS(SELECT 1 FROM receipts WHERE seat_id=NEW.seat_id AND state='pending')
  OR EXISTS(SELECT 1 FROM prepared_recipients WHERE seat_id=NEW.seat_id)
BEGIN
 UPDATE archival_instances SET mutation_revision=mutation_revision+1 WHERE instance_id=(SELECT instance_id FROM seats WHERE id=NEW.seat_id);
END;

CREATE TRIGGER digest_physical_receipt_settled AFTER UPDATE OF state ON receipts WHEN NEW.state!='pending' AND NOT EXISTS (SELECT 1 FROM send_manifests sm JOIN prepared_recipients pr ON pr.preparation_id=sm.preparation_id WHERE sm.message_id=NEW.message_id AND pr.seat_id=NEW.seat_id)
BEGIN
    DELETE FROM digest_open_warnings WHERE condition_kind='receipt' AND condition_id=length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id;
END;

CREATE TRIGGER wake_batches_clear_receipt
AFTER UPDATE OF state,ack_required ON receipts
WHEN OLD.state='pending' AND OLD.ack_required=1 AND (NEW.state!='pending' OR NEW.ack_required=0) AND NOT EXISTS(SELECT 1 FROM digest_pending_invitations WHERE seat_id=OLD.seat_id)
      AND NOT EXISTS(SELECT 1 FROM digest_pending_manifest_receipts WHERE seat_id=OLD.seat_id)
      AND NOT EXISTS(SELECT 1 FROM receipts WHERE seat_id=OLD.seat_id AND state='pending' AND ack_required=1)
BEGIN DELETE FROM wake_batches WHERE seat_id=OLD.seat_id; END;

CREATE TRIGGER receipt_warning_origin_clear AFTER UPDATE OF clear_warning_id ON warning_conditions
WHEN NEW.condition_kind='receipt' AND NEW.clear_warning_id IS NOT NULL
BEGIN
    INSERT INTO warning_recipients(warning_id,seat_id,generation)
    SELECT NEW.clear_warning_id,o.seat_id,NEW.cleared_seq FROM receipt_warning_origins o
    JOIN seats s ON s.id=o.seat_id AND s.state!='retired' WHERE o.warning_id=NEW.open_warning_id ON CONFLICT(warning_id,seat_id) DO NOTHING;
    DELETE FROM receipt_warning_origins WHERE warning_id=NEW.open_warning_id;
END;

-- Indexes on rebuilt tables
CREATE INDEX prepared_recipients_seat_ordinal ON prepared_recipients(seat_id, ordinal);
CREATE INDEX prepared_recipients_seat_thread_ordinal ON prepared_recipients(seat_id, thread_id, ordinal);
CREATE INDEX prepared_recipients_preparation_ordinal ON prepared_recipients(preparation_id, ordinal);
CREATE INDEX prepared_recipients_thread_ordinal ON prepared_recipients(thread_id, ordinal);
CREATE INDEX prepared_recipients_required_seat ON prepared_recipients(seat_id, ordinal) WHERE ack_required=1;

CREATE INDEX digest_pending_manifest_receipts_thread ON digest_pending_manifest_receipts(thread_id, ordinal);
CREATE INDEX digest_pending_manifest_receipts_seat ON digest_pending_manifest_receipts(seat_id, decision_seq, ordinal);
CREATE INDEX digest_pending_manifest_receipts_seat_thread ON digest_pending_manifest_receipts(seat_id, thread_id, decision_seq, ordinal);
CREATE INDEX digest_pending_manifest_receipts_seat_binding ON digest_pending_manifest_receipts(seat_id, target_binding_id, ordinal);

CREATE INDEX receipt_state_pending_due ON receipt_state(deadline_at, message_id, seat_id, target_binding_id)
    WHERE state='pending' AND deadline_at IS NOT NULL AND warning_message_id IS NULL;
CREATE INDEX receipt_state_required_due ON receipt_state(deadline_at, message_id, seat_id, target_binding_id)
    WHERE state='pending' AND ack_required=1 AND deadline_at IS NOT NULL AND warning_message_id IS NULL;
CREATE INDEX receipt_state_required_poke ON receipt_state(deadline_at, message_id, seat_id, target_binding_id)
    WHERE state='pending' AND ack_required=1 AND deadline_at IS NOT NULL AND available_at IS NOT NULL AND warning_message_id IS NULL AND soft_poked_at IS NULL;

CREATE INDEX receipt_warning_origins_seat ON receipt_warning_origins(instance_id, seat_id, ordinal);
CREATE INDEX receipt_warning_origins_exact ON receipt_warning_origins(instance_id, seat_id, warning_id);
CREATE INDEX receipt_warning_origins_warning ON receipt_warning_origins(warning_id, ordinal);

-- New indexes for presence ordering and direct session-pair lookup
CREATE INDEX occupant_bindings_presence_activity
    ON occupant_bindings(seat_id, ended_at, liveness, role, last_activity_at DESC, ordinal DESC);

CREATE INDEX direct_session_threads_a ON direct_session_threads(seat_a, binding_a);
CREATE INDEX direct_session_threads_b ON direct_session_threads(seat_b, binding_b);

-- Maintain occupant_bindings.last_activity_at automatically on inserts and activity updates
CREATE TRIGGER occupant_bindings_last_activity_insert AFTER INSERT ON occupant_bindings
WHEN NEW.last_activity_at IS NOT MAX(NEW.observed_at, COALESCE(NEW.disconnected_at, NEW.observed_at), COALESCE(NEW.registered_at, NEW.observed_at))
BEGIN
    UPDATE occupant_bindings
    SET last_activity_at = MAX(NEW.observed_at, COALESCE(NEW.disconnected_at, NEW.observed_at), COALESCE(NEW.registered_at, NEW.observed_at))
    WHERE binding_id = NEW.binding_id;
END;

CREATE TRIGGER occupant_bindings_last_activity_update AFTER UPDATE OF observed_at, disconnected_at, registered_at ON occupant_bindings
WHEN NEW.last_activity_at IS NOT MAX(NEW.observed_at, COALESCE(NEW.disconnected_at, NEW.observed_at), COALESCE(NEW.registered_at, NEW.observed_at))
BEGIN
    UPDATE occupant_bindings
    SET last_activity_at = MAX(NEW.observed_at, COALESCE(NEW.disconnected_at, NEW.observed_at), COALESCE(NEW.registered_at, NEW.observed_at))
    WHERE binding_id = NEW.binding_id;
END;

-- Triggers on prepared_recipients
CREATE TRIGGER prepared_recipients_ordinal_immutable BEFORE UPDATE OF ordinal ON prepared_recipients
BEGIN SELECT RAISE(ABORT, 'prepared recipient ordinal is immutable'); END;

CREATE TRIGGER digest_manifest_receipt_staged AFTER INSERT ON prepared_recipients
BEGIN
    INSERT OR IGNORE INTO digest_pending_manifest_receipts(seat_id, preparation_id, target_binding_id, thread_id, ordinal)
    VALUES (NEW.seat_id, NEW.preparation_id, NEW.target_binding_id, NEW.thread_id, NEW.ordinal);
END;

CREATE TRIGGER digest_manifest_receipt_unstaged AFTER DELETE ON prepared_recipients
BEGIN
    DELETE FROM digest_pending_manifest_receipts
    WHERE seat_id=OLD.seat_id AND preparation_id=OLD.preparation_id AND target_binding_id=OLD.target_binding_id;
END;

CREATE TRIGGER human_receipt_prepared_waived AFTER UPDATE OF ack_required ON prepared_recipients WHEN NEW.ack_required=0
BEGIN
    DELETE FROM digest_pending_manifest_receipts
    WHERE preparation_id=NEW.preparation_id AND seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id;
    DELETE FROM digest_open_warnings WHERE condition_kind='receipt' AND condition_id IN
        (SELECT CASE WHEN NEW.target_binding_id=''
                     THEN length(CAST(sm.message_id AS BLOB))||':'||sm.message_id||':'||NEW.seat_id
                     ELSE length(CAST(sm.message_id AS BLOB))||':'||sm.message_id||':'||NEW.seat_id||':'||NEW.target_binding_id END
         FROM send_manifests sm WHERE sm.preparation_id=NEW.preparation_id);
END;

CREATE TRIGGER archival_fence_prepared_recipients_insert AFTER INSERT ON prepared_recipients BEGIN
    UPDATE archival_instances SET mutation_revision=mutation_revision+1;
END;
CREATE TRIGGER archival_fence_prepared_recipients_update AFTER UPDATE ON prepared_recipients BEGIN
    UPDATE archival_instances SET mutation_revision=mutation_revision+1;
END;
CREATE TRIGGER archival_fence_prepared_recipients_delete AFTER DELETE ON prepared_recipients BEGIN
    UPDATE archival_instances SET mutation_revision=mutation_revision+1;
END;

CREATE TRIGGER presentation_fence_prepared_recipients_insert AFTER INSERT ON prepared_recipients
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;
CREATE TRIGGER presentation_fence_prepared_recipients_update AFTER UPDATE ON prepared_recipients
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;
CREATE TRIGGER presentation_fence_prepared_recipients_delete AFTER DELETE ON prepared_recipients
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;

-- Trigger on digest_pending_manifest_receipts
CREATE TRIGGER wake_batches_clear_manifest
AFTER DELETE ON digest_pending_manifest_receipts
WHEN NOT EXISTS(SELECT 1 FROM digest_pending_invitations WHERE seat_id=OLD.seat_id)
      AND NOT EXISTS(SELECT 1 FROM digest_pending_manifest_receipts WHERE seat_id=OLD.seat_id)
      AND NOT EXISTS(SELECT 1 FROM receipts WHERE seat_id=OLD.seat_id AND state='pending' AND ack_required=1)
BEGIN DELETE FROM wake_batches WHERE seat_id=OLD.seat_id; END;

-- Triggers on receipt_state
CREATE TRIGGER archival_fence_receipt_state_delete AFTER DELETE ON receipt_state BEGIN
    UPDATE archival_instances SET mutation_revision=mutation_revision+1;
END;
CREATE TRIGGER archival_fence_receipt_state_insert AFTER INSERT ON receipt_state BEGIN
    UPDATE archival_instances SET mutation_revision=mutation_revision+1;
END;
CREATE TRIGGER archival_fence_receipt_state_update AFTER UPDATE ON receipt_state BEGIN
    UPDATE archival_instances SET mutation_revision=mutation_revision+1;
END;

CREATE TRIGGER presentation_fence_receipt_state_insert AFTER INSERT ON receipt_state
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;
CREATE TRIGGER presentation_fence_receipt_state_update AFTER UPDATE ON receipt_state
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;
CREATE TRIGGER presentation_fence_receipt_state_delete AFTER DELETE ON receipt_state
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;

CREATE TRIGGER digest_manifest_receipt_materialized AFTER INSERT ON receipt_state WHEN NEW.state='pending'
BEGIN
    UPDATE digest_pending_manifest_receipts
    SET decision_seq=(SELECT decision_seq FROM send_manifests WHERE message_id=NEW.message_id)
    WHERE seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
      AND preparation_id=(SELECT preparation_id FROM send_manifests WHERE message_id=NEW.message_id);
END;

CREATE TRIGGER digest_receipt_state_settled_insert AFTER INSERT ON receipt_state WHEN NEW.state!='pending'
BEGIN
    DELETE FROM digest_pending_manifest_receipts
    WHERE seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
      AND preparation_id=(SELECT preparation_id FROM send_manifests WHERE message_id=NEW.message_id);
    DELETE FROM digest_open_warnings WHERE condition_kind='receipt' AND condition_id=
        CASE WHEN NEW.target_binding_id=''
             THEN length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id
             ELSE length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id||':'||NEW.target_binding_id END;
END;

CREATE TRIGGER digest_receipt_state_settled_update AFTER UPDATE OF state ON receipt_state WHEN NEW.state!='pending'
BEGIN
    DELETE FROM digest_pending_manifest_receipts
    WHERE seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
      AND preparation_id=(SELECT preparation_id FROM send_manifests WHERE message_id=NEW.message_id);
    DELETE FROM digest_open_warnings WHERE condition_kind='receipt' AND condition_id=
        CASE WHEN NEW.target_binding_id=''
             THEN length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id
             ELSE length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id||':'||NEW.target_binding_id END;
END;

CREATE TRIGGER human_receipt_state_insert_waived AFTER INSERT ON receipt_state WHEN NEW.ack_required=0
BEGIN
    DELETE FROM digest_pending_manifest_receipts
    WHERE seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
      AND preparation_id=(SELECT preparation_id FROM send_manifests WHERE message_id=NEW.message_id);
    DELETE FROM digest_open_warnings WHERE condition_kind='receipt' AND condition_id=
        CASE WHEN NEW.target_binding_id=''
             THEN length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id
             ELSE length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id||':'||NEW.target_binding_id END;
END;

CREATE TRIGGER human_receipt_state_waived AFTER UPDATE OF ack_required ON receipt_state WHEN NEW.ack_required=0
BEGIN
    DELETE FROM digest_pending_manifest_receipts
    WHERE seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
      AND preparation_id=(SELECT preparation_id FROM send_manifests WHERE message_id=NEW.message_id);
    DELETE FROM digest_open_warnings WHERE condition_kind='receipt' AND condition_id=
        CASE WHEN NEW.target_binding_id=''
             THEN length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id
             ELSE length(CAST(NEW.message_id AS BLOB))||':'||NEW.message_id||':'||NEW.seat_id||':'||NEW.target_binding_id END;
END;

CREATE TRIGGER receipt_due_sparse_insert AFTER INSERT ON receipt_state
BEGIN
    DELETE FROM receipt_due_sparse WHERE message_id=NEW.message_id AND seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
     AND NOT (NEW.state='pending' AND NEW.ack_required=1 AND NEW.deadline_at IS NOT NULL AND NEW.warning_message_id IS NULL);
    INSERT INTO receipt_due_sparse(message_id,seat_id,target_binding_id,deadline_at)
    SELECT NEW.message_id,NEW.seat_id,NEW.target_binding_id,NEW.deadline_at
    WHERE NEW.state='pending' AND NEW.ack_required=1 AND NEW.deadline_at IS NOT NULL AND NEW.warning_message_id IS NULL
     AND COALESCE((SELECT COALESCE(deadline_node,origin_node) FROM messages WHERE id=NEW.message_id),(SELECT id FROM local_node))=(SELECT id FROM local_node)
    ON CONFLICT(message_id,seat_id,target_binding_id) DO UPDATE SET deadline_at=excluded.deadline_at;
END;

CREATE TRIGGER receipt_due_sparse_update AFTER UPDATE OF state,ack_required,deadline_at,warning_message_id ON receipt_state
BEGIN
    DELETE FROM receipt_due_sparse WHERE message_id=NEW.message_id AND seat_id=NEW.seat_id AND target_binding_id=NEW.target_binding_id
     AND NOT (NEW.state='pending' AND NEW.ack_required=1 AND NEW.deadline_at IS NOT NULL AND NEW.warning_message_id IS NULL);
    INSERT INTO receipt_due_sparse(message_id,seat_id,target_binding_id,deadline_at)
    SELECT NEW.message_id,NEW.seat_id,NEW.target_binding_id,NEW.deadline_at
    WHERE NEW.state='pending' AND NEW.ack_required=1 AND NEW.deadline_at IS NOT NULL AND NEW.warning_message_id IS NULL
     AND COALESCE((SELECT COALESCE(deadline_node,origin_node) FROM messages WHERE id=NEW.message_id),(SELECT id FROM local_node))=(SELECT id FROM local_node)
    ON CONFLICT(message_id,seat_id,target_binding_id) DO UPDATE SET deadline_at=excluded.deadline_at;
END;

CREATE TRIGGER receipt_due_sparse_delete AFTER DELETE ON receipt_state
BEGIN
    DELETE FROM receipt_due_sparse WHERE message_id=OLD.message_id AND seat_id=OLD.seat_id AND target_binding_id=OLD.target_binding_id;
END;

-- Triggers on receipt_warning_origins and warning_conditions
CREATE TRIGGER receipt_warning_origin_attention AFTER INSERT ON receipt_warning_origins
BEGIN
    INSERT INTO warning_recipients(warning_id,seat_id,generation)
    SELECT NEW.warning_id,s.id,m.decision_seq FROM seats s JOIN messages m ON m.id=NEW.warning_id
    WHERE s.id=NEW.seat_id AND s.instance_id=NEW.instance_id AND s.state!='retired' ON CONFLICT(warning_id,seat_id) DO NOTHING;
    INSERT INTO wake_work(seat_id,reason_bits,attention_version)
    SELECT id,4,1 FROM seats WHERE id=NEW.seat_id AND instance_id=NEW.instance_id AND state!='retired'
      AND NOT EXISTS(SELECT 1 FROM occupant_bindings ob WHERE ob.binding_id=NEW.origin_binding_id AND ob.role='subagent')
    ON CONFLICT(seat_id) DO UPDATE SET reason_bits=reason_bits|4,attention_version=attention_version+1;
END;

CREATE TRIGGER presentation_fence_receipt_warning_origins_insert AFTER INSERT ON receipt_warning_origins
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;
CREATE TRIGGER presentation_fence_receipt_warning_origins_update AFTER UPDATE ON receipt_warning_origins
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;
CREATE TRIGGER presentation_fence_receipt_warning_origins_delete AFTER DELETE ON receipt_warning_origins
BEGIN
    SELECT CASE WHEN COALESCE((SELECT version FROM presentation_warning_fence WHERE singleton=1),-1)<0
        THEN RAISE(ABORT,'presentation warning fence missing') END;
    SELECT CASE WHEN (SELECT version FROM presentation_warning_fence WHERE singleton=1)>=9223372036854775807
        THEN RAISE(ABORT,'presentation warning fence exhausted') END;
    UPDATE presentation_warning_fence SET version=version+1 WHERE singleton=1;
END;

CREATE TRIGGER receipt_warning_origin_receipt_state_insert AFTER INSERT ON receipt_state
WHEN NEW.warning_message_id IS NOT NULL
BEGIN
    INSERT INTO receipt_warning_origins(instance_id,seat_id,warning_id,source_message_id,origin_binding_id,target_binding_id)
    SELECT m.instance_id,m.actor_seat_id,c.open_warning_id,m.id,COALESCE(m.sender_binding_id,''),r.target_binding_id FROM receipt_state r
    JOIN messages m ON m.id=r.message_id AND (m.author_kind='native' OR m.author_kind IS NULL) AND m.author_service_id IS NULL
    JOIN send_manifests sm ON sm.message_id=r.message_id AND sm.instance_id=m.instance_id AND sm.thread_id=m.thread_id
    JOIN prepared_recipients pr ON pr.preparation_id=sm.preparation_id AND pr.seat_id=r.seat_id AND pr.target_binding_id=r.target_binding_id AND pr.thread_id=m.thread_id
    JOIN seats s ON s.id=m.actor_seat_id AND s.instance_id=m.instance_id
    JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id
       AND c.condition_kind='receipt' AND c.clear_warning_id IS NULL
       AND c.thread_id=m.thread_id AND c.affected_seat_id=r.seat_id
    WHERE r.message_id=NEW.message_id AND r.seat_id=NEW.seat_id AND r.target_binding_id=NEW.target_binding_id
    ON CONFLICT(warning_id,seat_id,target_binding_id) DO NOTHING;
END;

CREATE TRIGGER receipt_warning_origin_receipt_state_update AFTER UPDATE OF warning_message_id ON receipt_state
WHEN NEW.warning_message_id IS NOT NULL
BEGIN
    INSERT INTO receipt_warning_origins(instance_id,seat_id,warning_id,source_message_id,origin_binding_id,target_binding_id)
    SELECT m.instance_id,m.actor_seat_id,c.open_warning_id,m.id,COALESCE(m.sender_binding_id,''),r.target_binding_id FROM receipt_state r
    JOIN messages m ON m.id=r.message_id AND (m.author_kind='native' OR m.author_kind IS NULL) AND m.author_service_id IS NULL
    JOIN send_manifests sm ON sm.message_id=r.message_id AND sm.instance_id=m.instance_id AND sm.thread_id=m.thread_id
    JOIN prepared_recipients pr ON pr.preparation_id=sm.preparation_id AND pr.seat_id=r.seat_id AND pr.target_binding_id=r.target_binding_id AND pr.thread_id=m.thread_id
    JOIN seats s ON s.id=m.actor_seat_id AND s.instance_id=m.instance_id
    JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id
       AND c.condition_kind='receipt' AND c.clear_warning_id IS NULL
       AND c.thread_id=m.thread_id AND c.affected_seat_id=r.seat_id
    WHERE r.message_id=NEW.message_id AND r.seat_id=NEW.seat_id AND r.target_binding_id=NEW.target_binding_id
    ON CONFLICT(warning_id,seat_id,target_binding_id) DO NOTHING;
END;

CREATE TRIGGER receipt_warning_origin_receipts_insert AFTER INSERT ON receipts
WHEN NEW.warning_message_id IS NOT NULL
BEGIN
    INSERT INTO receipt_warning_origins(instance_id,seat_id,warning_id,source_message_id,origin_binding_id,target_binding_id)
    SELECT m.instance_id,m.actor_seat_id,c.open_warning_id,m.id,COALESCE(m.sender_binding_id,''),'' FROM receipts r
    JOIN messages m ON m.id=r.message_id AND (m.author_kind='native' OR m.author_kind IS NULL) AND m.author_service_id IS NULL
    JOIN seats s ON s.id=m.actor_seat_id AND s.instance_id=m.instance_id
    JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id
       AND c.condition_kind='receipt' AND c.clear_warning_id IS NULL
       AND c.thread_id=m.thread_id AND c.affected_seat_id=r.seat_id
    WHERE r.message_id=NEW.message_id AND r.seat_id=NEW.seat_id
    ON CONFLICT(warning_id,seat_id,target_binding_id) DO NOTHING;
END;

CREATE TRIGGER receipt_warning_origin_receipts_update AFTER UPDATE OF warning_message_id ON receipts
WHEN NEW.warning_message_id IS NOT NULL
BEGIN
    INSERT INTO receipt_warning_origins(instance_id,seat_id,warning_id,source_message_id,origin_binding_id,target_binding_id)
    SELECT m.instance_id,m.actor_seat_id,c.open_warning_id,m.id,COALESCE(m.sender_binding_id,''),'' FROM receipts r
    JOIN messages m ON m.id=r.message_id AND (m.author_kind='native' OR m.author_kind IS NULL) AND m.author_service_id IS NULL
    JOIN seats s ON s.id=m.actor_seat_id AND s.instance_id=m.instance_id
    JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id
       AND c.condition_kind='receipt' AND c.clear_warning_id IS NULL
       AND c.thread_id=m.thread_id AND c.affected_seat_id=r.seat_id
    WHERE r.message_id=NEW.message_id AND r.seat_id=NEW.seat_id
    ON CONFLICT(warning_id,seat_id,target_binding_id) DO NOTHING;
END;

CREATE TRIGGER receipt_warning_origin_condition AFTER INSERT ON warning_conditions
WHEN NEW.condition_kind='receipt' AND NEW.clear_warning_id IS NULL
BEGIN
    INSERT INTO receipt_warning_origins(instance_id,seat_id,warning_id,source_message_id,origin_binding_id,target_binding_id)
    SELECT m.instance_id,m.actor_seat_id,c.open_warning_id,m.id,COALESCE(m.sender_binding_id,''),'' FROM receipts r
    JOIN messages m ON m.id=r.message_id AND (m.author_kind='native' OR m.author_kind IS NULL) AND m.author_service_id IS NULL
    JOIN seats s ON s.id=m.actor_seat_id AND s.instance_id=m.instance_id
    JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id
       AND c.condition_kind='receipt' AND c.clear_warning_id IS NULL
       AND c.thread_id=m.thread_id AND c.affected_seat_id=r.seat_id
    WHERE r.message_id=(SELECT source_message_id FROM messages WHERE id=NEW.open_warning_id) AND r.seat_id=NEW.affected_seat_id
    ON CONFLICT(warning_id,seat_id,target_binding_id) DO NOTHING;
    INSERT INTO receipt_warning_origins(instance_id,seat_id,warning_id,source_message_id,origin_binding_id,target_binding_id)
    SELECT m.instance_id,m.actor_seat_id,c.open_warning_id,m.id,COALESCE(m.sender_binding_id,''),r.target_binding_id FROM receipt_state r
    JOIN messages m ON m.id=r.message_id AND (m.author_kind='native' OR m.author_kind IS NULL) AND m.author_service_id IS NULL
    JOIN send_manifests sm ON sm.message_id=r.message_id AND sm.instance_id=m.instance_id AND sm.thread_id=m.thread_id
    JOIN prepared_recipients pr ON pr.preparation_id=sm.preparation_id AND pr.seat_id=r.seat_id AND pr.target_binding_id=r.target_binding_id AND pr.thread_id=m.thread_id
    JOIN seats s ON s.id=m.actor_seat_id AND s.instance_id=m.instance_id
    JOIN warning_conditions c ON c.open_warning_id=r.warning_message_id
       AND c.condition_kind='receipt' AND c.clear_warning_id IS NULL
       AND c.thread_id=m.thread_id AND c.affected_seat_id=r.seat_id
    WHERE r.message_id=(SELECT source_message_id FROM messages WHERE id=NEW.open_warning_id) AND r.seat_id=NEW.affected_seat_id
    ON CONFLICT(warning_id,seat_id,target_binding_id) DO NOTHING;
END;

-- Update lazy-view triggers to carry wake_eligible and admit direct_session_threads endpoints
DROP TRIGGER binding_pending_publish;
CREATE TRIGGER binding_pending_publish AFTER UPDATE OF decision_seq ON lazy_recipients
WHEN OLD.decision_seq IS NULL AND NEW.decision_seq IS NOT NULL
BEGIN
    INSERT OR IGNORE INTO binding_pending(binding_id,ordinal,thread_id,priority,decision_seq,wake_eligible)
    SELECT b.binding_id,NEW.ordinal,NEW.thread_id,NEW.priority,NEW.decision_seq,NEW.wake_eligible FROM occupant_bindings b
    WHERE b.seat_id=NEW.seat_id AND b.binding_id IS NOT (SELECT m.sender_binding_id FROM messages m WHERE m.id=NEW.message_id) AND (b.ended_at IS NULL AND b.liveness='connected')
      AND (EXISTS(SELECT 1 FROM binding_cursors lc WHERE lc.binding_id=b.binding_id AND lc.thread_id=NEW.thread_id) OR EXISTS(SELECT 1 FROM memberships lm WHERE lm.thread_id=NEW.thread_id AND lm.seat_id=NEW.seat_id AND (lm.state='joined' OR (lm.state='invited' AND COALESCE(lm.voluntary_state,lm.state)='invited' AND EXISTS(SELECT 1 FROM direct_threads ld JOIN seats ls ON ls.id=NEW.seat_id JOIN invitations li ON li.thread_id=ld.thread_id AND li.seat_id=ls.id AND li.episode=lm.episode WHERE ld.thread_id=NEW.thread_id AND ld.instance_id=(SELECT si.instance_id FROM seats si WHERE si.id=NEW.seat_id) AND (ls.id=ld.seat_a OR ls.id=ld.seat_b) AND ls.instance_id=(SELECT si.instance_id FROM seats si WHERE si.id=NEW.seat_id) AND ls.state<>'retired' AND ls.retired_at IS NULL AND li.state='pending' AND NEW.decision_seq>li.created_decision_seq)))) OR EXISTS(SELECT 1 FROM direct_session_threads lds WHERE lds.thread_id=NEW.thread_id AND lds.instance_id=(SELECT si.instance_id FROM seats si WHERE si.id=NEW.seat_id) AND ((lds.seat_a=NEW.seat_id AND (lds.binding_a=b.binding_id OR (lds.binding_a='' AND EXISTS(SELECT 1 FROM occupant_bindings lob WHERE lob.binding_id=b.binding_id AND lob.role='top_level')))) OR (lds.seat_b=NEW.seat_id AND (lds.binding_b=b.binding_id OR (lds.binding_b='' AND EXISTS(SELECT 1 FROM occupant_bindings lob WHERE lob.binding_id=b.binding_id AND lob.role='top_level')))))));
END;

DROP TRIGGER binding_pending_legacy_set;
CREATE TRIGGER binding_pending_legacy_set AFTER UPDATE OF legacy_pending ON lazy_recipients
WHEN OLD.legacy_pending=0 AND NEW.legacy_pending=1 AND NEW.decision_seq IS NOT NULL
BEGIN
    INSERT OR IGNORE INTO binding_pending(binding_id,ordinal,thread_id,priority,decision_seq,wake_eligible)
    SELECT b.binding_id,NEW.ordinal,NEW.thread_id,NEW.priority,NEW.decision_seq,NEW.wake_eligible FROM occupant_bindings b
    WHERE b.seat_id=NEW.seat_id AND b.binding_id IS NOT (SELECT m.sender_binding_id FROM messages m WHERE m.id=NEW.message_id) AND (b.ended_at IS NULL AND b.liveness='connected') AND b.role='top_level';
END;
