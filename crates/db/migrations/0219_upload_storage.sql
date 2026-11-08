-- Each subsystem projects its durable references into this inventory. Multiple
-- references (publication, reservation, cleanup journal) can describe one file.
-- The highest priority reference supplies the charge until it is retired.
-- The seeded Admin can manage instance uploads. Custom roles can opt in.
UPDATE user_roles SET permissions=permissions | (1::bigint << 24)
WHERE id=2 AND permissions & (1::bigint << 6) <> 0;
ALTER TABLE user_roles ADD COLUMN upload_limit_bytes bigint CHECK (upload_limit_bytes >= 0);
ALTER TABLE gateway_media ADD COLUMN file_bytes bigint CHECK (file_bytes >= 0);
ALTER TABLE site_upload_variants ADD COLUMN file_bytes bigint CHECK (file_bytes >= 0);
ALTER TABLE webxdc_packages ADD COLUMN uploader_id bigint REFERENCES accounts ON DELETE SET NULL;
ALTER TABLE webxdc_packages ADD COLUMN upload_name text;

UPDATE webxdc_packages p SET uploader_id = r.owner_id, upload_name = r.name
FROM (SELECT DISTINCT ON (digest) digest, owner_id, name FROM (
    SELECT v.digest_multibase AS digest, a.owner_account_id AS owner_id, a.name, v.created_at
    FROM webxdc_app_versions v JOIN webxdc_apps a ON a.id=v.app_id
    UNION ALL SELECT digest_multibase,creator_account_id,name,published_at FROM webxdc_sessions
) refs ORDER BY digest, created_at, owner_id NULLS LAST) r WHERE r.digest=p.digest_multibase;

