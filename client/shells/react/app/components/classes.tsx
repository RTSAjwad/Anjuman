"use client"

import { useEffect, useRef, useState } from "react"
import type { ClassView, RosterView, UserSearchView, Event } from "shared_types/app"
import {
  eventClassRosterRequested,
  eventClassCreate,
  eventClassRename,
  eventClassArchive,
  eventClassDelete,
  eventClassAddMember,
  eventClassRemoveMember,
  eventUsersSearchRequested,
} from "shared_types/app"
import { Button } from "~/components/ui/button"
import { Input } from "~/components/ui/input"
import { Textarea } from "~/components/ui/textarea"
import { Label } from "~/components/ui/label"
import { Badge } from "~/components/ui/badge"
import { cn } from "~/lib/utils"
import { Skeleton } from "~/components/ui/skeleton"
import {
  ComboboxRoot,
  ComboboxInput,
  ComboboxContent,
  ComboboxItem,
  ComboboxEmpty,
} from "~/components/ui/combobox"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "~/components/ui/dialog"

function fullName(first: string, last: string): string {
  const n = `${first} ${last}`.trim()
  return n === "" ? "—" : n
}

type ScreenProps = {
  classes: ClassView[]
  selected: RosterView | null
  error: string | null
  canManage: boolean
  userSearch: UserSearchView[]
  userSearchError: string | null
  update: (e: Event) => void
}

