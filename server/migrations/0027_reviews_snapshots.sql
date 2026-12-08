-- Review snapshots for interval/stability trend graphs (US-10.2, decision D2).
--
-- `apply_review` records the card's interval (whole days; only meaningful for
-- review-state cards, so NULL for new/learning/relearning) and its FSRS
-- stability *before* the review. This lets the stats endpoint render
-- interval/stability trends from stored data rather than reconstructing them
-- from the current state. Both columns are NULL for rows written before this
-- migration (best-effort backfill; we do not rewrite history).

ALTER TABLE reviews
    ADD COLUMN interval_before BIGINT,
    ADD COLUMN stability_before DOUBLE PRECISION;
