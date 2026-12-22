-- Keep the reviewed callback mode across password and second-factor legs.
-- Existing challenges use the default query response.
ALTER TABLE two_factor_challenges ADD COLUMN oauth_response_mode text
    CHECK (oauth_response_mode IN ('query', 'fragment', 'form_post'));