CREATE TABLE storage_promotions (
    asset text PRIMARY KEY,
    uploader_id bigint,
    promoted_by bigint,
    promoted_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO storage_promotions(asset,uploader_id)
SELECT DISTINCT 'xdc:' || p.digest_multibase,p.uploader_id FROM webxdc_packages p
JOIN webxdc_app_versions v USING(digest_multibase) JOIN webxdc_apps a ON a.id=v.app_id
WHERE a.owner_account_id IS NULL;

-- Some old promotions retained a personal alias with a verifiable owner.
INSERT INTO storage_promotions(asset,uploader_id) SELECT 'emoji:'||e.id,min(a.owner_account_id)
FROM custom_emojis e JOIN custom_emoji_aliases a ON a.custom_emoji_id=e.id
WHERE e.owner_account_id IS NULL AND e.domain IS NULL GROUP BY e.id HAVING count(DISTINCT a.owner_account_id)=1;

CREATE TABLE upload_library_marks (
    account_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
    asset text NOT NULL,
    favorite boolean NOT NULL DEFAULT false,
    last_used timestamptz,
    PRIMARY KEY(account_id,asset)
);
ALTER TABLE gateway_media ADD COLUMN storage_id text GENERATED ALWAYS AS (account_id::text || ':' || encode(digest,'hex')) STORED;
ALTER TABLE video_captions ADD COLUMN storage_id text GENERATED ALWAYS AS (media_id::text || ':' || language) STORED;
-- Independent publication names may be hard links to one physical file.
-- A backend that copies bytes registers the new physical key instead.
CREATE TABLE storage_links (
    alias text PRIMARY KEY, physical_key text NOT NULL, asset text NOT NULL,
    uploader_id bigint, category text NOT NULL
);
CREATE TABLE storage_measurements (file_key text PRIMARY KEY, bytes bigint NOT NULL CHECK(bytes>=0));
CREATE TYPE storage_part AS (
    file_key text, asset text, uploader_id bigint, category text, label text, bytes bigint, priority integer
);
CREATE TABLE storage_references (
    source_table text NOT NULL, source_id text NOT NULL,
    file_key text NOT NULL, asset text NOT NULL, uploader_id bigint, category text NOT NULL,
    label text NOT NULL, bytes bigint CHECK(bytes>=0), priority integer NOT NULL,
    PRIMARY KEY(source_table,source_id,file_key)
);
CREATE INDEX storage_reference_key ON storage_references(file_key,priority DESC);
CREATE TABLE storage_files (
    file_key text PRIMARY KEY, asset text NOT NULL, owner_id bigint, uploader_id bigint,
    category text NOT NULL, label text NOT NULL, bytes bigint CHECK(bytes>=0)
);
CREATE INDEX storage_files_owner ON storage_files(owner_id,bytes DESC);
CREATE INDEX storage_files_uploader ON storage_files(uploader_id) WHERE uploader_id IS NOT NULL;
CREATE INDEX storage_files_asset ON storage_files(asset);
CREATE INDEX storage_files_largest ON storage_files(bytes DESC);
CREATE TABLE storage_balances (
    account_id bigint PRIMARY KEY,
    bytes bigint NOT NULL CHECK(bytes>=0),
    change_xid xid8,
    starting_bytes bigint NOT NULL DEFAULT 0
);

-- Positive increments serialize on a single balance row even if two unrelated
-- upload systems accept files concurrently. A failure rolls back the reference
-- and the charge together. Reductions remain possible after a limit is lowered.
CREATE FUNCTION storage_adjust(who bigint, delta bigint, enforce boolean) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE used bigint; previous bigint; ceiling bigint;
BEGIN
    IF who IS NULL OR delta=0 THEN RETURN; END IF;
    INSERT INTO storage_balances(account_id,bytes) VALUES(who,0) ON CONFLICT DO NOTHING;
    -- Retiring an asset may transfer its bytes to a cleanup journal in the
    -- same transaction. This remains possible above a newly lowered limit.
    UPDATE storage_balances SET bytes=bytes+delta,
        starting_bytes=CASE WHEN change_xid=pg_current_xact_id() THEN starting_bytes ELSE bytes END,
        change_xid=pg_current_xact_id() WHERE account_id=who RETURNING bytes,starting_bytes INTO used,previous;
    IF enforce AND delta>0 THEN
        SELECT r.upload_limit_bytes INTO ceiling FROM users u JOIN user_roles r ON r.id=u.role_id
        WHERE u.account_id=who;
        IF used>ceiling AND used>previous THEN
            RAISE EXCEPTION USING ERRCODE='PQU01',
                MESSAGE='This upload exceeds your storage limit. Check Storage in settings.';
        END IF;
    END IF;
END;
$$;

CREATE FUNCTION storage_refresh(k text,enforce boolean DEFAULT true) RETURNS void LANGUAGE plpgsql AS $$
DECLARE previous storage_files; chosen storage_files;
BEGIN
    PERFORM pg_advisory_xact_lock(21901,hashtext(k));
    SELECT * INTO previous FROM storage_files WHERE file_key=k;
    SELECT r.file_key,r.asset,CASE WHEN p.asset IS NULL AND r.category<>'Exports' THEN r.uploader_id END,
        coalesce(p.uploader_id,r.uploader_id),r.category,r.label,coalesce(r.bytes,m.bytes)
    INTO chosen FROM storage_references r LEFT JOIN storage_promotions p ON p.asset=r.asset
    LEFT JOIN storage_measurements m ON m.file_key=r.file_key
    WHERE r.file_key=k ORDER BY r.priority DESC,r.bytes IS NULL,r.source_id LIMIT 1;
    IF chosen IS NOT DISTINCT FROM previous THEN RETURN; END IF;
    IF previous.owner_id IS NOT DISTINCT FROM chosen.owner_id THEN
        PERFORM storage_adjust(chosen.owner_id,coalesce(chosen.bytes,0)-coalesce(previous.bytes,0),enforce);
    ELSE
        PERFORM storage_adjust(previous.owner_id,-coalesce(previous.bytes,0),false);
        PERFORM storage_adjust(chosen.owner_id,coalesce(chosen.bytes,0),enforce);
    END IF;
    IF chosen.file_key IS NULL THEN
        DELETE FROM storage_measurements WHERE file_key=k;
        DELETE FROM storage_files WHERE file_key=k;
    ELSE
        INSERT INTO storage_files SELECT chosen.* ON CONFLICT(file_key) DO UPDATE SET
            asset=excluded.asset,owner_id=excluded.owner_id,uploader_id=excluded.uploader_id,
            category=excluded.category,label=excluded.label,bytes=excluded.bytes;
    END IF;
END;
$$;

-- Adapter functions accept the changed row itself so metadata updates never
-- scan another owner's library. Track only columns relevant to each adapter.
CREATE FUNCTION storage_sync() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE old_keys text[]; new_keys text[]; k text; rid text; admitted boolean := true;
BEGIN
    IF TG_OP<>'INSERT' THEN
        EXECUTE format('SELECT ($1).%I::text',TG_ARGV[0]) INTO rid USING OLD;
        WITH gone AS (DELETE FROM storage_references WHERE source_table=TG_TABLE_NAME AND source_id=rid RETURNING file_key)
        SELECT array_agg(file_key) INTO old_keys FROM gone;
    END IF;
    IF TG_OP<>'DELETE' THEN
        EXECUTE format('WITH added AS (INSERT INTO storage_references
            SELECT %L,($1).%I::text,coalesce(l.physical_key,p.file_key),coalesce(l.asset,p.asset),
                CASE WHEN l.alias IS NULL THEN p.uploader_id ELSE l.uploader_id END,
                coalesce(l.category,p.category),p.label,p.bytes,p.priority
            FROM %I($1) p LEFT JOIN storage_links l ON l.alias=p.file_key WHERE p.file_key IS NOT NULL
            ON CONFLICT DO NOTHING RETURNING file_key) SELECT array_agg(file_key) FROM added',
            TG_TABLE_NAME,TG_ARGV[0],'storage_' || TG_TABLE_NAME) INTO new_keys USING NEW;
    END IF;
    -- A stopped encoder may have written its final fragment before noticing
    -- a full quota. Always account for bytes already on disk.
    IF TG_NARGS=2 AND TG_OP='UPDATE' THEN
        EXECUTE format('SELECT NOT ($1).%I',TG_ARGV[1]) INTO admitted USING NEW;
    END IF;
    FOR k IN SELECT DISTINCT asset FROM storage_references
        WHERE file_key=ANY(new_keys) ORDER BY asset LOOP
        PERFORM pg_advisory_xact_lock(21902,hashtext(k));
    END LOOP;
    FOR k IN SELECT key FROM unnest(old_keys || new_keys) key GROUP BY key
        ORDER BY coalesce(key=ANY(new_keys),false),key LOOP
        PERFORM storage_refresh(k,admitted);
    END LOOP;
    RETURN NULL;
