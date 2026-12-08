-- R11/H02: legacy consumption has no per-attempt transport witness.
CREATE TABLE hook_skill_delivery_attempts (
    execution_key TEXT NOT NULL,
    envelope_id INTEGER NOT NULL,
    usage_row_id INTEGER NOT NULL REFERENCES usage(id),
    witness_sha256 TEXT NOT NULL CHECK(length(witness_sha256) = 64
        AND witness_sha256 NOT GLOB '*[^0-9a-f]*'),
    PRIMARY KEY (execution_key, usage_row_id),
    FOREIGN KEY (execution_key, envelope_id)
        REFERENCES hook_skill_deliveries(execution_key, request_id)
);
