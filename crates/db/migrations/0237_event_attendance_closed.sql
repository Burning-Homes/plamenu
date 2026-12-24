-- FEP-8a8e distinguishes explicitly closed attendance from an unknown mode.
ALTER TABLE status_events
    DROP CONSTRAINT status_events_join_mode_check,
    ADD CONSTRAINT status_events_join_mode_check
        CHECK (join_mode IS NULL
               OR join_mode IN ('free', 'restricted', 'invite', 'external', 'none'));
