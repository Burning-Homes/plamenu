-- Limit untrusted profile text per field. Changing or withdrawing the
-- profile invalidates its index entries in the same transaction.
CREATE INDEX accounts_search_bio ON accounts USING gin
    (to_tsvector('simple', left(note, 64000))) WHERE discoverable IS TRUE;
CREATE INDEX account_fields_search ON account_fields USING gin
    (to_tsvector('simple', left(name || ' ' || value, 64000)));

-- A bounded key fits even for a very long federated title. The read also
-- checks whole-title equality, so sharing a prefix never grants an exact hit.
CREATE INDEX statuses_search_exact_title ON statuses (left(lower(title), 96), id DESC)
    WHERE title IS NOT NULL AND deleted_at IS NULL AND reblog_of_id IS NULL
      AND ingest_provenance <> 'history';

-- A valid 1 MiB caption file can exceed the size limit for one tsvector.
-- Use overlapping passages, with room for the longest search phrase.
-- Trim cut words from interior boundaries. Keep all stored text intact.
CREATE FUNCTION search_passages(body text) RETURNS SETOF text
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    WITH pieces AS (
        SELECT pos, pos+24576 <= char_length(body) AS cut_end,
               substring(body FROM pos FOR 24576) AS piece
        FROM generate_series(1, greatest(1, char_length(body)-8192), 16384) AS positions(pos)
    )
    SELECT CASE WHEN pos = 1 AND NOT cut_end THEN piece
                WHEN pos = 1 THEN regexp_replace(piece, '[^[:space:]]+$', '')
                WHEN NOT cut_end THEN regexp_replace(piece, '^[^[:space:]]+', '')
                ELSE regexp_replace(piece, '^[^[:space:]]+|[^[:space:]]+$', '', 'g')
           END
    FROM pieces
$$;

-- GIN only needs the vocabulary. The original passage supplies phrase
-- positions, exclusions and the excerpt returned by an authorized read.
CREATE FUNCTION search_media_words(body text) RETURNS text[]
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT ARRAY(SELECT unnest(tsvector_to_array(to_tsvector('simple', passage)))
                 FROM public.search_passages(body) AS parts(passage))
$$;

CREATE FUNCTION search_media_passage(body text, terms tsquery) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT passage FROM public.search_passages(body) AS parts(passage)
    WHERE to_tsvector('simple', passage) @@ terms
    LIMIT 1
$$;

CREATE INDEX search_transcript ON media_attachments USING gin
    ((search_media_words(transcript) || search_media_words(caption_vtt)))
    WHERE status_id IS NOT NULL AND (transcript IS NOT NULL OR caption_vtt IS NOT NULL);
CREATE INDEX search_caption_text ON video_captions USING gin
    (search_media_words(vtt_body)) WHERE vtt_body IS NOT NULL;
CREATE INDEX search_card_title ON preview_cards USING gin (to_tsvector('simple', left(title, 64000)));
CREATE INDEX search_server_domains ON accounts (lower(domain) text_pattern_ops)
    WHERE domain IS NOT NULL AND NOT portable AND suspended_at IS NULL AND deleted_at IS NULL;

-- A server can know tens of thousands of people for every community.
-- Keep the uncommon actor type on its own short, ordered access path.
CREATE INDEX search_group_accounts ON accounts (id DESC)
    WHERE actor_type = 'Group' AND suspended_at IS NULL
      AND deleted_at IS NULL AND NOT is_internal;
