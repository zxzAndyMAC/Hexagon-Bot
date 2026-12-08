-- revision15 freeze contract (architect ruling msg_1faac8bd9208): receipts
-- carry an explicit freeze boundary instead of inferring it from envelope
-- timing or call sites. 'materializing' = pinned inside a still-open
-- admission: the live source digest check is still owed before first
-- handoff. 'frozen' = settled — verified handoff (hook_skill_deliveries
-- reconcile) or the pinning admission closed (cross-admission restore);
-- replays consume the stored version and never re-read the live file.
-- Legacy rows default 'frozen': every pre-existing receipt's admission
-- ended long ago, and none of them owe a live check under the new contract.
ALTER TABLE hook_skill_receipts
    ADD COLUMN freeze_state TEXT NOT NULL DEFAULT 'frozen'
    CHECK (freeze_state IN ('materializing', 'frozen'));