END;
$$;

CREATE FUNCTION storage_media_attachments(r media_attachments) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT f.key,'media:'||r.id,CASE WHEN r.remote_url IS NULL THEN r.account_id END,
        CASE WHEN r.remote_url IS NOT NULL THEN 'Remote cache' WHEN r.kind='gifv' OR r.content_type='image/gif' THEN 'GIFs'
             WHEN r.content_type LIKE 'image/%' THEN 'Images' WHEN r.content_type LIKE 'audio/%' THEN 'Audio'
             WHEN r.content_type LIKE 'video/%' THEN 'Videos' ELSE 'Files' END,
        coalesce(nullif(left(r.description,160),''),r.content_type),f.size,10
    FROM (VALUES(r.file_name,r.file_size),(r.small_file_name,r.thumbnail_file_size),
        (CASE WHEN r.caption_vtt IS NOT NULL THEN 'caption:'||r.id END,octet_length(r.caption_vtt)::bigint)) f(key,size)
$$;

CREATE FUNCTION storage_video_storage_reservations(r video_storage_reservations) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name, coalesce((SELECT 'clip:'||c.id FROM live_clips c WHERE c.file_name=r.file_name),
            CASE WHEN r.file_name LIKE '%.livereplay.%' THEN 'replay:'||split_part(r.file_name,'.livereplay.',1)
                 WHEN r.file_name LIKE '%.liveclip.mp4' THEN 'clip:'||split_part(r.file_name,'.',1) ELSE 'media:'||r.media_id END),nullif(r.account_id,0),
        CASE WHEN r.file_name LIKE '%.live%' THEN 'Live video' ELSE 'Videos' END,
        coalesce((SELECT nullif(title,'') FROM video_drafts WHERE media_id=r.media_id),'Video '||r.media_id),
        r.reserved_bytes,50
$$;

CREATE FUNCTION storage_accounts(r accounts) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT f.key,f.slot||':'||f.key,CASE WHEN r.domain IS NULL THEN
            coalesce((SELECT owner_account_id FROM video_channels WHERE account_id=r.id),
                (SELECT created_by FROM groups WHERE account_id=r.id),r.id) END,
        CASE WHEN r.domain IS NULL THEN 'Profile images' ELSE 'Remote cache' END,f.slot,f.size,20
    FROM (VALUES(r.avatar_file_name,'Avatar',r.avatar_file_size),(r.header_file_name,'Header',r.header_file_size)) f(key,slot,size)
$$;

CREATE FUNCTION storage_custom_emojis(r custom_emojis) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.image_file_name,'emoji:'||r.id,r.owner_account_id,
        CASE WHEN r.domain IS NULL THEN 'Custom emoji' ELSE 'Remote cache' END,':'||r.shortcode||':',r.image_file_size,20
$$;

CREATE FUNCTION storage_music_assets(r music_assets) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT f.key,'track:'||r.id,r.owner_id,'Music',r.title,f.size,50
    FROM (VALUES(CASE WHEN NOT r.indexed_original THEN r.original_file END,r.original_bytes),
        (CASE WHEN r.stream_bytes>0 THEN r.stream_file END,r.stream_bytes)) f(key,size)
