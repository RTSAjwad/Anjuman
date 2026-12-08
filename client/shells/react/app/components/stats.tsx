"use client"

import { useEffect, useReducer, useRef, useState, type ReactNode } from "react"
import type {
  ActivityStatsView,
  CardDifficultyReportView,
  CardStateCountsView,
  DeckSummary,
  IntervalStatsView,
  RetentionStatsView,
  StatsPeriod,
  StatsSummaryView,
} from "shared_types/app"
import {
  StatsFilter as StatsFilterCtor,
  eventStatsRequested,
  eventIntervalsRequested,
  eventRetentionRequested,
  eventActivityRequested,
  eventExportRequested,
  eventCardDifficultyRequested,
  eventNoteTypesRequested,
  eventTagsRequested,
  statsPeriodToday,
  statsPeriodMonth,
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
import { Pie, PieChart } from "recharts"
import {
  ChartContainer,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from "~/components/ui/chart"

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
  const [statePeriod, setStatePeriod] = useState<StatsPeriod>(() => statsPeriodMonth())
  const [deckId, setDeckId] = useState(NONE)
  const [noteTypeId, setNoteTypeId] = useState(NONE)
  const [tag, setTag] = useState(NONE)

  const [diffDeckId, setDiffDeckId] = useState(NONE)
  // Tracks a pending CSV export so we only download once the data arrives.
  const [pendingExport, setPendingExport] = useState(false)
  const lastExportedAt = useRef(0)

  // Per-period cache: the core has a single `view.stats` slot per (period,
  // filter), so each card's own Today/Month/All reads a cached snapshot. Fetches
  // are deduped and serialized (one in flight) to avoid races.
  const filterSig = `${deckId}|${noteTypeId}|${tag}`
  const cache = useRef<Map<string, StatsSummaryView>>(new Map())
  const inFlight = useRef<{ sig: string; period: string } | null>(null)
  const [tick, bump] = useReducer((n: number) => n + 1, 0)

  const intervalStats = view?.interval_stats ?? null
  const retention = view?.retention_stats ?? null
  const activity = view?.activity ?? null
  const exportData = view?.export_data ?? null
  const cardDifficulty = view?.card_difficulty ?? null

  // New filter → drop cached snapshots and start over.
  useEffect(() => {
    cache.current.clear()
    inFlight.current = null
    bump()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filterSig])

  // Capture the latest response into the per-period cache (guarded so a stale
  // response for a previous filter/period is ignored).
  useEffect(() => {
    const s = view?.stats
    const f = inFlight.current
    if (!s || !f || f.sig !== filterSig || f.period !== s.period) return
    cache.current.set(`${filterSig}|${s.period}`, s)
    inFlight.current = null
    bump()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view?.stats, filterSig])

  // Fetch the next missing period, one at a time (no concurrent races).
  useEffect(() => {
    if (!view || inFlight.current) return
    const needed = [
      summaryPeriod.kind.toLowerCase(),
      answerPeriod.kind.toLowerCase(),
      statePeriod.kind.toLowerCase(),
    ]
    for (const p of needed) {
      if (cache.current.has(`${filterSig}|${p}`)) continue
      const period = p === "today" ? statsPeriodToday() : p === "all" ? statsPeriodAll() : statsPeriodMonth()
      const filter = new StatsFilterCtor(
        deckId === NONE ? null : BigInt(deckId),
        noteTypeId === NONE ? null : BigInt(noteTypeId),
        tag === NONE ? null : tag,
      )
      inFlight.current = { sig: filterSig, period: p }
      update(eventStatsRequested(period, filter))
      return
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [Boolean(view), summaryPeriod.kind, answerPeriod.kind, statePeriod.kind, filterSig, tick])

  // Filter-less sections: fetch once on mount.
  useEffect(() => {
    update(eventIntervalsRequested())
    update(eventRetentionRequested())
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

  const periodKey = (p: StatsPeriod) => `${filterSig}|${p.kind.toLowerCase()}`
  const summaryStats = cache.current.get(periodKey(summaryPeriod)) ?? null
  const answerStats = cache.current.get(periodKey(answerPeriod)) ?? null
  const stateStats = cache.current.get(periodKey(statePeriod)) ?? null
  const cardCounts =
    summaryStats?.card_counts ?? answerStats?.card_counts ?? stateStats?.card_counts ?? null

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

      <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
        <GraphCard title="Answer buttons" period={answerPeriod} onPeriod={setAnswerPeriod} loading={!answerStats}>
          {answerStats ? (
            <Histogram
              rows={[
                { label: "Again", count: Number(answerStats.answer_buttons.again) },
                { label: "Hard", count: Number(answerStats.answer_buttons.hard) },
                { label: "Good", count: Number(answerStats.answer_buttons.good) },
                { label: "Easy", count: Number(answerStats.answer_buttons.easy) },
              ]}
            />
          ) : null}
        </GraphCard>
        <GraphCard title="Reviews by state" period={statePeriod} onPeriod={setStatePeriod} loading={!stateStats}>
          {stateStats ? (
            <Histogram
              rows={[
                { label: "New", count: Number(stateStats.state_reviews.new_count) },
                { label: "Learning", count: Number(stateStats.state_reviews.learning) },
                { label: "Review", count: Number(stateStats.state_reviews.review) },
                { label: "Relearning", count: Number(stateStats.state_reviews.relearning) },
              ]}
            />
          ) : null}
        </GraphCard>
        <Card size="sm">
          <CardHeader><CardTitle className="text-sm">Card counts</CardTitle></CardHeader>
          <CardContent>
            {cardCounts ? <CardCountsPie counts={cardCounts} /> : <p className="text-sm text-muted-foreground">Loading…</p>}
          </CardContent>
        </Card>
      </div>

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        {intervalStats ? <IntervalSection stats={intervalStats} /> : null}
        {retention ? <RetentionSection stats={retention} /> : null}
      </div>

      {activity ? <ActivitySection stats={activity} /> : null}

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
  value: "today" | "month" | "all"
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
  stats: StatsSummaryView | null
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

function GraphCard({ title, period, onPeriod, loading, children }: {
  title: string
  period: StatsPeriod
  onPeriod: (p: StatsPeriod) => void
  loading: boolean
  children: ReactNode
}) {
  return (
    <Card size="sm">
      <CardHeader>
        <div className="flex items-center justify-between gap-2">
          <CardTitle className="text-sm">{title}</CardTitle>
          <PeriodToggle value={period} onChange={onPeriod} />
        </div>
      </CardHeader>
      <CardContent>
        {loading ? <p className="text-sm text-muted-foreground">Loading…</p> : children}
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

function RetentionSection({ stats }: { stats: RetentionStatsView }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>Retention</CardTitle>
        <CardDescription>
          {stats.overall_retention > 0 ? `${pct(stats.overall_retention)} (approximate)` : "—"} ·{" "}
          {stats.total_reviews.toString()} reviews
        </CardDescription>
      </CardHeader>
      <CardContent>
        {stats.series.length === 0 ? (
          <p className="text-sm text-muted-foreground">No reviews in this period.</p>
        ) : (
          <Sparkline points={stats.series.map((p) => p.retention)} height={48} />
        )}
      </CardContent>
    </Card>
  )
}

function ActivitySection({ stats }: { stats: ActivityStatsView }) {
  const byHour = Array.from({ length: 24 }, (_, h) => {
    const hit = stats.hourly.find((x) => Number(x.hour) === h)
    return { label: String(h), count: hit ? Number(hit.count) : 0 }
  })
  return (
    <Card>
      <CardHeader>
        <CardTitle>Activity</CardTitle>
        <CardDescription>
          Streak: {stats.current_streak.toString()} days (longest {stats.longest_streak.toString()})
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <div>
          <h4 className="mb-1 text-xs font-medium text-muted-foreground">By hour (local)</h4>
          <div className="flex items-end gap-0.5">
            {byHour.map((b, i) => {
              const max = Math.max(1, ...byHour.map((x) => x.count))
              const h = Math.round((b.count / max) * 48)
              return (
                <div
                  key={i}
                  title={`${b.label}:00 — ${b.count}`}
                  className="w-full rounded-sm bg-primary/70"
                  style={{ height: `${Math.max(2, h)}px` }}
                />
              )
            })}
          </div>
        </div>
        <div>
          <h4 className="mb-1 text-xs font-medium text-muted-foreground">Calendar (reviews per day)</h4>
          <HeatStrip days={stats.daily} />
        </div>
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

function HeatStrip({ days }: { days: { date: string; reviews: bigint }[] }) {
  if (days.length === 0) return <p className="text-sm text-muted-foreground">No activity.</p>
  const max = Math.max(1, ...days.map((d) => Number(d.reviews)))
  return (
    <div className="flex flex-wrap gap-0.5">
      {days.map((d) => {
        const intensity = Number(d.reviews) / max
        return (
          <div
            key={d.date}
            title={`${d.date}: ${d.reviews.toString()}`}
            className="size-3 rounded-[2px] bg-primary"
            style={{ opacity: 0.15 + intensity * 0.85 }}
          />
        )
      })}
    </div>
  )
}

