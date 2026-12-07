-- Reject pagination across concurrent writes instead of returning a partial snapshot.
CREATE TABLE sync_revisions (
    owner_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL DEFAULT 0,
    item_count INTEGER NOT NULL DEFAULT 0,
    payload_bytes INTEGER NOT NULL DEFAULT 0
);
INSERT INTO sync_revisions SELECT owner_id, 0, COUNT(*), SUM(length(CAST(encrypted_data AS BLOB))) FROM sync_data GROUP BY owner_id;
CREATE TRIGGER sync_revision_insert AFTER INSERT ON sync_data BEGIN
    INSERT INTO sync_revisions VALUES (NEW.owner_id, 1, 1, length(CAST(NEW.encrypted_data AS BLOB)))
    ON CONFLICT(owner_id) DO UPDATE SET revision = revision + 1, item_count = item_count + 1, payload_bytes = payload_bytes + length(CAST(NEW.encrypted_data AS BLOB));
END;
CREATE TRIGGER sync_revision_update AFTER UPDATE ON sync_data BEGIN
    UPDATE sync_revisions SET revision = revision + 1,
        payload_bytes = payload_bytes - length(CAST(OLD.encrypted_data AS BLOB)) + length(CAST(NEW.encrypted_data AS BLOB))
    WHERE owner_id = NEW.owner_id;
END;
CREATE TRIGGER sync_revision_delete AFTER DELETE ON sync_data BEGIN
    UPDATE sync_revisions SET revision = revision + 1, item_count = item_count - 1,
        payload_bytes = payload_bytes - length(CAST(OLD.encrypted_data AS BLOB))
    WHERE owner_id = OLD.owner_id;
END;
CREATE INDEX idx_sync_data_owner_page ON sync_data(owner_id, updated_at DESC, id DESC);
CREATE INDEX idx_sync_data_owner_type_page ON sync_data(owner_id, data_type, updated_at DESC, id DESC);
