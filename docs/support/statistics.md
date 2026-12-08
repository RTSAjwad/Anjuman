# Statistics, Analytics & Dashboard — Support Matrix + Plan

This document is the **single source of truth** for Anjuman's statistics,
analytics, and dashboard functionality. It (1) reconciles Anki's statistics
surface against Anjuman's schema and multi-tenant model, (2) recovers the
**teacher/admin** analytics that Anki has no equivalent for, and (3) drives the
roadmap stage that implements both. It is a *support matrix* in the same style as
[`deck-options.md`](./deck-options.md) and [`preferences.md`](./preferences.md): stories in
[`ROADMAP.md`](../process/ROADMAP.md) are derived from it, not written inline here.

> **Anki reference:** <https://docs.ankiweb.net/stats.html> (the authoritative
> surface we aim to match for the single-user view). Anjuman *extends* this with
> teacher/admin roll-ups that Anki deliberately omits (it is single-collection,
> not multi-tenant).

Legend (same as the other matrices):

- ✅ implemented
- 🟡 partial / differs
- ❌ not implemented (a real gap)
- ⚪ not applicable to Anjuman's model (Anki-specific / single-collection)

---

## 1. Scope philosophy

Anki's stats screen assumes a **single user's single collection**. Anjuman has
**three orthogonal axes** Anki has no concept of:

| Axis | Anki | Anjuman |
|---|---|---|
| **Viewer** | the collection owner | student **or** teacher/admin |
| **Subject** | the whole collection (optionally a deck or search) | a card, a student, a class, a deck subtree, or the whole school |
| **Tenancy** | none | school-scoped; a teacher may see many students across many classes |

So the plan is **two layers**:

