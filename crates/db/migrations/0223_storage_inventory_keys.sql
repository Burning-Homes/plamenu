-- Remote references commonly arrive before any bytes are cached. The storage
-- projections of these two tables contribute no keys in that state. Guard at
-- the trigger boundary to avoid queueing a row event and running dynamic SQL
-- for every image in an incoming gallery. On update either side may own keys.
DROP TRIGGER storage_inventory ON media_attachments;
CREATE TRIGGER storage_inventory_insert AFTER INSERT ON media_attachments
    FOR EACH ROW WHEN (NEW.file_name IS NOT NULL OR NEW.small_file_name IS NOT NULL OR NEW.caption_vtt IS NOT NULL)
    EXECUTE FUNCTION storage_sync('id');
CREATE TRIGGER storage_inventory_delete AFTER DELETE ON media_attachments
    FOR EACH ROW WHEN (OLD.file_name IS NOT NULL OR OLD.small_file_name IS NOT NULL OR OLD.caption_vtt IS NOT NULL)
    EXECUTE FUNCTION storage_sync('id');
CREATE TRIGGER storage_inventory_update AFTER UPDATE OF account_id,file_name,small_file_name,file_size,
    thumbnail_file_size,remote_url,content_type,description,kind,caption_vtt ON media_attachments
    FOR EACH ROW WHEN (OLD.file_name IS NOT NULL OR OLD.small_file_name IS NOT NULL OR OLD.caption_vtt IS NOT NULL
                    OR NEW.file_name IS NOT NULL OR NEW.small_file_name IS NOT NULL OR NEW.caption_vtt IS NOT NULL)
    EXECUTE FUNCTION storage_sync('id');

DROP TRIGGER storage_inventory ON accounts;
CREATE TRIGGER storage_inventory_insert AFTER INSERT ON accounts
    FOR EACH ROW WHEN (NEW.avatar_file_name IS NOT NULL OR NEW.header_file_name IS NOT NULL)
    EXECUTE FUNCTION storage_sync('id');
CREATE TRIGGER storage_inventory_delete AFTER DELETE ON accounts
    FOR EACH ROW WHEN (OLD.avatar_file_name IS NOT NULL OR OLD.header_file_name IS NOT NULL)
    EXECUTE FUNCTION storage_sync('id');
CREATE TRIGGER storage_inventory_update AFTER UPDATE OF avatar_file_name,header_file_name,avatar_file_size,
    header_file_size,domain ON accounts
    FOR EACH ROW WHEN (OLD.avatar_file_name IS NOT NULL OR OLD.header_file_name IS NOT NULL
                    OR NEW.avatar_file_name IS NOT NULL OR NEW.header_file_name IS NOT NULL)
    EXECUTE FUNCTION storage_sync('id');
