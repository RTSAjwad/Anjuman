"use client"

import { useState, useEffect } from "react"
import type {
  ClassAnalyticsView,
  DashboardView,
  Event,
  StudentDetailView,
  StudentStatsView,
} from "shared_types/app"
import {
  eventClassAnalyticsRequested,
  eventStudentDetailRequested,
  eventMyStatsRequested,
  eventMyDailyRequested,
} from "shared_types/app"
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
import { cn } from "~/lib/utils"
import { LoadingState } from "~/components/ui/spinner"

// Human label for the dashboard "needs attention" reasons. The server emits
// `"inactive_7d"` and `"low_retention"`.
function attentionReasonLabel(reason: string): string {
  switch (reason) {
    case "inactive_7d":
      return "Inactive 7+ days"
    case "low_retention":
      return "Low retention"
    case "high_lapse":
      return "High lapses"
    default:
      return reason
  }
}

function pct(value: number): string {
  return `${Math.round(value * 100)}%`
}

function fmtSeconds(totalSeconds: bigint): string {
  const s = Number(totalSeconds)
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  if (h > 0) return `${h}h ${m}m`
  return `${m}m`
}

type Props = {
  dashboard: DashboardView | null
  classAnalytics: ClassAnalyticsView | null
  studentDetail: StudentDetailView | null
  myStats: StudentStatsView | null
  error: string | null
  canViewDashboard: boolean
  canViewAnalytics: boolean
  update: (e: Event) => void
}