1. **Single-user parity layer** — reproduce Anki's stats screen, scoped to the
   authenticated user's own collection, de/re-aggregated by deck/note-type/tag
   (Anki's "collection / deck / note type" filter). This is what a *student* sees
   (and what a teacher sees about *themselves*).

2. **Multi-tenant intelligence layer** — teacher/admin roll-ups Anki doesn't have,
   filtered along the card / student / class / deck / note-type axes:
   cohort retention, per-card difficulty, per-student streaks/attention, class
   dashboards. This is the "more than Anki" part.

The two layers share the same underlying fact table (`reviews`) and the same
derived metrics (retention, ratings, time, counts), so they are built together in
one stage, not two.

---

## 2. Current state (what already exists — do not re-plan as new)

The server already ships a partial analytics surface (`server/src/handlers/analytics.rs`,
`dashboard.rs`) and the core just exposed it (`1e2d291`):

| Endpoint | What it returns | Status |
|---|---|---|
| `GET /dashboard` | teacher dashboard: total students, active classes, reviews today, avg retention, per-class cards, "needs attention" list | ✅ implemented |
| `GET /analytics/me` | caller's own `StudentStats` (totals, retention, ratings, card buckets, streak, time, sessions) | ✅ |
| `GET /analytics/me/daily` | caller's 30-day daily breakdown (`DailyPoint[]`) | ✅ |
| `GET /analytics/classes/{id}` | class rollup + per-student table + most-difficult cards | ✅ |
| `GET /analytics/classes/{id}/students/{sid}` | per-student `StudentDetail` + daily history | ✅ |

These are **v1 approximations** — correct but *shallow*. They compute retention
from a naive `rating >= 3` threshold, have no forecast, no heatmap, no per-deck or
per-note-type breakdown, and skip most of Anki's stats surface. **This plan
subsumes them** rather than adding alongside: when the richer version lands, the
v1 endpoints are either extended or superseded (see §6 decisions).

### Stage 10 delivery (core + server; shell pending)

| Story | Endpoint | Status |
|---|---|---|
| US-10.1 | `GET /stats?period&deck_id&note_type_id&tag` | ✅ core+server |
| US-10.2 | `GET /stats/intervals` | ✅ core+server |
| US-10.3 | `GET /stats/retention` | ✅ core+server |
| US-10.4 | filters on `/stats` (deck/note-type/tag) | ✅ core+server |
| US-10.5 | `GET /stats/activity` | ✅ core+server |
| US-10.6 | local-day bucketing (all stats) | ✅ server |
| US-10.7 | `StudentDetail` + `per_deck`/`per_note_type`/`attention` | ✅ core+server |
| US-10.8 | `ClassAnalytics` + analysis fields | ✅ core+server |
| US-10.9 | `GET /analytics/cards?deck_id=` | ✅ core+server |
| US-10.10 | `GET /stats/export?period=` | ✅ core+server |
| US-10.11 | retention forecast / true retention / future-due | ⏸ deferred (US-2.18b) |
| US-10.12 | `GET /stats/review-counts?period=` (per-day by state) | ✅ core+server |
| US-10.13 | `GET /stats/hours?period=` (hourly totals + % correct) | ✅ core+server |
| US-10.14 | `GET /stats/retention-table` (Anki true-retention table, Young/Mature/All) | ✅ core+server |
| US-10.15 | `GET /stats/future-due` (per-day due map + backlog + daily load) | ✅ core+server |
| US-10.16 | `GET /stats/added` (per-day card-additions map) | ✅ core+server |
| US-10.17 | `GET /stats/retrievability` (per-card FSRS R histogram) | ✅ core+server |

Shell rendering for all of the above is covered by the local carve-outs
(not committed to the repo).

---

## 3. Data model — what's derivable today vs. what needs schema work

The fact table is `reviews`, the per-card state is `student_card_states`:

| Fact | Column(s) | Notes |
|---|---|---|
| When a review happened | `reviews.reviewed_at` | timestamptz |
| What the answer was | `reviews.rating` (1–4) | Again/Hard/Good/Easy |
| The state before answering | `reviews.state_before` (new/learning/review/relearning) | |
| Whether it was interday-learning | `reviews.interday` | migration 0012 |
| Time to answer | `reviews.response_time_ms` | nullable |
| Current card state | `student_card_states.state`, `stability`, `difficulty`, `reps`, `lapses`, `flag` | per (student, card) |

### Derivable today (no schema change)

- Review **counts** and their time series (daily/monthly, with DB date-bucketing).
- **Retention** (rolling "good+ answered" share) — but see §4 caveat on the
  `rating >= 3` proxy.
- **Answer-button** share (Again/Hard/Good/Easy histogram) over any window.
- **Time spent** (sum of `response_time_ms`) and per-card answer time.
- **Card counts / card states** (new/learning/review/relearning + suspended/buried)
  via `student_card_states`.
- **Study streak** / sessions (from `reviewed_at` gaps).
- **Per-card difficulty** (count of Again answers / lapses) and **per-deck /
  per-note-type / per-tag** roll-ups (JOIN via `cards → notes → note_types`/`decks`,
  and `note_tags`).

### Needs schema work (or cross-ref to a deferral)

| Capability | Gap | Where already tracked |
|---|---|---|
| **Retention forecast / future workload** | needs an interval/days horizon + a forecast model from memory states | new (see §5) |
| **`review_kind` / reset / manual / filtered markers** | the FSRS optimizer and "ignore history before a reset" need per-row provenance that `reviews` lacks | already flagged in ROADMAP US-2.18b |
| **A clean "ease"-free retention signal** | Anki (SM-2) had *ease*; under FSRS retention ≈ `rating >= 3` is only approximate | decision in §6 |
| **Historical card **state** snapshot** | `reviews` records `state_before` only; "interval at review" and "stability at review" are now **stored** (`interval_before`/`stability_before`, migration 0027, US-10.2) so interval/stability trends are read, not reconstructed | resolved (D2) |
| **Deck/note-type/tag dimensions on `reviews`** | derivable via JOINs, but a materialized/denormalized roll-up may be wanted at scale | performance decision in §6 |

---

## 4. Anki statistics parity (single-user layer)

**Breadth decision (locked 2026-12):** implement **every Anki stat that Anjuman's
FSRS-only, multi-tenant model can support.** The only rows marked ⚪ are the ones
tied to **SM-2** (ease, and graphs that read ease as their axis), which have no
meaning under FSRS. Everything else is in scope. The **subject filter**
(collection / deck / note type / tag / search) applies to all of it.

Anki's stats screen is toggled by **time period** (Today / This Month / All
Time) and, for some boxes, **chart mode**. Both are reproduced.

