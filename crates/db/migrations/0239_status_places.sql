-- The post's own place, independent of event venues, authors and attachments.
-- A point can be approximate. Keep its radius and public identities separately.
CREATE TABLE status_places (
    status_id bigint PRIMARY KEY REFERENCES statuses(id) ON DELETE CASCADE,
    name text,
    locality text,
    region text,
    country text,
    street text,
    postal_code text,
    latitude double precision CHECK (latitude BETWEEN -90 AND 90),
    longitude double precision CHECK (longitude BETWEEN -180 AND 180),
    radius_m double precision CHECK (radius_m > 0 AND radius_m < 'Infinity'::float8),
    place_uri text,
    aliases text[] NOT NULL DEFAULT '{}',
    CHECK ((latitude IS NULL) = (longitude IS NULL)),
    CHECK (radius_m IS NULL OR latitude IS NOT NULL),
    CHECK (cardinality(aliases) <= 8)
);
