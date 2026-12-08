"use client"

import { useEffect, useRef, useState } from "react"
import type {
  ActivityStatsView,
  AnswerButtonsStatsView,
  CardDifficultyReportView,
  CardStateCountsView,
  DeckSummary,
  HourlyStatsView,
  IntervalStatsView,
  RetentionTableView,
  ReviewCountsView,
  StatsPeriod,
  StatsPeriodSummaryView,
} from "shared_types/app"
import {
  StatsFilter as StatsFilterCtor,
  eventStatsBundleRequested,
  eventAnswerButtonsRequested,
  eventReviewCountsRequested,
  eventHoursRequested,
  eventIntervalsRequested,
  eventRetentionTableRequested,
  eventActivityRequested,
  eventExportRequested,
  eventCardDifficultyRequested,
  eventNoteTypesRequested,
  eventTagsRequested,
  statsPeriodToday,
  statsPeriodMonth,
  statsPeriodThreeMonths,
  statsPeriodYear,
  statsPeriodAll,
} from "shared_types/app"
import { useCore } from "../lib/core-provider.client"
import { Button } from "~/components/ui/button"
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "~/components/ui/card"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "~/components/ui/table"
import { Badge } from "~/components/ui/badge"
import { Label } from "~/components/ui/label"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "~/components/ui/select"
import { cn } from "~/lib/utils"
import { Area, Bar, BarChart, CartesianGrid, Cell, ComposedChart, Pie, PieChart, XAxis, YAxis } from "recharts"
import { ChevronLeftIcon, ChevronRightIcon } from "lucide-react"
import {
  ChartContainer,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from "~/components/ui/chart"
import { Tooltip, TooltipContent, TooltipTrigger } from "~/components/ui/tooltip"

const NONE = "__none__"

function pct(value: number): string {
  return `${Math.round(value * 100)}%`
}

function fmtTime(totalSeconds: bigint): string {
  const s = Number(totalSeconds)
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  return h > 0 ? `${h}h ${m}m` : `${m}m`
}

function flattenDecks(decks: DeckSummary[], depth = 0): { id: bigint; title: string; depth: number }[] {
  const out: { id: bigint; title: string; depth: number }[] = []
  for (const d of decks) {
    out.push({ id: d.id, title: d.title, depth })
    out.push(...flattenDecks(d.children, depth + 1))
  }
  return out
}

export function StatsScreen() {
  const { view, update } = useCore()

  const [summaryPeriod, setSummaryPeriod] = useState<StatsPeriod>(() => statsPeriodMonth())
  const [answerPeriod, setAnswerPeriod] = useState<StatsPeriod>(() => statsPeriodMonth())
  const [reviewRange, setReviewRange] = useState<StatsPeriod>(() => statsPeriodMonth())
  const [reviewMode, setReviewMode] = useState<"reviews" | "time">("reviews")
  const [hourPeriod, setHourPeriod] = useState<StatsPeriod>(() => statsPeriodMonth())
  const [calYear, setCalYear] = useState<number>(() => new Date().getFullYear())
  const [deckId, setDeckId] = useState(NONE)
  const [noteTypeId, setNoteTypeId] = useState(NONE)
  const [tag, setTag] = useState(NONE)

  const [diffDeckId, setDiffDeckId] = useState(NONE)
  // Tracks a pending CSV export so we only download once the data arrives.
  const [pendingExport, setPendingExport] = useState(false)
  const lastExportedAt = useRef(0)

  const intervalStats = view?.interval_stats ?? null
  const retentionTable = view?.retention_table ?? null
  const hoursStats = view?.hours_stats ?? null
  const activity = view?.activity ?? null
  const exportData = view?.export_data ?? null
  const cardDifficulty = view?.card_difficulty ?? null

  // One fetch returns all three periods; each card then picks its own range
  // client-side. Re-fetch when the shared filters change.
  useEffect(() => {
    if (!view) return
    const filter = new StatsFilterCtor(
      deckId === NONE ? null : BigInt(deckId),
      noteTypeId === NONE ? null : BigInt(noteTypeId),
      tag === NONE ? null : tag,
    )
    update(eventStatsBundleRequested(filter))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deckId, noteTypeId, tag])

  // Grouped answer-buttons stats have their own 5-range period selector.
  useEffect(() => {
    if (!view) return
    const filter = new StatsFilterCtor(
      deckId === NONE ? null : BigInt(deckId),
      noteTypeId === NONE ? null : BigInt(noteTypeId),
      tag === NONE ? null : tag,
    )
    update(eventAnswerButtonsRequested(answerPeriod, filter))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [answerPeriod.kind, deckId, noteTypeId, tag])

  // The Anki "Reviews" graph has its own 1M/3M/1Y range; reviews⇄time is a
  // local toggle over the same dense per-day series (no refetch on mode change).
  useEffect(() => {
    if (!view) return
    update(eventReviewCountsRequested(reviewRange))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reviewRange.kind])

  // Hourly breakdown: 1M/3M/1Y, one fetch per range (no filter).
  useEffect(() => {
    if (!view) return
    update(eventHoursRequested(hourPeriod))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hourPeriod.kind])

  // Filter-less sections: fetch once on mount.
  useEffect(() => {
    update(eventIntervalsRequested())
    update(eventRetentionTableRequested())
    update(eventActivityRequested())
    // Populate the filter pickers (note types / tags) — otherwise empty when
    // Stats is opened from the deck list without visiting those screens.
    update(eventNoteTypesRequested())
    update(eventTagsRequested())
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Trigger the CSV download once the export payload lands.
  useEffect(() => {
    if (!pendingExport || !exportData) return
    if (exportData.csv.length === 0) {
      setPendingExport(false)
      return
    }
    const at = Date.now()
    if (at - lastExportedAt.current < 500) return
    lastExportedAt.current = at
    const blob = new Blob([exportData.csv], { type: "text/csv;charset=utf-8" })
    const url = URL.createObjectURL(blob)
    const a = document.createElement("a")
    a.href = url
    a.download = exportData.filename || "anjuman-stats.csv"
    document.body.appendChild(a)
    a.click()
    a.remove()
    URL.revokeObjectURL(url)
    setPendingExport(false)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [exportData, pendingExport])

  if (!view) return null

  const decks = flattenDecks(view.decks)
  const error = view.stats_error
  const extraError = view.stats_extra_error
  const canAnalytics = view.permissions.can_view_analytics

  const periodKey = (p: StatsPeriod): "today" | "month" | "all" =>
    p.kind.toLowerCase() as "today" | "month" | "all"
  const bundle = view.stats_bundle ?? null
  const summaryStats = bundle ? bundle[periodKey(summaryPeriod)] : null
  const cardCounts = bundle?.card_counts ?? null
  const answerButtons = view.answer_buttons_stats ?? null
  const reviewCounts = view.review_counts ?? null

  return (
    <div className="flex flex-col gap-4">
      {/* Filters + export (period is per-card) */}
      <div className="flex flex-wrap items-end gap-3">
        <div className="flex flex-col gap-1">
          <Label className="text-xs text-muted-foreground">Deck</Label>
          <Select
            items={[{ value: NONE, label: "All decks" }, ...decks.map((d) => ({ value: String(d.id), label: `${"— ".repeat(d.depth)}${d.title}` }))]}
            value={deckId}
            onValueChange={(v) => { if (v !== null) setDeckId(v) }}
          >
            <SelectTrigger className="w-44"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectGroup>
                <SelectItem value={NONE}>All decks</SelectItem>
                {decks.map((d) => (
                  <SelectItem key={String(d.id)} value={String(d.id)}>
                    {"— ".repeat(d.depth)}{d.title}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1">
          <Label className="text-xs text-muted-foreground">Note type</Label>
          <Select
            items={[{ value: NONE, label: "All note types" }, ...view.note_types.map((n) => ({ value: String(n.id), label: n.name }))]}
            value={noteTypeId}
            onValueChange={(v) => { if (v !== null) setNoteTypeId(v) }}
          >
            <SelectTrigger className="w-44"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectGroup>
                <SelectItem value={NONE}>All note types</SelectItem>
                {view.note_types.map((n) => (
                  <SelectItem key={String(n.id)} value={String(n.id)}>{n.name}</SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1">
          <Label className="text-xs text-muted-foreground">Tag</Label>
          <Select
            items={[{ value: NONE, label: "All tags" }, ...view.tags.map((t) => ({ value: t.name, label: t.name }))]}
            value={tag}
            onValueChange={(v) => { if (v !== null) setTag(v) }}
          >
            <SelectTrigger className="w-40"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectGroup>
                <SelectItem value={NONE}>All tags</SelectItem>
                {view.tags.map((t) => (
                  <SelectItem key={t.name} value={t.name}>{t.name}</SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
        </div>
        <Button
          variant="outline"
          onClick={() => { setPendingExport(true); update(eventExportRequested(summaryPeriod)) }}
        >
          Export CSV
        </Button>
      </div>

      {error ? <p className="text-sm text-destructive">{error}</p> : null}
      {extraError ? <p className="text-sm text-destructive">{extraError}</p> : null}

      <SummaryBoxes
        stats={summaryStats}
        total={cardCounts ? Number(cardCounts.total) : null}
        period={summaryPeriod}
        onPeriod={setSummaryPeriod}
      />

      <AnswerButtonsCard
        stats={answerButtons}
        period={answerPeriod}
        onPeriod={setAnswerPeriod}
        loading={!answerButtons}
      />

      <ReviewCountsCard
        stats={reviewCounts}
        range={reviewRange}
        onRange={setReviewRange}
        mode={reviewMode}
        onMode={setReviewMode}
      />

      <Card size="sm">
        <CardHeader><CardTitle className="text-sm">Card counts</CardTitle></CardHeader>
        <CardContent>
          {cardCounts ? <CardCountsPie counts={cardCounts} /> : <p className="text-sm text-muted-foreground">Loading…</p>}
        </CardContent>
      </Card>

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        {intervalStats ? <IntervalSection stats={intervalStats} /> : null}
        <RetentionTableCard table={retentionTable} />
      </div>

      <HourlyCard stats={hoursStats} period={hourPeriod} onPeriod={setHourPeriod} />
      <CalendarCard stats={activity} year={calYear} onYear={setCalYear} />

      {canAnalytics ? (
        <Card>
          <CardHeader>
            <CardTitle>Per-card difficulty</CardTitle>
            <CardDescription>Teacher report — decks you own. Stuck cards are highlighted.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            <div className="flex flex-col gap-1">
              <Label className="text-xs text-muted-foreground">Deck</Label>
              <Select
                items={[{ value: NONE, label: "Select a deck…" }, ...decks.map((d) => ({ value: String(d.id), label: `${"— ".repeat(d.depth)}${d.title}` }))]}
                value={diffDeckId}
                onValueChange={(v) => {
                  if (v === null) return
                  setDiffDeckId(v)
                  if (v !== NONE) update(eventCardDifficultyRequested(BigInt(v)))
                }}
              >
                <SelectTrigger className="w-56"><SelectValue placeholder="Select a deck…" /></SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {decks.map((d) => (
                      <SelectItem key={String(d.id)} value={String(d.id)}>
                        {"— ".repeat(d.depth)}{d.title}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            </div>
            {cardDifficulty ? <DifficultyTable report={cardDifficulty} /> : null}
          </CardContent>
        </Card>
      ) : null}
    </div>
  )
}

function PeriodButton({
  current, value, make, onSelect, label,
}: {
  current: StatsPeriod
  value: "today" | "month" | "threemonths" | "year" | "all"
  make: () => StatsPeriod
  onSelect: (p: StatsPeriod) => void
  label: string
}) {
  return (
    <Button
      variant={current.kind.toLowerCase() === value ? "default" : "outline"}
      size="xs"
      onClick={() => onSelect(make())}
    >
      {label}
    </Button>
  )
}

function StatBox({ label, value }: { label: string; value: string }) {
  return (
    <Card size="sm">
      <CardContent className="flex flex-col gap-0.5">
        <span className="text-xs text-muted-foreground">{label}</span>
        <span className="text-lg font-semibold">{value}</span>
      </CardContent>
    </Card>
  )
}

const cardStateConfig = {
  new: { label: "New", color: "var(--state-new)" },
  learning: { label: "Learning", color: "var(--state-learning)" },
  relearning: { label: "Relearning", color: "var(--state-relearning)" },
  young: { label: "Young", color: "var(--state-young)" },
  mature: { label: "Mature", color: "var(--state-mature)" },
  suspended: { label: "Suspended", color: "var(--state-suspended)" },
  buried: { label: "Buried", color: "var(--state-buried)" },
} satisfies ChartConfig

// Anki's card-counts box: a donut beside a table of count + % of total. The
// seven buckets are mutually exclusive (they sum to `total`); `review` is just
// `young + mature` and is intentionally not shown.
function CardCountsPie({ counts }: { counts: CardStateCountsView }) {
  const rows = [
    { key: "new", label: "New", value: Number(counts.new_count) },
    { key: "learning", label: "Learning", value: Number(counts.learning) },
    { key: "relearning", label: "Relearning", value: Number(counts.relearning) },
    { key: "young", label: "Young", value: Number(counts.young) },
    { key: "mature", label: "Mature", value: Number(counts.mature) },
    { key: "suspended", label: "Suspended", value: Number(counts.suspended) },
    { key: "buried", label: "Buried", value: Number(counts.buried) },
  ]
  const total = Number(counts.total) || rows.reduce((sum, r) => sum + r.value, 0)
  const pieData = rows
    .filter((r) => r.value > 0)
    .map((r) => ({ ...r, fill: `var(--color-${r.key})` }))

  return (
    <div className="flex items-center gap-3">
      <div className="flex h-[128px] w-[128px] shrink-0 items-center justify-center">
        {pieData.length > 0 ? (
          <ChartContainer config={cardStateConfig} className="h-full w-full">
            <PieChart>
              <ChartTooltip cursor={false} content={<ChartTooltipContent hideLabel />} />
              <Pie
                data={pieData}
                dataKey="value"
                nameKey="key"
                stroke="none"
                strokeWidth={0}
                isAnimationActive={false}
              />
            </PieChart>
          </ChartContainer>
        ) : (
          <span className="text-xs text-muted-foreground">No cards</span>
        )}
      </div>
      <table className="w-full text-xs">
        <tbody>
          {rows.map((r) => (
            <tr key={r.key}>
              <td className="py-0.5">
                <span
                  className="mr-1.5 inline-block size-2.5 rounded-[2px] align-middle"
                  style={{ backgroundColor: `var(--state-${r.key})` }}
                />
                {r.label}
              </td>
              <td className="text-right tabular-nums">{r.value}</td>
              <td className="w-10 text-right tabular-nums text-muted-foreground">
                {total > 0 ? `${Math.round((r.value / total) * 100)}%` : "—"}
              </td>
            </tr>
          ))}
          <tr className="border-t border-border">
            <td className="pt-1 font-medium">Total</td>
            <td className="pt-1 text-right font-medium tabular-nums">{total}</td>
            <td />
          </tr>
        </tbody>
      </table>
    </div>
  )
}

function PeriodToggle({ value, onChange }: { value: StatsPeriod; onChange: (p: StatsPeriod) => void }) {
  return (
    <div className="flex gap-1">
      <PeriodButton current={value} value="today" make={statsPeriodToday} onSelect={onChange} label="Today" />
      <PeriodButton current={value} value="month" make={statsPeriodMonth} onSelect={onChange} label="Month" />
      <PeriodButton current={value} value="all" make={statsPeriodAll} onSelect={onChange} label="All" />
    </div>
  )
}

function SummaryBoxes({ stats, total, period, onPeriod }: {
  stats: StatsPeriodSummaryView | null
  total: number | null
  period: StatsPeriod
  onPeriod: (p: StatsPeriod) => void
}) {
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between">
        <span className="text-xs font-medium text-muted-foreground">Summary</span>
        <PeriodToggle value={period} onChange={onPeriod} />
      </div>
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        <StatBox label="Reviews" value={stats ? stats.reviews.toString() : "—"} />
        <StatBox label="Time spent" value={stats ? fmtTime(stats.time_spent_seconds) : "—"} />
        <StatBox label="Avg rating" value={stats && stats.average_rating > 0 ? stats.average_rating.toFixed(2) : "—"} />
        <StatBox label="Cards" value={total !== null ? String(total) : "—"} />
      </div>
    </div>
  )
}

const answerConfig = {
  again: { label: "Again", color: "var(--state-relearning)" },
  hard: { label: "Hard", color: "var(--state-suspended)" },
  good: { label: "Good", color: "var(--state-young)" },
  easy: { label: "Easy", color: "var(--state-mature)" },
} satisfies ChartConfig

const answerBucketLabel: Record<string, string> = {
  learning: "Learning",
  young: "Young",
  mature: "Mature",
}

// Anki's grouped answer-buttons chart: three sections (learning/young/mature) ×
// four bars (again/hard/good/easy), colored red/yellow/light-green/dark-green.
function AnswerButtonsCard({ stats, period, onPeriod, loading }: {
  stats: AnswerButtonsStatsView | null
  period: StatsPeriod
  onPeriod: (p: StatsPeriod) => void
  loading: boolean
}) {
  const data = (stats?.buckets ?? []).map((b) => ({
    bucket: b.bucket,
    label: answerBucketLabel[b.bucket] ?? b.bucket,
    again: Number(b.again),
    hard: Number(b.hard),
    good: Number(b.good),
    easy: Number(b.easy),
  }))

  return (
    <Card size="sm">
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="text-sm">Answer buttons</CardTitle>
          <AnswerPeriodToggle value={period} onChange={onPeriod} />
        </div>
      </CardHeader>
      <CardContent>
        {loading ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : data.length === 0 ? (
          <p className="text-sm text-muted-foreground">No reviews in this range.</p>
        ) : (
          <ChartContainer config={answerConfig} className="h-[240px] w-full">
            <BarChart data={data} margin={{ top: 8, right: 8, bottom: 0, left: 0 }}>
              <CartesianGrid vertical={false} />
              <XAxis dataKey="label" tickLine={false} axisLine={false} tickMargin={8} />
              <YAxis allowDecimals={false} tickLine={false} axisLine={false} width={28} />
              <ChartTooltip cursor={false} shared={false} content={<AnswerTooltip />} />
              <Bar dataKey="again" fill="var(--color-again)" radius={2} maxBarSize={16} isAnimationActive={false} />
              <Bar dataKey="hard" fill="var(--color-hard)" radius={2} maxBarSize={16} isAnimationActive={false} />
              <Bar dataKey="good" fill="var(--color-good)" radius={2} maxBarSize={16} isAnimationActive={false} />
              <Bar dataKey="easy" fill="var(--color-easy)" radius={2} maxBarSize={16} isAnimationActive={false} />
            </BarChart>
          </ChartContainer>
        )}
      </CardContent>
    </Card>
  )
}

function AnswerPeriodToggle({ value, onChange }: { value: StatsPeriod; onChange: (p: StatsPeriod) => void }) {
  return (
    <div className="flex gap-1">
      <PeriodButton current={value} value="today" make={statsPeriodToday} onSelect={onChange} label="Today" />
      <PeriodButton current={value} value="month" make={statsPeriodMonth} onSelect={onChange} label="1M" />
      <PeriodButton current={value} value="threemonths" make={statsPeriodThreeMonths} onSelect={onChange} label="3M" />
      <PeriodButton current={value} value="year" make={statsPeriodYear} onSelect={onChange} label="1Y" />
      <PeriodButton current={value} value="all" make={statsPeriodAll} onSelect={onChange} label="All" />
    </div>
  )
}

// Per-bar tooltip (Recharts `shared={false}`): the hovered button's count + %,
// plus the bucket's correct (not-again) count + %.
function AnswerTooltip({ active, payload }: { active?: boolean; payload?: any[] }) {
  if (!active || !payload || payload.length === 0) return null
  const entry = payload[0]
  const row = entry.payload as { label: string; again: number; hard: number; good: number; easy: number }
  const total = row.again + row.hard + row.good + row.easy
  const correct = row.hard + row.good + row.easy
  const key = entry.dataKey as keyof typeof answerConfig
  const label = answerConfig[key]?.label ?? String(entry.dataKey)
  const count = Number(entry.value)
  const countPct = total > 0 ? Math.round((count / total) * 100) : 0
  const correctPct = total > 0 ? Math.round((correct / total) * 100) : 0
  return (
    <div className="rounded-md border border-border bg-popover px-3 py-2 text-xs shadow-md">
      <div className="mb-1 font-medium">{row.label}</div>
      <div className="flex items-center gap-1.5">
        <span className="inline-block size-2.5 rounded-sm" style={{ backgroundColor: `var(--color-${key})` }} />
        {label}: {count} ({countPct}%)
      </div>
      <div className="text-muted-foreground">Correct: {correct} ({correctPct}%)</div>
    </div>
  )
}

const reviewConfig = {
  mature: { label: "Mature", color: "var(--state-mature)" },
  young: { label: "Young", color: "var(--state-young)" },
  relearn: { label: "Relearning", color: "var(--state-relearning)" },
  learn: { label: "Learning", color: "var(--state-learning)" },
  cumulative: { label: "Running total", color: "var(--muted-foreground)" },
} satisfies ChartConfig

type ReviewBin = {
  label: string
  day: string
  learn: number; learn_ms: number
  relearn: number; relearn_ms: number
  young: number; young_ms: number
  mature: number; mature_ms: number
  total: number
  cumulative: number
}

function reviewDayLabel(daysAgo: number): string {
  return daysAgo === 0 ? "Today" : `${daysAgo} day${daysAgo === 1 ? "" : "s"} ago`
}

// Build display bins from the dense per-day series: daily for 1M/3M, and 5-day
// ranges for 1Y (newest `0-4` … oldest `360-364`), matching Anki. The source
// array is oldest→newest, so the resulting bins read left→right oldest→newest.
function buildReviewBins(stats: ReviewCountsView, mode: "reviews" | "time"): ReviewBin[] {
  const isYear = stats.period === "year"
  const span = isYear ? 5 : 1
  const bins: ReviewBin[] = []
  let currentKey: number | null = null
  let current: ReviewBin | null = null

  for (const d of stats.days) {
    const daysAgo = -Number(d.day_offset)
    const key = Math.floor(daysAgo / span)
    if (current === null || key !== currentKey) {
      const recent = key * span
      const label = isYear ? `${recent}-${recent + span - 1}` : String(-(key * span))
      current = {
        label,
        day: isYear ? `${recent}-${recent + span - 1} days ago` : reviewDayLabel(recent),
        learn: 0, learn_ms: 0,
        relearn: 0, relearn_ms: 0,
        young: 0, young_ms: 0,
        mature: 0, mature_ms: 0,
        total: 0, cumulative: 0,
      }
      bins.push(current)
      currentKey = key
    }
    current.learn += Number(d.learn)
    current.learn_ms += Number(d.learn_ms)
    current.relearn += Number(d.relearn)
    current.relearn_ms += Number(d.relearn_ms)
    current.young += Number(d.young)
    current.young_ms += Number(d.young_ms)
    current.mature += Number(d.mature)
    current.mature_ms += Number(d.mature_ms)
  }

  let running = 0
  for (const b of bins) {
    const total = mode === "time"
      ? b.learn_ms + b.relearn_ms + b.young_ms + b.mature_ms
      : b.learn + b.relearn + b.young + b.mature
    running += total
    b.total = total
    b.cumulative = running
  }
  return bins
}

function reviewPct(p: number): string {
  if (p >= 100) return "100"
  if (p >= 99.95) return p.toFixed(2)
  if (p >= 99.5) return p.toFixed(1)
  return String(Math.round(p))
}

function fmtReviewMs(ms: number): string {
  if (ms <= 0) return "0"
  const s = ms / 1000
  if (s < 60) return `${Math.round(s)}s`
  const m = s / 60
  if (m < 60) return `${m.toFixed(1)}m`
  return `${(m / 60).toFixed(1)}h`
}

function ReviewTooltip({ active, payload, mode }: { active?: boolean; payload?: any[]; mode: "reviews" | "time" }) {
  if (!active || !payload || payload.length === 0) return null
  const row = payload[0].payload as ReviewBin
  const val = (n: number) => (mode === "time" ? fmtReviewMs(n) : String(n))
  const rows: { label: string; key: keyof typeof reviewConfig; value: number }[] = [
    { label: "Learning", key: "learn", value: mode === "time" ? row.learn_ms : row.learn },
    { label: "Relearning", key: "relearn", value: mode === "time" ? row.relearn_ms : row.relearn },
    { label: "Young", key: "young", value: mode === "time" ? row.young_ms : row.young },
    { label: "Mature", key: "mature", value: mode === "time" ? row.mature_ms : row.mature },
  ]
  return (
    <div className="rounded-md border border-border bg-popover px-3 py-2 text-xs shadow-md">
      <div className="mb-1 font-medium">{row.day}</div>
      <table className="w-full">
        <tbody>
          {rows.map((r) => (
            <tr key={r.label}>
              <td className="pr-4">
                <span className="mr-1 inline-block size-2 rounded-sm" style={{ backgroundColor: `var(--color-${r.key})` }} />
                {r.label}
              </td>
              <td className="text-right tabular-nums">{val(r.value)}</td>
            </tr>
          ))}
          <tr className="border-t border-border">
            <td className="pr-4 font-medium">Running total</td>
            <td className="text-right font-medium tabular-nums">{val(row.cumulative)}</td>
          </tr>
        </tbody>
      </table>
    </div>
  )
}

function ReviewFacts({ stats, mode }: { stats: ReviewCountsView; mode: "reviews" | "time" }) {
  const daysStudied = Number(stats.days_studied)
  const periodDays = Number(stats.period_days)
  const totalReviews = Number(stats.total_reviews)
  const totalTimeMs = Number(stats.total_time_ms)
  const studiedPct = periodDays > 0 ? (daysStudied / periodDays) * 100 : 0
  const safeDays = Math.max(1, daysStudied)

  const rows: [string, string][] = [
    ["Days studied", `${daysStudied} of ${periodDays} (${reviewPct(studiedPct)}%)`],
  ]

  if (mode === "time") {
    const totalHours = totalTimeMs / 3_600_000
    const minsPerDay = (ms: number, days: number) => Math.round(ms / 60_000 / Math.max(1, days))
    const avgSecs = totalReviews > 0 ? totalTimeMs / 1000 / totalReviews : 0
    const cardsPerMin = totalTimeMs > 0 ? (totalReviews * 60) / (totalTimeMs / 1000) : 0
    rows.push(
      ["Total", totalHours > 0 ? `${totalHours.toFixed(1)} hours` : "0 hours"],
      ["Average over period", `${minsPerDay(totalTimeMs, periodDays)} minutes/day`],
      ["Average for days studied", `${minsPerDay(totalTimeMs, safeDays)} minutes/day`],
      ["Average answer time", totalReviews > 0 ? `${avgSecs.toFixed(1)} seconds (${cardsPerMin.toFixed(1)} cards/minute)` : "—"],
    )
  } else {
    rows.push(
      ["Total", String(totalReviews)],
      ["Average over period", `${Math.round(totalReviews / Math.max(1, periodDays))} reviews/day`],
      ["Average for days studied", `${Math.round(totalReviews / safeDays)} reviews/day`],
    )
  }

  return (
    <div className="grid grid-cols-1 gap-x-6 gap-y-1 sm:grid-cols-2">
      {rows.map(([label, value]) => (
        <div key={label} className="flex items-baseline justify-between gap-3 border-b border-border/50 py-0.5 text-xs">
          <span className="text-muted-foreground">{label}</span>
          <span className="tabular-nums">{value}</span>
        </div>
      ))}
    </div>
  )
}

function ReviewCountsCard({ stats, range, onRange, mode, onMode }: {
  stats: ReviewCountsView | null
  range: StatsPeriod
  onRange: (p: StatsPeriod) => void
  mode: "reviews" | "time"
  onMode: (m: "reviews" | "time") => void
}) {
  const data = stats ? buildReviewBins(stats, mode) : []
  const keyFor = (base: "learn" | "relearn" | "young" | "mature") => (mode === "time" ? `${base}_ms` : base)
  const tickFmt = mode === "time"
    ? (v: number) => `${Math.round(Number(v) / 60_000)}m`
    : (v: number) => String(v)
  const tickInterval = data.length > 8 ? Math.max(0, Math.ceil(data.length / 8) - 1) : 0
  const hasData = stats !== null && Number(stats.total_reviews) > 0

  return (
    <Card size="sm">
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="text-sm">Reviews</CardTitle>
          <div className="flex items-center gap-2">
            <div className="flex gap-1">
              <PeriodButton current={range} value="month" make={statsPeriodMonth} onSelect={onRange} label="1M" />
              <PeriodButton current={range} value="threemonths" make={statsPeriodThreeMonths} onSelect={onRange} label="3M" />
              <PeriodButton current={range} value="year" make={statsPeriodYear} onSelect={onRange} label="1Y" />
            </div>
            <div className="flex gap-1">
              <Button variant={mode === "reviews" ? "default" : "outline"} size="xs" onClick={() => onMode("reviews")}>Reviews</Button>
              <Button variant={mode === "time" ? "default" : "outline"} size="xs" onClick={() => onMode("time")}>Time</Button>
            </div>
          </div>
        </div>
      </CardHeader>
      <CardContent>
        {!stats ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : !hasData ? (
          <p className="text-sm text-muted-foreground">No reviews in this range.</p>
        ) : (
          <>
            <ChartContainer config={reviewConfig} className="h-[260px] w-full">
              <ComposedChart data={data} margin={{ top: 8, right: 8, bottom: 0, left: 0 }}>
                <CartesianGrid vertical={false} />
                <XAxis dataKey="label" tickLine={false} axisLine={false} tickMargin={8} interval={tickInterval} />
                <YAxis
                  yAxisId="left"
                  allowDecimals={false}
                  tickLine={false}
                  axisLine={false}
                  width={44}
                  tickFormatter={tickFmt}
                />
                <YAxis
                  yAxisId="right"
                  orientation="right"
                  allowDecimals={false}
                  tickLine={false}
                  axisLine={false}
                  width={44}
                  tickFormatter={tickFmt}
                />
                <ChartTooltip cursor={false} content={<ReviewTooltip mode={mode} />} />
                <Bar yAxisId="left" dataKey={keyFor("mature")} stackId="r" fill="var(--color-mature)" isAnimationActive={false} />
                <Bar yAxisId="left" dataKey={keyFor("young")} stackId="r" fill="var(--color-young)" isAnimationActive={false} />
                <Bar yAxisId="left" dataKey={keyFor("relearn")} stackId="r" fill="var(--color-relearn)" isAnimationActive={false} />
                <Bar yAxisId="left" dataKey={keyFor("learn")} stackId="r" fill="var(--color-learn)" isAnimationActive={false} />
                <Area
                  yAxisId="right"
                  dataKey="cumulative"
                  type="monotone"
                  stroke="var(--color-cumulative)"
                  fill="var(--color-cumulative)"
                  fillOpacity={0.12}
                  strokeWidth={1.5}
                  isAnimationActive={false}
                />
              </ComposedChart>
            </ChartContainer>
            <div className="mt-3">
              <ReviewFacts stats={stats} mode={mode} />
            </div>
          </>
        )}
      </CardContent>
    </Card>
  )
}

function IntervalSection({ stats }: { stats: IntervalStatsView }) {
  const dists = [
    { title: "Interval (days)", buckets: stats.interval_distribution },
    { title: "Stability (days)", buckets: stats.stability_distribution },
    { title: "Difficulty", buckets: stats.difficulty_distribution },
  ]
  return (
    <Card>
      <CardHeader>
        <CardTitle>Interval / stability / difficulty</CardTitle>
        <CardDescription>Current card distributions.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {dists.map((d) => (
          <div key={d.title}>
            <h4 className="mb-1 text-xs font-medium text-muted-foreground">{d.title}</h4>
            <Histogram rows={d.buckets.map((b) => ({ label: b.value.toString(), count: Number(b.count) }))} />
          </div>
        ))}
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <h4 className="mb-1 text-xs font-medium text-muted-foreground">Interval trend (avg)</h4>
            <Sparkline points={stats.interval_trend.map((p) => p.average)} />
          </div>
          <div>
            <h4 className="mb-1 text-xs font-medium text-muted-foreground">Stability trend (avg)</h4>
            <Sparkline points={stats.stability_trend.map((p) => p.average)} />
          </div>
        </div>
      </CardContent>
    </Card>
  )
}

const RETENTION_PERIODS: { period: string; label: string }[] = [
  { period: "today", label: "Today" },
  { period: "yesterday", label: "Yesterday" },
  { period: "last_week", label: "Last week" },
  { period: "last_month", label: "Last month" },
  { period: "last_year", label: "Last year" },
]

const RETENTION_HELP =
  "If you are using FSRS, your retention is expected to be close to your desired retention. " +
  "Please keep in mind that data for a single day is noisy, so it's better to look at monthly data."

type RetentionMode = "young" | "mature" | "all"

// Anki's True Retention table: Pass / Fail / Retention across cumulative windows
// (today … last year), restricted server-side to cards with a previous interval
// of at least one day. Young/Mature/All is a pure client-side switch over the
// three row-sets already in the payload.
function RetentionTableCard({ table }: { table: RetentionTableView | null }) {
  const [mode, setMode] = useState<RetentionMode>("all")
  const rows = table ? table[mode] : []
  const byPeriod = new Map(rows.map((r) => [r.period, r] as const))

  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-1.5">
            <CardTitle>Retention</CardTitle>
            <Tooltip>
              <TooltipTrigger
                render={
                  <button
                    type="button"
                    aria-label="About retention"
                    className="inline-flex size-4 items-center justify-center rounded-full border border-border text-[10px] font-semibold leading-none text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    ?
                  </button>
                }
              />
              <TooltipContent side="top" className="max-w-xs">
                {RETENTION_HELP}
              </TooltipContent>
            </Tooltip>
          </div>
          <div className="flex gap-1">
            {(["young", "mature", "all"] as const).map((m) => (
              <Button
                key={m}
                variant={mode === m ? "default" : "outline"}
                size="xs"
                onClick={() => setMode(m)}
              >
                {m === "young" ? "Young" : m === "mature" ? "Mature" : "All"}
              </Button>
            ))}
          </div>
        </div>
        <CardDescription>Pass rate of cards with an interval ≥ 1 day.</CardDescription>
      </CardHeader>
      <CardContent>
        {!table ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead />
                <TableHead className="text-right">Pass</TableHead>
                <TableHead className="text-right">Fail</TableHead>
                <TableHead className="text-right">Retention</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {RETENTION_PERIODS.map(({ period, label }) => {
                const row = byPeriod.get(period)
                const pass = row ? Number(row.pass) : 0
                const fail = row ? Number(row.fail) : 0
                const total = pass + fail
                const retention = total > 0 ? `${Math.round((pass / total) * 100)}%` : "N/A"
                return (
                  <TableRow key={period}>
                    <TableCell className="font-medium">{label}</TableCell>
                    <TableCell className="text-right tabular-nums">{pass}</TableCell>
                    <TableCell className="text-right tabular-nums">{fail}</TableCell>
                    <TableCell className="text-right tabular-nums">{retention}</TableCell>
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        )}
      </CardContent>
    </Card>
  )
}

const hourConfig = {
  total: { label: "Reviews", color: "var(--primary)" },
  hourcorrect: { label: "Correct", color: "var(--state-young)" },
} satisfies ChartConfig

// Anki's "Hourly breakdown": 24 local-clock-hour bars (left axis = reviews,
// coloured by count with a sequential blue scale) plus a right-axis area of the
// percentage of correct answers (rating > 1). No client-side hour offsetting —
// the server already buckets by the user's local clock.
function blueForCount(count: number, max: number): string {
  const t = max > 0 ? Math.min(1, count / max) : 0
  // Light near-white for few reviews, darker blue for many (≈ d3 interpolateBlues).
  const lightness = 92 - t * 57
  return `hsl(214 85% ${lightness}%)`
}

function HourTooltip({ active, payload }: { active?: boolean; payload?: any[] }) {
  if (!active || !payload || payload.length === 0) return null
  const row = payload[0].payload as { hour: number; total: number; correct: number }
  const pct = row.total > 0 ? (row.correct / row.total) * 100 : 0
  return (
    <div className="rounded-md border border-border bg-popover px-3 py-2 text-xs shadow-md">
      <div className="mb-1 font-medium">
        {row.hour}:00–{row.hour + 1}:00
      </div>
      <div>{row.total} reviews</div>
      <div className="text-muted-foreground">
        {pct.toFixed(1)}% correct ({row.correct} reviews)
      </div>
    </div>
  )
}

function HourlyCard({ stats, period, onPeriod }: {
  stats: HourlyStatsView | null
  period: StatsPeriod
  onPeriod: (p: StatsPeriod) => void
}) {
  const data = (stats?.hours ?? []).map((h) => {
    const total = Number(h.total)
    const correct = Number(h.correct)
    const hour = Number(h.hour)
    return {
      hour,
      label: `${hour}:00`,
      total,
      correct,
      correctRatio: total > 0 ? correct / total : null,
    }
  })
  const maxTotal = Math.max(1, ...data.map((d) => d.total))
  const hasData = data.some((d) => d.total > 0)

  return (
    <Card size="sm">
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="text-sm">Hourly breakdown</CardTitle>
          <div className="flex gap-1">
            <PeriodButton current={period} value="month" make={statsPeriodMonth} onSelect={onPeriod} label="1M" />
            <PeriodButton current={period} value="threemonths" make={statsPeriodThreeMonths} onSelect={onPeriod} label="3M" />
            <PeriodButton current={period} value="year" make={statsPeriodYear} onSelect={onPeriod} label="1Y" />
          </div>
        </div>
      </CardHeader>
      <CardContent>
        {!stats ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : !hasData ? (
          <p className="text-sm text-muted-foreground">No reviews in this range.</p>
        ) : (
          <ChartContainer config={hourConfig} className="h-[240px] w-full">
            <ComposedChart data={data} margin={{ top: 8, right: 8, bottom: 0, left: 0 }}>
              <CartesianGrid vertical={false} />
              <XAxis dataKey="label" tickLine={false} axisLine={false} tickMargin={8} interval={1} />
              <YAxis yAxisId="left" allowDecimals={false} tickLine={false} axisLine={false} width={36} />
              <YAxis
                yAxisId="right"
                orientation="right"
                domain={[0, 1]}
                tickLine={false}
                axisLine={false}
                width={40}
                tickFormatter={(v: number) => `${Math.round(Number(v) * 100)}%`}
              />
              <ChartTooltip cursor={false} content={<HourTooltip />} />
              <Bar yAxisId="left" dataKey="total" isAnimationActive={false}>
                {data.map((d, i) => (
                  <Cell key={i} fill={blueForCount(d.total, maxTotal)} />
                ))}
              </Bar>
              <Area
                yAxisId="right"
                dataKey="correctRatio"
                type="monotone"
                connectNulls={false}
                stroke="var(--color-hourcorrect)"
                fill="var(--color-hourcorrect)"
                fillOpacity={0.12}
                strokeWidth={1.5}
                dot={false}
                isAnimationActive={false}
              />
            </ComposedChart>
          </ChartContainer>
        )}
      </CardContent>
    </Card>
  )
}

const WEEKDAY_LETTERS = ["S", "M", "T", "W", "T", "F", "S"]
const WEEKDAY_NAMES = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"]
const MONTH_NAMES = [
  "January", "February", "March", "April", "May", "June",
  "July", "August", "September", "October", "November", "December",
]

// Local YYYY-MM-DD without the UTC shift `toISOString()` would introduce.
function isoDate(year: number, month: number, day: number): string {
  return `${year}-${String(month + 1).padStart(2, "0")}-${String(day).padStart(2, "0")}`
}

// d3 `interpolateBlues` approximation on a sqrt scale, so a few heavy days don't
// wash out the rest of the year.
function calendarBlue(count: number, max: number): string {
  const t = max > 0 ? Math.sqrt(count / max) : 0
  return `hsl(214 85% ${92 - t * 57}%)`
}

type CalendarCell = {
  iso: string
  day: number
  month: number
  weekday: number
  count: number
} | null

type CalendarHover = {
  x: number
  top: number
  bottom: number
  weekday: number
  day: number
  month: number
  count: number
}

// Anki's Calendar heatmap: one cell per day, laid out week-column by
// weekday-row (Sunday-first), coloured by review count on a sqrt blue scale.
// Years step with the arrows, bounded by the current year and the earliest year
// that has a review.
function CalendarCard({ stats, year, onYear }: {
  stats: ActivityStatsView | null
  year: number
  onYear: (y: number) => void
}) {
  const [hovered, setHovered] = useState<CalendarHover | null>(null)
  const counts = new Map<string, number>()
  for (const d of stats?.daily ?? []) {
    counts.set(d.date, Number(d.reviews))
  }
  const years = (stats?.daily ?? [])
    .map((d) => Number(d.date.slice(0, 4)))
    .filter((y) => y > 0)
  const earliestYear = years.length > 0 ? Math.min(...years) : year
  const currentYear = new Date().getFullYear()
  const hasAnyData = counts.size > 0

  const jan1 = new Date(year, 0, 1)
  const firstWeekday = jan1.getDay()
  const isLeap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0
  const daysInYear = isLeap ? 366 : 365

  // Leading blanks place Jan 1 on its weekday row; trailing blanks complete the
  // final week so the grid is a clean `cols * 7`.
  const cells: CalendarCell[] = []
  for (let i = 0; i < firstWeekday; i++) cells.push(null)
  let maxCount = 1
  for (let i = 0; i < daysInYear; i++) {
    const date = new Date(year, 0, 1 + i)
    const month = date.getMonth()
    const day = date.getDate()
    const iso = isoDate(year, month, day)
    const count = counts.get(iso) ?? 0
    if (count > maxCount) maxCount = count
    cells.push({ iso, day, month, weekday: date.getDay(), count })
  }
  while (cells.length % 7 !== 0) cells.push(null)
  const cols = cells.length / 7

  return (
    <Card size="sm">
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="text-sm">Calendar</CardTitle>
          <div className="flex items-center gap-1">
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={year <= earliestYear}
              onClick={() => onYear(year - 1)}
              aria-label="Previous year"
            >
              <ChevronLeftIcon />
            </Button>
            <span className="w-12 text-center text-sm font-medium tabular-nums">{year}</span>
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={year >= currentYear}
              onClick={() => onYear(year + 1)}
              aria-label="Next year"
            >
              <ChevronRightIcon />
            </Button>
          </div>
        </div>
      </CardHeader>
      <CardContent>
        {!stats ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : !hasAnyData ? (
          <p className="text-sm text-muted-foreground">No reviews yet.</p>
        ) : (
          <>
            <div
              className="grid gap-[2px]"
              style={{
                gridTemplateColumns: `auto repeat(${cols}, minmax(0, 1fr))`,
                gridTemplateRows: "repeat(7, auto)",
                gridAutoFlow: "column",
              }}
              onMouseLeave={() => setHovered(null)}
            >
              {WEEKDAY_LETTERS.map((letter, i) => (
                <span
                  key={`w${i}`}
                  className="flex items-center justify-center pr-1 text-[10px] leading-none text-muted-foreground"
                >
                  {letter}
                </span>
              ))}
              {cells.map((cell, i) =>
                cell === null ? (
                  <span key={i} />
                ) : (
                  <span
                    key={i}
                    data-date={cell.iso}
                    data-count={cell.count}
                    onMouseEnter={(e) => {
                      const r = e.currentTarget.getBoundingClientRect()
                      setHovered({
                        x: Math.min(Math.max(r.left + r.width / 2, 110), window.innerWidth - 110),
                        top: r.top,
                        bottom: r.bottom,
                        weekday: cell.weekday,
                        day: cell.day,
                        month: cell.month,
                        count: cell.count,
                      })
                    }}
                    className={cn(
                      "aspect-square rounded-[2px] hover:ring-1 hover:ring-foreground/40",
                      cell.count === 0 && "bg-muted",
                    )}
                    style={cell.count > 0 ? { backgroundColor: calendarBlue(cell.count, maxCount) } : undefined}
                  />
                ),
              )}
            </div>
            {hovered ? (
              <div
                data-calendar-tooltip=""
                className="pointer-events-none fixed z-50 whitespace-nowrap rounded-md border border-border bg-popover px-3 py-2 text-xs shadow-md"
                style={
                  hovered.top < 96
                    ? { left: hovered.x, top: hovered.bottom + 8, transform: "translate(-50%, 0)" }
                    : { left: hovered.x, top: hovered.top - 8, transform: "translate(-50%, -100%)" }
                }
              >
                <div className="font-medium">
                  {WEEKDAY_NAMES[hovered.weekday]}, {hovered.day} {MONTH_NAMES[hovered.month]} {year}
                </div>
                <div className="text-muted-foreground">
                  {hovered.count} review{hovered.count === 1 ? "" : "s"}
                </div>
              </div>
            ) : null}
          </>
        )}
      </CardContent>
    </Card>
  )
}

function DifficultyTable({ report }: { report: CardDifficultyReportView }) {
  if (report.cards.length === 0) {
    return <p className="text-sm text-muted-foreground">No reviews for this deck yet.</p>
  }
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Card</TableHead>
          <TableHead className="text-right">Again</TableHead>
          <TableHead className="text-right">Lapses</TableHead>
          <TableHead className="text-right">Reviews</TableHead>
          <TableHead className="text-right">Retention</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {report.cards.map((c) => (
          <TableRow key={String(c.card_id)} className={cn(c.stuck && "bg-destructive/10")}>
            <TableCell className="max-w-md truncate font-medium">{c.front}</TableCell>
            <TableCell className="text-right">{c.again_count.toString()}</TableCell>
            <TableCell className="text-right">{c.lapses.toString()}</TableCell>
            <TableCell className="text-right">{c.reviews.toString()}</TableCell>
            <TableCell className="text-right">
              {c.retention > 0 ? pct(c.retention) : "—"}
              {c.stuck ? <Badge variant="outline" className="ml-2">Stuck</Badge> : null}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  )
}

// --- small presentational helpers -----------------------------------------

function Histogram({ rows }: { rows: { label: string; count: number }[] }) {
  const max = Math.max(1, ...rows.map((r) => r.count))
  if (rows.length === 0) return <p className="text-sm text-muted-foreground">No data.</p>
  return (
    <div className="flex flex-col gap-1">
      {rows.map((r) => (
        <div key={r.label} className="flex items-center gap-2 text-xs">
          <span className="w-20 shrink-0 truncate text-muted-foreground">{r.label}</span>
          <div className="h-3 flex-1 overflow-hidden rounded-sm bg-muted">
            <div className="h-full rounded-sm bg-primary" style={{ width: `${(r.count / max) * 100}%` }} />
          </div>
          <span className="w-10 shrink-0 text-right tabular-nums">{r.count}</span>
        </div>
      ))}
    </div>
  )
}

function Sparkline({ points, height = 32 }: { points: number[]; height?: number }) {
  if (points.length === 0) return <p className="text-sm text-muted-foreground">No data.</p>
  const max = Math.max(...points.map((p) => Math.abs(p)), 0.0001)
  return (
    <div className="flex items-end gap-0.5" style={{ height }}>
      {points.map((p, i) => (
        <div
          key={i}
          className="w-full rounded-sm bg-primary/70"
          style={{ height: `${Math.max(2, Math.round((Math.abs(p) / max) * height))}px` }}
        />
      ))}
    </div>
  )
}



