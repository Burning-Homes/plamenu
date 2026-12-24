//! A library result opens the package description. A session opens its
//! landing page. Neither entry point starts an app or accepts an invitation.
use super::{Catalogue, Document, Hit, Key, PgConnection, Plan, Scope, sql};

pub(super) async fn search(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<Vec<Hit>, sqlx::Error> {
    let q = plan.q;
    let mut c = Catalogue::new(plan);
    if !q.has(Key::In)
        && q.kind()
            .is_none_or(|v| matches!(v, "instance" | "personal"))
    {
        c.branch(&Document{
            source:"app",kind:"CASE WHEN p.owner_account_id IS NULL THEN 'instance' ELSE 'personal' END",
            description:"p.summary",detail:"concat_ws(' · ',p.category,nullif(v.version,''),pg_size_pretty(pkg.storage_bytes::bigint))",
            href:"'/webxdc/library#app-'||p.id",terms:"concat_ws(' ',v.manifest_name,p.category)",
            date:"p.created_at",updated:"p.updated_at",metric:"pkg.storage_bytes",
            artwork:"CASE WHEN v.icon_path IS NOT NULL THEN '/webxdc/library/version/'||v.id||'/icon' END",
            boost:"CASE WHEN p.owner_account_id=i.viewer THEN 35 ELSE 10 END",
            ..Document::default()
        }, "webxdc_apps p JOIN webxdc_app_versions v ON v.app_id=p.id AND v.current
           JOIN webxdc_packages pkg ON pkg.digest_multibase=v.digest_multibase",
           "p.owner_account_id=i.viewer OR (p.owner_account_id IS NULL AND p.visibility IN ('instance','public'))",
           |s,r|{
               match r.key{
                   Key::Kind=>{s.push(if r.value=="personal"{"p.owner_account_id=i.viewer"}else{"p.owner_account_id IS NULL"});}
                   Key::Version=>sql::includes(s,"v.version",&r.value),
                   Key::Category=>sql::includes(s,"p.category",&r.value),
                   Key::Size=>sql::bounds(s,"pkg.storage_bytes",r),
                   Key::Publisher=>sql::includes(s,"split_part(coalesce(v.source_code_url,p.source_url),'/',3)",&r.value),
                   _=>{s.push("FALSE");}
               }
           });
    }
    if plan.can_catalog && !q.has(Key::In) && q.kind().is_none_or(|v| v == "catalogue") {
        // The destination shows the first 500 names per enabled source.
        // External IDs are opaque. Hex makes a stable, fragment-safe anchor.
        c.branch(&Document{
            source:"app-catalogue",kind:"'catalogue'",id:"p.source_id",
            href:"'/webxdc/library/catalog/'||p.source_id||'#app-'||encode(convert_to(p.external_app_id,'UTF8'),'hex')",
            description:"p.summary",detail:"concat_ws(' · ',provider.name,p.category,nullif(p.version,''),pg_size_pretty(p.advertised_size::bigint))",
            terms:"concat_ws(' ',p.category,provider.name)",date:"p.published_at",updated:"p.seen_at",metric:"p.advertised_size",
            tie:"p.external_app_id",..Document::default()
        },"webxdc_catalog_sources provider JOIN LATERAL (SELECT * FROM webxdc_catalog_candidates item
             WHERE item.source_id=provider.id ORDER BY lower(item.name),item.external_app_id LIMIT 500) p ON TRUE",
        "provider.enabled AND NOT EXISTS(SELECT 1 FROM webxdc_apps installed WHERE installed.catalog_source_id=p.source_id
            AND installed.external_app_id=p.external_app_id AND (installed.owner_account_id=i.viewer OR (installed.owner_account_id IS NULL AND installed.visibility IN('instance','public'))))",
        |s,r|{
            match r.key{
                Key::Kind=>{s.push("TRUE");}
                Key::Category=>sql::includes(s,"p.category",&r.value),
                Key::Version=>sql::includes(s,"p.version",&r.value),
                Key::Size=>sql::bounds(s,"p.advertised_size",r),
                Key::Publisher=>sql::includes(s,"concat_ws(' ',provider.name,split_part(p.source_code_url,'/',3))",&r.value),
                _=>{s.push("FALSE");}
            }
        });
    }
    // Session names and invitations are private metadata. Require an
    // explicit My sessions search. Never read webxdc_updates or guest tokens.
    if q.scope == Scope::Apps && (q.kind() == Some("session") || q.has(Key::In)) {
        c.branch(&Document{
            source:"session",kind:"'session'",href:"'/webxdc/session/'||p.id",
            detail:"p.bundle_name",terms:"p.bundle_name",date:"p.published_at",updated:"p.last_activity_at",
            ..Document::default()
        },"webxdc_sessions p",
        "p.ended_at IS NULL AND NOT EXISTS(SELECT 1 FROM webxdc_tombstones tomb WHERE tomb.session_id=p.id)
            AND (p.creator_account_id IS NULL OR NOT account_hidden(i.viewer,p.creator_account_id))
            AND (EXISTS(SELECT 1 FROM webxdc_memberships m WHERE m.session_id=p.id AND m.participant_account_id=i.viewer)
              OR EXISTS(SELECT 1 FROM webxdc_invitations inv JOIN statuses note ON note.id=inv.status_id
               JOIN status_mentions sm ON sm.status_id=note.id AND sm.account_id=i.viewer AND NOT sm.silent
               JOIN accounts sender ON sender.id=note.account_id WHERE inv.session_id=p.id AND note.deleted_at IS NULL
               AND note.ingest_provenance<>'history' AND NOT account_hidden(i.viewer,sender.id) AND sender.deleted_at IS NULL
               AND (sender.portable OR instance_domain_allowed(sender.domain))))",
        |s,r|{
            s.push(match (r.key,r.value.as_str()){
                (Key::Kind,"session")=>"TRUE",
                (Key::In,"owned")=>"p.creator_account_id=i.viewer",
                (Key::In,"joined")=>"EXISTS(SELECT 1 FROM webxdc_memberships m WHERE m.session_id=p.id AND m.participant_account_id=i.viewer AND m.accepted)",
                (Key::In,"invited")=>"NOT EXISTS(SELECT 1 FROM webxdc_memberships m WHERE m.session_id=p.id AND m.participant_account_id=i.viewer)",
                _=>"FALSE",
            });
        });
    }
    c.finish(db, Scope::Apps).await
}