export function DashboardScreen({
  dashboard,
  classAnalytics,
  studentDetail,
  myStats,
  error,
  canViewDashboard,
  canViewAnalytics,
  update,
}: Props) {
  const [openClassId, setOpenClassId] = useState<bigint | null>(null)
  const [openStudentId, setOpenStudentId] = useState<bigint | null>(null)

  // Fetch the caller's own stats (my_stats/my_daily) — these aren't chained by
  // `ShowDashboard`, only the teacher dashboard aggregate is.
  useEffect(() => {
    update(eventMyStatsRequested())
    update(eventMyDailyRequested())
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  if (!canViewDashboard) {
    return <p className="p-4 text-sm text-muted-foreground">You don't have access to the dashboard.</p>
  }

  if (!dashboard) {
    return error ? (
      <p className="p-4 text-sm text-destructive">{error}</p>
    ) : (
      <div className="flex h-full items-center justify-center">
        <LoadingState label="Loading dashboard…" />
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col overflow-y-auto p-4">
      {error ? (
        <p className="mb-3 text-sm text-destructive">{error}</p>
      ) : null}

      {/* Summary stats */}
      {dashboard ? (
        <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
          <StatCard label="Students" value={formatInt(dashboard.total_students)} />
          <StatCard label="Active classes" value={formatInt(dashboard.active_classes)} />
          <StatCard label="Reviews today" value={formatInt(dashboard.reviews_today)} />
          <StatCard label="Avg retention" value={pct(dashboard.average_retention)} />
        </div>
      ) : null}

      <div className="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-2">
        {/* Classes */}
        <Card>
          <CardHeader>
            <CardTitle>Classes</CardTitle>
            <CardDescription>Click a class to view its analytics.</CardDescription>
          </CardHeader>
          <CardContent>
            {!dashboard || dashboard.classes.length === 0 ? (
              <p className="text-sm text-muted-foreground">No classes.</p>
            ) : (
              <ul className="flex flex-col gap-1">
                {dashboard.classes.map((c) => (
                  <li key={String(c.class_id)}>
                    <button
                      type="button"
                      onClick={() => {
                        setOpenClassId(c.class_id)
                        setOpenStudentId(null)
                        update(eventClassAnalyticsRequested(c.class_id))
                      }}
                      className={cn(
                        "flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-muted",
                        openClassId === c.class_id && "bg-accent text-accent-foreground hover:bg-accent",
                      )}
                    >
                      <span className="truncate font-medium">{c.name}</span>
                      <span className="flex shrink-0 items-center gap-2 text-xs text-muted-foreground">
                        <span>{formatInt(c.student_count)} students</span>
                        {c.avg_retention > 0 ? <Badge variant="outline">{pct(c.avg_retention)}</Badge> : null}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </CardContent>
        </Card>

        {/* Class analytics drilldown */}
        {canViewAnalytics && classAnalytics ? (
          <Card>
            <CardHeader>
              <CardTitle>{classAnalytics.class_name}</CardTitle>
              <CardDescription>
                {formatInt(classAnalytics.students_enrolled)} enrolled · {pct(classAnalytics.average_retention)} retention
              </CardDescription>
            </CardHeader>
            <CardContent className="flex flex-col gap-4">
              {classAnalytics.anomaly ? (
                <p className="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
                  {classAnalytics.anomaly}
                </p>
              ) : null}
              {classAnalytics.students.length > 0 ? (
                <div>
                  <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">Students</h4>
                  <ul className="flex flex-col gap-1">
                    {classAnalytics.students.map((s) => (
                      <li key={String(s.student_id)}>
                        <button
                          type="button"
                          onClick={() => {
                            setOpenStudentId(s.student_id)
                            update(eventStudentDetailRequested(openClassId ?? 0n, s.student_id))
                          }}
                          className={cn(
                            "flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-muted",
                            openStudentId === s.student_id && "bg-accent text-accent-foreground hover:bg-accent",
                          )}
                        >
                          <span className="truncate">{s.email}</span>
                          <span className="shrink-0 text-xs text-muted-foreground">
                            {formatInt(s.total_reviews)} reviews · {pct(s.retention_rate)}
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {classAnalytics.most_difficult_cards.length > 0 ? (
                <div>
                  <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">Most difficult cards</h4>
                  <ul className="flex flex-col gap-1">
                    {classAnalytics.most_difficult_cards.map((c) => (
                      <li
                        key={String(c.card_id)}
                        className="flex items-center justify-between gap-2 rounded-md px-2 py-1.5 text-sm"
                      >
                        <span className="truncate">{c.front}</span>
                        <span className="shrink-0 text-xs text-muted-foreground">
                          {c.avg_rating.toFixed(2)} · {formatInt(c.total_reviews)} reviews
                        </span>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {classAnalytics.retention_series.length > 0 ? (
                <div>
                  <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">Retention trend</h4>
                  <BarStrip points={classAnalytics.retention_series.map((p) => p.retention)} />
                </div>
              ) : null}

              <div>
                <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">Student card states</h4>
                <CountsRow
                  counts={[
                    { label: "New", value: classAnalytics.student_state_distribution.new_count },
                    { label: "Learning", value: classAnalytics.student_state_distribution.learning },
                    { label: "Review", value: classAnalytics.student_state_distribution.review },
                    { label: "Relearning", value: classAnalytics.student_state_distribution.relearning },
                    { label: "Suspended", value: classAnalytics.student_state_distribution.suspended },
                    { label: "Buried", value: classAnalytics.student_state_distribution.buried },
                  ]}
                />
              </div>

              {classAnalytics.deck_coverage.length > 0 ? (
                <div>
                  <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">Deck coverage</h4>
                  <ul className="flex flex-col gap-1">
                    {classAnalytics.deck_coverage.map((d) => (
                      <li key={String(d.deck_id)} className="flex items-center justify-between gap-2 px-2 text-sm">
                        <span className="truncate">{d.deck_title}</span>
                        <span className="shrink-0 text-xs text-muted-foreground">{formatInt(d.card_count)} cards</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </CardContent>
          </Card>
        ) : null}
      </div>

      {/* Needs attention */}
      <Card className="mt-4">
        <CardHeader>
          <CardTitle>Needs attention</CardTitle>
          <CardDescription>Students flagged for follow-up.</CardDescription>
        </CardHeader>
        <CardContent>
          {!dashboard || dashboard.attention_needed.length === 0 ? (
            <p className="text-sm text-muted-foreground">Nothing needs attention.</p>
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Student</TableHead>
                  <TableHead>Class</TableHead>
                  <TableHead>Reason</TableHead>
                  <TableHead className="text-right">Retention</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {dashboard.attention_needed.map((s, i) => (
                  <TableRow key={`${s.student_id}-${s.class_name}-${s.reason}-${i}`}>
                    <TableCell className="font-medium">{s.email}</TableCell>
                    <TableCell>{s.class_name}</TableCell>
                    <TableCell>
                      <Badge variant="outline">{attentionReasonLabel(s.reason)}</Badge>
                    </TableCell>
                    <TableCell className="text-right">{pct(s.retention)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </CardContent>
      </Card>

      {/* Student detail */}
      {canViewAnalytics && studentDetail ? (
        <Card className="mt-4">
          <CardHeader>
            <CardTitle>{studentDetail.email}</CardTitle>
            <CardDescription>Per-student progress.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
              <StatCard label="Total reviews" value={formatInt(studentDetail.total_reviews)} />
              <StatCard label="Retention" value={pct(studentDetail.retention_rate)} />
              <StatCard label="Mastered" value={formatInt(studentDetail.cards_mastered)} />
              <StatCard label="Streak" value={`${formatInt(studentDetail.study_streak_days)} days`} />
            </div>
            {studentDetail.daily.length > 0 ? (
              <div>
                <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">Daily activity</h4>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Date</TableHead>
                      <TableHead className="text-right">Reviews</TableHead>
                      <TableHead className="text-right">Avg rating</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {studentDetail.daily.map((d) => (
                      <TableRow key={d.date}>
                        <TableCell>{d.date}</TableCell>
                        <TableCell className="text-right">{formatInt(d.reviews)}</TableCell>
                        <TableCell className="text-right">{d.avg_rating.toFixed(2)}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
            ) : null}

            {studentDetail.attention.length > 0 ? (
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-xs font-medium text-muted-foreground">Attention:</span>
                {studentDetail.attention.map((a) => (
                  <Badge key={a} variant="outline">{attentionReasonLabel(a)}</Badge>
                ))}
              </div>
            ) : null}

            {studentDetail.per_deck.length > 0 ? (
              <BreakdownTable title="By deck" rows={studentDetail.per_deck} />
            ) : null}

            {studentDetail.per_note_type.length > 0 ? (
              <BreakdownTable title="By note type" rows={studentDetail.per_note_type} />
            ) : null}
          </CardContent>
        </Card>
      ) : null}

      {/* My stats (caller's own progress) */}
      {myStats ? (
        <Card className="mt-4">
          <CardHeader>
            <CardTitle>My progress</CardTitle>
            <CardDescription>Your own study summary.</CardDescription>
          </CardHeader>
          <CardContent>
            <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
              <StatCard label="Total reviews" value={formatInt(myStats.total_reviews)} />
              <StatCard label="Retention" value={pct(myStats.retention_rate)} />
              <StatCard label="Mastered" value={formatInt(myStats.cards_mastered)} />
              <StatCard label="Time today" value={fmtSeconds(myStats.time_spent_today_seconds)} />
            </div>
          </CardContent>
        </Card>
      ) : null}
    </div>
  )
}

function StatCard({ label, value }: { label: string; value: string }) {
  return (
    <Card size="sm">
      <CardContent className="flex flex-col gap-0.5">
        <span className="text-xs text-muted-foreground">{label}</span>
        <span className="text-lg font-semibold">{value}</span>
      </CardContent>
    </Card>
  )
}

function BarStrip({ points }: { points: number[] }) {
  if (points.length === 0) return null
  const max = Math.max(...points.map((p) => Math.abs(p)), 0.0001)
  return (
    <div className="flex h-12 items-end gap-0.5">
      {points.map((p, i) => (
        <div
          key={i}
          className="w-full rounded-sm bg-primary/70"
          style={{ height: `${Math.max(2, Math.round((Math.abs(p) / max) * 48))}px` }}
        />
      ))}
    </div>
  )
}

function CountsRow({ counts }: { counts: { label: string; value: bigint }[] }) {
  return (
    <div className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
      {counts.map((c) => (
        <span key={c.label} className="text-muted-foreground">
          {c.label}: <span className="font-medium text-foreground">{c.value.toString()}</span>
        </span>
      ))}
    </div>
  )
}

function BreakdownTable({ title, rows }: { title: string; rows: { label: string; reviews: bigint; retention: number }[] }) {
  return (
    <div>
      <h4 className="mb-1.5 text-xs font-medium text-muted-foreground">{title}</h4>
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>{title.replace("By ", "")}</TableHead>
            <TableHead className="text-right">Reviews</TableHead>
            <TableHead className="text-right">Retention</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {rows.map((r) => (
            <TableRow key={r.label}>
              <TableCell className="font-medium">{r.label}</TableCell>
              <TableCell className="text-right">{r.reviews.toString()}</TableCell>
              <TableCell className="text-right">{r.retention > 0 ? pct(r.retention) : "—"}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  )
}

function formatInt(value: bigint): string {
  return value.toString()
}
