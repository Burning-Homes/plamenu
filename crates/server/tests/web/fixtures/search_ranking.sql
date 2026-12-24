-- Synthetic, deliberately small enough to enumerate the eligible results.
-- Shared names cross scopes. The last actor, post, tag and app are forbidden.
INSERT INTO accounts(id,username,display_name,note,actor_type,public_key,uri,domain,discoverable,indexable)
SELECT id,handle,label,bio,kind,'','https://' || coalesce(host,'local.invalid') || '/users/' || handle,host,true,true
FROM (VALUES
  (401,'raven','Raven','A naturalist.','Person',NULL),
  (402,'ravenwatch','Raven Watch','A birding group.','Group',NULL),
  (403,'ravenstudio','Raven Studio','Live music and radio.','Person',NULL),
  (404,'birds','Birds','Raven field recordings.','Person',NULL),
  (405,'филин','Филин','Прогулки по лесу.','Person',NULL),
  (406,'recordist','Studio assistant','Recording equipment.','Person','studio.example'),
  (407,'ravenhide','Raven','Raven archive.','Person',NULL)
) AS t(id,handle,label,bio,kind,host);

INSERT INTO groups(account_id,created_by) VALUES (402,401);
INSERT INTO blocks(id,account_id,target_account_id) SELECT 408,407,id FROM accounts WHERE username='alice';
INSERT INTO follows(id,account_id,target_account_id) SELECT 409,id,403 FROM accounts WHERE username='alice';
INSERT INTO statuses(id,account_id,content,title,object_type,visibility) VALUES
  (421,401,'Photographs taken on the coast.','Raven','Article','public'),
  (422,404,'We took a walk to the raven colony.','Raven walk','Note','public'),
  (423,403,'Raven calls in three habitats.','Field recordings','Video','public'),
  (424,401,'The opening of the evening exhibition.','Raven opening','Event','public'),
  (425,404,'Two raven nests in the canopy.',NULL,'Note','public'),
  (426,405,'На этой прогулке мы услышали, как кричит филин.',NULL,'Note','public'),
  (427,403,'Raven archive.','Raven','Article','private'),
  (428,407,'Raven archive.','Raven','Article','public');
UPDATE statuses SET language='ru' WHERE id=426;
INSERT INTO media_attachments(id,account_id,status_id,content_type,kind,processing,file_name,duration,width,height)
VALUES (430,403,423,'video/mp4','video','complete','430.mp4',360,1920,1080);
INSERT INTO status_events(status_id,start_time,end_time,location_name,is_online,event_status,join_mode)
VALUES (424,now()+interval '1 day',now()+interval '1 day 1 hour','Garden',false,'confirmed','free');
INSERT INTO tags(id,name,listable) VALUES (431,'raven',true),(432,'ravenwatch',true),(433,'ravenhide',false);
INSERT INTO status_tags(status_id,tag_id,sort_at) SELECT id,431,sort_at FROM statuses WHERE id IN (421,422,425,427,428);
INSERT INTO collections(id,account_id,name,description,local,discoverable)
VALUES (440,404,'Raven photographers','Natural history',true,true);
INSERT INTO collection_items(id,collection_id,account_id,state) VALUES (441,440,401,'accepted');
INSERT INTO music_artists(id,owner_id,name) VALUES(450,403,'The naturalists');
INSERT INTO music_assets(id,owner_id,title,artist_id,visibility,original_file,stream_file,original_bytes,
    stream_bytes,original_format,audio_hash,duration,release_year,genre)
VALUES (451,403,'Raven song',450,'public','music451.orig','music451.mp3',1,1,'mp3',repeat('b',64),320,1986,'ambient');
INSERT INTO webxdc_packages(digest_multibase,storage_bytes,bundle_bytes) VALUES('ranking-digest',256,'x');
INSERT INTO webxdc_apps(id,owner_account_id,name,visibility,category)
VALUES (460,NULL,'Raven chess','instance','Games'),(461,401,'Raven chess archive','private','Games');
INSERT INTO webxdc_app_versions(id,app_id,digest_multibase,version,filename,manifest_name,current)
SELECT id,id,'ranking-digest','2.0','chess.xdc',name,true FROM webxdc_apps WHERE id IN (460,461);
