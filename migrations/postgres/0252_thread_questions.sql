-- The question an agent asked a person on a task, and its answer (Next 60).
-- One row a thread: a new question replaces the last. It outlives the claim
-- that asked it, so an answer that comes after the task went back to the queue
-- reaches whoever takes it next.
--
-- `ask` holds why it is asked now, the options, the links and any draft. The
-- person's own words are in the message `message_id` names and not here, so
-- erasing the message erases them.
CREATE TABLE maidan_thread_questions (
    thread_id UUID PRIMARY KEY REFERENCES maidan_threads(id) ON DELETE CASCADE,
    id UUID NOT NULL UNIQUE,
    question TEXT NOT NULL,
    ask JSONB NOT NULL,
    asked_by UUID NOT NULL REFERENCES maidan_members(id) ON DELETE CASCADE,
    asked_at TIMESTAMPTZ NOT NULL,
    answered_at TIMESTAMPTZ,
    answered_by UUID REFERENCES maidan_members(id) ON DELETE SET NULL,
    chosen SMALLINT,
    message_id UUID REFERENCES maidan_messages(id) ON DELETE SET NULL,
    received_at TIMESTAMPTZ
);
CREATE INDEX idx_thread_questions_asked_by ON maidan_thread_questions (asked_by);
CREATE INDEX idx_thread_questions_answered_by ON maidan_thread_questions (answered_by);
CREATE INDEX idx_thread_questions_message ON maidan_thread_questions (message_id);
CREATE INDEX idx_thread_questions_open ON maidan_thread_questions (asked_at) WHERE answered_at IS NULL;
