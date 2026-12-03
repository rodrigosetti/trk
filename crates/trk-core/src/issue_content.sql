-- NULL retains legacy descriptions verbatim; only explicitly filed/converted
-- named content gets a snapshot. No historical issue rows are rewritten.
ALTER TABLE issue ADD COLUMN content TEXT
  CHECK (content IS NULL OR (json_valid(content) AND json_extract(content, '$.kind') IS 'fields'));
