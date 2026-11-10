-- A scalar aggregate lets ordinary mentions skip planning and executing the
-- role graph. It runs in the caller's statement snapshot for actual actors.
CREATE FUNCTION managed_notification_recipients(actor_id bigint) RETURNS bigint[]
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT ARRAY(
        SELECT DISTINCT r.account_id
        FROM managed_actor_roles(actor_id) r
        JOIN users u ON u.account_id = r.account_id
        WHERE r.role IN ('owner', 'editor', 'moderator')
          AND u.approved AND u.confirmed_at IS NOT NULL AND NOT u.disabled
        ORDER BY r.account_id
    )
$$;
