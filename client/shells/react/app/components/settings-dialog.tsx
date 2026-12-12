"use client"

import { useEffect, useRef, useState } from "react"
import type { Event, PreferencesView } from "shared_types/app"
import { eventPreferencesRequested, eventPreferencesSave } from "shared_types/app"
import { useCardDarkStyle, useCardFade, useTheme } from "../lib/theme-provider"
import { Button } from "~/components/ui/button"
import { Input } from "~/components/ui/input"
import { Label } from "~/components/ui/label"
import { Switch } from "~/components/ui/switch"
import { Separator } from "~/components/ui/separator"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "~/components/ui/dialog"

type Props = {
  open: boolean
  onOpenChange: (open: boolean) => void
  preferences: PreferencesView | null | undefined
  error: string | null | undefined
  update: (e: Event) => void
}

// Stable signature of the server preferences so we only re-seed the form when the
// underlying (echoed) values actually change — not on every render, which would
// clobber in-progress edits.
function prefKey(p: PreferencesView | null | undefined): string {
  return p
    ? `${p.learn_ahead_minutes}|${p.day_start_hour}|${p.timezone}|${p.timebox_time_limit}`
    : ""
}

export function SettingsDialog({ open, onOpenChange, preferences, error, update }: Props) {
  const { theme, setTheme } = useTheme()
  const { cardDarkStyle, setCardDarkStyle } = useCardDarkStyle()
  const { cardFade, setCardFade } = useCardFade()

  const [learnAhead, setLearnAhead] = useState("")
  const [dayStart, setDayStart] = useState("")
  const [timezone, setTimezone] = useState("")
  const [timebox, setTimebox] = useState("")
  const lastKey = useRef("")

  // Fetch the server preferences when the dialog opens.
  useEffect(() => {
    if (open) update(eventPreferencesRequested())
    else lastKey.current = "__closed__"
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  // Seed the form from the view whenever the echoed values change (initial load
  // and after a save).
  useEffect(() => {
    if (!open || !preferences) return
    const key = prefKey(preferences)
    if (key === lastKey.current) return
    lastKey.current = key
    setLearnAhead(String(preferences.learn_ahead_minutes))
    setDayStart(String(preferences.day_start_hour))
    setTimezone(preferences.timezone)
    setTimebox(String(preferences.timebox_time_limit))
  }, [open, preferences])

  const la = Number.parseInt(learnAhead, 10)
  const ds = Number.parseInt(dayStart, 10)
  const tb = Number.parseInt(timebox, 10)
  const tz = timezone.trim()

  const valid =
    Number.isInteger(la) && la >= 0 && la <= 100 &&
    Number.isInteger(ds) && ds >= 0 && ds <= 23 &&
    Number.isInteger(tb) && tb >= 0 && tb <= 9999

  const dirty =
    preferences != null &&
    (la !== Number(preferences.learn_ahead_minutes) ||
      ds !== Number(preferences.day_start_hour) ||
      tb !== Number(preferences.timebox_time_limit) ||
      (tz !== "" && tz !== preferences.timezone))

  function save() {
    if (!valid) return
    update(
      eventPreferencesSave(
        BigInt(la),
        BigInt(ds),
        tz === "" ? null : tz,
        BigInt(tb),
      ),
    )
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>Preferences</DialogTitle>
          <DialogDescription>Your scheduling and appearance settings.</DialogDescription>
        </DialogHeader>

        {error ? <p className="text-sm text-destructive">{error}</p> : null}

        <div className="flex flex-col gap-4">
          {/* Scheduling (server-persisted) */}
          <div className="flex flex-col gap-3">
            <h3 className="text-sm font-medium">Scheduling</h3>

            <div className="grid grid-cols-2 gap-3">
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="pref-learn-ahead" className="text-xs text-muted-foreground">Learn ahead limit (minutes)</Label>
                <Input
                  id="pref-learn-ahead"
                  type="number"
                  min={0}
                  max={100}
                  value={learnAhead}
                  onChange={(e) => setLearnAhead(e.target.value)}
                />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="pref-day-start" className="text-xs text-muted-foreground">Next day starts at (hour)</Label>
                <Input
                  id="pref-day-start"
                  type="number"
                  min={0}
                  max={23}
                  value={dayStart}
                  onChange={(e) => setDayStart(e.target.value)}
                />
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor="pref-timezone" className="text-xs text-muted-foreground">Timezone (IANA name)</Label>
              <Input
                id="pref-timezone"
                value={timezone}
                placeholder="UTC"
                onChange={(e) => setTimezone(e.target.value)}
              />
            </div>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor="pref-timebox" className="text-xs text-muted-foreground">Timebox limit (minutes, 0 = disabled)</Label>
              <Input
                id="pref-timebox"
                type="number"
                min={0}
                max={9999}
                value={timebox}
                onChange={(e) => setTimebox(e.target.value)}
              />
            </div>
          </div>

          <Separator />

          {/* Appearance (client-only) */}
          <div className="flex flex-col gap-2">
            <h3 className="text-sm font-medium">Appearance</h3>
            <Label className="text-xs text-muted-foreground">Theme</Label>
            <div className="flex gap-1">
              {(["light", "dark", "system"] as const).map((t) => (
                <Button
                  key={t}
                  variant={theme === t ? "default" : "outline"}
                  size="sm"
                  className="capitalize"
                  onClick={() => setTheme(t)}
                >
                  {t}
                </Button>
              ))}
            </div>
            <Label className="text-xs text-muted-foreground">Card dark style</Label>
            <div className="flex gap-1">
              {([
                { value: "anjuman", label: "Anjuman" },
                { value: "anki", label: "Anki" },
                { value: "ankidroid", label: "AnkiDroid" },
                { value: "ankidroid-dark", label: "AnkiDroid dark" },
              ] as const).map(({ value, label }) => (
                <Button
                  key={value}
                  variant={cardDarkStyle === value ? "default" : "outline"}
                  size="sm"
                  onClick={() => setCardDarkStyle(value)}
                >
                  {label}
                </Button>
              ))}
            </div>
            <p className="text-xs text-muted-foreground">
              Used for cards while the app is dark.
            </p>
            <div className="flex items-center justify-between gap-4 pt-1">
              <div className="flex flex-col">
                <Label className="text-xs text-muted-foreground">Fade in new card</Label>
                <p className="text-xs text-muted-foreground">
                  Cross-fade the next card in instead of showing it instantly.
                </p>
              </div>
              <Switch
                checked={cardFade}
                onCheckedChange={setCardFade}
                aria-label="Fade in new card"
              />
            </div>
          </div>
        </div>

        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>Close</Button>
          <Button onClick={save} disabled={!preferences || !valid || !dirty}>Save</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
