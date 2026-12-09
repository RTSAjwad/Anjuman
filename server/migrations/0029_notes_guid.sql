-- Anki note GUID (Anki import, Phase 0).
--
-- Every Anki note carries a stable GUID. It is the idempotency key for
-- re-importing a deck: the importer (Phase 2) upserts by (note type, GUID)
-- rather than duplicating notes.
--
-- `notes` has no `school_id` (a note's school is reached via
-- `note_types.school_id`), and note types are school-scoped, so this index is
-- effectively per-school. The caveat is that a GUID is unique per *note type*,
-- not globally; that is sufficient for idempotent re-import, and only becomes
-- relevant if a note changes type between imports (not expected).
--
-- Nullable so pre-existing notes are untouched; the importer fills it.
ALTER TABLE notes
    ADD COLUMN guid TEXT;

CREATE UNIQUE INDEX idx_notes_type_guid
    ON notes (note_type_id, guid)
    WHERE guid IS NOT NULL;