### 4.1 Time-period selector + summary

| Metric | Status | Notes |
|---|---|---|
| Today / This Month / All-Time toggle | ❌ | one query param (`period`); every box respects it |
| Reviews (count) in period | ✅ | `reviews` aggregate |
| Time spent in period | ✅ | `SUM(response_time_ms)` |
| Days studied / % of days active | ❌ | derive from distinct `reviewed_at` days |
| Current + longest streak | 🟡 | streak exists (v1); add longest |

### 4.2 Card counts (scheduling state)

| Metric | Anki | Status | Notes |
|---|---|---|---|
| New / learning / review / relearning | ✅ | ✅ | already in deck counts; lift into a stats summary |
| Young / Mature | ✅ | 🟡 | mature ≈ interval ≥ 21d; needs an interval source (decision D2) |
| Suspended / Buried | ✅ | ✅ | `suspended`, `buried_at` |
| Total cards | ✅ | ✅ | `COUNT(cards)` visible to the student |
| Cards per deck / note type / tag | ✅ | 🟡 | derivable via JOINs; expose as a stats endpoint |
| **Card ease distribution** | ✅ | ⚪ | **SM-2 only** — no FSRS equivalent |

### 4.3 Review counts (over time)

| Metric | Status | Notes |
|---|---|---|
| Reviews per day / per month (bar chart) | ✅ | `reviewed_at` bucketed (see D4 timezone) |
| Reviews by answer button (Again/Hard/Good/Easy) | ✅ | `rating` histogram |
| Reviews by prior state (new/learning/review/relearning) | ✅ | `state_before` |
| Calendar heatmap | 🟡 | data = the daily series (✅); the *heatmap grid* is shell rendering |
| Hourly breakdown (reviews by hour) | ✅ | `GET /stats/hours` — dense 24 local-clock-hour buckets, `total` + `correct` (`rating > 1`) (D4) |

### 4.4 Reviews (answer buttons) + review time

| Metric | Status | Notes |
|---|---|---|
| Answer-button share + % (correct/Again·Hard·Good·Easy) | ✅ | `rating` + `state_before` |
| Average answer time | ✅ | `AVG(response_time_ms)` |
| Total review time | ✅ | `SUM(response_time_ms)` |

### 4.5 Intervals, stability & difficulty (FSRS)

| Metric | Status | Notes |
|---|---|---|
| Interval distribution (current) | 🟡 | `GET /stats/intervals` (`interval_distribution` from `student_card_states`); shell rendering pending |
| Interval trend over time | 🟡 | server+core done via stored `interval_before` snapshots (D2, US-10.2); shell pending |
| Stability distribution / difficulty distribution | 🟡 | `GET /stats/intervals` (`stability_distribution`/`difficulty_distribution`); shell pending |
| Stability trend over time | 🟡 | server+core done via stored `stability_before` snapshots (D2, US-10.2); shell pending |
| **Difficulty percent histogram** (normalized 0–100%, 1% bins) + median | ✅ | `GET /stats/intervals` (`difficulty_percent_distribution`/`difficulty_median_percent`) — `(D−1)/9·100`, memory-state cards; shell bins pending (US-10.2, `CARVEOUT_DIFFICULTY.md`) |
| **Ease trend / ease distribution** | ⚪ | **SM-2 only** — no FSRS equivalent |

