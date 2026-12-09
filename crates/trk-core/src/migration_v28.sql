-- Skip issue-document rewrites when a lifecycle save names unchanged text.
DROP TRIGGER issue_fts_update;
CREATE TRIGGER issue_fts_update AFTER UPDATE OF title, description ON issue
WHEN OLD.title IS NOT NEW.title OR OLD.description IS NOT NEW.description BEGIN
  DELETE FROM search WHERE issue_id = NEW.id AND source = 'issue';
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.id, 'issue', NEW.title || ' ' || NEW.description);
END;