$$;

CREATE FUNCTION storage_music_artworks(r music_artworks) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'art:'||r.id,r.owner_id,'Artwork','Music artwork',r.size_bytes,50
$$;

CREATE FUNCTION storage_music_renditions(r music_renditions) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'track:'||r.asset_id,r.owner_id,'Music','Audio rendition',r.size_bytes,50 WHERE r.state='ready'
$$;

CREATE FUNCTION storage_music_downloads(r music_downloads) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'download:'||r.id,r.owner_id,'Downloads',r.label,r.size_bytes,50 WHERE r.state='ready'
$$;

-- Rendition reservations are made before a worker writes the output. Carry
-- the track identity through that interval and through deferred cleanup.
ALTER TABLE music_storage_debt ADD COLUMN asset_id bigint;
UPDATE music_storage_debt d SET asset_id=r.asset_id FROM music_renditions r WHERE r.file_name=d.file_name;
CREATE FUNCTION storage_music_storage_debt(r music_storage_debt) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,coalesce('track:'||r.asset_id,(SELECT asset FROM storage_files WHERE file_key=r.file_name),
            CASE WHEN r.file_name ~ '^music[0-9]+\.' THEN 'track:'||substring(r.file_name from '^music([0-9]+)') ELSE 'pending:'||r.file_name END),
        r.owner_id,'Music','Audio storage reservation',r.size_bytes,5
$$;

CREATE FUNCTION storage_webxdc_packages(r webxdc_packages) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT 'xdc:'||r.digest_multibase,'xdc:'||r.digest_multibase,r.uploader_id,'Webxdc',coalesce(r.upload_name,'Webxdc package'),r.storage_bytes,20
$$;

CREATE FUNCTION storage_webxdc_sessions(r webxdc_sessions) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT 'xdc-data:'||r.id,'xdc-data:'||r.id,r.creator_account_id,'Webxdc',r.name,
        r.storage_bytes-p.storage_bytes,20 FROM webxdc_packages p
    WHERE p.digest_multibase=r.digest_multibase AND r.storage_bytes>p.storage_bytes
$$;

CREATE FUNCTION storage_account_archives(r account_archives) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'export:'||r.id,r.account_id,'Exports','Account export',r.file_size,20
$$;

CREATE FUNCTION storage_gateway_media(r gateway_media) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'gateway:'||encode(r.digest,'hex'),r.account_id,'Gateway',r.content_type,r.file_bytes,20
$$;

CREATE FUNCTION storage_site_uploads(r site_uploads) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'site:'||r.var,NULL::bigint,'Site images',r.var,r.file_size,20
$$;

CREATE FUNCTION storage_site_upload_variants(r site_upload_variants) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'site:'||r.var,NULL::bigint,'Site images',r.var||' '||r.style,r.file_bytes,20
$$;

CREATE FUNCTION storage_preview_cards(r preview_cards) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.image_file_name,'card:'||r.id,NULL::bigint,'Remote cache','Link preview',r.image_file_size,20
$$;

CREATE FUNCTION storage_media_hls_segments(r media_hls_segments) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.cache_file,'segments:'||r.media_id,NULL::bigint,'Remote cache','Cached video segment',r.bytes,20
$$;

CREATE FUNCTION storage_video_mirror_assets(r video_mirror_assets) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT r.file_name,'mirror:'||r.mirror_id,NULL::bigint,'Video mirrors',r.public_name,r.bytes,20
$$;

CREATE FUNCTION storage_video_captions(r video_captions) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT 'track-vtt:'||r.storage_id,'media:'||r.media_id,m.account_id,'Captions',r.language,octet_length(r.vtt_body)::bigint,20
    FROM media_attachments m WHERE m.id=r.media_id AND r.vtt_body IS NOT NULL
$$;

-- A migration takes one pass over existing references. Live writes maintain
-- only the changed row and the handful of keys it references.
ALTER TABLE webxdc_catalog_candidates ADD COLUMN storage_id text GENERATED ALWAYS AS (source_id::text || ':' || external_app_id) STORED;
CREATE FUNCTION storage_webxdc_catalog_candidates(r webxdc_catalog_candidates) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT 'catalog-icon:'||r.storage_id,'catalog-icon:'||r.storage_id,NULL::bigint,'Remote cache',
        r.name,octet_length(r.icon_bytes)::bigint,20 WHERE r.icon_bytes IS NOT NULL
