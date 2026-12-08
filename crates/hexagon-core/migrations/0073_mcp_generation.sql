-- I10: legacy approvals have no evidence of their original MCP instance.
ALTER TABLE tool_actions ADD COLUMN mcp_generation TEXT;
