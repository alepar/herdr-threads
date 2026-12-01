-- Scope presentation_relevance SOURCE[12] (prepared_unavailable_warnings) to rows whose
-- send_attention work job is still pending/failed and not yet materialized into warning_jobs
-- (ht-mryt), instead of sweeping all historical prepared_unavailable_warnings on every fence bump.
ALTER TABLE prepared_unavailable_warnings ADD COLUMN attention_pending INTEGER NOT NULL DEFAULT 0
    CHECK(attention_pending IN (0,1));

UPDATE prepared_unavailable_warnings
SET attention_pending = 1
WHERE NOT EXISTS(SELECT 1 FROM warning_jobs j WHERE j.warning_id = prepared_unavailable_warnings.warning_id)
  AND EXISTS(SELECT 1 FROM work_jobs w WHERE w.kind = 'send_attention' AND w.subject_id = prepared_unavailable_warnings.preparation_id AND w.status IN ('pending', 'failed'));

DELETE FROM presentation_warning_proofs;

CREATE INDEX prepared_unavailable_warnings_pending
    ON prepared_unavailable_warnings(ordinal)
    WHERE attention_pending = 1;

CREATE TRIGGER prepared_unavailable_warnings_pending_prep_insert
AFTER INSERT ON prepared_unavailable_warnings
WHEN NOT EXISTS(SELECT 1 FROM warning_jobs j WHERE j.warning_id = NEW.warning_id)
  AND EXISTS(SELECT 1 FROM work_jobs w WHERE w.kind = 'send_attention' AND w.subject_id = NEW.preparation_id AND w.status IN ('pending', 'failed'))
BEGIN
    UPDATE prepared_unavailable_warnings SET attention_pending = 1 WHERE ordinal = NEW.ordinal;
END;

CREATE TRIGGER prepared_unavailable_warnings_pending_work_insert
AFTER INSERT ON work_jobs
WHEN NEW.kind = 'send_attention' AND NEW.status IN ('pending', 'failed')
BEGIN
    UPDATE prepared_unavailable_warnings
    SET attention_pending = 1
    WHERE preparation_id = NEW.subject_id
      AND attention_pending = 0
      AND NOT EXISTS(SELECT 1 FROM warning_jobs j WHERE j.warning_id = prepared_unavailable_warnings.warning_id);
END;

CREATE TRIGGER prepared_unavailable_warnings_pending_work_activate
AFTER UPDATE OF status ON work_jobs
WHEN NEW.kind = 'send_attention' AND NEW.status IN ('pending', 'failed')
BEGIN
    UPDATE prepared_unavailable_warnings
    SET attention_pending = 1
    WHERE preparation_id = NEW.subject_id
      AND attention_pending = 0
      AND NOT EXISTS(SELECT 1 FROM warning_jobs j WHERE j.warning_id = prepared_unavailable_warnings.warning_id);
END;

CREATE TRIGGER prepared_unavailable_warnings_pending_work_finish
AFTER UPDATE OF status ON work_jobs
WHEN NEW.kind = 'send_attention' AND NEW.status NOT IN ('pending', 'failed')
BEGIN
    UPDATE prepared_unavailable_warnings
    SET attention_pending = 0
    WHERE preparation_id = NEW.subject_id AND attention_pending = 1;
END;

CREATE TRIGGER prepared_unavailable_warnings_pending_work_delete
AFTER DELETE ON work_jobs
WHEN OLD.kind = 'send_attention'
BEGIN
    UPDATE prepared_unavailable_warnings
    SET attention_pending = 0
    WHERE preparation_id = OLD.subject_id AND attention_pending = 1;
END;

CREATE TRIGGER prepared_unavailable_warnings_pending_job_insert
AFTER INSERT ON warning_jobs
BEGIN
    UPDATE prepared_unavailable_warnings
    SET attention_pending = 0
    WHERE warning_id = NEW.warning_id AND attention_pending = 1;
END;
