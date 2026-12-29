-- Local to each pooled connection. Changes roll back with the transaction.
-- Provider text, tool snapshots without pending decisions and retry timers
-- alone do not change navigation. Ordering follows meaningful chat updates.
CREATE TEMP TABLE sidebar_changes(owner TEXT NOT NULL);
CREATE TEMP TRIGGER sidebar_chats_insert AFTER INSERT ON main.chats
BEGIN INSERT INTO sidebar_changes VALUES (NEW.owner); END;
CREATE TEMP TRIGGER sidebar_chats_delete AFTER DELETE ON main.chats
BEGIN INSERT INTO sidebar_changes VALUES (OLD.owner); END;
CREATE TEMP TRIGGER sidebar_chats_update AFTER UPDATE OF title, selection, session_id, binding, paused, problem ON main.chats
WHEN OLD.title IS NOT NEW.title
  OR OLD.selection IS NOT NEW.selection
  OR OLD.session_id IS NOT NEW.session_id
  OR OLD.binding IS NOT NEW.binding
  OR OLD.paused IS NOT NEW.paused
  OR OLD.problem IS NOT NEW.problem
BEGIN INSERT INTO sidebar_changes VALUES (NEW.owner); END;
CREATE TEMP TRIGGER sidebar_areas_insert AFTER INSERT ON main.areas
BEGIN INSERT INTO sidebar_changes VALUES (NEW.owner); END;
CREATE TEMP TRIGGER sidebar_areas_delete AFTER DELETE ON main.areas
BEGIN INSERT INTO sidebar_changes VALUES (OLD.owner); END;
CREATE TEMP TRIGGER sidebar_areas_update AFTER UPDATE ON main.areas
BEGIN INSERT INTO sidebar_changes VALUES (NEW.owner); END;
CREATE TEMP TRIGGER sidebar_workflow_insert AFTER INSERT ON main.area_workflows
BEGIN INSERT INTO sidebar_changes SELECT owner FROM areas WHERE id=NEW.area; END;
CREATE TEMP TRIGGER sidebar_workflow_delete AFTER DELETE ON main.area_workflows
BEGIN INSERT INTO sidebar_changes SELECT owner FROM areas WHERE id=OLD.area; END;
CREATE TEMP TRIGGER sidebar_area_chats_insert AFTER INSERT ON main.area_chats
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=NEW.chat; END;
CREATE TEMP TRIGGER sidebar_area_chats_delete AFTER DELETE ON main.area_chats
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=OLD.chat; END;
CREATE TEMP TRIGGER sidebar_area_chats_update AFTER UPDATE ON main.area_chats
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=NEW.chat; END;
CREATE TEMP TRIGGER sidebar_chat_links_insert AFTER INSERT ON main.chat_links
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=NEW.child; END;
CREATE TEMP TRIGGER sidebar_chat_links_delete AFTER DELETE ON main.chat_links
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=OLD.child; END;
CREATE TEMP TRIGGER sidebar_jobs_insert AFTER INSERT ON main.jobs
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=NEW.chat; END;
CREATE TEMP TRIGGER sidebar_jobs_delete AFTER DELETE ON main.jobs
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=OLD.chat; END;
CREATE TEMP TRIGGER sidebar_jobs_update AFTER UPDATE OF state, pending, selection, snapshot, session_id, binding ON main.jobs
WHEN OLD.state IS NOT NEW.state
  OR OLD.pending IS NOT NEW.pending
  OR OLD.selection IS NOT NEW.selection
  OR (NEW.pending > 0 AND (
       OLD.session_id IS NOT NEW.session_id
       OR OLD.binding IS NOT NEW.binding
       OR OLD.snapshot->'pending' IS NOT NEW.snapshot->'pending'
       OR OLD.snapshot->'generation' IS NOT NEW.snapshot->'generation'
       OR OLD.snapshot->'phase' IS NOT NEW.snapshot->'phase'
       OR OLD.snapshot->'freshness' IS NOT NEW.snapshot->'freshness'
       OR OLD.snapshot->'state' IS NOT NEW.snapshot->'state'))
BEGIN INSERT INTO sidebar_changes SELECT owner FROM chats WHERE id=NEW.chat; END;
CREATE TEMP TRIGGER sidebar_decision_replies_insert AFTER INSERT ON main.decision_replies
BEGIN INSERT INTO sidebar_changes SELECT c.owner FROM chats c JOIN jobs j ON j.chat=c.id WHERE j.id=NEW.source; END;
CREATE TEMP TRIGGER sidebar_decision_replies_delete AFTER DELETE ON main.decision_replies
BEGIN INSERT INTO sidebar_changes SELECT c.owner FROM chats c JOIN jobs j ON j.chat=c.id WHERE j.id=OLD.source; END;
CREATE TEMP TRIGGER sidebar_dismissed_questions_insert AFTER INSERT ON main.dismissed_questions
BEGIN INSERT INTO sidebar_changes SELECT c.owner FROM chats c JOIN jobs j ON j.chat=c.id WHERE j.id=NEW.source; END;
CREATE TEMP TRIGGER sidebar_dismissed_questions_delete AFTER DELETE ON main.dismissed_questions
BEGIN INSERT INTO sidebar_changes SELECT c.owner FROM chats c JOIN jobs j ON j.chat=c.id WHERE j.id=OLD.source; END;
