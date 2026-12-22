-- Keep non-body search indexes independent. Attachment and poll edits and
-- removals take effect in the same transaction, without copying private text.
CREATE INDEX statuses_search_metadata ON statuses USING gin
    (to_tsvector('simple', coalesce(title,'') || ' ' || spoiler_text))
    WHERE reblog_of_id IS NULL AND deleted_at IS NULL
      AND ingest_provenance <> 'history' AND (title IS NOT NULL OR spoiler_text <> '');

CREATE INDEX media_search_description ON media_attachments USING gin
    (to_tsvector('simple', description))
    WHERE status_id IS NOT NULL AND description IS NOT NULL;

-- The array elements here are always text, independent of date and locale settings.
CREATE FUNCTION poll_search_text(text[]) RETURNS text LANGUAGE sql
    IMMUTABLE PARALLEL SAFE STRICT AS $$ SELECT array_to_string($1, ' ') $$;
CREATE INDEX polls_search_options ON polls USING gin
    (to_tsvector('simple', poll_search_text(options)));