$$;
CREATE FUNCTION storage_discovery_server_icons(r discovery_server_icons) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT 'server-icon:'||r.source_id,'server-icon:'||r.source_id,NULL::bigint,'Remote cache',
        'Server icon',octet_length(r.image)::bigint,20 WHERE r.image IS NOT NULL
$$;
CREATE PROCEDURE register_storage_source(source_table regclass, identity_column name, tracked_columns text)
LANGUAGE plpgsql AS $$
DECLARE projection name; columns_sql text;
BEGIN
    SELECT 'storage_' || relname INTO STRICT projection FROM pg_class WHERE oid=source_table;
    SELECT string_agg(quote_ident(col),',') INTO columns_sql FROM unnest(string_to_array(tracked_columns,',')) col;
    EXECUTE format('INSERT INTO storage_references SELECT %L,r.%I::text,p.* FROM %s r
        CROSS JOIN LATERAL %I(r) p WHERE p.file_key IS NOT NULL ON CONFLICT DO NOTHING',
        source_table::text,identity_column,source_table,projection);
    EXECUTE format('CREATE TRIGGER storage_inventory AFTER INSERT OR DELETE OR UPDATE OF %s
        ON %s FOR EACH ROW EXECUTE FUNCTION storage_sync(%L)',columns_sql,source_table,identity_column);
END;
$$;
CALL register_storage_source('media_attachments','id','account_id,file_name,small_file_name,file_size,thumbnail_file_size,remote_url,content_type,description,kind,caption_vtt');
CALL register_storage_source('video_storage_reservations','file_name','account_id,reserved_bytes,media_id');
CALL register_storage_source('webxdc_catalog_candidates','storage_id','icon_bytes,name');
CALL register_storage_source('discovery_server_icons','source_id','image');
CALL register_storage_source('accounts','id','avatar_file_name,header_file_name,avatar_file_size,header_file_size,domain');
CALL register_storage_source('custom_emojis','id','image_file_name,image_file_size,owner_account_id,shortcode,domain');
CALL register_storage_source('music_assets','id','original_file,stream_file,indexed_original,original_bytes,stream_bytes,owner_id,title');
CALL register_storage_source('music_artworks','id','file_name,owner_id,asset_id,size_bytes');
CALL register_storage_source('music_renditions','id','state,file_name,owner_id,asset_id,size_bytes');
CALL register_storage_source('music_downloads','id','state,file_name,owner_id,size_bytes,label');
CALL register_storage_source('music_storage_debt','file_name','owner_id,size_bytes,asset_id');
CALL register_storage_source('webxdc_packages','digest_multibase','uploader_id,upload_name,storage_bytes');
CALL register_storage_source('webxdc_sessions','id','storage_bytes,creator_account_id,name,digest_multibase');
CALL register_storage_source('account_archives','id','file_name,file_size');
CALL register_storage_source('gateway_media','storage_id','file_name,file_bytes,content_type');
CALL register_storage_source('site_uploads','var','file_name,file_size');
CALL register_storage_source('site_upload_variants','file_name','file_name,file_bytes');
CALL register_storage_source('preview_cards','id','image_file_name,image_file_size');
CALL register_storage_source('media_hls_segments','id','cache_file,bytes');
CALL register_storage_source('video_mirror_assets','id','file_name,bytes');
CALL register_storage_source('video_captions','storage_id','vtt_body');

INSERT INTO storage_files
SELECT DISTINCT ON(r.file_key) r.file_key,r.asset,
    CASE WHEN p.asset IS NULL AND r.category<>'Exports' THEN r.uploader_id END,coalesce(p.uploader_id,r.uploader_id),
    r.category,r.label,r.bytes
FROM storage_references r LEFT JOIN storage_promotions p ON p.asset=r.asset
ORDER BY r.file_key,r.priority DESC,r.bytes IS NULL,r.source_id;
INSERT INTO storage_balances(account_id,bytes) SELECT owner_id,coalesce(sum(bytes),0)::bigint FROM storage_files
WHERE owner_id IS NOT NULL GROUP BY owner_id;

CREATE FUNCTION storage_sponsor(item text, staff bigint) RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE credited bigint; k text;
BEGIN
    -- Serializes sponsorship with new renditions for the same asset.
    PERFORM pg_advisory_xact_lock(21902,hashtext(item));
    SELECT uploader_id INTO credited FROM storage_files WHERE asset=item AND owner_id IS NOT NULL LIMIT 1;
    IF credited IS NULL THEN RETURN false; END IF;
    INSERT INTO storage_promotions VALUES(item,credited,staff,now()) ON CONFLICT DO NOTHING;
    FOR k IN SELECT file_key FROM storage_files WHERE asset=item ORDER BY file_key LOOP
        PERFORM storage_refresh(k);
    END LOOP;
    RETURN true;
END;
$$;
CREATE FUNCTION storage_emoji_promotion() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM storage_sponsor('emoji:'||OLD.id,NULL);
    RETURN NEW;
END;
$$;
CREATE TRIGGER storage_emoji_promotion BEFORE UPDATE OF owner_account_id ON custom_emojis
    FOR EACH ROW WHEN (OLD.owner_account_id IS NOT NULL AND NEW.owner_account_id IS NULL)
    EXECUTE FUNCTION storage_emoji_promotion();
CREATE FUNCTION storage_app_promotion() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE webxdc_packages SET upload_name=left(NEW.manifest_name,120) WHERE digest_multibase=NEW.digest_multibase AND upload_name IS NULL;
    IF EXISTS(SELECT 1 FROM webxdc_apps WHERE id=NEW.app_id AND owner_account_id IS NULL) THEN
        PERFORM storage_sponsor('xdc:'||NEW.digest_multibase,NEW.created_by_account_id);
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER storage_app_promotion AFTER INSERT ON webxdc_app_versions
    FOR EACH ROW EXECUTE FUNCTION storage_app_promotion();

-- Ready, reusable representations only. Raw transcode inputs, cleanup journals
-- and private export archives are accounting entries, never picker sources.
ALTER TABLE media_attachments DROP CONSTRAINT media_attachments_kind_check;
ALTER TABLE media_attachments ADD CHECK(kind IN ('image','gifv','audio','video','unknown'));
ALTER TABLE media_attachments ADD COLUMN reused_from text, ADD COLUMN upload_limit_hit boolean NOT NULL DEFAULT false;
CREATE TABLE instance_uploads (
    asset text PRIMARY KEY, uploader_id bigint, title text NOT NULL, category text NOT NULL,
    kind text NOT NULL, content_type text NOT NULL, attributes jsonb NOT NULL,
    main_file text NOT NULL UNIQUE, small_file text UNIQUE, main_bytes bigint NOT NULL, small_bytes bigint,
    sort_id bigint NOT NULL
);
CREATE FUNCTION storage_instance_uploads(r instance_uploads) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT f.key,r.asset,NULL::bigint,r.category,r.title,f.size,50
    FROM (VALUES(r.main_file,r.main_bytes),(r.small_file,r.small_bytes)) f(key,size)
$$;
CREATE TRIGGER storage_inventory AFTER INSERT OR DELETE OR UPDATE ON instance_uploads
    FOR EACH ROW EXECUTE FUNCTION storage_sync('asset');

CREATE INDEX upload_media_asset ON media_attachments ((CASE WHEN file_name LIKE '%.livereplay.%'
    THEN 'replay:'||split_part(file_name,'.livereplay.',1) ELSE 'media:'||id::text END))
    WHERE reused_from IS NULL AND remote_url IS NULL AND processing='complete' AND file_name IS NOT NULL;
CREATE INDEX upload_media_copies ON media_attachments(reused_from) WHERE reused_from IS NOT NULL;
CREATE VIEW upload_media_items AS
SELECT CASE WHEN m.file_name LIKE '%.livereplay.%' THEN 'replay:'||split_part(m.file_name,'.livereplay.',1) ELSE 'media:'||m.id::text END AS asset,m.account_id AS uploader_id,false AS shared,
    coalesce(nullif(s.title,''),nullif(m.description,''),nullif(left(s.text,120),''),m.content_type) AS title,
    CASE WHEN m.file_name LIKE '%.livereplay.%' THEN 'Live video' WHEN m.kind='gifv' OR m.content_type='image/gif' THEN 'GIFs'
         WHEN m.content_type LIKE 'image/%' THEN 'Images' WHEN m.content_type LIKE 'audio/%' THEN 'Audio'
         WHEN m.content_type LIKE 'video/%' THEN 'Videos' ELSE 'Files' END AS category,
    coalesce(m.kind,'unknown') AS kind,m.content_type,m.file_name AS main_file,m.small_file_name AS small_file,
    jsonb_strip_nulls(jsonb_build_object('description',m.description,'width',m.width,'height',m.height,
        'small_width',m.small_width,'small_height',m.small_height,'duration',m.duration,'bitrate',m.bitrate,
        'frame_rate',m.frame_rate,'blurhash',m.blurhash,'focus_x',m.focus_x,'focus_y',m.focus_y,
        'transcript',m.transcript,'caption_vtt',m.caption_vtt,'decorative',m.decorative,
        'audio_described',m.audio_described,'visuals_conveyed_in_audio',m.visuals_conveyed_in_audio)) AS attributes,m.id AS sort_id,m.description,m.reused_from
FROM media_attachments m LEFT JOIN statuses s ON s.id=m.status_id
WHERE m.remote_url IS NULL AND m.file_name IS NOT NULL AND m.processing='complete'
    AND (m.live_state IS NULL OR m.file_name LIKE '%.livereplay.mp4') AND s.deleted_at IS NULL
    AND NOT EXISTS(SELECT 1 FROM video_drafts d WHERE d.media_id=m.id AND d.state<>'ready')
    AND NOT EXISTS(SELECT 1 FROM music_assets t WHERE t.stream_file=m.file_name)
    -- STUBFILTER: reusable attachments from live publications and owned drafts.
;
CREATE VIEW upload_sources AS
SELECT asset,uploader_id,shared,title,category,kind,content_type,main_file,small_file,attributes,sort_id,description
FROM upload_media_items WHERE reused_from IS NULL
UNION ALL SELECT 'track:'||t.id,t.owner_id,false,t.title||' — '||a.name,'Music','audio','audio/mpeg',
    t.stream_file,NULL,jsonb_build_object('description',t.title,'duration',t.duration),t.id,t.title
    FROM music_assets t JOIN music_artists a ON a.id=t.artist_id
UNION ALL SELECT 'emoji:'||e.id,coalesce(p.uploader_id,e.owner_account_id),e.owner_account_id IS NULL OR p.asset IS NOT NULL,
    ':'||e.shortcode||':','Custom emoji','image',coalesce(e.image_content_type,'application/octet-stream'),e.image_file_name,NULL,
    jsonb_build_object('description',e.shortcode),e.id,e.shortcode
    FROM custom_emojis e LEFT JOIN storage_promotions p ON p.asset='emoji:'||e.id
    WHERE e.domain IS NULL AND (NOT e.retired OR p.asset IS NOT NULL) AND NOT e.disabled AND e.image_file_name IS NOT NULL
UNION ALL SELECT f.slot||':'||f.key,coalesce(c.owner_account_id,g.created_by,a.id),false,f.slot,
    'Profile images','image','application/octet-stream',f.key,NULL,jsonb_build_object('description',f.description),a.id,f.description
    FROM accounts a CROSS JOIN LATERAL (VALUES ('Avatar',a.avatar_file_name,a.avatar_description),
        ('Header',a.header_file_name,a.header_description)) f(slot,key,description)
    LEFT JOIN video_channels c ON c.account_id=a.id LEFT JOIN groups g ON g.account_id=a.id
    WHERE a.domain IS NULL AND f.key IS NOT NULL
UNION ALL SELECT 'art:'||a.id,a.owner_id,false,'Music artwork','Artwork','image',a.content_type,a.file_name,NULL,'{}'::jsonb,a.id,NULL::text FROM music_artworks a
UNION ALL SELECT 'gateway:'||encode(g.digest,'hex'),g.account_id,false,g.content_type,'Gateway',
    CASE WHEN split_part(g.content_type,'/',1) IN ('image','audio','video') THEN split_part(g.content_type,'/',1) ELSE 'unknown' END,
    g.content_type,g.file_name,NULL,'{}'::jsonb,(floor(extract(epoch FROM g.created_at)*1000)::bigint << 16),NULL::text FROM gateway_media g
UNION ALL SELECT 'clip:'||c.id,v.account_id,false,'Live clip','Live video','video','video/mp4',
    c.file_name,NULL,'{}'::jsonb,c.id,NULL::text FROM live_clips c JOIN video_storage_reservations v USING(file_name) WHERE c.ready
UNION ALL SELECT 'xdc:'||p.digest_multibase,coalesce(promotion.uploader_id,p.uploader_id),
    EXISTS(SELECT 1 FROM webxdc_app_versions v JOIN webxdc_apps a ON a.id=v.app_id WHERE
        v.digest_multibase=p.digest_multibase AND a.owner_account_id IS NULL AND a.visibility IN ('instance','public')),
    coalesce(p.upload_name,'Webxdc app'),'Webxdc','unknown','application/webxdc+zip',
    NULL,NULL,'{}'::jsonb,coalesce(
        least((SELECT min(v.id) FROM webxdc_app_versions v WHERE v.digest_multibase=p.digest_multibase),
              (SELECT min(s.id) FROM webxdc_sessions s WHERE s.digest_multibase=p.digest_multibase)),0),NULL::text
    FROM webxdc_packages p LEFT JOIN storage_promotions promotion ON promotion.asset='xdc:'||p.digest_multibase
UNION ALL SELECT asset,uploader_id,true,title,category,kind,content_type,main_file,small_file,attributes,sort_id,attributes->>'description'
    FROM instance_uploads;

-- A surviving attachment keeps its library identity and favorites if the
-- original publication disappears. A shared snapshot always takes precedence.
CREATE VIEW upload_library AS SELECT * FROM upload_sources
UNION ALL SELECT m.reused_from,m.uploader_id,false,m.title,m.category,m.kind,m.content_type,
    m.main_file,m.small_file,m.attributes,m.sort_id,m.description
FROM upload_media_items m WHERE m.reused_from IS NOT NULL
    AND NOT EXISTS(SELECT 1 FROM upload_sources s WHERE s.asset=m.reused_from);

CREATE FUNCTION storage_name_session_package() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE webxdc_packages SET upload_name=left(NEW.bundle_name,120)
    WHERE digest_multibase=NEW.digest_multibase AND upload_name IS NULL;
    RETURN NULL;
END;
$$;
CREATE TRIGGER storage_name_session_package AFTER INSERT ON webxdc_sessions
    FOR EACH ROW EXECUTE FUNCTION storage_name_session_package();

CREATE INDEX storage_missing_sizes ON storage_files(file_key) WHERE bytes IS NULL;
CREATE FUNCTION storage_measure(k text,n bigint) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(21901,hashtext(k));
    IF EXISTS(SELECT 1 FROM storage_files WHERE file_key=k AND bytes IS NULL) THEN
        INSERT INTO storage_measurements VALUES(k,n) ON CONFLICT(file_key) DO UPDATE SET bytes=excluded.bytes;
        PERFORM storage_refresh(k,false);
    END IF;
END;
$$;

CREATE FUNCTION storage_forget_links() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM storage_links WHERE alias IN (OLD.file_name,OLD.small_file_name);
    RETURN NULL;
END;
$$;
CREATE TRIGGER storage_forget_links AFTER DELETE ON media_attachments
    FOR EACH ROW EXECUTE FUNCTION storage_forget_links();

CREATE FUNCTION storage_release_package_owner() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE webxdc_packages p SET uploader_id=NULL
    WHERE digest_multibase=OLD.digest_multibase AND uploader_id IS NOT NULL
      AND NOT EXISTS(SELECT 1 FROM webxdc_sessions s WHERE s.digest_multibase=p.digest_multibase AND s.creator_account_id=p.uploader_id)
      AND NOT EXISTS(SELECT 1 FROM webxdc_app_versions v JOIN webxdc_apps a ON a.id=v.app_id
                     WHERE v.digest_multibase=p.digest_multibase AND a.owner_account_id=p.uploader_id);
    RETURN NULL;
END;
$$;
CREATE TRIGGER storage_release_package_owner AFTER DELETE ON webxdc_sessions FOR EACH ROW EXECUTE FUNCTION storage_release_package_owner();
CREATE TRIGGER storage_release_package_owner AFTER DELETE ON webxdc_app_versions FOR EACH ROW EXECUTE FUNCTION storage_release_package_owner();

-- Live replay fragments are measured by the ingest worker's existing file-size
-- check. The HLS playback window is bounded transient scratch.
ALTER TABLE native_live_sessions ADD COLUMN recording_bytes bigint NOT NULL DEFAULT 0 CHECK(recording_bytes>=0),
    ADD COLUMN recording_quota_hit boolean NOT NULL DEFAULT false;
CREATE FUNCTION storage_native_live_sessions(r native_live_sessions) RETURNS SETOF storage_part
LANGUAGE sql STABLE AS $$
    SELECT 'recording:'||r.session_id,'recording:'||r.session_id,b.owner_account_id,
        'Live video','Live recording',r.recording_bytes,20 FROM native_live_broadcasts b
    WHERE b.media_id=r.media_id AND r.recording_bytes>0
$$;
CREATE TRIGGER storage_inventory AFTER INSERT OR DELETE OR UPDATE OF recording_bytes
    ON native_live_sessions FOR EACH ROW EXECUTE FUNCTION storage_sync('session_id','recording_quota_hit');
CREATE FUNCTION storage_start_recording() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.recording_bytes=1;
    RETURN NEW;
END;
$$;
CREATE TRIGGER storage_start_recording BEFORE INSERT ON native_live_sessions
    FOR EACH ROW WHEN (NEW.recorded AND NEW.ended_at IS NULL) EXECUTE FUNCTION storage_start_recording();
