-- Advice at the land gate, kept as it was given (Open Work, Next 56), so it
-- can be read beside what review, the checks and a later revert said of the
-- same hand-off. Nothing here is content: the hand-off is named by a digest.
-- `workspace_id` is the thread's, held so a workspace's history is one index
-- range. A deleted member's questions stay, asked by nobody.
CREATE TABLE maidan_land_gate_advice (
    id               BIGSERIAL PRIMARY KEY,
    workspace_id     UUID NOT NULL REFERENCES maidan_workspaces(id) ON DELETE CASCADE,
    thread_id        UUID NOT NULL REFERENCES maidan_threads(id) ON DELETE CASCADE,
    asked_by         UUID REFERENCES maidan_members(id) ON DELETE SET NULL,
    asked_actor_id   UUID,
    provider         TEXT NOT NULL,
    model            TEXT NOT NULL,
    land             TEXT NOT NULL CHECK (land IN ('green', 'amber', 'red')),
    reasons          JSONB NOT NULL,
    answers          JSONB NOT NULL,
    questions_sha256 TEXT NOT NULL,
    packet_sha256    TEXT NOT NULL,
    repo             TEXT,
    pull_number      BIGINT,
    head_sha         TEXT,
    key_source       TEXT NOT NULL,
    input_tokens     BIGINT NOT NULL,
    output_tokens    BIGINT NOT NULL,
    latency_ms       BIGINT NOT NULL,
    recorded_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_land_gate_advice_thread ON maidan_land_gate_advice (thread_id, id);
CREATE INDEX idx_land_gate_advice_workspace ON maidan_land_gate_advice (workspace_id, id);