export function ClassesScreen({ classes, selected, error, canManage, userSearch, userSearchError, update }: ScreenProps) {
  // Show a skeleton until the first classes result lands. The route event fires
  // the request before this mounts; the first render after it is the result.
  const [loading, setLoading] = useState(classes.length === 0 && !error)
  const seen = useRef(false)
  useEffect(() => {
    if (!seen.current) {
      seen.current = true
      return
    }
    setLoading(false)
  }, [classes, error])

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      <aside className="w-64 shrink-0 overflow-y-auto border-r p-3">
        {canManage ? <CreateClassDialog update={update} /> : null}
        {error ? <p className="mt-2 text-xs text-destructive">{error}</p> : null}
        {loading ? (
          <div className="mt-3 flex flex-col gap-1.5">
            {Array.from({ length: 5 }).map((_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        ) : classes.length === 0 ? (
          <p className="mt-3 text-sm text-muted-foreground">No classes yet.</p>
        ) : (
          <ul className="mt-3 flex flex-col gap-0.5">
            {classes.map((c) => (
              <li key={String(c.id)}>
                <button
                  type="button"
                  onClick={() => update(eventClassRosterRequested(c.id))}
                  className={cn(
                    "flex w-full items-center justify-between rounded-md px-2 py-1.5 text-left text-sm hover:bg-muted",
                    selected?.info.id === c.id && "bg-accent text-accent-foreground hover:bg-accent",
                  )}
                >
                  <span className="truncate">{c.name}</span>
                  {c.archived ? <Badge variant="outline" className="text-xs">Archived</Badge> : null}
                </button>
              </li>
            ))}
          </ul>
        )}
      </aside>

      <section className="flex min-h-0 flex-1 flex-col overflow-y-auto p-4">
        {selected ? (
          <RosterPanel
            key={String(selected.info.id)}
            roster={selected}
            canManage={canManage}
            userSearch={userSearch}
            userSearchError={userSearchError}
            update={update}
          />
        ) : (
          <p className="text-muted-foreground">Select a class.</p>
        )}
      </section>
    </div>
  )
}

function RosterPanel({ roster, canManage, userSearch, userSearchError, update }: {
  roster: RosterView
  canManage: boolean
  userSearch: UserSearchView[]
  userSearchError: string | null
  update: (e: Event) => void
}) {
  const [renameOpen, setRenameOpen] = useState(false)
  const [renameName, setRenameName] = useState(roster.info.name)
  const [deleteOpen, setDeleteOpen] = useState(false)
  const [addOpen, setAddOpen] = useState(false)
  const [query, setQuery] = useState("")
  const [selectedUserId, setSelectedUserId] = useState<string>("")
  const [debounce, setDebounce] = useState<number | null>(null)

  useEffect(() => {
    if (debounce !== null) window.clearTimeout(debounce)
    const id = window.setTimeout(() => {
      update(eventUsersSearchRequested(query.trim()))
    }, 300)
    setDebounce(id)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query])

  function confirmRename() {
    const n = renameName.trim()
    if (n !== "") {
      update(eventClassRename(roster.info.id, n))
    }
    setRenameOpen(false)
  }

  function confirmAddMember() {
    if (selectedUserId !== "") {
      update(eventClassAddMember(roster.info.id, BigInt(selectedUserId)))
    }
    setAddOpen(false)
    setSelectedUserId("")
    setQuery("")
  }

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-4">
      <div className="flex items-center justify-between">
        <div>
          <h2 className="text-lg font-semibold">{roster.info.name}</h2>
          {roster.info.description ? (
            <p className="text-sm text-muted-foreground">{roster.info.description}</p>
          ) : null}
        </div>
        {canManage ? (
          <div className="flex gap-2">
            <Button variant="outline" size="sm" onClick={() => setRenameOpen(true)}>Rename</Button>
            <Button variant="outline" size="sm" onClick={() => update(eventClassArchive(roster.info.id))}>
              {roster.info.archived ? "Unarchive" : "Archive"}
            </Button>
            <Button variant="outline" size="sm" onClick={() => setAddOpen(true)}>Add member</Button>
            {roster.can_delete ? (
              <Button variant="destructive" size="sm" onClick={() => setDeleteOpen(true)}>Delete</Button>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className="flex flex-col gap-1.5">
        <Label className="text-xs text-muted-foreground">Members</Label>
        {roster.members.length === 0 ? (
          <p className="text-sm text-muted-foreground">No members.</p>
        ) : (
          <ul className="flex flex-col gap-1">
            {roster.members.map((m) => (
              <li key={String(m.user_id)} className="flex items-center justify-between gap-2 rounded-md border px-2 py-1.5 text-sm">
                <span>
                  <span className="font-medium">{fullName(m.first_name, m.last_name)}</span>{" "}
                  <span className="text-muted-foreground">{m.email}</span>{" "}
                  <span className="text-xs text-muted-foreground">· {m.role}</span>
                </span>
                {canManage ? (
                  <Button variant="outline" size="xs" onClick={() => update(eventClassRemoveMember(roster.info.id, m.user_id))}>
                    Remove
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </div>

      {/* Rename dialog */}
      <Dialog open={renameOpen} onOpenChange={setRenameOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Rename class</DialogTitle>
            <DialogDescription>Enter a new name.</DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1.5">
            <Label className="text-xs text-muted-foreground">Name</Label>
            <Input value={renameName} onChange={(e) => setRenameName(e.target.value)} />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setRenameOpen(false)}>Cancel</Button>
            <Button onClick={confirmRename} disabled={renameName.trim() === ""}>Save</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Delete dialog */}
      <Dialog open={deleteOpen} onOpenChange={setDeleteOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete class</DialogTitle>
            <DialogDescription>This permanently deletes the class and its roster.</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setDeleteOpen(false)}>Cancel</Button>
            <Button variant="destructive" onClick={() => { update(eventClassDelete(roster.info.id)); setDeleteOpen(false); }}>Delete</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Add member dialog */}
      <Dialog open={addOpen} onOpenChange={(v) => { setAddOpen(v); if (!v) { setQuery(""); setSelectedUserId(""); } }}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Add member</DialogTitle>
            <DialogDescription>Search for a user to add.</DialogDescription>
          </DialogHeader>
          <ComboboxRoot
            items={userSearch.map((u) => ({ value: String(u.id), label: `${fullName(u.first_name, u.last_name)} — ${u.email}` }))}
            value={selectedUserId}
            onValueChange={(v) => setSelectedUserId(v ?? "")}
            onInputValueChange={(v, reason) => {
              // Selecting an item also fills the input with its label (reason
              // "item-press"); only treat genuine typing ("input-change") as a
              // search query, otherwise the re-search would drop the selected
              // user from the results and the input would revert to its id.
              if (reason === "item-press") return
              setQuery(v)
            }}
            className="w-full"
          >
            <ComboboxInput placeholder="Search users…" aria-label="Search users" />
            <ComboboxContent>
              {userSearch.length === 0 ? (
                <ComboboxEmpty>No users found.</ComboboxEmpty>
              ) : (
                userSearch.map((u) => (
                  <ComboboxItem key={String(u.id)} value={String(u.id)}>
                    {fullName(u.first_name, u.last_name)} — {u.email}
                  </ComboboxItem>
                ))
              )}
            </ComboboxContent>
          </ComboboxRoot>
          {userSearchError ? <p className="text-xs text-destructive">{userSearchError}</p> : null}
          <DialogFooter>
            <Button variant="outline" onClick={() => setAddOpen(false)}>Cancel</Button>
            <Button onClick={confirmAddMember} disabled={selectedUserId === ""}>Add</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  )
}

function CreateClassDialog({ update }: { update: (e: Event) => void }) {
  const [open, setOpen] = useState(false)
  const [name, setName] = useState("")
  const [description, setDescription] = useState("")

  function submit() {
    const n = name.trim()
    if (n === "") return
    update(eventClassCreate(n, description.trim() === "" ? null : description.trim()))
    setName("")
    setDescription("")
    setOpen(false)
  }

  return (
    <>
      <Button variant="outline" size="sm" className="w-full" onClick={() => setOpen(true)}>New class</Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>New class</DialogTitle>
            <DialogDescription>Create a class.</DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <div className="flex flex-col gap-1.5">
              <Label className="text-xs text-muted-foreground">Name</Label>
              <Input value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Period 3 Biology" />
            </div>
            <div className="flex flex-col gap-1.5">
              <Label className="text-xs text-muted-foreground">Description</Label>
              <Textarea value={description} onChange={(e) => setDescription(e.target.value)} placeholder="Optional" />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>Cancel</Button>
            <Button onClick={submit} disabled={name.trim() === ""}>Create</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  )
}
