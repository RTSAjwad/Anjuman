import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { StudyCardView, StudyCountsView, StudyFrameView } from "shared_types/app";
import {
  eventAnswer,
  eventStartStudy,
  eventBuryCard,
  eventBuryNote,
  eventSuspendCard,
  eventSuspendNote,
  eventUnsuspendCard,
  eventUnburyCard,
  eventRescheduleCard,
  eventFlagCard,
  eventResetCard,
  eventNoteDelete,
  eventNoteDetailRequested,
  eventStudyFrameRequested,
} from "shared_types/app";
import type { Event } from "shared_types/app";
import { cn } from "~/lib/utils";
import { useCardDarkStyle, useTheme, type CardDarkStyle } from "~/lib/theme-provider";
import { Button } from "~/components/ui/button";
import { Badge } from "~/components/ui/badge";
import { Input } from "~/components/ui/input";
import { LoadingState, Spinner } from "~/components/ui/spinner";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "~/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuShortcut,
  DropdownMenuTrigger,
} from "~/components/ui/dropdown-menu";
import { EllipsisVertical, Flag, Volume2 } from "lucide-react";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "~/components/ui/select";

// Anki flag colours (1..=7), plus "no flag". The icon uses `fill-current` so it
// follows `currentColor` — matching the normal shadcn SelectItem behaviour, where
// the parent recolours its descendants to accent-foreground on hover/focus.
const FLAG_OPTIONS: { value: string; label: string; color?: string }[] = [
  { value: "0", label: "No flag" },
  { value: "1", label: "Red", color: "text-red-500" },
  { value: "2", label: "Orange", color: "text-orange-500" },
  { value: "3", label: "Green", color: "text-green-500" },
  { value: "4", label: "Blue", color: "text-blue-500" },
  { value: "5", label: "Pink", color: "text-pink-500" },
  { value: "6", label: "Turquoise", color: "text-teal-500" },
  { value: "7", label: "Purple", color: "text-purple-500" },
];

function flagColor(value: string): string | undefined {
  return FLAG_OPTIONS.find((o) => o.value === value)?.color;
}

type StudyScreenProps = {
  card: StudyCardView | null;
  counts: StudyCountsView;
  busy: boolean;
  studyError?: string | null;
  studyFrame?: StudyFrameView | null;
  studyFrameError?: string | null;
  actionError?: string | null;
  update: (event: Event) => void;
};

export function StudyScreen({
  card,
  counts,
  busy,
  studyError,
  studyFrame,
  studyFrameError,
  actionError,
  update,
}: StudyScreenProps) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {studyError ? (
        <p className="px-6 pt-4 text-sm text-destructive">{studyError}</p>
      ) : null}
      {actionError ? (
        <p className="px-6 pt-4 text-sm text-destructive">{actionError}</p>
      ) : null}

      <div className="flex min-h-0 flex-1 flex-col">
        {card ? (
          <StudyCard
            key={String(card.card_id)}
            card={card}
            studyFrame={studyFrame ?? null}
            studyFrameError={studyFrameError ?? null}
            update={update}
          />
        ) : busy ? (
          <LoadingState label="Loading…" />
        ) : (
          <StudyDone update={update} />
        )}
      </div>
    </div>
  );
}

// The footer count badges shown in the header, next to the breadcrumb.
export function StudyCountBadges({ counts }: { counts: StudyCountsView }) {
  return (
    <div className="flex items-center gap-1.5">
      <Badge className="bg-blue-500/15 text-blue-600 dark:text-blue-400">
        {counts.new_count.toString()}
      </Badge>
      <Badge variant="destructive">
        {(counts.learning_count + counts.relearning_count).toString()}
      </Badge>
      <Badge className="bg-emerald-500/15 text-emerald-600 dark:text-emerald-400">
        {counts.review_count.toString()}
      </Badge>
    </div>
  );
}

function StudyDone({ update }: { update: (event: Event) => void }) {
  return (
    <div className="flex items-center justify-center p-6">
      <div className="flex flex-col items-start gap-3">
        <p className="text-muted-foreground">Nothing due right now. Nice work!</p>
        <Button onClick={() => update(eventStartStudy())}>Check again</Button>
      </div>
    </div>
  );
}

