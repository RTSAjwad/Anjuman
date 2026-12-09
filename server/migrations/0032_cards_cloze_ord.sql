-- Cloze card ordinal (stage 12, Phase 2).
--
-- Standard note types identify a card by (note_id, template_id): one card per
-- template. Cloze note types reuse a *single* template and encode the cloze
-- ordinal in Anki's `card.ord` (0 = c1, 1 = c2, …), so one note legitimately
-- produces several cards that share the same template.
--
-- Add `cloze_ord` (0 for standard/template cards, the Anki ordinal for cloze
-- cards) and widen the uniqueness to include it, so multiple cloze cards per
-- note are representable while standard cards stay one-per-template.
ALTER TABLE cards
    ADD COLUMN cloze_ord BIGINT NOT NULL DEFAULT 0;

DROP INDEX idx_cards_note_template;

CREATE UNIQUE INDEX idx_cards_note_template_ord
    ON cards (note_id, template_id, cloze_ord);
