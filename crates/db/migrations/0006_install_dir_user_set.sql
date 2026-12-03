-- A user-set (relocated) install directory.
--
-- `install_dir_user_set` records that the folder in `install_dir` was chosen by
-- the user (a per-game relocate, ticket #69) rather than reported by a store.
-- `stores::sync::merge` keeps a user-set directory while it still exists on
-- disk, so a later `stores sync` cannot silently revert a relocate (ticket #81).
--
-- Not nullable: every pre-existing row was store- or import-derived, which is
-- the default `0` (store-reported). A relocate flips it to `1`.

ALTER TABLE games ADD COLUMN install_dir_user_set INTEGER NOT NULL DEFAULT 0;
