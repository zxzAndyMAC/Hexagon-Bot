-- R09: only already-settled four-action records predate host source binding.
-- New or still-pending actions acquire their concrete source on settlement.
ALTER TABLE tool_actions ADD COLUMN task_board_source TEXT;
UPDATE tool_actions SET task_board_source = 'legacy'
WHERE tool IN ('tasks', 'subagent') AND state = 'succeeded';
