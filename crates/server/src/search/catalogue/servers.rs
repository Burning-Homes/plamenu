//! Local knowledge only. Never probe a typed hostname or infer a global
//! population from the number of accounts encountered by this instance.
use super::{Catalogue, Document, Hit, Key, PgConnection, Plan, Query, Rule, Scope, sql};

pub(super) async fn search(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<Vec<Hit>, sqlx::Error> {
    let q = plan.q;
    if q.scope == Scope::All
        && (q.text.contains(char::is_whitespace) || q.has(Key::Server) || q.has(Key::Origin))
    {
        return Ok(vec![]);
    }
    let mut c = Catalogue::new(plan);
    // Filter out hidden actors before forming groups. Only advertise
    // capabilities already visible in the Discover source picker.
    let mut sources=String::from("(WITH directory AS (SELECT d.id,lower(split_part(d.origin,'/',3)) AS name,d.capabilities,d.valid_until>now() AS verified
          FROM discovery_sources d WHERE d.enabled AND d.verified_at<=now()
            AND d.capabilities && ARRAY['directory','community_directory','video_catalogue']::text[]),
        known AS (SELECT lower(a.domain) AS name,min(a.id) AS id,count(*) AS members,
            bool_or(EXISTS(SELECT 1 FROM follows f WHERE f.target_account_id=a.id AND f.account_id=v.viewer AND NOT f.pending)) AS following
            FROM accounts a CROSS JOIN input v WHERE a.domain IS NOT NULL AND NOT a.portable AND a.suspended_at IS NULL
            AND a.deleted_at IS NULL AND NOT a.is_internal AND a.handle_state NOT IN ('invalidated','disputed')
            AND (a.discoverable IS TRUE OR EXISTS(SELECT 1 FROM follows f WHERE f.target_account_id=a.id AND f.account_id=v.viewer AND NOT f.pending))");
    // A prefix comparison here keeps unrelated domains out of the costly
    // per-account viewer checks on ordinary All searches.
    // A plain hostname cannot be a directory capability. The text parser
    // treats it as one token, so the same prefix is safe in Servers too.
    let hostname = q.text.contains('.')
        && q.text.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        });
    if !q.text.is_empty() && (q.scope == Scope::All || hostname) {
        sources.push_str(" AND starts_with(lower(a.domain),lower(v.term))");
    }
    // Evaluate the same block, mute and silence exclusions as actor
    // search in sets. A function call for each remote account is needlessly
    // expensive when this page is grouped by domain.
    sources.push_str(" AND a.silenced_at IS NULL AND a.id NOT IN (
        SELECT b.target_account_id FROM blocks b WHERE b.account_id=v.viewer
        UNION ALL SELECT b.account_id FROM blocks b WHERE b.target_account_id=v.viewer
        UNION ALL SELECT m.target_account_id FROM mutes m WHERE m.account_id=v.viewer AND (m.expires_at IS NULL OR m.expires_at>now())
        UNION ALL SELECT b.account_id FROM account_domain_blocks b JOIN accounts viewer ON viewer.domain=b.domain AND NOT viewer.portable WHERE viewer.id=v.viewer)
         GROUP BY lower(a.domain))
        SELECT coalesce(d.id,k.id) AS id,coalesce(d.name,k.name) AS name,k.members,k.following,d.capabilities,d.verified
        FROM directory d FULL JOIN known k ON k.name=d.name) p");
    c.branch(&Document{
        source:"server",kind:"''",href:"p.name",terms:"array_to_string(p.capabilities,' ')",metric:"p.members",
        detail:"array_to_string(p.capabilities,' · ')",boost:"CASE WHEN lower(p.name)=lower(i.term) THEN 140 ELSE 0 END",
        ..Document::default()
    },&sources,
    "p.name<>'' AND instance_domain_allowed(lower(p.name))
        AND NOT EXISTS(SELECT 1 FROM account_domain_blocks b WHERE b.account_id=i.viewer AND lower(b.domain)=p.name)
        AND NOT EXISTS(SELECT 1 FROM domain_blocks b WHERE lower(b.domain)=p.name AND b.severity IN ('suspend','silence'))",
    |s,r|{
        match r.key{
            Key::In=>{s.push(match r.value.as_str(){"following"=>"p.following IS TRUE","verified-source"=>"p.verified IS TRUE",_=>"p.members>0"});}
            Key::Members=>sql::bounds(s,"p.members",r),
            Key::Server=>{s.push("p.name=lower(").push_bind(r.value.clone()).push(")");}
            Key::Capability=>sql::includes(s,"array_to_string(p.capabilities,' ')",&r.value),
            _=>{s.push("FALSE");}
        }
    });
    let mut hits = c.finish(db, Scope::Servers).await?;
    for item in &mut hits {
        if let crate::search::Item::Link(link) = &mut item.item {
            link.url = Query {
                scope: Scope::People,
                rules: vec![Rule {
                    key: Key::Server,
                    value: link.title.clone(),
                    exclude: false,
                }],
                ..Query::default()
            }
            .path();
        }
    }
    Ok(hits)
}