// A single study card. The core renders the sandboxed document (CSP, JS shim,
// styling, absolute media URLs), so the shell only requests a side and hosts
// the iframe — it must not rewrite or assemble card HTML itself.
type ReviewerKey = {
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  repeat: boolean;
  editable: boolean;
};

// Replay the current study card's audio via the sandbox bridge. StudyControls
// (the actions menu) and StudyCard (which owns the iframe) are separate
// components; there is exactly one study iframe, so a direct lookup is enough.
export function replayStudyAudio() {
  document
    .querySelector<HTMLIFrameElement>('iframe[title="Study card"]')
    ?.contentWindow?.postMessage({ type: "anki:replay" }, "*");
}

// One mounted frame in the double-buffered host (`shown` = visible + receives
// input; a non-shown layer is the incoming frame, transparent on top).
type FrameLayer = { id: number; frame: StudyFrameView; shown: boolean };

function StudyCard({
  card,
  studyFrame,
  studyFrameError,
  update,
}: {
  card: StudyCardView;
  studyFrame: StudyFrameView | null;
  studyFrameError: string | null;
  update: (event: Event) => void;
}) {
  const [revealed, setRevealed] = useState(false);
  const { resolvedTheme } = useTheme();
  const { cardDarkStyle } = useCardDarkStyle();
  const isDark = resolvedTheme === "dark";
  // Card palette: Anki's exact dark canvas (or AnkiDroid's) in dark, white in
  // light. The server ignores the style in light mode, so request "anki" there.
  const cardStyle: CardDarkStyle = isDark ? cardDarkStyle : "anki";
  // Matches the night base injected into the card document, used both behind the
  // iframe and for the not-ready placeholder so transitions never flash.
  const cardCanvas = canvasColor(isDark, cardStyle);

  const intervals = useMemo(() => card.predicted_interval ?? new Map(), [card.predicted_interval]);
  const intervalFor = (r: number): string => {
    const secs = intervals.get(r);
    return secs === undefined ? "" : formatInterval(secs);
  };

  const side = revealed ? "back" : "front";
  const requestKey = `${card.card_id}:${side}:${isDark ? "dark" : "light"}:${cardStyle}`;
  // The core tags each frame with its request, so a late response for a
  // previous side/card/theme/style can be dropped instead of briefly painted.
  const frameMatches =
    studyFrame !== null &&
    studyFrame.card_id === card.card_id &&
    studyFrame.side === side &&
    studyFrame.night === isDark &&
    studyFrame.card_dark_style === cardStyle;
  const frame = frameMatches ? studyFrame : null;

  // Double-buffered frame hosting: keep the current card mounted and visible
  // while the next frame loads in a second, transparent iframe on top. When the
  // new frame reports `anki:rendered` (images decoded, fonts settled, painted) it
  // is flipped to visible in the same commit that drops the old one — so the card
  // area never goes blank between cards, and no content pops in (no fade).
  const [layers, setLayers] = useState<FrameLayer[]>([]);
  const layersRef = useRef<FrameLayer[]>(layers);
  layersRef.current = layers;
  const nextLayerId = useRef(1);
  const layerEls = useRef(new Map<number, HTMLIFrameElement>());
  const latestFrameRef = useRef<StudyFrameView | null>(frame);
  latestFrameRef.current = frame;

  const shownLayer = layers.find((l) => l.shown) ?? null;
  const shownSrcdoc = shownLayer?.frame.srcdoc ?? null;
  const targetSrcdoc = frame?.srcdoc ?? null;

  useEffect(() => {
    if (!targetSrcdoc || targetSrcdoc === shownSrcdoc) return;
    const pending = layers.find((l) => !l.shown);
    if (pending?.frame.srcdoc === targetSrcdoc) return;
    let cancelled = false;
    void preloadFrameImages(targetSrcdoc).finally(() => {
      const latest = latestFrameRef.current;
      // Drop a stale preload if another frame superseded this one.
      if (cancelled || !latest || latest.srcdoc !== targetSrcdoc) return;
      setLayers((prev) => [
        ...prev.filter((l) => l.shown),
        { id: nextLayerId.current++, frame: latest, shown: false },
      ]);
    });
    return () => {
      cancelled = true;
    };
  }, [targetSrcdoc, shownSrcdoc, layers]);

  const requested = useRef<string | null>(null);
  const inFlight = useRef<string | null>(null);

  // Shared Anki reviewer keymap, used for host `keydown` and for keys the
  // sandbox shim forwards from inside the card iframe. Returns true when the key
  // was consumed (so the host listener can preventDefault).
  const handleKey = useCallback(
    (input: ReviewerKey): boolean => {
      if (input.repeat) return false;
      if (input.metaKey || input.ctrlKey || input.altKey) return false;
      if (input.editable) return false;
      if (document.querySelector('[role="dialog"]')) return false;

      const key = input.key;

      // R replays audio; Space/Enter show the answer then select Good; 1-4 pick
      // Again/Hard/Good/Easy once the answer is shown.
      if (key === "r" || key === "R") {
        replayStudyAudio();
        return true;
      }

      // Anki "More" menu shortcuts: `-` bury card, `=` bury note, `@` suspend
      // card, `!` suspend note. Card actions toggle, mirroring the actions menu.
      if (key === "-") {
        update(card.buried ? eventUnburyCard() : eventBuryCard());
        return true;
      }
      if (key === "@") {
        update(card.suspended ? eventUnsuspendCard() : eventSuspendCard());
        return true;
      }
      if (key === "=") {
        update(eventBuryNote());
        return true;
      }
      if (key === "!") {
        update(eventSuspendNote());
        return true;
      }

      const isConfirm = key === " " || key === "Enter";
      if (!revealed) {
        if (isConfirm) setRevealed(true);
        return isConfirm;
      }

      const rating = key === "1" ? 1 : key === "2" ? 2 : key === "3" ? 3 : key === "4" ? 4 : 0;
      if (rating !== 0) {
        update(eventAnswer(rating));
        return true;
      }
      if (isConfirm) {
        update(eventAnswer(3));
        return true;
      }
      return false;
    },
    [revealed, update, card.buried, card.suspended],
  );

  // Keep the latest keymap reachable from the (once-registered) message bridge.
  const handleKeyRef = useRef(handleKey);
  useEffect(() => {
    handleKeyRef.current = handleKey;
  }, [handleKey]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing) return;
      // Don't steal keys while typing; `handleKey` also ignores dialogs.
      const target = event.target as HTMLElement | null;
      const editable =
        !!target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);
      const handled = handleKey({
        key: event.key,
        shiftKey: event.shiftKey,
        ctrlKey: event.ctrlKey,
        altKey: event.altKey,
        metaKey: event.metaKey,
        repeat: event.repeat,
        editable,
      });
      if (handled) event.preventDefault();
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [handleKey]);

  // A matching frame satisfies the in-flight request (the core may clear
  // `study_frame` at the start of a request, so a null must not re-request
  // while one is already pending).
  useEffect(() => {
    if (frameMatches) inFlight.current = null;
  }, [frameMatches]);

  // Ask the core for the current (card, side, theme, card style) document.
  // Re-request when any of those change, or when the core clears the frame
  // (card advance / StudyStarted) between requests.
  useEffect(() => {
    if (frameMatches && requested.current === requestKey) return;
    if (inFlight.current === requestKey) return;
    requested.current = requestKey;
    inFlight.current = requestKey;
    update(eventStudyFrameRequested(card.card_id, side, isDark, cardStyle));
  }, [frameMatches, requestKey, card.card_id, side, isDark, cardStyle, update]);

  // Narrow host-side bridge for the sandbox. The frame has an opaque origin, so
  // validate the sender via `event.source` rather than `event.origin`.
  useEffect(() => {
    function layerIdFor(source: MessageEventSource | null): number | null {
      for (const [id, el] of layerEls.current) {
        if (el.contentWindow === source) return id;
      }
      return null;
    }
    function onMessage(event: MessageEvent) {
      const id = layerIdFor(event.source);
      if (id === null) return;
      const layer = layersRef.current.find((l) => l.id === id);
      if (!layer) return;
      const data = event.data as {
        type?: unknown;
        cmd?: unknown;
        message?: unknown;
        key?: unknown;
        shiftKey?: unknown;
        ctrlKey?: unknown;
        altKey?: unknown;
        metaKey?: unknown;
        repeat?: unknown;
      } | null;
      if (!data || typeof data.type !== "string") return;

      switch (data.type) {
        case "anki:rendered":
          // The incoming frame is fully painted (shim waits for decode + fonts +
          // a paint). Bring it to the front; keep the previous frame mounted
          // underneath for a moment so there is never an empty/blank frame, then
          // drop it. No fade.
          if (!layer.shown) {
            setLayers((prev) => prev.map((l) => ({ ...l, shown: l.id === id })));
            window.setTimeout(() => {
              setLayers((prev) => prev.filter((l) => l.id === id));
            }, 250);
          }
          break;
        case "anki:ready":
        case "anki:resize":
          // The iframe fills the panel, so no host-side sizing is needed.
          break;
        case "anki:error":
          // Template-script error: warn (not `console.error`, which the smoke
          // harness treats as a failure).
          console.warn("Card script error:", data.message);
          break;
        case "anki:key":
          // Only the visible frame drives the host keymap.
          if (!layer.shown) break;
          handleKeyRef.current({
            key: typeof data.key === "string" ? data.key : "",
            shiftKey: data.shiftKey === true,
            ctrlKey: data.ctrlKey === true,
            altKey: data.altKey === true,
            metaKey: data.metaKey === true,
            repeat: data.repeat === true,
            editable: false,
          });
          break;
        case "anki:pycmd": {
          if (!layer.shown) break;
          const cmd = typeof data.cmd === "string" ? data.cmd : "";
          // Add-on-less allowlist: reveal on "ans"; `play:<name>` is media
          // (core-owned) and every other/add-on command is a no-op.
          if (cmd === "ans") setRevealed(true);
          break;
        }
        default:
          break;
      }
    }
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, []);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {layers.length > 0 ? (
        <div
          data-slot="study-card-host"
          className="relative flex min-h-0 flex-1"
          style={{ backgroundColor: cardCanvas }}
        >
          {layers.map((layer) => (
            <iframe
              key={layer.id}
              ref={(el) => {
                if (el) layerEls.current.set(layer.id, el);
                else layerEls.current.delete(layer.id);
              }}
              className="absolute inset-0 h-full w-full border-none"
              style={{
                // The shown frame is on top; the incoming frame renders underneath
                // (fully visible to the browser, so it decodes and paints) and is
                // promoted to the top on `anki:rendered`. No opacity/cover hack.
                zIndex: layer.shown ? 2 : 1,
                pointerEvents: layer.shown ? "auto" : "none",
              }}
              sandbox={layer.frame.sandbox}
              allow="autoplay"
              srcDoc={layer.frame.srcdoc}
              title={layer.shown ? "Study card" : "Study card (loading)"}
            />
          ))}
          {layers.every((l) => !l.shown) && (
            // First load only (nothing shown yet): cover the loading frame with
            // the matching canvas so partial content never shows.
            <div
              data-slot="study-card-cover"
              className="absolute inset-0 z-[3]"
              style={{ backgroundColor: cardCanvas }}
              aria-hidden="true"
            />
          )}
        </div>
      ) : (
        <div
          className="flex min-h-0 flex-1 items-center justify-center p-6 text-center"
          style={{ backgroundColor: cardCanvas }}
        >
          {studyFrameError ? (
            <p className="text-sm text-destructive">{studyFrameError}</p>
          ) : (
            <div className="flex items-center gap-2 text-sm text-muted-foreground">
              <Spinner />
              Loading card…
            </div>
          )}
        </div>
      )}
      <div
        data-study-footer
        className="flex min-h-[4.5rem] shrink-0 items-center justify-center gap-2 p-2"
      >
        {revealed ? (
          <div className="flex flex-wrap justify-center gap-2">
            <AnswerButton label="Again" interval={intervalFor(1)} variant="destructive" onAnswer={() => update(eventAnswer(1))} />
            <AnswerButton label="Hard" interval={intervalFor(2)} onAnswer={() => update(eventAnswer(2))} />
            <AnswerButton label="Good" interval={intervalFor(3)} onAnswer={() => update(eventAnswer(3))} />
            <AnswerButton label="Easy" interval={intervalFor(4)} onAnswer={() => update(eventAnswer(4))} />
          </div>
        ) : (
          <Button variant="secondary" size="lg" className="min-w-40" onClick={() => setRevealed(true)}>
            Show answer
          </Button>
        )}
      </div>
    </div>
  );
}

