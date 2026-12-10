import { useState } from "react";
import type { MouseEvent } from "react";
import type { DeckSummary } from "shared_types/app";
import { eventOpenDeck, eventOpenDeckOptions } from "shared_types/app";
import { cn } from "~/lib/utils";
import { Card, CardContent } from "~/components/ui/card";
import { Skeleton } from "~/components/ui/skeleton";
import { Badge } from "~/components/ui/badge";
import { Button } from "~/components/ui/button";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "~/components/ui/collapsible";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "~/components/ui/dropdown-menu";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "~/components/ui/dialog";
import { Input } from "~/components/ui/input";
import { Textarea } from "~/components/ui/textarea";
import { Label } from "~/components/ui/label";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "~/components/ui/select";
import { ChevronRight, EllipsisVertical } from "lucide-react";

// The fixed grid for header + every row. The title column flexes; the three
// count columns and the action column are fixed so a parent's badges stay in
// column with its children's regardless of nesting depth (indentation lives in
// the title cell only).
const ROW_GRID = "[grid-template-columns:minmax(0,1fr)_4rem_4rem_4rem_2.5rem]";

// Flatten the tree into { id, path } with `::`-joined ancestor paths (matching the
// other deck pickers).
function flatDecks(decks: DeckSummary[]): { id: bigint; path: string }[] {
  const out: { id: bigint; path: string }[] = [];
  function walk(ds: DeckSummary[], path: string[]) {
    for (const d of ds) {
      const next = [...path, d.title];
      out.push({ id: d.id, path: next.join("::") });
      walk(d.children, next);
    }
  }
  walk(decks, []);
  return out;
}

// Collect the ids of a deck and all its descendants (to exclude them as move
// targets, preventing cycles client-side; the server also rejects them).
function selfAndDescendantIds(deck: DeckSummary): bigint[] {
  const ids = [deck.id];
  function walk(ds: DeckSummary[]) {
    for (const d of ds) {
      ids.push(d.id);
      walk(d.children);
    }
  }
  walk(deck.children);
  return ids;
}

type DeckTreeProps = {
  decks: DeckSummary[];
  error?: string | null;
  loading: boolean;
  canManageDecks: boolean;
  onOpenDeck: (deckId: bigint) => void;
  onOpenOptions: (deckId: bigint) => void;
  onDeleteDeck: (deckId: bigint, cascade: boolean) => void;
  onUpdateDeck: (deckId: bigint, title: string, description: string | null) => void;
  onMoveDeck: (deckId: bigint, parentId: bigint | null) => void;
  onManageDeck: (deckId: bigint) => void;
};

