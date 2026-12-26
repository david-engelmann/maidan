-- The question an agent asked a person on a task, and its answer (Next 60).
-- See the Postgres twin.
CREATE TABLE maidan_thread_questions (
    thread_id TEXT PRIMARY KEY REFERENCES maidan_threads(id) ON DELETE CASCADE,
    id TEXT NOT NULL UNIQUE,
    question TEXT NOT NULL,
    ask TEXT NOT NULL,
    asked_by TEXT NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    asked_at TEXT NOT NULL,
    answered_at TEXT,
    answered_by TEXT REFERENCES maidan_members(id) ON DELETE SET NULL,
    chosen INTEGER,
    message_id TEXT REFERENCES maidan_messages(id) ON DELETE SET NULL,
    received_at TEXT
);
CREATE INDEX idx_thread_questions_asked_by ON maidan_thread_questions (asked_by);
CREATE INDEX idx_thread_questions_answered_by ON maidan_thread_questions (answered_by);
CREATE INDEX idx_thread_questions_message ON maidan_thread_questions (message_id);
CREATE INDEX idx_thread_questions_open ON maidan_thread_questions (asked_at) WHERE answered_at IS NULL;