### 4.6 Retention

| Metric | Status | Notes |
|---|---|---|
| Actual retention (good ÷ total) in period | 🟡 | ship as `rating >= 3` share, labelled "approximate" (D1) |
| True-retention table (pass ÷ (pass+fail), interval ≥ 1 day) by age × window | ✅ | `GET /stats/retention-table` — pass = `rating > 1`, young < 21d / mature ≥ 21d, cumulative Today…Last year windows (US-10.14) |
| True retention (FSRS-predicted vs actual) | ❌ | **deferred** with US-2.18b (memory-state reconstruction) |
| Retention forecast (predicted % → target) | ❌ | **deferred** with US-2.18b (locked decision 2026-12) |

### 4.7 Future due

| Metric | Status | Notes |
|---|---|---|
| Future due per day (sparse day→count map) | ✅ | `GET /stats/future-due` — non-new, non-suspended cards by relative due day, excludes buried-due-today; `day_start_hour` + tz (US-10.15). Shell bins client-side. |
| Backlog (overdue) flag | ✅ | `have_backlog` |
| Expected daily load | ✅ | `daily_load = Σ 1 / max(interval, 1)` |
| Simulated future new-card introduction | ⚪ | not in Anki either (only existing cards counted) |

### 4.8 Added

| Metric | Status | Notes |
|---|---|---|
| Cards added per day (sparse day→count map) | ✅ | `GET /stats/added` — `cards.created_at` by relative local study day, scoped to accessible decks (owner/collaborator/class-member); `day_start_hour` + tz (US-10.16). Shell bins client-side. |
| Cards added by author | ⚪ | no card/note author column — scope is accessible decks |

### 4.9 Card retrievability

| Metric | Status | Notes |
|---|---|---|
| Per-card FSRS retrievability histogram (0–100%) | ✅ | `GET /stats/retrievability` — `fsrs::current_retrievability` per memory-state card with the preset's decay; sparse 1% bins (US-10.17). Shell bins to ~20 bars. |
| Average retrievability + estimated total knowledge | ✅ | `average`; `sum_by_card`/`sum_by_note` (cards in accessible decks; unstudied count as 0 in the note denominator, matching Anki) |
| Ease factor | ⚪ | **SM-2 only** — not applicable (FSRS) |

### 4.7 Forecast / future due

| Metric | Status | Notes |
|---|---|---|
| Future due (cards due per day ahead) | ❌ | **deferred** with US-2.18b (needs the memory-state horizon model) |

### 4.8 Filters (apply to every box above)

| Filter | Status | Notes |
|---|---|---|
| Collection / Deck / Note type / Tag | 🟡 | deck+note-type+tag JOINs exist; unify into one stats query builder |
| Search (arbitrary query) | ❌ | needs the stage-6 search engine; cross-ref, not a new decision |

---

## 5. Multi-tenant intelligence layer (teacher/admin — the "more than Anki" part)

Anki has **no** equivalent. These are the value-add that makes Anjuman a
classroom tool. Filters apply across the four **subject axes**: card, student,
class, deck (plus note type and tag as cross-cutting dimensions).

### 5.1 Per-card

| Capability | Notes |
|---|---|
| Card difficulty ranking | count of Again/lapses over the whole school; expose "most-difficult cards" (already in v1 class analytics) generically |
| Card retention by cohort | % of students who answered Good+ on a given card |
| Card activity timeline | who has seen this card, when, with what rating |
| "Stuck card" detection | cards with high lapse rate across many students → teacher intervention |

### 5.2 Per-student

| Capability | Notes |
|---|---|
| Student progress summary | totals, retention, streak, card buckets (v1 `StudentDetail` extended) |
| Daily/weekly activity | already in v1 (`DailyPoint[]`); add weekly/monthly roll-ups |
| Attention signals | inactive N days, low retention, high lapse — v1 has `inactive_7d`/`low_retention`; formalize as a rule set |
| Per-student deck/note-type breakdown | where a student is strong/weak |
| Leaderboard / class ranking (optional) | decision §6 (motivation vs. privacy) |

