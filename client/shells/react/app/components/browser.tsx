import { useEffect, useMemo, useRef, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import type { BrowserTableFeatures } from "~/lib/data-table-features";
import { BrowserDataTable } from "./data-table";
import type {
  CardBrowserFilter,
  CardBrowserView,
  DeckSummary,
  NoteBrowserFilter,
  NoteView,
  NoteTypeView,
  TagNodeView,
  TagView,
} from "shared_types/app";
import {
  CardBrowserFilter as CardBrowserFilterCtor,
  NoteBrowserFilter as NoteBrowserFilterCtor,
} from "shared_types/app";
import type { Event } from "shared_types/app";
import {
  eventCardsRequested,
  eventNotesRequested,
  eventNoteTypesRequested,
  eventTagsRequested,
  eventTagTreeRequested,
  eventTagsStatsRequested,
  eventClearUnusedTags,
  eventFindReplaceTags,
  eventRenameTag,
  eventBrowserSelectCard,
  eventNoteBrowserSelectNote,
  eventBrowserSuspendCard,
  eventBrowserUnsuspendCard,
  eventBrowserBuryCard,
  eventBrowserUnburyCard,
  eventBrowserRescheduleCard,
  eventBrowserFlagCard,
  eventBrowserMoveCard,
  eventBrowserSuspendNote,
  eventBrowserUnsuspendNote,
  eventBrowserBuryNote,
  eventBrowserUnburyNote,
  eventBrowserResetCard,
  eventBrowserRepositionCard,
  eventBrowserGradeCard,
  eventNoteSave,
  eventNoteAddTags,
  eventNoteRemoveTags,
  eventNoteDelete,
} from "shared_types/app";
import { cn } from "~/lib/utils";
import { Input } from "~/components/ui/input";
import { Textarea } from "~/components/ui/textarea";
import { Button } from "~/components/ui/button";
import { Badge } from "~/components/ui/badge";
import { Toggle } from "~/components/ui/toggle";
import { Label } from "~/components/ui/label";

import {
  Pagination,
  PaginationContent,
  PaginationItem,
  PaginationLink,
  PaginationNext,
  PaginationPrevious,
} from "~/components/ui/pagination";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "~/components/ui/select";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "~/components/ui/dialog";
import { ButtonGroup } from "~/components/ui/button-group";
import { ChipInput } from "~/components/ui/chip-input";
import { Spinner } from "~/components/ui/spinner";
import { Separator } from "~/components/ui/separator";
import { ChevronRight, Flag, Search, Pencil } from "lucide-react";
import { formatInterval } from "./study";

const CARD_SORT_OPTIONS = [
  ["created_at", "Created"],
  ["due_at", "Due"],
  ["deck", "Deck"],
  ["question", "Question"],
  ["position", "Position"],
] as const;
const NOTE_SORT_OPTIONS = [
  ["created_at", "Created"],
  ["note_type", "Note type"],
  ["deck", "Deck"],
  ["question", "Question"],
] as const;
const STATE_OPTIONS = [
  ["new", "New"],
  ["learning", "Learning"],
  ["review", "Review"],
  ["relearning", "Relearning"],
] as const;
const FLAG_OPTIONS = [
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

interface FilterState {
  deck: string;
  noteType: string;
  state: string;
  flag: string;
  sort: string;
  query: string;
}

type BrowserScreenProps = {
  route: "Cards" | "Notes";
  decks: DeckSummary[];
  cards: CardBrowserView[];
  cardPage: bigint;
  cardPerPage: bigint;
  cardTotal: bigint;
  cardSelected: CardBrowserView | null;
  cardError: string | null;
  notes: NoteView[];
  notePage: bigint;
  notePerPage: bigint;
  noteTotal: bigint;
  noteSelected: NoteView | null;
  noteError: string | null;
  noteTypes: NoteTypeView[];
  canManageNotes: boolean;
  canManageTags: boolean;
  tags: TagView[];
  tagTree: TagNodeView[];
  update: (event: Event) => void;
};

export function BrowserScreen(props: BrowserScreenProps) {
  const { route, update, tags, tagTree, canManageTags } = props;

  // Hoisted filter state — shared by the sidebar and pagination (mirrors the
  // Leptos `BrowserState`). A change always refetches page 1.
  const [filter, setFilter] = useState<FilterState>({
    deck: "",
    noteType: "",
    state: "",
    flag: "",
    sort: "created_at",
    query: "",
  });
  const [statusFilter, setStatusFilter] = useState<{ suspended: boolean; buried: boolean }>({
    suspended: false,
    buried: false,
  });
  const [selectedTags, setSelectedTags] = useState<string[]>([]);
  const [initialized, setInitialized] = useState(false);
  const [loading, setLoading] = useState(true);
  const pending = useRef(false);
  const loadingTimer = useRef<number | null>(null);
  const [renameOpen, setRenameOpen] = useState(false);
  const [renameId, setRenameId] = useState<bigint | null>(null);
  const [renameName, setRenameName] = useState("");

  function buildCardFilter(
    page: number,
    f: FilterState = filter,
    status = statusFilter,
    tags: string[] = selectedTags,
  ): CardBrowserFilter {
    return new CardBrowserFilterCtor(
      f.deck === "" || f.deck === "0" ? [] : [BigInt(f.deck)],
      f.noteType === "" || f.noteType === "0" ? [] : [BigInt(f.noteType)],
      f.query.trim() === "" ? null : f.query.trim(),
      f.state === "" ? [] : [f.state],
      [
        ...(status.suspended ? ["suspended"] : []),
        ...(status.buried ? ["buried"] : []),
      ],
      tags,
      f.flag === "" ? [] : [BigInt(f.flag)],
      f.sort,
      BigInt(page),
      BigInt(50),
    );
  }
  function buildNoteFilter(
    page: number,
    f: FilterState = filter,
    tags: string[] = selectedTags,
  ): NoteBrowserFilter {
    return new NoteBrowserFilterCtor(
      f.deck === "" || f.deck === "0" ? [] : [BigInt(f.deck)],
      f.noteType === "" || f.noteType === "0" ? [] : [BigInt(f.noteType)],
      f.query.trim() === "" ? null : f.query.trim(),
      tags,
      f.sort,
      BigInt(page),
      BigInt(50),
    );
  }
  function apply(page: number, f: FilterState = filter, status = statusFilter, tags = selectedTags) {
    // Show a spinner over the table until the matching response lands. The
    // fallback timer prevents a hung spinner if a response happens to look
    // identical to the current one.
    pending.current = true;
    setLoading(true);
    if (loadingTimer.current !== null) window.clearTimeout(loadingTimer.current);
    loadingTimer.current = window.setTimeout(() => {
      pending.current = false;
      setLoading(false);
    }, 5000);
    if (route === "Cards") update(eventCardsRequested(buildCardFilter(page, f, status, tags)));
    else update(eventNotesRequested(buildNoteFilter(page, f, tags)));
  }

  // Clear the loading state when the list response changes (page/total/edges),
  // or on an error. This effect must run before the mount effect below so the
  // initial `apply` isn't immediately cleared.
  const listSig =
    route === "Cards"
      ? `${props.cardPage}:${props.cardTotal}:${props.cards.length}:${props.cards[0]?.card_id ?? ""}:${props.cards[props.cards.length - 1]?.card_id ?? ""}`
      : `${props.notePage}:${props.noteTotal}:${props.notes.length}:${props.notes[0]?.id ?? ""}:${props.notes[props.notes.length - 1]?.id ?? ""}`;
  useEffect(() => {
    if (!pending.current) return;
    pending.current = false;
    setLoading(false);
    if (loadingTimer.current !== null) {
      window.clearTimeout(loadingTimer.current);
      loadingTimer.current = null;
    }
  }, [listSig, props.cardError, props.noteError, route]);

  useEffect(() => () => {
    if (loadingTimer.current !== null) window.clearTimeout(loadingTimer.current);
  }, []);

  // Fetch the current view's data. Re-fires whenever the route changes (Cards ↔
  // Notes) so the newly-selected list is populated; note-types are fetched once.
  useEffect(() => {
    if (!initialized) {
      setInitialized(true);
      update(eventNoteTypesRequested());
      update(eventTagsRequested());
      update(eventTagTreeRequested());
      update(eventTagsStatsRequested());
    }
    apply(1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [route]);

  function set<K extends keyof FilterState>(key: K, value: FilterState[K]) {
    setFilter((f) => ({ ...f, [key]: value }));
  }
  function toggle<K extends keyof FilterState>(key: K, value: string, resetValue: string) {
    const next = { ...filter, [key]: filter[key] === value ? resetValue : value };
    setFilter(next);
    apply(1, next, statusFilter);
  }
  function toggleSort(value: string) {
    const next = { ...filter, sort: filter.sort === value ? "created_at" : value };
    setFilter(next);
    apply(1, next, statusFilter);
  }
  function toggleStatus(key: "suspended" | "buried") {
    const next = { ...statusFilter, [key]: !statusFilter[key] };
    setStatusFilter(next);
    apply(1, filter, next);
  }
  function toggleTag(name: string) {
    const next = selectedTags.includes(name)
      ? selectedTags.filter((t) => t !== name)
      : [...selectedTags, name];
    setSelectedTags(next);
    apply(1, filter, statusFilter, next);
  }

  // The authoritative tag namespace (flat names). After rename / find-and-replace
  // the core refreshes `tags`, and any locally-selected name that no longer exists
  // must be dropped — otherwise the stale name keeps filtering the table while the
  // tree shows nothing selected.
  const tagNames = useMemo(() => tags.map((t) => t.name), [tags]);
  const tagNamesKey = tagNames.join("\u0000");
  useEffect(() => {
    const valid = selectedTags.filter((name) => tagNames.includes(name));
    if (valid.length !== selectedTags.length) {
      setSelectedTags(valid);
      apply(1, filter, statusFilter, valid);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tagNamesKey]);

  // The tree is name-only; resolve a full `::` name to its canonical tag id for
  // rename. Implicit interior nodes (e.g. `biology` when only `biology::cells`
  // exists) have no row and can't be renamed directly.
  function openRename(fullName: string) {
    const tag = tags.find((t) => t.name === fullName);
    if (!tag) return;
    setRenameId(BigInt(tag.id));
    setRenameName(fullName);
    setRenameOpen(true);
  }
  function confirmRename() {
    const next = renameName.trim();
    if (renameId !== null && next !== "") {
      update(eventRenameTag(renameId, next));
    }
    setRenameOpen(false);
  }

  const page = route === "Cards" ? Number(props.cardPage) : Number(props.notePage);
  const perPage = route === "Cards" ? Math.max(1, Number(props.cardPerPage)) : Math.max(1, Number(props.notePerPage));
  const total = route === "Cards" ? Number(props.cardTotal) : Number(props.noteTotal);
  const pageCount = Math.max(1, Math.ceil(total / perPage));
  const listLabel = route === "Cards" ? "cards" : "notes";
  const error = route === "Cards" ? props.cardError : props.noteError;

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      <aside className="w-56 shrink-0 overflow-y-auto border-r p-3">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            apply(1);
          }}
          className="w-full"
        >
          <ButtonGroup className="w-full">
            <Input
              value={filter.query}
              onChange={(e) => set("query", e.target.value)}
              placeholder="Search…"
            />
            <Button type="submit" variant="outline" size="icon" aria-label="Search">
              <Search />
            </Button>
          </ButtonGroup>
        </form>

        <ul className="mt-3 flex flex-col">
          <FilterNode label="Sort">
            {() => (route === "Cards" ? CARD_SORT_OPTIONS : NOTE_SORT_OPTIONS).map(([v, label]) => (
              <FilterNode
                key={v}
                label={label}
                active={filter.sort === v}
                onSelect={() => toggleSort(v)}
              />
            ))}
          </FilterNode>

          <FilterNode label="Tag">
            {() => (
              <TagFilterTree
                nodes={tagTree}
                selected={selectedTags}
                canManageTags={canManageTags}
                tagNames={tagNames}
                onSelect={(name) => toggleTag(name)}
                onRename={(name) => openRename(name)}
              />
            )}
          </FilterNode>

          {route === "Cards" ? (
            <>
              <FilterNode label="Flag">
                {() => FLAG_OPTIONS.slice(1).map((opt) => (
                  <FilterNode
                    key={opt.value}
                    active={filter.flag === opt.value}
                    onSelect={() => toggle("flag", opt.value, "")}
                    label={
                      <span className="flex items-center">
                        <Flag className={cn("mr-2 size-4", opt.color, "fill-current")} />
                        {opt.label}
                      </span>
                    }
                  />
                ))}
              </FilterNode>

              <FilterNode label="State">
                {() => STATE_OPTIONS.map(([v, label]) => (
                  <FilterNode
                    key={v}
                    label={label}
                    active={filter.state === v}
                    onSelect={() => toggle("state", v, "")}
                  />
                ))}
              </FilterNode>

              <FilterNode label="Status">
                {() => [
                  <FilterNode
                    key="suspended"
                    label="Suspended"
                    active={statusFilter.suspended}
                    onSelect={() => toggleStatus("suspended")}
                  />,
                  <FilterNode
                    key="buried"
                    label="Buried"
                    active={statusFilter.buried}
                    onSelect={() => toggleStatus("buried")}
                  />,
                ]}
              </FilterNode>
            </>
          ) : null}

          <FilterNode label="Deck">
            {() => (
              <DeckFilterTree
                decks={props.decks}
                selected={filter.deck}
                onSelect={(id) => toggle("deck", id, "")}
              />
            )}
          </FilterNode>

          <FilterNode label="Note type">
            {() => props.noteTypes.map((nt) => {
              const id = String(nt.id);
              return (
                <FilterNode
                  key={id}
                  label={nt.name}
                  active={filter.noteType === id}
                  onSelect={() => toggle("noteType", id, "")}
                />
              );
            })}
          </FilterNode>
        </ul>

        {error ? <p className="mt-2 text-xs text-destructive">Could not load {listLabel}: {error}</p> : null}
      </aside>

      <div className="flex min-h-0 min-w-0 flex-1">
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          <div
            className="relative min-h-0 min-w-0 flex-1 overflow-auto"
            data-browser-loading={loading ? "true" : "false"}
          >
            {route === "Cards" ? <CardsTable {...props} /> : <NotesTable {...props} />}
            {loading ? (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center bg-background/60">
                <Spinner className="size-5" />
              </div>
            ) : null}
          </div>
          <div className="flex shrink-0 items-center justify-between border-t bg-background px-4 py-2">
            <span className="text-sm text-muted-foreground">{total} {listLabel}</span>
            <Pagination className="w-auto">
              <PaginationContent>
                <PaginationItem>
                  <PaginationPrevious onClick={() => apply(Math.max(1, page - 1))} />
                </PaginationItem>
                <PaginationItem>
                  <PaginationLink isActive>{page}</PaginationLink>
                </PaginationItem>
                <PaginationItem>
                  <PaginationNext onClick={() => apply(Math.min(pageCount, page + 1))} />
                </PaginationItem>
              </PaginationContent>
            </Pagination>
          </div>
        </div>
        <NoteDetailsPanel
          route={route}
          cardSelected={props.cardSelected}
          noteSelected={props.noteSelected}
          noteTypes={props.noteTypes}
          canManageNotes={props.canManageNotes}
          canManageTags={props.canManageTags}
          update={update}
        />
      </div>

      <Dialog open={renameOpen} onOpenChange={setRenameOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Rename tag</DialogTitle>
            <DialogDescription>
              Renames the tag and its whole <code>::</code>-subtree, merging onto an existing name.
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1">
            <Label className="text-xs text-muted-foreground">Name</Label>
            <Input value={renameName} onChange={(e) => setRenameName(e.target.value)} placeholder="e.g. biology" />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setRenameOpen(false)}>Cancel</Button>
            <Button onClick={confirmRename} disabled={renameName.trim() === ""}>Rename</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

function FilterTreeRow({
  hasChildren,
  open,
  active,
  onToggle,
  onSelect,
  trailing,
  children,
}: {
  hasChildren: boolean;
  open?: boolean;
  active?: boolean;
  onToggle?: () => void;
  onSelect?: () => void;
  /** Control rendered beside the label button (never nested inside it). */
  trailing?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <div className="group flex items-center">
      {hasChildren ? (
        <button
          onClick={(e) => { e.stopPropagation(); onToggle?.(); }}
          className="flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <ChevronRight className={cn("size-3.5 transition-transform", open && "rotate-90")} />
        </button>
      ) : (
        <span className="size-5 shrink-0" />
      )}
      <button
        onClick={onSelect}
        className={cn(
          "group flex flex-1 items-center rounded-sm px-2 py-1.5 text-left text-sm hover:bg-muted",
          active && "bg-accent text-accent-foreground hover:bg-accent",
        )}
      >
        {children}
      </button>
      {trailing}
    </div>
  );
}

function FilterNode({
  label,
  active,
  onSelect,
  children,
}: {
  label: React.ReactNode;
  active?: boolean;
  onSelect?: () => void;
  children?: () => React.ReactNode;
}) {
  const [open, setOpen] = useState(true);
  const hasChildren = children !== undefined;
  return (
    <li>
      <FilterTreeRow
        hasChildren={hasChildren}
        open={open}
        active={active}
        onToggle={() => setOpen((v) => !v)}
        onSelect={onSelect ?? (hasChildren ? () => setOpen((v) => !v) : undefined)}
      >
        {label}
      </FilterTreeRow>
      {hasChildren && open ? (
        <ul className="ml-5 flex flex-col border-l border-border pl-1">{children!()}</ul>
      ) : null}
    </li>
  );
}

function DeckFilterTree({ decks, selected, onSelect }: { decks: DeckSummary[]; selected: string; onSelect: (id: string) => void }) {
  return (
    <>
      {decks.map((d) => (
        <DeckFilterNode key={String(d.id)} deck={d} selected={selected} onSelect={onSelect} />
      ))}
    </>
  );
}

function DeckFilterNode({ deck, selected, onSelect }: { deck: DeckSummary; selected: string; onSelect: (id: string) => void }) {
  const [open, setOpen] = useState(false);
  const hasChildren = deck.children.length > 0;
  const id = String(deck.id);
  const isSel = selected === id;

  return (
    <li>
      <FilterTreeRow
        hasChildren={hasChildren}
        open={open}
        active={isSel}
        onToggle={() => setOpen((v) => !v)}
        onSelect={() => onSelect(id)}
      >
        {deck.title}
      </FilterTreeRow>
      {hasChildren && open ? (
        <ul className="ml-5 flex flex-col border-l border-border pl-1">
          {deck.children.map((c) => (
            <DeckFilterNode key={String(c.id)} deck={c} selected={selected} onSelect={onSelect} />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

function TagFilterTree({
  nodes,
  selected,
  canManageTags,
  tagNames,
  onSelect,
  onRename,
}: {
  nodes: TagNodeView[];
  selected: string[];
  canManageTags: boolean;
  tagNames: string[];
  onSelect: (name: string) => void;
  onRename: (name: string) => void;
}) {
  return (
    <>
      {nodes.map((n) => (
        <TagFilterNode
          key={n.name}
          node={n}
          path={n.name}
          selected={selected}
          canManageTags={canManageTags}
          tagNames={tagNames}
          onSelect={onSelect}
          onRename={onRename}
        />
      ))}
    </>
  );
}

function TagFilterNode({
  node,
  path,
  selected,
  canManageTags,
  tagNames,
  onSelect,
  onRename,
}: {
  node: TagNodeView;
  path: string;
  selected: string[];
  canManageTags: boolean;
  tagNames: string[];
  onSelect: (name: string) => void;
  onRename: (name: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const hasChildren = node.children.length > 0;
  const isSel = selected.includes(path);
  // Rename needs a canonical tag id, which only exists for *real* tags (the
  // tree's implicit interior nodes — e.g. `biology` while only `biology::cells`
  // exists — have no row). Hide the rename affordance for those.
  const canRename = canManageTags && tagNames.includes(path);

  return (
    <li>
      <FilterTreeRow
        hasChildren={hasChildren}
        open={open}
        active={isSel}
        onToggle={() => setOpen((v) => !v)}
        onSelect={() => onSelect(path)}
        trailing={
          canRename ? (
            <button
              type="button"
              aria-label={`Rename tag ${path}`}
              onClick={(e) => { e.stopPropagation(); onRename(path); }}
              className="shrink-0 rounded-sm p-0.5 text-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover:opacity-100 focus-visible:opacity-100"
            >
              <Pencil className="size-3.5" />
            </button>
          ) : null
        }
      >
        <span className="flex flex-1 items-center gap-1">
          <span className="truncate">{node.name}</span>
        </span>
      </FilterTreeRow>
      {hasChildren && open ? (
        <ul className="ml-5 flex flex-col border-l border-border pl-1">
          {node.children.map((c) => (
            <TagFilterNode
              key={c.name}
              node={c}
              path={`${path}::${c.name}`}
              selected={selected}
              canManageTags={canManageTags}
              tagNames={tagNames}
              onSelect={onSelect}
              onRename={onRename}
            />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

// `front`/`back` arrive as server-rendered HTML (they include the `.card`
// wrapper). The table and inspector are plain-text views; strip tags there. The
// full rendered card lives on the study screen.
function plainText(html: string): string {
  return html.replace(/<[^>]*>/g, " ").replace(/\s+/g, " ").trim();
}

const cardColumns: ColumnDef<BrowserTableFeatures, CardBrowserView>[] = [
  {
    accessorKey: "front",
    header: "Card",
    cell: ({ getValue }) => {
      const text = plainText((getValue() as string) ?? "");
      return (
        <span className="block max-w-[22rem] truncate" title={text}>
          {text}
        </span>
      );
    },
  },
  { accessorKey: "deck_path", header: "Deck" },
  { accessorKey: "note_type_name", header: "Note type" },
  { accessorKey: "template_name", header: "Card type" },
  { accessorKey: "sort_field", header: "Sort field", cell: ({ getValue }) => (getValue() as string | null) ?? "" },
  {
    accessorKey: "tags",
    header: "Tags",
    cell: ({ getValue }) => (getValue() as string[]).join(", "),
  },
  { accessorKey: "state", header: "State" },
  { accessorKey: "due_at", header: "Due", cell: ({ getValue }) => (getValue() as string | null) ?? "" },
  { accessorKey: "position", header: "Position", cell: ({ getValue }) => (getValue() as bigint | null)?.toString() ?? "" },
  {
    id: "buried_suspended",
    header: "Status",
    cell: ({ row }) => {
      const status = row.original.suspended ? "Suspended" : row.original.buried ? "Buried" : "";
      return <span>{status}</span>;
    },
  },
  {
    id: "flag",
    header: "Flag",
    cell: ({ row }) => <FlagSwatch flag={row.original.flag} />,
  },
];

const noteColumns: ColumnDef<BrowserTableFeatures, NoteView>[] = [
  { accessorKey: "sort_field", header: "Sort field", cell: ({ getValue }) => (getValue() as string | null) ?? "" },
  { accessorKey: "note_type_name", header: "Note type" },
  { accessorKey: "tags", header: "Tags", cell: ({ getValue }) => (getValue() as string[]).join(", ") },
  { accessorKey: "card_count", header: "Cards", cell: ({ getValue }) => (getValue() as bigint).toString() },
  {
    id: "status",
    header: "Status",
    cell: ({ row }) => {
      const status = row.original.note_suspended ? "Suspended" : row.original.note_buried ? "Buried" : "";
      return <span>{status}</span>;
    },
  },
];

function CardsTable({ cards, cardSelected, update }: Pick<BrowserScreenProps, "cards" | "cardSelected" | "update">) {
  return (
    <BrowserDataTable
      columns={cardColumns}
      data={cards}
      getRowKey={(c) => String(c.card_id)}
      isSelected={(c) => cardSelected?.card_id === c.card_id}
      onRowClick={(c) => update(eventBrowserSelectCard(c.card_id))}
    />
  );
}

function NotesTable({ notes, noteSelected, update }: Pick<BrowserScreenProps, "notes" | "noteSelected" | "update">) {
  return (
    <BrowserDataTable
      columns={noteColumns}
      data={notes}
      getRowKey={(n) => String(n.id)}
      isSelected={(n) => noteSelected?.id === n.id}
      onRowClick={(n) => update(eventNoteBrowserSelectNote(n.id))}
    />
  );
}

function FlagSwatch({ flag }: { flag: bigint }) {
  const n = Number(flag);
  const opt = FLAG_OPTIONS[n];
  if (!opt) return null;
  return (
    <span className="inline-flex items-center gap-1.5">
      <Flag className={cn("size-4", opt.color, n !== 0 && "fill-current")} />
      <span className="text-xs text-muted-foreground">{opt.label}</span>
    </span>
  );
}

// Flatten the deck tree into a flat list of { id, path } with the full
// `::`-joined ancestor path (matching the browser's Deck column), for the
// change-deck picker.
function flatDeckOptions(decks: DeckSummary[]): { id: bigint; path: string }[] {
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

export function CardActions({ card, decks, canManageNotes, update }: { card: CardBrowserView | null; decks: DeckSummary[]; canManageNotes: boolean; update: (e: Event) => void }) {
  const [rescheduleOpen, setRescheduleOpen] = useState(false);
  const [days, setDays] = useState("");
  const [moveOpen, setMoveOpen] = useState(false);
  const [targetDeck, setTargetDeck] = useState("");
  const [repositionOpen, setRepositionOpen] = useState(false);
  const [position, setPosition] = useState("");
  const [gradeOpen, setGradeOpen] = useState(false);

  if (!card) {
    return null;
  }

  function confirmReschedule() {
    const d = Number(days.trim());
    if (Number.isFinite(d)) {
      update(eventBrowserRescheduleCard(card!.card_id, BigInt(d)));
      setDays("");
      setRescheduleOpen(false);
    }
  }

  function confirmReposition() {
    const p = Number(position.trim());
    if (Number.isInteger(p) && p >= 0) {
      update(eventBrowserRepositionCard(card!.card_id, BigInt(p)));
      setPosition("");
      setRepositionOpen(false);
    }
  }

  function intervalFor(rating: number): string {
    const secs = card!.predicted_interval?.get(rating);
    return secs === undefined ? "" : formatInterval(secs);
  }

  function confirmMove() {
    if (targetDeck !== "") {
      update(eventBrowserMoveCard(card!.card_id, BigInt(targetDeck)));
      setTargetDeck("");
      setMoveOpen(false);
    }
  }

  return (
    <div className="flex items-center gap-2">
      <Separator orientation="vertical" />
      <span className="text-sm font-medium text-muted-foreground">Card Actions</span>
      <ButtonGroup>
        <Toggle
          variant="outline"
          pressed={card.suspended}
          onPressedChange={(v) =>
            update(v ? eventBrowserSuspendCard(card.card_id) : eventBrowserUnsuspendCard(card.card_id))
          }
        >
          Suspend Card
        </Toggle>
        <Toggle
          variant="outline"
          pressed={card.buried}
          onPressedChange={(v) =>
            update(v ? eventBrowserBuryCard(card.card_id) : eventBrowserUnburyCard(card.card_id))
          }
        >
          Bury Card
        </Toggle>
        <Button variant="outline" onClick={() => setRescheduleOpen(true)}>Reschedule</Button>
        <Button variant="outline" onClick={() => setMoveOpen(true)}>Change Deck</Button>
        <Button variant="outline" onClick={() => setGradeOpen(true)}>Grade</Button>
        <Button variant="outline" onClick={() => setRepositionOpen(true)}>Reposition</Button>
        <Button variant="outline" onClick={() => update(eventBrowserResetCard(card.card_id))}>Reset</Button>
        <Select
          items={FLAG_OPTIONS}
          value={String(card.flag)}
          onValueChange={(v) => { if (v !== null) update(eventBrowserFlagCard(card.card_id, Number(v))); }}
        >
          <SelectTrigger className="w-28">
            <Flag className={cn("size-4", String(card.flag) !== "0" && flagColor(String(card.flag)), String(card.flag) !== "0" && "fill-current")} />
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {FLAG_OPTIONS.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  <Flag className={cn("size-4", opt.color, opt.value !== "0" && "fill-current")} />
                  {opt.label}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </ButtonGroup>

      <Dialog open={moveOpen} onOpenChange={setMoveOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Change Deck</DialogTitle>
            <DialogDescription>Move this card to a different deck.</DialogDescription>
          </DialogHeader>
          <Select
            items={flatDeckOptions(decks).map((d) => ({ value: String(d.id), label: d.path }))}
            value={targetDeck}
            onValueChange={(v) => { if (v !== null) setTargetDeck(v); }}
          >
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                {flatDeckOptions(decks).map((d) => (
                  <SelectItem key={String(d.id)} value={String(d.id)}>
                    {d.path}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
          <DialogFooter>
            <Button variant="outline" onClick={() => setMoveOpen(false)}>Cancel</Button>
            <Button onClick={confirmMove} disabled={targetDeck === ""}>Move</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={rescheduleOpen} onOpenChange={setRescheduleOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Reschedule</DialogTitle>
            <DialogDescription>How many days from now?</DialogDescription>
          </DialogHeader>
          <Input type="number" value={days} onChange={(e) => setDays(e.target.value)} placeholder="days" />
          <DialogFooter>
            <Button variant="outline" onClick={() => setRescheduleOpen(false)}>Cancel</Button>
            <Button onClick={confirmReschedule}>Reschedule</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={repositionOpen} onOpenChange={setRepositionOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Reposition</DialogTitle>
            <DialogDescription>New position in the new-card queue.</DialogDescription>
          </DialogHeader>
          <Input type="number" value={position} onChange={(e) => setPosition(e.target.value)} placeholder="position" />
          <DialogFooter>
            <Button variant="outline" onClick={() => setRepositionOpen(false)}>Cancel</Button>
            <Button onClick={confirmReposition}>Reposition</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={gradeOpen} onOpenChange={setGradeOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Grade</DialogTitle>
            <DialogDescription>Grade this card now, regardless of due state.</DialogDescription>
          </DialogHeader>
          <div className="flex flex-wrap justify-center gap-2">
            <GradeButton label="Again" interval={intervalFor(1)} variant="destructive" onAnswer={() => { update(eventBrowserGradeCard(card.card_id, 1)); setGradeOpen(false); }} />
            <GradeButton label="Hard" interval={intervalFor(2)} onAnswer={() => { update(eventBrowserGradeCard(card.card_id, 2)); setGradeOpen(false); }} />
            <GradeButton label="Good" interval={intervalFor(3)} onAnswer={() => { update(eventBrowserGradeCard(card.card_id, 3)); setGradeOpen(false); }} />
            <GradeButton label="Easy" interval={intervalFor(4)} onAnswer={() => { update(eventBrowserGradeCard(card.card_id, 4)); setGradeOpen(false); }} />
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
}

function GradeButton({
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
      <span className="text-xs text-muted-foreground">{interval}</span>
    </div>
  );
}

export function NoteActions({
  noteId,
  noteSuspended,
  noteBuried,
  canManageNotes,
  canManageTags,
  hasUnusedTags,
  onCreateNote,
  onDuplicate,
  update,
}: {
  noteId: bigint | null;
  noteSuspended: boolean | null;
  noteBuried: boolean | null;
  canManageNotes: boolean;
  canManageTags: boolean;
  hasUnusedTags: boolean;
  onCreateNote: () => void;
  onDuplicate: (() => void) | null;
  update: (e: Event) => void;
}) {
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [findReplaceOpen, setFindReplaceOpen] = useState(false);
  const [find, setFind] = useState("");
  const [replace, setReplace] = useState("");

  function confirmDelete() {
    if (noteId !== null) {
      update(eventNoteDelete(noteId));
      setDeleteOpen(false);
    }
  }

  function confirmFindReplace() {
    const f = find.trim();
    const r = replace.trim();
    if (f !== "") {
      update(eventFindReplaceTags(f, r));
      setFindReplaceOpen(false);
      setFind("");
      setReplace("");
    }
  }

  return (
    <>
      <ButtonGroup>
        <Button variant="outline" onClick={onCreateNote} disabled={!canManageNotes}>Create Note</Button>
        {noteId !== null && noteSuspended !== null ? (
          <Toggle
            variant="outline"
            pressed={noteSuspended}
            onPressedChange={(v) =>
              update(v ? eventBrowserSuspendNote(noteId) : eventBrowserUnsuspendNote(noteId))
            }
          >
            Suspend Note
          </Toggle>
        ) : null}
        {noteId !== null && noteBuried !== null ? (
          <Toggle
            variant="outline"
            pressed={noteBuried}
            onPressedChange={(v) =>
              update(v ? eventBrowserBuryNote(noteId) : eventBrowserUnburyNote(noteId))
            }
          >
            Bury Note
          </Toggle>
        ) : null}
        {noteId !== null ? (
          <>
            <Button variant="outline" onClick={onDuplicate ?? undefined} disabled={!canManageNotes || onDuplicate === null}>Duplicate</Button>
            <Button variant="destructive" onClick={() => setDeleteOpen(true)} disabled={!canManageNotes}>Delete Note</Button>
          </>
        ) : null}
        <Button variant="outline" onClick={() => setFindReplaceOpen(true)} disabled={!canManageTags}>Find &amp; Replace</Button>
        <Button variant="outline" onClick={() => update(eventClearUnusedTags())} disabled={!canManageTags || !hasUnusedTags}>Clear Unused Tags</Button>
      </ButtonGroup>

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
            <Button variant="destructive" onClick={confirmDelete}>Delete</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={findReplaceOpen} onOpenChange={setFindReplaceOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Find &amp; Replace Tags</DialogTitle>
            <DialogDescription>
              Replaces a substring across every tag name (teacher-managed tag taxonomy).
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-2">
            <div className="flex flex-col gap-1">
              <Label className="text-xs text-muted-foreground">Find</Label>
              <Input value={find} onChange={(e) => setFind(e.target.value)} placeholder="e.g. biology" />
            </div>
            <div className="flex flex-col gap-1">
              <Label className="text-xs text-muted-foreground">Replace</Label>
              <Input value={replace} onChange={(e) => setReplace(e.target.value)} placeholder="e.g. life-sciences" />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setFindReplaceOpen(false)}>Cancel</Button>
            <Button onClick={confirmFindReplace} disabled={find.trim() === ""}>Replace</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

function NoteDetailsPanel({
  route,
  cardSelected,
  noteSelected,
  noteTypes,
  canManageNotes,
  canManageTags,
  update,
}: {
  route: "Cards" | "Notes";
  cardSelected: CardBrowserView | null;
  noteSelected: NoteView | null;
  noteTypes: NoteTypeView[];
  canManageNotes: boolean;
  canManageTags: boolean;
  update: (e: Event) => void;
}) {
  // Derive the note under selection for the active mode (cards select their
  // note, notes select it directly). Both are core-owned and re-synced, so this
  // stays read-only; the panel keeps *only* the in-progress field edits locally.
  // Tags are note-level: notes mode carries them on the NoteView; cards mode has
  // no tags yet (the pending core carve-out adds CardBrowserView.tags).
  const note =
    route === "Cards"
      ? cardSelected
        ? {
            id: cardSelected.note_id,
            note_type_id: cardSelected.note_type_id,
            note_type_name: cardSelected.note_type_name,
            card_count: cardSelected.card_count,
            fields: cardSelected.fields,
            tags: [...cardSelected.tags],
          }
        : null
      : noteSelected
        ? {
            id: noteSelected.id,
            note_type_id: noteSelected.note_type_id,
            note_type_name: noteSelected.note_type_name,
            card_count: noteSelected.card_count,
            fields: noteSelected.fields,
            tags: [...noteSelected.tags],
          }
        : null;

  const fieldNames = (() => {
    if (!note) return [];
    const nt = noteTypes.find((t) => t.id === note.note_type_id);
    if (nt && nt.field_names.length > 0) return [...nt.field_names];
    // Fallback: iterate the note's own fields (order not guaranteed).
    return Array.from(note.fields.keys());
  })();

  // In-progress edits + the last-saved snapshot, both re-seeded whenever the
  // selected note changes. `committed` is the source of truth for dirty-ness
  // rather than the (possibly not-yet-refreshed) `note.fields`, so the Save
  // button disables immediately after a save in both cards and notes modes.
  const [edits, setEdits] = useState<Map<string, string>>(new Map());
  const [committed, setCommitted] = useState<Map<string, string>>(new Map());
  useEffect(() => {
    const seed = new Map(note ? note.fields : []);
    setEdits(seed);
    setCommitted(seed);
  }, [note?.id]);

  if (!note) {
    return (
      <aside className="flex min-h-0 w-80 shrink-0 flex-col border-l p-3">
        <p className="text-xs text-muted-foreground">
          Select a {route === "Cards" ? "card" : "note"} to see details.
        </p>
      </aside>
    );
  }

  const dirty = (() => {
    if (edits.size !== committed.size) return true;
    for (const [k, v] of committed) {
      if (edits.get(k) !== v) return true;
    }
    return false;
  })();

  function setField(name: string, value: string) {
    setEdits((prev) => {
      const next = new Map(prev);
      next.set(name, value);
      return next;
    });
  }

  function save() {
    const snapshot = new Map(edits);
    update(eventNoteSave(note!.id, null, snapshot));
    setCommitted(snapshot);
  }

  // Tag add/remove are immediate (not part of the field Save) and map to the
  // core's NoteAddTags/NoteRemoveTags; the core re-syncs the selected note/card
  // tags after each, so the chip input updates reactively.
  function addTag(tag: string) {
    update(eventNoteAddTags(note!.id, [tag]));
  }
  function removeTag(tag: string) {
    update(eventNoteRemoveTags(note!.id, [tag]));
  }

  // The card's own preview/scheduling info (Cards mode) above the shared note
  // fields/tags editor (both modes).
  const cardStatus = cardSelected
    ? [cardSelected.suspended ? "Suspended" : "", cardSelected.buried ? "Buried" : ""]
        .filter(Boolean)
        .join(", ") || "Active"
    : "";

  return (
    <aside className="flex min-h-0 w-80 shrink-0 flex-col gap-3 overflow-y-auto border-l p-3">
      {route === "Cards" && cardSelected ? (
        <>
          <h3 className="text-sm font-semibold">Card</h3>
          <div className="rounded-md border p-2 text-sm">
            <p className="whitespace-pre-wrap">{plainText(cardSelected.front)}</p>
            {cardSelected.back ? (
              <p className="mt-2 whitespace-pre-wrap text-muted-foreground">{plainText(cardSelected.back)}</p>
            ) : null}
          </div>
          <dl className="grid grid-cols-[auto_1fr] gap-x-2 gap-y-0.5 text-xs">
            <dt className="text-muted-foreground">Deck</dt>
            <dd className="truncate" title={cardSelected.deck_path}>{cardSelected.deck_path}</dd>
            <dt className="text-muted-foreground">Note type</dt>
            <dd>{cardSelected.note_type_name}</dd>
            <dt className="text-muted-foreground">Card type</dt>
            <dd>{cardSelected.template_name}</dd>
            <dt className="text-muted-foreground">State</dt>
            <dd className="capitalize">{cardSelected.state}</dd>
            <dt className="text-muted-foreground">Due</dt>
            <dd>{cardSelected.due_at ?? "—"}</dd>
            <dt className="text-muted-foreground">Position</dt>
            <dd>{cardSelected.position?.toString() ?? "—"}</dd>
            <dt className="text-muted-foreground">Status</dt>
            <dd>{cardStatus}</dd>
          </dl>
          <Separator />
        </>
      ) : null}
      <h3 className="text-sm font-semibold">Note Details</h3>
      <div className="flex items-center gap-2">
        <Badge variant="outline">
          {note.note_type_name} · {Number(note.card_count)} card{Number(note.card_count) === 1 ? "" : "s"}
        </Badge>
      </div>
      <div className="flex flex-col gap-2">
        {fieldNames.map((name) => (
          <div key={name} className="flex flex-col gap-1">
            <Label className="text-xs text-muted-foreground">{name}</Label>
            <Textarea
              value={edits.get(name) ?? ""}
              onChange={(e) => setField(name, e.target.value)}
              disabled={!canManageNotes}
            />
          </div>
        ))}
      </div>
      <Button onClick={save} disabled={!dirty || !canManageNotes}>Save Fields</Button>
      <div className="flex flex-col gap-1">
        <Label className="text-xs text-muted-foreground">Tags</Label>
        <ChipInput
          tags={note.tags}
          onAdd={addTag}
          onRemove={removeTag}
          disabled={!canManageTags}
        />
      </div>
    </aside>
  );
}
