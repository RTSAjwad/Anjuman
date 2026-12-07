# ADR — Authorization & permissions model

**Status:** accepted (implemented — stage 9)
**Date:** 2026-10-07
**Scope:** `contracts/`, `server/`, `client/shared/` (no shell work)

## Context

Anjuman authorizes requests in three layers that have grown organically rather
than by design:

1. **Authentication** — `server/src/auth/` (`Claims { sub, school_id, role }`) is
   solid and centralized.
2. **Role gates** — `if claims.role ∈ { Admin, Teacher }` re-expressed **~40 times**
   across ~9 handler files, each with a hand-rolled copy of
   `check_teacher_or_admin` / `check_admin`.
3. **Deck access** — `server/src/permissions.rs` (US-4.7) is a *resource-grant*
   model (`DeckPerm::{ Study, VisibleOnly, None }`), deliberately **not**
   role-gated, but it overlaps `decks.rs::check_deck_owner` /
   `check_deck_collaborator` (owner-or-admin) and is deck-only.

Two kinds of authorization are conflated:
- **Role gates** ("teachers/admins may manage decks/notes/tags/presets") — coarse,
  `if role` scattered.
- **Resource grants** ("may *this user* act on *this deck/note*") — centralized
  for study, but split between `permissions.rs` and `decks.rs` for governance.

A second role axis also exists (`class_members.membership_role`:
teacher/student *within* a class), tracked separately from the global
`users.role`, and currently overlapping in intent.

## Decision

Consolidate **all** authorization into `server/src/permissions.rs` behind two
layers, and reject the heavier alternatives (see "Consequences"):

1. **RBAC as a thin, fast, coarse layer** — keep `role` in the JWT for the cheap
   auth fast-path and coarse *non-deck* gates (`Admin` → manage users/school).
2. **Capability-named predicates (PBAC seam)** — replace the ~40 `if role`
   checks with functions that read as intent: `can_manage_decks`, `can_manage_notes`,
   `can_manage_presets`, `can_administer_school`, … (resource-first naming).
3. **Generalized relationship model (ReBAC)** — extend the existing resource-grant
   (`deck_access`) so "governance vs study" is expressed as **two orthogonal
   dimensions**, not one ordering:
   - **Study** (`DeckPerm::{None, VisibleOnly, Study}`) — grant-based,
     role-agnostic (`deck_permission`); unchanged from US-4.7.
   - **Governance** (`DeckGovernance::{None, Contribute, Manage}`) — role-gated
     AND relationship-gated (`deck_governance`): `Manage` = owner (teacher/admin);
     `Contribute` = collaborator (teacher/admin).

   A student owner/collaborator gets *study* only, never governance, because
   governance is role-gated.

Every decision is **capability (role bundle) AND relationship (user ↔ resource)**;
a role never grants a *particular* resource, only the *kind of action* that role
may take on resources it is related to in a specific way.

**No admin trump for decks (2026-10-07, revised).** Admins are held to the same
owner/collaborator relationship rules as teachers for decks: `deck_governance`
returns `Manage` only for an owner, `Contribute` only for a collaborator — the
`Admin` role alone grants neither study nor governance/visibility on any deck the
admin does not own or collaborate on (matching `list_decks`/`list_notes`'s
owner/collaborator filter). School/user administration (`can_administer_school`,
`can_manage_users`) remain admin-permissive.

The transition is **Option A now, structured so B drops in later**: the
`has_permission`/capability seam is the *single* funnel every decision passes
through, so migrating role→permission to a database table (RBAC-with-permissions)
later is a swap of one function's implementation, not a handler sweep.

## Alternatives considered

- **Pure RBAC (status quo, formalized)** — rejected as the end-state: fine for
  coarse intent but cannot express per-resource sharing ("student of shared deck
  X", "teacher of class A but student in class B") without role explosion.
- **Permission table now (PBAC-backed)** — deferred, not adopted yet: correct
  end-state but adds a migration + seed + full call-site rewrite now, with no
  current requirement for mutable role→permission mapping. The seam keeps this
  ready.
- **ABAC (attribute policies)** — **rejected as a non-goal.** No cross-cutting
  attribute-policy requirement exists today (no "subject.clearance ≥
  resource.classification AND time in hours" rules); every decision reduces to a
  role or a relationship. Introducing a policy engine (OPA/XACML/casbin) would
  add a dependency + a second source of truth for rules with zero payoff, and
  would fight the named-predicate, one-test-per-criterion SDLC. Only revisit if a
  *per-school-configurable policy* requirement ever materializes.

## Consequences

- **Positive:** one place to change a rule; call sites read as intent; deck
  governance and study share one enum; no schema change required; the seam makes
  a future permission table a contained edit.
- **Negative:** a large but mechanical refactor touching every handler; risk of
  subtle behavior drift mitigated by the "no behavior change, route coverage
  unchanged" DoD and a named test per capability.
- **Non-goal (explicit):** no ABAC/policy engine; no DB permission table in this
  pass; no removal of the JWT `role` claim.

## Open questions

1. ~~Capability-naming convention~~ → **resource-first** (`can_manage_notes`).
- ~~Governance levels~~ → **two orthogonal dimensions**: `DeckPerm` (study:
   `None/VisibleOnly/Study`) + `DeckGovernance` (management: `None/Contribute/Manage`).
   Admin trump grants `Manage` but **not** `Study` — governance and study are
   orthogonal, matching the existing US-4.7 tests.
3. ~~Admin trump~~ → **kept** (admin manages any deck in school).
4. Membership second axis (`class_members.membership_role` vs. global `users.role`)
   → **resolved (class management, 2026)** — `membership_role` is **derived from the
   target user's global `users.role`** at add time (a teacher added becomes a
   class-teacher, a student becomes a class-student; admins are ineligible to be
   added). It is *not* independently editable. Class-membership only grants
   **study/roster-read access**; it never grants governance.
5. Role in JWT vs DB — kept in JWT for this pass; the capability seam makes a
   later DB-backed move a one-function swap.

---

## Class management decisions (recorded 2026-12)

Resolved when implementing the class-management client surface (CRUD + roster):

- **Governance gates (kept, no change):** every mutation requires
  `check_teacher_or_admin` first (students are always `403`). Then:
  - `create_class` — any teacher/admin.
  - `rename`/`archive`/`add_member`/`remove_member` — creator, **or any
    class member** (`check_class_member`); a teacher who is *not* a member cannot
    administer it. This means a co-teacher added to a class can rename it and
    manage its roster, but is not the owner.
  - `delete` — **creator only** (`check_class_owner`).
- **Admin == teacher for classes (2026-12, revised).** Removed the
  `can_administer_school` short-circuits in `check_class_owner`/
  `check_class_member` and the admin-sees-all branch in `list_classes`. An admin
  has **no school-wide class visibility or governance** — like a teacher, they
  list/see/manage only classes they own or are members of, and delete only classes
  they created. This mirrors the deck model (no admin trump). School/user
  administration (`can_administer_school`/`can_manage_users`) stays admin-permissive
  and is orthogonal to classes.
- **Students are read-only:** list (their own, non-archived) classes, and view a
  class's full roster. They can perform no action.
- **Roster privacy:** the roster (including members' `email` addresses) is
  returned in full to *any* member, including students. This is **kept for now**
  and explicitly recorded; redacting emails from the student-facing roster is a
  flagged follow-up if privacy requirements change.
- **No dashboard/analytics in this pass** — class work is CRUD + roster only.