function AnswerButton({
  label,
  interval,
  variant = "ghost",
  onAnswer,
}: {
  label: string;
  interval: string;
  variant?: "ghost" | "destructive";
  onAnswer: () => void;
}) {
  return (
    <div className="flex flex-col items-center gap-1">
      <Button variant={variant} size="lg" onClick={onAnswer}>
        {label}
      </Button>
      <span className="h-4 text-xs leading-4 text-muted-foreground">{interval}</span>
    </div>
  );
}

// Study-card actions (bury/suspend card+note, reset, reschedule) as a "⋮" dropdown,
// plus a flag select next to it. Reschedule opens a dialog for the day offset.
export function StudyControls({
  card,
  canManageNotes,
  update,
  onDuplicateNote,
}: {
  card: StudyCardView;
  canManageNotes: boolean;
  update: (event: Event) => void;
  onDuplicateNote: () => void;
}) {
  const [rescheduleOpen, setRescheduleOpen] = useState(false);
  const [days, setDays] = useState("");
  const [deleteOpen, setDeleteOpen] = useState(false);

  const flag = String(card.flag);

  function confirmReschedule() {
    const d = Number(days.trim());
    if (Number.isFinite(d)) {
      update(eventRescheduleCard(BigInt(d)));
      setDays("");
      setRescheduleOpen(false);
    }
  }

  function confirmDeleteNote() {
    update(eventNoteDelete(card.note_id));
    setDeleteOpen(false);
  }

  return (
    <div className="flex items-center gap-1">
      <Select
        items={FLAG_OPTIONS}
        value={flag}
        onValueChange={(v) => update(eventFlagCard(Number(v)))}
      >
        <SelectTrigger className="w-[9rem]" aria-label="Flag">
          <Flag
            className={cn("size-4", flag !== "0" && flagColor(flag), flag !== "0" && "fill-current")}
          />
          <SelectValue placeholder="Flags" />
        </SelectTrigger>
        <SelectContent alignItemWithTrigger={false}>
          <SelectGroup>
            <SelectLabel>Flags</SelectLabel>
            {FLAG_OPTIONS.map((opt) => (
              <SelectItem key={opt.value} value={opt.value}>
                <Flag
                  className={cn("size-4", opt.color, opt.value !== "0" && "fill-current")}
                />
                {opt.label}
              </SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>

      <DropdownMenu>
        <DropdownMenuTrigger
          render={
            <Button variant="ghost" size="icon-sm" aria-label="Card actions" />
          }
        >
          <EllipsisVertical />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="w-44">
          <DropdownMenuGroup>
            <DropdownMenuItem onClick={() => replayStudyAudio()}>
              <Volume2 className="size-4" />
              Replay audio
              <DropdownMenuShortcut>R</DropdownMenuShortcut>
            </DropdownMenuItem>
          </DropdownMenuGroup>
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuLabel>Card Actions</DropdownMenuLabel>
            <DropdownMenuItem onClick={() => update(card.buried ? eventUnburyCard() : eventBuryCard())}>
              {card.buried ? "Unbury Card" : "Bury Card"}
              <DropdownMenuShortcut>-</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem
              onClick={() => update(card.suspended ? eventUnsuspendCard() : eventSuspendCard())}
            >
              {card.suspended ? "Unsuspend Card" : "Suspend Card"}
              <DropdownMenuShortcut>@</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => setRescheduleOpen(true)}>Reschedule</DropdownMenuItem>
            <DropdownMenuItem onClick={() => update(eventResetCard())}>Reset Card</DropdownMenuItem>
          </DropdownMenuGroup>
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuLabel>Note Actions</DropdownMenuLabel>
            <DropdownMenuItem onClick={() => update(eventBuryNote())}>
              Bury Note
              <DropdownMenuShortcut>=</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => update(eventSuspendNote())}>
              Suspend Note
              <DropdownMenuShortcut>!</DropdownMenuShortcut>
            </DropdownMenuItem>
            <DropdownMenuItem onClick={onDuplicateNote} disabled={!canManageNotes}>Duplicate Note</DropdownMenuItem>
            <DropdownMenuItem onClick={() => setDeleteOpen(true)} disabled={!canManageNotes}>Delete Note</DropdownMenuItem>
          </DropdownMenuGroup>
        </DropdownMenuContent>
      </DropdownMenu>

      <Dialog open={rescheduleOpen} onOpenChange={setRescheduleOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Reschedule</DialogTitle>
            <DialogDescription>How many days from now?</DialogDescription>
          </DialogHeader>
          <Input
            type="number"
            placeholder="days"
            value={days}
            onChange={(e) => setDays(e.target.value)}
          />
          <DialogFooter>
            <Button variant="outline" onClick={() => setRescheduleOpen(false)}>
              Cancel
            </Button>
            <Button onClick={confirmReschedule}>Reschedule</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={deleteOpen} onOpenChange={setDeleteOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete note</DialogTitle>
            <DialogDescription>
              This deletes the note and all of its cards. This cannot be undone.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setDeleteOpen(false)}>Cancel</Button>
            <Button variant="destructive" onClick={confirmDeleteNote}>Delete</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

// Preload a card frame's images in the host while the previous card is still
// visible, so the swapped-in document paints fully formed. Best-effort: a
// missing/slow image never blocks the card (errors resolve; overall timeout).
async function preloadFrameImages(srcdoc: string): Promise<void> {
  if (typeof DOMParser === "undefined" || typeof Image === "undefined") return;
  try {
    const doc = new DOMParser().parseFromString(srcdoc, "text/html");
    const urls = new Set<string>();
    for (const img of Array.from(doc.querySelectorAll("img[src]"))) {
      const src = img.getAttribute("src");
      if (src) urls.add(src);
    }
    // Also catch inline background-image: url(...) (common in card Styling).
    for (const el of Array.from(doc.querySelectorAll("[style]"))) {
      const style = el.getAttribute("style") ?? "";
      for (const match of style.matchAll(/url\(\s*(['"]?)([^'")]+)\1\s*\)/g)) {
        const url = match[2];
        if (url) urls.add(url);
      }
    }
    if (urls.size === 0) return;
    const loads = Array.from(
      urls,
      (url) =>
        new Promise<void>((resolve) => {
          const image = new Image();
          let settled = false;
          const finish = () => {
            if (settled) return;
            settled = true;
            resolve();
          };
          image.onload = finish;
          image.onerror = finish;
          image.src = url;
          if (image.decode) void image.decode().then(finish).catch(finish);
        }),
    );
    await Promise.race([
      Promise.all(loads),
      new Promise<void>((resolve) => setTimeout(resolve, 1500)),
    ]);
  } catch {
    // Best-effort; never block the card on a preload failure.
  }
}

// Pre-paint host background behind the iframe, matching the selected card's
// canvas so there's no flash before the core-provided document paints.
// (Anjuman: app --background, oklch(0.145 0 0) ≈ #0a0a0a; Anki: #2c2c2c;
// AnkiDroid: #000; AnkiDroid Dark: #303030.)
function canvasColor(isDark: boolean, style: CardDarkStyle): string {
  if (!isDark) return "#ffffff";
  if (style === "anjuman") return "oklch(0.145 0 0)";
  if (style === "ankidroid") return "#000000";
  if (style === "ankidroid-dark") return "#303030";
  return "#2c2c2c";
}

// Anki interval-unit notation: <1m → "Ns", minutes, hours, days, months, years.
export function formatInterval(seconds: bigint): string {
  const s = Number(seconds);
  const MINUTE = 60;
  const HOUR = 60 * MINUTE;
  const DAY = 24 * HOUR;
  const MONTH = 30 * DAY;
  const YEAR = 365 * DAY;

  if (s < MINUTE) return `${s}s`;
  if (s < HOUR) return `${Math.floor(s / MINUTE)}m`;
  if (s < DAY) return `${Math.floor(s / HOUR)}h`;
  if (s < MONTH) return `${Math.floor(s / DAY)}d`;
  if (s < YEAR) return `${Math.floor(s / MONTH)}mo`;
  return `${Math.floor(s / YEAR)}y`;
}