### 5.3 Per-class

| Capability | Notes |
|---|---|
| Class dashboard | enrollment, aggregate retention, activity (v1 `dashboard` extended) |
| Cohort retention curve | class retention over time |
| Distribution of student states | how many new/learning/review per student |
| Class → deck coverage | which decks are assigned/being studied |
| Anomaly detection | a class whose average retention drops sharply |

### 5.4 Cross-cutting (shared by both layers)

| Capability | Notes |
|---|---|
| **Time-series bucketing** | daily/weekly/monthly, respecting the user's `day_start_hour`/timezone (currently `DATE_TRUNC('day')` is UTC — decision §6) |
| **Forecasts** | future due-count projection + retention forecast (needs a horizon model — decision §6) |
| **Export / CSV** | teacher downloads a class's raw stats (decision §6) |

---

## 6. Decisions to make before implementation begins

These are the "resolution gates". Each becomes a **decision needed** on the first
story that touches it; nothing here needs deciding to *read* this plan.

**D1 — Retention definition.** Use the simple `rating >= 3` proxy (fast, matches
v1) or implement a true FSRS "predicted/measured retention" (accurate, heavy, and
coupled to US-2.18b's memory-state reconstruction)? *Recommend: ship the proxy
now, annotate it "approximate", and defer true retention to the optimizer story.*

**D2 — Historical interval/stability snapshots.** The `reviews` table records
`state_before` but not the interval/stability *at review time*. To render
Anki's interval/stability *trend* graphs faithfully we either (a) add
`interval_before`/`stability_before` columns to `reviews` (a migration + a write
in the answer path), or (b) reconstruct from `student_card_states` + `reps` (lossy).
*Recommend (a) — small, faithful, and already half-flagged by US-2.18b.*

**D3 — `review_kind` markers (reset/manual/filtered).** Same caveat as US-2.18b:
"ignore history before a reset" needs provenance the `reviews` table lacks. *This
is a cross-ref, not a new decision* — adopt whatever US-2.18b lands.

**D4 — Timezone-correct bucketing.** `DATE_TRUNC('day', …)` is UTC, but "daily"
must respect the student's `day_start_hour` + timezone (migration 0020). *Decision:
bucketing in the student's own zone for single-user, and a "cohort day boundary =
school default" for class roll-ups.*

**D5 — Materialized roll-ups vs. live JOINs.** At school scale, per-card/per-deck
roll-ups over `reviews` could get expensive. *Recommend: live JOINs first (simple,
correct); add a materialized view only when a real query plan justifies it.*

**D6 — Sessions/streak thresholds.** "A session" and "a streak" need a gap
threshold (e.g. a day boundary, or N hours). *Recommend: reuse the existing
`study_streak_days` (day-boundary) definition and formalize only if needed.*

**D7 — Leaderboards / ranking (privacy).** Per-student ranking is motivating but
can be embarrassing/toxic; Anki never ranks. *Recommend: teacher-only, opt-in,
never shown to students by default.*

**D8 — Export.** Teachers will want CSV. *Recommend: defer to a later story; the
endpoints return JSON that a client can already export.*

**D9 — v1 endpoint fate.** Extend-in-place vs. supersede. *Recommend: extend the
v1 DTOs where the shape is compatible; add new endpoints for genuinely new shapes
(forecast, per-card, per-deck).*

---

## 7. Roadmap stage (sequence)

New **stage 10** (locked 2026-12). Stories are `US-10.x`, core-first-then-shell
per PIPELINE. The full stage is written into [`ROADMAP.md`](../process/ROADMAP.md)
§10; the table below is the summary.

| Story | Layer | Scope | Depends on |
|---|---|---|---|
| **US-10.1** — Single-user stats: period selector + counts + reviews + answer buttons + time | parity | contracts + server + core + shell | — |
| **US-10.2** — Intervals + stability/difficulty histograms | parity | server + core (**D2** schema) | US-10.1 |
| **US-10.3** — Retention (actual, approximate) + retention over time | parity | server + core + shell | US-10.1, **D1** |
| **US-10.4** — Subject filters (deck / note type / tag) on stats | parity | server + core + shell | US-10.1 |
| **US-10.5** — Hourly breakdown + calendar heatmap data + longest streak | parity | server + core | US-10.1 |
| **US-10.6** — Timezone-correct bucketing (D4) + sessions/streak formalization (D6) | cross | server | **D4**, **D6** |
| **US-10.7** — Per-student intelligence (extend v1 `StudentDetail`) | extension | server + core + shell | — |
| **US-10.8** — Per-class + school dashboard (extend v1 `dashboard`) | extension | server + core + shell | — |
| **US-10.9** — Per-card difficulty + cohort retention | extension | server + core + shell | — |
| **US-10.10** — Export (CSV) | cross | server + shell | **D8** |
| **US-10.11** — *Deferred:* retention forecast + future-due forecast | parity | server (model) + core | **US-2.18b** |

**Deferred (locked 2026-12):** US-10.11 (forecast / future-due / true retention)
is **not** scheduled in stage 10 — it is coupled to US-2.18b (FSRS parameter
optimizer), which builds the memory-state reconstruction the forecast needs. It
is listed here so the shape is recorded, not to be built now.

---

## 8. Non-goals (explicit)

- **FSRS parameter optimizer** — that's US-2.18b (deck options), not this stage;
  it *consumes* history this stage produces.
- **SM-2 ease** — Anjuman is FSRS-only; ease stats are ⚪ (not applicable).
- **Custom scheduling / simulators** — descoped elsewhere (ROADMAP stage 2/7).
- **Billing / monetization analytics** — out of scope entirely.
- **Per-deck-option (preset) analytics** — presets have no analytics role beyond
  feeding the optimizer (US-2.18b).

---

## 9. Resolved decisions (locked 2026-12)

1. **Stage placement** — **new stage 10** (locked). Spans server + contracts +
   core + shell and outlives a single screen.
2. **Parity breadth** — **all Anki stats except SM-2-only ones** (locked). The
   only ⚪ rows are ease-based; everything else is in scope.
3. **Forecast ambition** — **deferred** and coupled to US-2.18b (locked). Stage
   10 ships "actual" retention only.

### Implementation decisions (D1–D9) — recommendations

These remain open until each story is written; the recommendation is the default
unless overruled when the story starts.

- **D1 (retention definition):** ship the `rating >= 3` proxy now, labelled
  "approximate"; true FSRS retention arrives with US-2.18b. *(default)*
- **D2 (interval/stability snapshots):** add `interval_before`/`stability_before`
  to `reviews` (+ a write in the answer path) for faithful trend graphs. *(default:
  add them — small, and shared with US-2.18b.)*
- **D3 (`review_kind` markers):** adopt whatever US-2.18b lands; cross-ref.
- **D4 (timezone bucketing):** bucket in the student's own zone for single-user
  stats; use a school-default day boundary for class roll-ups. *(default)*
- **D5 (roll-ups):** live JOINs first; materialized view only if a real plan
  justifies it. *(default)*
- **D6 (sessions/streak):** reuse the day-boundary definition; formalize a
  session gap only if needed. *(default)*
- **D7 (leaderboards):** teacher-only, opt-in, never shown to students by
  default. *(default)*
- **D8 (export):** defer CSV to US-10.10; JSON is exportable in the meantime.
- **D9 (v1 endpoints):** extend the v1 DTOs where compatible; add new endpoints
  for genuinely new shapes (per-card, per-deck, histograms). *(default)*
