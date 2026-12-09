"use client"

import { useEffect, useRef, useState } from "react"
import type { Event, ImportDeckView } from "shared_types/app"
import { eventImportDeck } from "shared_types/app"
import { Button } from "~/components/ui/button"
import { Badge } from "~/components/ui/badge"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "~/components/ui/dialog"
import { Loader2, Upload } from "lucide-react"

type ImportDeckProps = {
  importResult: ImportDeckView | null
  importError: string | null
  update: (e: Event) => void
}

export function ImportDeck({ importResult, importError, update }: ImportDeckProps) {
  const [open, setOpen] = useState(false)
  const [file, setFile] = useState<File | null>(null)
  const [pending, setPending] = useState(false)
  const [result, setResult] = useState<ImportDeckView | null>(null)
  const [error, setError] = useState<string | null>(null)

  // Snapshot the core's last result at dispatch time so a *new* import is
  // distinguishable from the previous one (the core keeps `import_result` until
  // the next request completes).
  const baselineResult = useRef<ImportDeckView | null>(null)
  const prevError = useRef<string | null>(importError)

  // Reset the flow every time the dialog opens.
  useEffect(() => {
    if (!open) return
    setFile(null)
    setPending(false)
    setResult(null)
    setError(null)
  }, [open])

  // Settle the local pending state once the core finishes. The core clears
  // `import_error` at the start of a request, so an error is only treated as
  // terminal when it transitions from null (this also handles retrying the same
  // failing file, whose message would otherwise be identical).
  useEffect(() => {
    const previous = prevError.current
    prevError.current = importError
    if (!pending) return

    if (importResult !== null && importResult !== baselineResult.current) {
      setResult(importResult)
      setPending(false)
      return
    }
    if (importError !== null && previous === null) {
      setError(importError)
      setPending(false)
    }
  }, [importResult, importError, pending])

  async function onChoose(f: File | null) {
    if (f === null) return
    setFile(f)
    setResult(null)
    setError(null)
    baselineResult.current = importResult
    prevError.current = importError
    setPending(true)
    try {
      const bytes = new Uint8Array(await f.arrayBuffer())
      // The generated event types the payload as `Seq<uint8>` (`number[]`), but
      // the bincode serializer only needs `.length` + `.forEach`, which
      // `Uint8Array` provides. Passing it directly avoids copying a large
      // package into a JS number array.
      update(eventImportDeck(f.name, bytes as unknown as number[]))
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
      setPending(false)
    }
  }

  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)}>
        <Upload />
        Import deck
      </Button>

      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Import deck</DialogTitle>
            <DialogDescription>
              Import an Anki <code className="rounded bg-muted px-1 py-0.5 text-xs">.apkg</code>{" "}
              package. New decks are created at the top level and owned by you.
            </DialogDescription>
          </DialogHeader>

          {result ? (
            <ImportReport result={result} />
          ) : pending ? (
            <div className="flex flex-col items-center gap-3 py-10 text-center">
              <Loader2 className="size-6 animate-spin text-muted-foreground" />
              <div className="text-sm">
                Importing <span className="font-medium">{file?.name}</span>…
              </div>
              <p className="max-w-sm text-xs text-muted-foreground">
                Large packages can take a while. This dialog updates when the import
                finishes.
              </p>
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              <input
                type="file"
                accept=".apkg,application/zip"
                aria-label="Choose an Anki .apkg package"
                onChange={(e) => void onChoose(e.target.files?.[0] ?? null)}
                className="block w-full cursor-pointer rounded-lg border border-input bg-transparent text-sm text-muted-foreground file:mr-3 file:cursor-pointer file:rounded-md file:border-0 file:bg-muted file:px-3 file:py-1.5 file:text-sm file:text-foreground hover:file:bg-muted/80"
              />
              <p className="text-xs text-muted-foreground">
                Maximum upload size is 512 MiB. Imported cards start as new.
              </p>
              {error ? (
                <p className="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
                  {error}
                </p>
              ) : null}
            </div>
          )}

          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>
              {result || pending ? "Close" : "Cancel"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  )
}

