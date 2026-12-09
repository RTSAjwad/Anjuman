# Stats cards — implementation decisions (shell)

Recorded so the choices made while building the Anki-parity stats cards are
durable. Context: the React shell consumes the core's stats views; these notes
cover where the user-facing description was ambiguous/incomplete and how it was
resolved, plus where the implementation approximates upstream Anki.

Code: `client/shells/react/app/components/stats.tsx`.
Upstream reference: Anki `ts/routes/graphs/{intervals,difficulty,retrievability,percentageRange}.ts`
and `rslib/src/stats/graphs/{intervals,eases,retrievability}.rs`.

---

## 1. Semantic choices (ambiguous in the spec; resolved via Anki source)

| Area | Decision | Basis |
|---|---|---|
| Intervals / Stability **50% / 95%** | **“Up to the median”** and **“up to the p95”** (axis always starts at 0), *not* a central band. | Anki `IntervalRange` (`Percentile50` → `quantile(.,0.5)`, `Percentile95` → `quantile(.,0.95)`). |
| Intervals / Stability **1M** | Interval/stability values **≤ 30 days** (not a calendar month of reviews). | Anki `IntervalRange::Month` (`xMax = min(max, 30)`). |
| Difficulty / Retrievability **50% / 95%** | **Central bands**: `[p25,p75]` and `[p2.5,p97.5]`. | Anki `percentageRange` (`PercentageRangeToQuantile` → 0.75 / 0.975). |
| **100% vs All** (Difficulty/Retrievability) | 100% = **data min–max**; All = **fixed 0–100**. | Anki `percentageRangeMinMax`. |
| Area on Intervals/Stability | **Cumulative % of the displayed bins** (reaches 100% inside the selected range), not % of all cards. | Anki histogram `showArea` / running-total tooltip. |
| Bar widths (“5 / 50 / 100 days”) | A **rule** (nice step scaled to the data), not fixed widths; they appear at the user's data scale. | Anki nice-bin logic. |

## 2. Approximations vs upstream Anki (deliberate)

| Area | What we do | Anki |
|---|---|---|
| Binning | `niceStep` (1/2/5×10ᵏ) + `floor/ceil` nice bounds (`niceBinDomain`). | `scaleLinear().nice()` + `ticks()` + (intervals) `adjustTicks`. |
| Edge bins | **Uniform** bins. → the “half bars at 39–40 / 78–79” observed in Difficulty 50% are **not** reproduced exactly. | `getAdjustedScaleAndTicks` can produce partial edge bins. |
| Colour | HSL hue interpolation red(0°)→green(120°). | `d3.interpolateRdYlGn`. |
| Median units | **Always months** (`days/30`, 1 decimal), per the spec. | `timeSpan()` switches weeks/months/years. |
| Bin labels | Inclusive ranges (`40-41`). | Prose in the spec used `40%~42%`. |

## 3. Defaults not specified by the user

- Intervals / Stability default range: **1M**.
- Difficulty / Retrievability default range: **100%**.
- Retrievability tooltip: `X%-Y%: N cards` (no format was given).

## 4. Wording / scope choices

- Card titles kept as **Intervals / Stability / Difficulty / Card retrievability**
  (the spec wrote “Review Intervals / Card Stability / Card Difficulty”).
  *Open — rename on request.*
- Median captions: “Median interval: X months”, “Median stability: X months”,
  “Median difficulty: X%”.
- **Difficulty** needed a 1%-granularity percent histogram + median %; it was
  **not** approximated from the coarse 1–10 integer buckets (a core carve-out was
  filed, then the server supplied `difficulty_percent_distribution` +
  `difficulty_median_percent`).

## 5. Worth confirming / follow-ups

- **#1** (Intervals/Stability 50% = “up to median/p95”, not central band) — the
  most consequential interpretation; confirm if you expected central bands.
- **#2 edge bins** — if the half-bar edges matter, port Anki's
  `getAdjustedScaleAndTicks`/`adjustTicks` exactly.
- Card **titles** — rename to “Review Intervals / Card Stability / Card
  Difficulty” if desired.
- Everything else is consistent with the user's described behaviour.
