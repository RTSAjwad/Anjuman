-- Note-type kind (Anki import, Phase 0).
--
-- Distinguishes standard card-template note types from cloze note types. The
-- Anki importer (Phase 2) marks a deck's cloze note type as `cloze`, and the
-- renderer (Phase 3) uses it to expand `{{cloze:Field}}` into one card per
-- cloze blank. Existing note types — and the dev seed — remain `standard`.
CREATE TYPE note_type_kind AS ENUM ('standard', 'cloze');

ALTER TABLE note_types
    ADD COLUMN kind note_type_kind NOT NULL DEFAULT 'standard';