function ImportReport({ result }: { result: ImportDeckView }) {
  const { summary, report } = result

  return (
    <div className="flex max-h-[65vh] flex-col gap-5 overflow-y-auto pr-1">
      <section className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        <Stat label="Cards" value={summary.cards} />
        <Stat label="Notes" value={summary.notes} />
        <Stat label="Decks" value={summary.decks} />
        <Stat label="Note types" value={summary.note_types} />
        <Stat label="Media files" value={summary.media} />
        <Stat label="Tags" value={summary.tags} />
      </section>

      <section className="flex flex-col gap-1.5">
        <h3 className="text-sm font-medium">Package report</h3>
        <dl className="grid grid-cols-1 gap-x-6 gap-y-1 text-sm sm:grid-cols-2">
          <Row label="Container" value={report.container} />
          <Row label="Notes" value={fmt(report.notes)} />
          <Row label="Cards" value={fmt(report.cards)} />
          <Row label="Review log" value={fmt(report.revlog)} />
          <Row label="Decks" value={fmt(report.decks)} />
          <Row
            label="Media files"
            value={`${fmt(report.media_files)} (${formatBytes(report.media_bytes)})`}
          />
          <Row
            label="Images / sounds / LaTeX"
            value={`${fmt(report.media_refs.images)} / ${fmt(report.media_refs.sounds)} / ${fmt(report.media_refs.latex)}`}
          />
          <Row label="Notes with images" value={fmt(report.media_refs.notes_with_images)} />
        </dl>
      </section>

      <section className="flex flex-col gap-1.5">
        <h3 className="text-sm font-medium">Note types</h3>
        <ul className="flex flex-col gap-2">
          {report.note_types.map((nt, i) => (
            <li key={`${nt.name}-${i}`} className="flex flex-wrap items-center gap-2 text-sm">
              <span className="font-medium">{nt.name}</span>
              <Badge variant="outline" className="capitalize">
                {nt.kind}
              </Badge>
              <span className="text-muted-foreground">
                {fmt(nt.field_count)} fields · {fmt(nt.template_count)} templates
              </span>
            </li>
          ))}
        </ul>
      </section>

      <section className="flex flex-col gap-2">
        <h3 className="text-sm font-medium">Template tokens</h3>
        <TokenGroup label="Fields" items={report.tokens.fields} />
        <TokenGroup label="Special fields" items={report.tokens.special_fields} />
        <TokenGroup label="Filters" items={report.tokens.filters} />
        <p className="text-xs text-muted-foreground">
          {fmt(report.tokens.conditionals)} conditionals · {fmt(report.tokens.replacements)}{" "}
          replacements
        </p>
      </section>
    </div>
  )
}

function Stat({ label, value }: { label: string; value: bigint }) {
  return (
    <div className="rounded-lg border bg-muted/30 px-3 py-2">
      <div className="text-lg font-semibold tabular-nums">{fmt(value)}</div>
      <div className="text-xs text-muted-foreground">{label}</div>
    </div>
  )
}

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-baseline justify-between gap-3">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="text-right font-medium tabular-nums">{value}</dd>
    </div>
  )
}

function TokenGroup({ label, items }: { label: string; items: string[] }) {
  if (items.length === 0) return null
  return (
    <div className="flex flex-col gap-1">
      <span className="text-xs font-medium text-muted-foreground">{label}</span>
      <div className="flex flex-wrap gap-1">
        {items.map((item, i) => (
          <Badge key={`${item}-${i}`} variant="secondary" className="font-normal">
            {item}
          </Badge>
        ))}
      </div>
    </div>
  )
}

function fmt(value: bigint): string {
  return Number(value).toLocaleString()
}

function formatBytes(value: bigint): string {
  const bytes = Number(value)
  if (bytes < 1024) return `${bytes} B`
  const units = ["KB", "MB", "GB", "TB"]
  let n = bytes / 1024
  let i = 0
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024
    i += 1
  }
  return `${n.toFixed(1)} ${units[i]}`
}