export function DeckTree({
  decks,
  error,
  loading,
  canManageDecks,
  onOpenDeck,
  onOpenOptions,
  onDeleteDeck,
  onUpdateDeck,
  onMoveDeck,
  onManageDeck,
}: DeckTreeProps) {
  const [deleteTarget, setDeleteTarget] = useState<DeckSummary | null>(null);
  const [cascade, setCascade] = useState(false);
  const [editTarget, setEditTarget] = useState<DeckSummary | null>(null);
  const [editTitle, setEditTitle] = useState("");
  const [editDescription, setEditDescription] = useState("");
  const [moveTarget, setMoveTarget] = useState<DeckSummary | null>(null);
  const [moveParentId, setMoveParentId] = useState("");

  function openDelete(deck: DeckSummary) {
    setDeleteTarget(deck);
    setCascade(false);
  }

  function confirmDelete() {
    if (!deleteTarget) return;
    onDeleteDeck(deleteTarget.id, cascade);
    setDeleteTarget(null);
  }

  function openEdit(deck: DeckSummary) {
    setEditTarget(deck);
    setEditTitle(deck.title);
    setEditDescription("");
  }

  function confirmEdit() {
    const title = editTitle.trim();
    if (!editTarget || title === "") return;
    onUpdateDeck(editTarget.id, title, editDescription.trim() === "" ? "" : editDescription.trim());
    setEditTarget(null);
  }

  function openMove(deck: DeckSummary) {
    setMoveTarget(deck);
    setMoveParentId("");
  }

  function confirmMove() {
    if (!moveTarget) return;
    onMoveDeck(moveTarget.id, moveParentId === "" ? null : BigInt(moveParentId));
    setMoveTarget(null);
  }

  if (error) {
    return (
      <Card>
        <CardContent className="text-destructive">{error}</CardContent>
      </Card>
    );
  }

  if (loading) {
    return (
      <Card className="min-w-[36rem] max-w-3xl !gap-0 !py-0">
        <div
          role="row"
          className={cn(
            "grid items-center gap-2 border-b px-3 py-1.5 text-xs font-medium text-muted-foreground",
            ROW_GRID,
          )}
        >
          <span>Deck</span>
          <span className="text-center">New</span>
          <span className="text-center">Learn</span>
          <span className="text-center">Due</span>
          <span aria-hidden="true" />
        </div>
        <div className="flex flex-col">
          {Array.from({ length: 6 }).map((_, i) => (
            <div
              key={i}
              className={cn("grid items-center gap-2 border-b px-3 py-1.5 last:border-b-0", ROW_GRID)}
            >
              <Skeleton className="h-5 w-48" />
              <Skeleton className="mx-auto h-5 w-8" />
              <Skeleton className="mx-auto h-5 w-8" />
              <Skeleton className="mx-auto h-5 w-8" />
              <Skeleton className="size-7 justify-self-end" />
            </div>
          ))}
        </div>
      </Card>
    );
  }

  if (decks.length === 0) {
    return (
      <Card>
        <CardContent className="text-muted-foreground">
          No decks yet. Create one to get started.
        </CardContent>
      </Card>
    );
  }

  return (
    <>
      <Card className="min-w-[36rem] max-w-3xl !gap-0 !py-0">
        <div
          role="row"
          className={cn(
            "grid items-center gap-2 border-b px-3 py-1.5 text-xs font-medium text-muted-foreground",
            ROW_GRID,
          )}
        >
          <span>Deck</span>
          <span className="text-center">New</span>
          <span className="text-center">Learn</span>
          <span className="text-center">Due</span>
          <span aria-hidden="true" />
        </div>

        <div role="tree" className="flex flex-col">
          {decks.map((deck) => (
            <DeckRow
              key={String(deck.id)}
              deck={deck}
              depth={0}
              canManageDecks={canManageDecks}
              onOpenDeck={onOpenDeck}
              onOpenOptions={onOpenOptions}
              onDeleteDeck={openDelete}
              onEditDeck={openEdit}
              onMoveDeck={openMove}
              onManageDeck={onManageDeck}
            />
          ))}
        </div>
      </Card>

      <Dialog open={deleteTarget !== null} onOpenChange={(v) => { if (!v) setDeleteTarget(null); }}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete deck</DialogTitle>
            <DialogDescription>
              {deleteTarget?.title ? (
                <>
                  Delete <span className="font-medium">{deleteTarget.title}</span>
                  {deleteTarget.children.length > 0 ? " and decide what happens to its subdecks." : "?"}
                </>
              ) : null}
            </DialogDescription>
          </DialogHeader>

          {deleteTarget && deleteTarget.children.length > 0 ? (
            <div className="flex flex-col gap-2">
              <label className="flex items-center gap-2 text-sm">
                <input
                  type="radio"
                  name="cascade"
                  checked={!cascade}
                  onChange={() => setCascade(false)}
                />
                Delete deck only (subdecks move to the top level)
              </label>
              <label className="flex items-center gap-2 text-sm">
                <input
                  type="radio"
                  name="cascade"
                  checked={cascade}
                  onChange={() => setCascade(true)}
                />
                Delete deck and subdecks
              </label>
            </div>
          ) : null}

          <DialogFooter>
            <Button variant="outline" onClick={() => setDeleteTarget(null)}>Cancel</Button>
            <Button variant="destructive" onClick={confirmDelete}>Delete</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={editTarget !== null} onOpenChange={(v) => { if (!v) setEditTarget(null); }}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Edit deck</DialogTitle>
            <DialogDescription>Rename the deck or update its description.</DialogDescription>
          </DialogHeader>

          <div className="flex flex-col gap-4">
            <div className="flex flex-col gap-1.5">
              <Label className="text-xs text-muted-foreground">Title</Label>
              <Input value={editTitle} onChange={(e) => setEditTitle(e.target.value)} placeholder="Deck title" />
            </div>
            <div className="flex flex-col gap-1.5">
              <Label className="text-xs text-muted-foreground">Description</Label>
              <Textarea
                value={editDescription}
                onChange={(e) => setEditDescription(e.target.value)}
                placeholder="Leave empty to clear"
              />
            </div>
          </div>

          <DialogFooter>
            <Button variant="outline" onClick={() => setEditTarget(null)}>Cancel</Button>
            <Button onClick={confirmEdit} disabled={editTitle.trim() === ""}>Save</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={moveTarget !== null} onOpenChange={(v) => { if (!v) setMoveTarget(null); }}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Move deck</DialogTitle>
            <DialogDescription>
              {moveTarget ? (
                <>Choose a new parent for <span className="font-medium">{moveTarget.title}</span>.</>
              ) : null}
            </DialogDescription>
          </DialogHeader>

          <div className="flex flex-col gap-1.5">
            <Label className="text-xs text-muted-foreground">Parent</Label>
            <Select
              items={[
                { value: "", label: "Top / root" },
                ...flatDecks(decks)
                  .filter((d) => moveTarget && !selfAndDescendantIds(moveTarget).includes(d.id))
                  .map((d) => ({ value: String(d.id), label: d.path })),
              ]}
              value={moveParentId}
              onValueChange={(v) => { if (v !== null) setMoveParentId(v) }}
            >
              <SelectTrigger className="w-full">
                <SelectValue placeholder="Top / root" />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  <SelectItem value="">Top / root</SelectItem>
                  {flatDecks(decks)
                    .filter((d) => moveTarget && !selfAndDescendantIds(moveTarget).includes(d.id))
                    .map((d) => (
                      <SelectItem key={String(d.id)} value={String(d.id)}>{d.path}</SelectItem>
                    ))}
                </SelectGroup>
              </SelectContent>
            </Select>
          </div>

          <DialogFooter>
            <Button variant="outline" onClick={() => setMoveTarget(null)}>Cancel</Button>
            <Button onClick={confirmMove}>Move</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

type DeckRowProps = {
  deck: DeckSummary;
  depth: number;
  canManageDecks: boolean;
  onOpenDeck: (deckId: bigint) => void;
  onOpenOptions: (deckId: bigint) => void;
  onDeleteDeck: (deck: DeckSummary) => void;
  onEditDeck: (deck: DeckSummary) => void;
  onMoveDeck: (deck: DeckSummary) => void;
  onManageDeck: (deckId: bigint) => void;
};

function DeckRow({ deck, depth, canManageDecks, onOpenDeck, onOpenOptions, onDeleteDeck, onEditDeck, onMoveDeck, onManageDeck }: DeckRowProps) {
  const [open, setOpen] = useState(false);
  const hasChildren = deck.children.length > 0;

  // Indent the title cell by one step per level (the count columns stay aligned
  // by the fixed grid, so hierarchy reads as a consistent left edge).
  const titleStyle = { paddingInlineStart: `${depth * 1.25 + 0.75}rem` };

  const title = (
    <div className="flex items-center gap-1.5" style={titleStyle}>
      {hasChildren ? (
        <CollapsibleTrigger
          className="flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-border hover:text-foreground"
          onClick={(e: MouseEvent) => e.stopPropagation()}
        >
          <ChevronRight
            className={cn("size-4 transition-transform", open && "rotate-90")}
          />
        </CollapsibleTrigger>
      ) : (
        <span aria-hidden="true" className="size-6 shrink-0" />
      )}

      {deck.studyable ? (
        <button
          type="button"
          onClick={() => onOpenDeck(deck.id)}
          className="truncate text-left text-sm font-medium text-foreground hover:underline"
        >
          {deck.title}
        </button>
      ) : (
        <span
          className="truncate text-sm text-muted-foreground"
          title="Shared for context only"
        >
          {deck.title}
        </span>
      )}
    </div>
  );

  const row = (
    <div
      role="treeitem"
      className={cn(
        "grid min-h-9 items-center gap-2 border-b px-3 py-1.5 last:border-b-0",
        ROW_GRID,
        !deck.studyable && "opacity-60",
      )}
    >
      {title}
      <CountBadge value={deck.new_count} kind="new" />
      <CountBadge value={deck.learning_count} kind="learn" />
      <CountBadge value={deck.review_count} kind="due" />
      <div className="flex justify-end">
        {canManageDecks ? (
          <DropdownMenu>
            <DropdownMenuTrigger
              render={
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Actions for ${deck.title}`}
                  onClick={(e) => e.stopPropagation()}
                />
              }
            >
              <EllipsisVertical />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start" className="w-44">
              <DropdownMenuGroup>
                <DropdownMenuLabel>{deck.title}</DropdownMenuLabel>
              </DropdownMenuGroup>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                onClick={(e) => { e.stopPropagation(); onOpenOptions(deck.id); }}
                disabled={!deck.studyable}
              >
                Options
              </DropdownMenuItem>
              <DropdownMenuItem
                onClick={(e) => { e.stopPropagation(); onEditDeck(deck); }}
              >
                Edit
              </DropdownMenuItem>
              <DropdownMenuItem
                onClick={(e) => { e.stopPropagation(); onMoveDeck(deck); }}
              >
                Move
              </DropdownMenuItem>
              <DropdownMenuItem
                onClick={(e) => { e.stopPropagation(); onManageDeck(deck.id); }}
              >
                Manage
              </DropdownMenuItem>
              <DropdownMenuItem
                variant="destructive"
                onClick={(e) => { e.stopPropagation(); onDeleteDeck(deck); }}
              >
                Delete
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        ) : null}
      </div>
    </div>
  );

  if (!hasChildren) {
    return row;
  }

  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      {row}
      <CollapsibleContent>
        <div role="group">
          {deck.children.map((child) => (
            <DeckRow
              key={String(child.id)}
              deck={child}
              depth={depth + 1}
              canManageDecks={canManageDecks}
              onOpenDeck={onOpenDeck}
              onOpenOptions={onOpenOptions}
              onDeleteDeck={onDeleteDeck}
              onEditDeck={onEditDeck}
              onMoveDeck={onMoveDeck}
              onManageDeck={onManageDeck}
            />
          ))}
        </div>
      </CollapsibleContent>
    </Collapsible>
  );
}

function CountBadge({ value, kind }: { value: bigint; kind: "new" | "learn" | "due" }) {
  const n = Number(value);
  if (n === 0) {
    return (
      <Badge variant="outline" className="justify-self-center text-muted-foreground">
        {n}
      </Badge>
    );
  }
  const variant = kind === "learn" ? "destructive" : "secondary";
  return (
    <Badge
      variant={variant}
      className={cn(
        "justify-self-center",
        kind === "new" && "bg-blue-500/15 text-blue-600 dark:text-blue-400",
        kind === "due" && "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
      )}
    >
      {n}
    </Badge>
  );
}
