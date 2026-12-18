# Core algorithms

## Scope detection (`core/scope.rs`)

Diffs the roll branch against `main` and categorizes changed files:

```
hosts/**            → NixOS scope
home/**             → Home scope
flake.nix           → Flake scope
flake.lock          → Flake scope
scripts/**          → Flake scope
pkgs/**             → Flake scope
vars/**             → Flake scope
lib/**              → Flake scope
docs/**             → Docs scope
operations/**       → Docs scope
*.md                → Docs scope
```

For graduated rolls, diffs via the merge commit's two parents to get exactly what the
roll brought in (not what's accumulated since).

Docs-only rolls skip graduation requirement — they can promote directly.

## Verification (`core/verification.rs`)

Two sources, checked in order:

**Source 1 — structured test commit** on the roll branch:
```
test(roll/N-theme): flake=pass host=✓ ...

Flake-Check: pass
Host-Results:
  ganoslal: PASSED
  merlin: PASSED
Scope: NHF-
...
```
Written by `rf test-all`. If found, this is authoritative.

**Source 2 — rebuild commit detection** on the rolling branch after roll merge:
- NixOS: `^hostname[^:]*: generation \d+`
- Home: `^username@hostname[^:]*:`
- Flake: `Flake-Check: pass` in commit body

The `[^:]*` suffix pattern handles WSL variants like `wsl@merlins-windows`.

## Dependency detection (`core/dependencies.rs`)

Four methods, applied in order and deduplicated:

**Method 1 — explicit metadata**: reads `~/.config/roll-flow/rolls/N.toml` for a
`depends_on` array written at `rf start` time or manually edited.

**Method 2 — git ancestry**: if another roll's branch tip is an ancestor of this roll
(via `git merge-base --is-ancestor`), this roll's history contains those commits — a
hard git dependency. Only checks lower-numbered ungraduated rolls.

**Method 2b — merge subject parsing**: scans merge commit subjects for
`Merge branch 'roll/N-...'` patterns within this roll's history. Precise — avoids
false positives from shared ancestry. This is the method that gives
[`rf integrate`](../commands/integrate.md) (and the TUI's `[i]`) its meaning:
merging roll N into roll M leaves exactly that subject in M's history, so M gains
a dependency on N and stays `⛔ blocked` until N graduates.

Subjects are read by `branches::extract_graduated_branch`, and it is deliberately
lenient, because the subject is not always the one git wrote. A merge that
conflicts opens an editor, and what comes back is whatever the user typed —
`merge branch 'roll/8-0918-help-menu'`, lowercase and shorn of its `into` clause,
is in this repo's own history. So matching ignores case, and a subject that still
begins with `merge` but fits none of the known shapes falls back to "the first
token containing a `/`".

Two rules keep that leniency from doing damage:

- **The ` into ` clause is cut before anything else looks at the subject.** It
  names the merge *target*, never the source. Without the cut,
  `Merge branch 'roll/8-x' into roll/7-y` could yield roll/7 — and on the rolling
  branch that reads as "roll/7 graduated", which is far worse than missing a
  dependency.
- **The fallback only fires on a subject that announces itself as a merge**, so
  `Revert "Merge branch 'roll/8-x'"` is not mistaken for a graduation.

The token it returns is not validated against the roll prefix, and does not need
to be: every caller either compares it to a real roll branch name or runs it
through `parse_roll_number`, so a candidate that is not a roll matches nothing.

**Dependency chain.** The detail view (`[enter]`) walks `deps` transitively —
roll 12 depends on 9, which depends on 8, which depends on 7 — through
`tui::rolls::dep_chain`. Each level is exactly `dep_rows` of its parent, so there
is one definition of a direct dependency row and the chain only adds depth. A
roll reached a second time (a diamond, or a cycle if hand-written merge subjects
ever produce one) is listed once more as `↑ shown above` and not descended into,
so the walk is finite and every roll's own dependencies appear exactly once.
Each link keeps both of `DepRow`'s markers, and both are its *parent's* judgement
— `⚠ reintegrate` on a deep link reads the parent's `stale_deps`, since the
parent is who integrated it, not the selected roll.
The table's `deps` column stays direct-only; widening it for transitive counts
would cost the `branch` column, which has nothing to spare.

One consequence worth knowing, since `[i]` makes roll-into-roll merges cheap: the
graduated scan below has a second pass *without* `--first-parent`, so once M
graduates, N's integrate merge is reachable from rolling and N reports as
graduated too. That is accurate — N's commits really are on rolling, carried in by
M — and the `⛔ blocked` gate is what keeps it from happening out of order. It is
reachable in two ways: `rf graduate --force`, and — deliberately — a dependency
cycle's carrier (see [Dependency cycles](#dependency-cycles) below). Either way
the merge that pass finds lives on M's branch, not on rolling's mainline, so
`scan_graduated` re-anchors N's graduation commit to where it actually *landed*
(`landing_point`: the oldest first-parent commit of rolling that descends from
it, i.e. M's graduation merge). That is the commit `rf promote --roll N`
advances stable to, so stable still only ever moves to points rolling stood at;
`plan_roll_steps` then folds rolls that share a graduation commit into one step.

**A roll cut from rolling inherits rolling's graduations, and they are not its
dependencies.** The scan is ranged `<stable>..<roll>`, so a roll branched from
the rolling branch rather than from stable meets every merge that landed on
rolling before it was cut, on its own first-parent chain. Those are rolling's
history, not integrations: `branches::is_rolling_history` drops any subject that
is a `Graduate …` or whose ` into ` target is the rolling branch before the
subjects are read. Without this, ready-room's roll 50 reported a dependency on
roll 2 (a number since reused, its branch long pruned) and every other roll
graduated before it, and `rf graduate` wanted `--force --reason` to get past
"depends on roll 2, which does not exist". A real `rf integrate` merges the
dependency into the roll, so its target is the roll and it still counts.

Integrating the rolling branch itself (`[I]`, see
[integrate](../commands/integrate.md#i--integrate-rolling)) is the one case Method
2b cannot read off the subject: `git merge --no-ff <rolling>` leaves a subject
naming rolling, not a roll, so the scan above finds nothing even though the merge
just brought in every roll already graduated onto it. `branches::integration_deps`
handles it as a narrow, deliberate exception to "file overlap and broad ancestry
are not used": when one of the merges in range names the rolling branch, it falls
back to ancestry — checking each known graduated roll's graduation commit (from
the same `scan_graduated` pass `list_rolls` already did) against the roll's new
tip.

A plain ancestor check is not enough, and was the actual shape of a real bug: a
graduation from months ago is an ancestor of nearly every branch created after
it, because `rf promote` folds it into stable and every roll forks from stable.
Checking only "is this commit now an ancestor of the roll" therefore reported a
dependency on the repo's *entire* graduation history on every roll that had ever
done an `[I]` merge — exactly the explosion the opening paragraph says this
function avoids. The fix is to also require the commit be *absent* from
`base`'s ancestry (the same `base` the subject scan above is ranged over): a
graduation only counts if it is newly reachable in `base..roll`, i.e. actually
introduced by this merge, not merely inherited from stable before the roll
branched. A roll that shares history with another roll only through stable
gains no dependency from it.

**Staleness after integration.** `⛔ blocked` only covers a dependency that
has not graduated at all (`RollState::Active`/`Blocked`) — the ordering
constraint. That is a *state* question and answers nothing about whether N has
kept moving since M integrated it: N can gain commits on its own branch at any
point, blocked or not, graduated or not, and none of that is blocking M's
graduation (the ordering constraint only cares about N reaching rolling once).
So staleness is tracked as its own signal, `RollInfo::stale_deps`
(`branches::dep_tip_missing`): a direct `git merge-base --is-ancestor` check of
N's *current* tip against M, independent of `RollState` entirely. A dependency
that is still `Active` and simply kept gaining commits after `[i]` is exactly
as stale as one that graduated and then diverged — both fail the ancestry
check the same way, and `dep_tip_missing` does not care which.

This is why `is_blocker` and `needs_reintegration` (`tui::rolls::DepRow`) are
not mutually exclusive: a dependency can be both still-ungraduated *and*
stale, which is precisely the case that matters before merging a batch of
dependent rolls against a dependency someone keeps pushing to — each dependent
needs to say whether it has that dependency's latest work, not just whether
the dependency has graduated. The plain table surfaces the same signal with a
`⚠` suffix on the dep number (`branches::format_deps`), and
`rf list/status --json` carries it as `stale_deps`, so the check does not
require opening the detail view.

### Dependency cycles

Method 2b reads integrations, and nothing stops two rolls integrating each
other — the real case was roll 14 built on roll 15, then 15 folding 14 in. Each
then depends on the other; under the plain rule both are `⛔ blocked` on a roll
that is blocked on them, and `ops::dependency_chain` (which graduates
dependencies first) has no post-order to offer. Before this was handled, the
only way out was `--force`.

**Detection.** `branches::dependency_cycles` is Tarjan's strongly connected
components over the dependency graph — every node and edge visited once, so it
cannot loop — and `assign_cycles` runs it in `list_rolls` over rolls that still
need graduating (`Active`, `Diverged`; an edge to a graduated roll orders
nothing, so a cycle through one is already broken). `Reverted` is excluded on
purpose: its remedy is reverting the revert, which no carrier merge performs.
Each member gets the same `RollInfo::cycle` (`branches::DepCycle`).

**Resolution by containment, not order.** The ordering constraint exists so a
dependency's commits reach rolling *before or with* its dependent. A member
whose tip contains every other member's tip (`tip_contains`, a plain
`merge-base --is-ancestor`) lands all of them in its own graduation merge, so
it is the cycle's **carrier** (`DepCycle::carrier`):

- its fellow members do not block it; it is still blocked by any ungraduated
  dependency *outside* the cycle of *any* member, since its merge is what lands
  those members;
- every other member stays `⛔ blocked` on the carrier, like on any dependency;
- for graduation, `dependency_chain` plans the whole cycle as one node: every
  member's outside dependencies first, then a single `ChainStep` for the
  carrier with the rest in `ChainStep::carries`. Asking for a carried member
  plans the carrier in its place. The carrier is an ordinary `ops::graduate`;
  afterwards the carried members read graduated through the second
  `scan_graduated` pass, re-anchored as described above.

This is narrower than "a dependency whose tip is already contained does not
block", on purpose. Outside a cycle there is always an order in which N
graduates first, with its own graduation merge (which per-roll promotion
relies on) — so the plain rule keeps it. Only inside a cycle, where no order
exists, is containment the way through.

**No carrier.** When no member contains the others — each moved on after
integrating the other — any graduation lands a partial copy of some member, so
nothing is offered as graduatable and every member stays blocked. That is a
refusal with a remedy, not a deadlock: `pick_carrier` names the member missing
the fewest tips (highest number on a tie) and exactly which, and
`DepCycle::advice` turns that into "on X run `rf integrate Y`, then graduate X".
One integrate per missing tip makes X the carrier. The same advice sentence is
the planner's refusal, the plain tables' footnote, the TUI detail view's note
and the `--json` `cycle.advice`, so all four say the same thing.

**Promotion.** A cycle orders nothing for promotion: members that graduated
together share a graduation commit and per-roll promotion is ordered by
rolling's history anyway. So the `ChainKind::Promote` walk skips an edge back
into its current path instead of refusing it — it terminates, and
`plan_roll_steps` collapses the shared commit to one merge.

**Method 3 — file overlap**: if rolls modify the same files and the other roll has a
lower number, it's a dependency. Uses `--first-parent --no-merges` on the other roll
to avoid false positives from cross-merges.

**Method 4 — transitive baseline** (`--full` mode, not `--basic`): lower-numbered
graduated rolls whose changes are in this roll's baseline. This is a promotion ordering
constraint (this roll can't go to main before those do), not a graduation blocker. The
`--basic` flag skips Method 4.

## Local rebuild markers (`core/rebuild.rs`)

**Not to be confused with the "Verification" section above** — that design
(`core/verification.rs`, `rf test-all`, `Flake-Check:`/`Host-Results:`
commits) was never built; this module is a separate, much narrower, purely
informational one that *is* shipped. It answers "what did *this machine*
most recently rebuild, locally" — for `rf status`/`rf list`'s `build` gutter
column and `--json` output — and gates nothing. `rf` never shells out to
`nixos-rebuild`/`home-manager` or reads profile symlinks here; it only reads
commit messages the dotfiles repo's rebuild scripts already write
(`nixos-rebuild.sh`, `home-switch.sh` — packaged in gigpkgs as
`gig-nixos-rebuild`/`gig-home-switch`, and what the dotfiles repo's own
`rebuild_menu` runs through its justfile):

- NixOS: `<host-id>: generation <N> (switch|boot|test)`, or
  `<host-id>: unknown generation (switch|boot|test)`.
- Home-manager switch: `<username>@<host-id>: ... id <N> -> ... (current)`.
- Home-manager test build: `<username>@<host-id>: test build (no generation created)`
  (home-manager has no "boot" concept).

`<host-id>` is `<flake-target>@<physical-host>` on WSL, else the plain flake
target — `core::rebuild::current_host_identifier` mirrors dotfiles' own
`scripts/host-detection-lib.sh` to compute it (hostname, `nixos`→`wsl` under
WSL, `cmd.exe`/`.physical-host`/`hostname` for the physical host), with a
`RF_HOST_IDENTIFIER` env var as both a manual override and the seam
integration tests use to fake a host deterministically.

**Gating.** Invisible unless the current host's flake-target (the part
before any `@physical-host`) is known to `config.hosts`/`config.host_active`
at all — not `active_hosts()`: a host marked inactive (e.g. mid-reinstall)
should still show what it last rebuilt. A repo that models no hosts at
all — `hosts = []`, `host_active = {}`, the shape roll-flow's own
`.roll-flow.toml` is in — always shows nothing, by construction.

**Discovery.** One `git log --all` pass (already newest-first) finds the
most recent commit matching each of five shapes: nixos switch/test/boot,
home switch/test. Kept as its own pass, independent of attribution below: a
commit whose owning roll has since been pruned belongs to none of the
ownership sets attribution builds, so folding discovery into that walk would
silently miss exactly the commit this feature is about.

**Attribution.** Naming which roll (or `rolling`/`stable`) a found commit
belongs to is *not* a plain `is_ancestor` check against each roll in turn —
that reproduces the exact false-positive the dependency-detection methods
above warn about: every roll forks from stable, so a commit made directly on
stable long ago is an ancestor of nearly every roll created afterwards too,
and checking rolls first would misreport it as belonging to whichever roll
happens to be checked first.

Instead, three plain sets — `git rev-list --first-parent <ref>` for stable,
for rolling, and for each roll in the current list — are checked in a fixed
order: **stable, then rolling, then rolls** (ascending by number, which is
only ever a deterministic tie-break — see below). No exclusion is needed:
this codebase's merges are always `--no-ff` (see
[invariants.md](invariants.md)), which keeps the branch being merged
*into*'s own tip as the first parent, so content merged in from elsewhere —
a roll's own work via its graduation merge, a dependency's via `[i]`/`rf
integrate` — sits on the *second*-parent side and never appears on another
ref's first-parent chain, no matter how long ago or how many tiers later
that merge happened. A roll's own commits are therefore never found on
stable's or rolling's set, so checking those two first costs a roll nothing;
it only catches the ancient-shared-baseline case before a roll's set ever
gets a chance to claim it. (One non-obvious consequence, found by testing
this against a repo with history: `^<ref>` always excludes `<ref>`'s
*immediate* parents regardless of parent index, `--exclude-first-parent-only`
or not — only commits *further back* on the excluded side are protected by
that flag. An earlier version of this attribution tried to bound each roll's
set with that flag; it does not do what it looks like it does, and that
version silently lost a roll's own commits the moment anything downstream
merged the roll in.)

A commit matching none of the three sets falls back to a plain ancestor
check, in the same **stable, then rolling** order: the common real case is a
roll's own switch/test/boot commit after that roll has graduated, promoted,
and had its branch pruned, so there is no roll set left to claim it either —
it was only ever introduced to rolling/stable through a merge's second
parent, which `--first-parent` never walks, and is absent from every set
above for exactly the reason that keeps those sets sound. The plain check
here cannot reintroduce the false-positive above — it only ever resolves to
`rolling`/`stable`, never to a specific roll, and only runs once every
still-existing roll's own set has already failed to claim the commit. What
remains genuinely unattributed is narrower still: a commit still only on an
unlanded hotfix branch (not an attribution candidate today).

**Superseding.** After attribution, a `test`/`boot` marker is dropped once
the channel's `switch` marker is at least as recent, compared by **commit
timestamp (`%ct`), not ancestry**. Ancestry can't make this call: a `switch`
on `main` and an earlier `test` on an active, unmerged roll have no ancestor
relationship at all — a real case found against `~/.dotfiles` — so an
ancestry-based check left the stale test visible indefinitely, reading as if
that roll were still "the current story" long after an unrelated switch had
made it not. Time is the only ordering two unrelated branches share.
`discover` already carries each hit's timestamp alongside its hash for
exactly this. `test` and `boot` are never compared against each other: they
are parallel states (ran-but-not-persisted vs. staged-for-next-boot), not
competing ones.

**Freshness.** Each surviving marker then gets a `rebuild::Freshness` —
`Current`, `DocsOnly`, `Changed`, `Displaced` or `Unknown` — from `git diff --name-only
<rebuild-commit> <branch-tip>`, which the TUI colours the label by and
`--json` carries as `freshness`. The net tree diff, not a commit count, on
purpose: the rebuild scripts commit what was pending *as* the rebuild commit,
so that commit's tree is the built state, and an empty marker commit from
another host, a merge that brought nothing, or a change since reverted all
leave the build exactly as current. `DocsOnly` is the Docs scope from the
table at the top of this file.

That diff only looks at the marker's own branch, so it cannot see the
running system move *away* from it. `displace` covers that afterwards: a
switch is `Displaced` when the channel's surviving `test` (which, past
`supersede`, is newer) was built from a different branch. Only `test` — a
`boot` changes the next boot, not what is running — and never a same-branch
test, which the diff already accounts for.

## Revert detection (`core/branches.rs`)

A roll's graduation (or promotion) merge is a normal commit — someone can
`git revert` it, and nothing about the merge itself prevents that. The
revert leaves the merge subject right where it was, so the plain "is there a
merge commit naming this branch" check that defines graduated/promoted still
says yes. Revert detection is the second check layered on top, deciding
whether that merge is *still in effect*.

**The signal.** `git revert` always writes `This reverts commit <hash>.` into
the new commit's body — not the subject, which survives even a conflicted
revert's hand-edited subject the same way `extract_graduated_branch`'s
leniency survives a hand-edited merge subject (the editor opens with the
boilerplate line already there). `find_active_revert_in_range` scans a commit
range for that line.

**Chained, not single-level.** A revert can itself be reverted (un-reverting
it), and that can be reverted again. `find_active_revert_in_range` walks the
range oldest-first and tracks a `(current_hash, reverted)` pair: whenever a
commit's body reverts `current_hash`, parity flips and `current_hash` becomes
*that* commit — because a later revert-of-the-revert references the revert's
own hash, not the original merge's. This is why `rf graduate`'s own remedy
(below) correctly stops being "needed" once applied, and why a roll a user
un-reverted by hand (no `rf` involved) reports `graduated` again too — both
are exercised in `tests/revert_detection.rs`.

**Graduation side — `RollState::Reverted`.** `check_reverted` /
`find_reverted_graduation` run `find_active_revert_in_range` over
`<graduation-commit>..<rolling>`. A hit means the roll is `⚠ diverged`'s
sibling: `⛔ blocked`'s cousin, actually — dependants treat a `Reverted`
dependency as still gating them (`dep_rows`/`dependent_rows`), the same as
`Active`/`Blocked`, since its content is not really on rolling.

The remedy is *not* re-running the ordinary merge. The roll branch's own tip
remains an ancestor of rolling either way — a revert adds a commit on top, it
removes nothing from history — so `classify_merge` sees
`MergeState::NothingToMerge` and a plain re-merge has nothing new to bring in
regardless of whether the roll gained commits since. The git-correct fix is
to revert the revert, which is what a reverted roll's "re-graduation" actually
is. `ops::graduate` detects this *before* `classify_merge` runs and routes to
`regraduate_reverted`, which runs the same `roll_to_rolling_gates` as an
ordinary graduation and then `git revert`s the revert commit instead of
merging. `rf graduate` / the TUI's `[g]` need no awareness of this — both
already call `ops::graduate` for every eligible state.

**Promotion side — `RollState::Demoted`.** Detect-only, deliberately. The
same remedy on stable would mean teaching the per-roll promotion pipeline
(version gate, release tags, carried-rolls disclosure — see
[Per-roll promotion](#per-roll-promotion)) a second kind of step, so
`check_promotion_reverted` only reports the state; nothing reverts the revert
automatically. It is also narrower in what it recognizes: `scan_promotion_commits`
only matches the single-roll `Promote <roll> to <stable>` shape
(`rf promote --roll`), not the multi-roll `Promote <rolling> to <stable>`
shape — a revert of a bundled promotion is not attributed to any one roll.

## Graduate/promote flow (`cli/graduate.rs`, `cli/promote.rs`)

Phases:
1. **Context** — detect current branch, determine mode (graduate vs promote)
2. **Candidates** — gather roll branches, filter to eligible (ungraduated/diverged for
   graduate; ready/verified for promote)
3. **Selection** — interactive numbered table, or `--all`, or explicit branch args
4. **Dependency resolution** — topological sort selected rolls with their deps.
   `ops::dependency_chain` is that sort: a pure post-order over `RollInfo::deps`
   that emits every roll after what it integrated, target last, plans a
   dependency cycle as its carrier's single step (see
   [Dependency cycles](#dependency-cycles)), and refuses a cycle with no
   carrier, unknown dependency numbers, and (for graduation) dependencies with no
   local copy. `ChainKind` picks which dependencies count — not-yet-graduated for
   graduation, graduated-but-unpromoted for promotion; anything already past that
   point is history and is not walked further. Both the CLI and the TUI drive the
   same planner and the same per-step `ops::graduate`, so a chain is exactly
   what N hand-run graduations would be.

   `dependency_chain` also takes a `force: bool`. When `true` and `kind` is
   `ChainKind::Graduate`, an *unknown* dependency — a roll number nothing in
   the list carries, typically because it graduated, promoted, and was pruned
   — is skipped rather than refused: no step is planned for it, and it is
   recorded on the emitted step's `ChainStep::missing` as `(dependent, dep)`,
   so the merge that actually lands without it can say so in its own commit
   (`ops::MissingDeps`, a `Missing-Dependency:` / `Missing-Dependency-Reason:`
   trailer independent of `ForceOpts`, since the TUI's confirm-modal escape
   hatch for this never sets `ForceOpts.enabled` — that stays reserved for the
   CLI's `--force` bypassing a failing gate). Every other refusal in this list
   — the no-carrier cycle, an origin-only dependency, promotion's own
   dependency-state checks — is unaffected by `force`; only this one shape,
   and only for graduation, has an escape hatch (see
   [graduate](../commands/graduate.md#a-dependency-whose-branch-is-gone)).
5. **Pre-merge checks** — uncommitted changes, dep graduation status, verification,
   divergence, flake check per roll
6. **Confirmation** — show merge plan, require y/N
7. **Merge execution** — `git merge --no-ff` with structured commit messages
8. **Post-merge** — offer branch deletion, reintegrate rolling onto main after promotion

The interactive selection table columns: `#`, `roll`, `loc` (L/R/B/-), `dev` (↑↓✓⚠=),
`blk` (🔒 if blocked), `scope` (NHFD flags), then per-host verification columns (✓⌛✗—).

## Conflict diagnosis (`core/ops.rs`)

When a `--no-ff` merge in `run_merge` or `merge_gated` fails, the conflicted
paths are read (`git diff --name-only --diff-filter=U`) **before** `git merge
--abort` — afterwards there is nothing to read. Each path is then attributed by
walking the target's first-parent history since the merge base for that path
(`git log --first-parent <base>..<target> -- <path>`): every commit is a
culprit, and a merge whose subject names a branch (via
`branches::extract_graduated_branch`, the single reader of merge subjects) is a
culprit *roll*. A merge naming the source itself — its own earlier graduation,
on re-graduation — is dropped. The result is a typed `ops::MergeConflict`
error carrying a `ConflictReport`, raised only after the unwind so the repo is
clean by the time anyone acts on it; a merge that failed with no conflicted
paths keeps the plain error. Diagnosis never errors: it runs on a failing path
and must not hide the failure it explains.

### Predicting it in `rf verify`

`rf verify` finds the same conflict *before* any merge, with a trial merge in the
object store: `git merge-tree --write-tree --name-only --no-messages -z <target>
<source>` (`git::preview_merge`). Exit 0 is clean, 1 is conflicted, and anything
else — git older than 2.38, which lacks `--write-tree` — is reported as a
skipped check, never a failure, since the real merge still stops on a conflict.
Nothing is checked out, staged, or left behind but unreachable objects for `git
gc`, so it is safe on the tree verify is about to gate.

The paths go through the same attribution as above (`attribute_conflicts`, which
`diagnose_conflicts` also calls), so verify and graduate describe one conflict
identically. It runs only for a diverged pair — a fast-forwardable target cannot
conflict — and before the version gate and the configured gates, since a merge
that will stop makes their result moot. A real run fails with a typed
`ops::PredictedConflict`; `--dry-run` reports it as a warning. Verify prints the
fix (`rf integrate <culprit>` on a roll, else merging the target into the
source) but never runs it: it vouches for a merge, it does not start one.

`ops::verify_many` (`rf verify --all`, the TUI's `[V]`) carries the same
`PredictedConflict` whole in `VerifyManyResult::conflict` rather than flattening
it to its one-line `Display` the way every other failure in the pass is
recorded — a hit for one roll in a many-roll pass still needs the attributed
report and the fix, not just that it failed.

The TUI's fix text differs from a lone `[v]`'s, though: `[i]`/`[I]` merge into
whatever is checked out, and `verify_many` switches through every roll in the
set before restoring HEAD to the branch the pass started from — not the
conflicting roll. `tui::rolls::predicted_conflict_message` takes the
checked-out branch as a parameter for exactly this: when it equals the
conflict's source (always true for `[v]`, since that pass never leaves HEAD),
the advice names `[i]`/`[I]` bare; otherwise it is prefixed with `[space]`
onto the conflicting roll first, since pressing either key as-is would
integrate into whichever branch the batch happened to land back on.

## Merge commit message format

Graduation:
```
Graduate roll/N-theme into rolling

Scope: NHFD
Verified: ganoslal ✓  merlin ✓
```

Promotion:
```
Promote roll/N-theme to main

Verified-On: all-hosts
```

When a single promotion merge carries multiple graduated rolls, the subject is
`Promote <rolling> to <stable>` and the body lists the rolls it includes:
```
Promote rolling to main

Rolls:
  roll/1-0611-alpha
  roll/2-0612-beta
```

A roll counts as "promoted" if a `Promote roll/N-...` subject exists on the stable
branch, its graduation merge is reachable from stable, or it is named in a `Rolls:`
body of a Promote commit. All three sources must be checked wherever promotion is
tested — which is why `check_promoted` defers to `scan_promoted` rather than
reimplementing them, and why any new promotion path must keep producing one of
those three shapes.

## Version gate and release tags (`core/version.rs`)

When the repo has a `Cargo.toml` (or, for a Node repo, a `package.json`),
`rf verify` and `rf promote` require the manifest's version on the source
branch to be strictly greater than the target's, and `rf promote` creates an
annotated `vX.Y.Z` tag on the promotion merge commit (skipping an existing tag
rather than erroring); `rf graduate` creates the equivalent `v<X.Y.Z>-dev` tag
on rolling's new tip. A repo with neither manifest — including the dotfiles
repo — gets `VersionStatus::NotApplicable` and skips all of it. Configurable
via `version_gate`, `tag_on_promote`, `tag_on_graduate`, `push_tag`,
`dev_versions`.

**`ManifestKind` is the one place that knows which files.** Everything below
this section narrates the policy against `Cargo.toml`/`Cargo.lock`, since
that is where it was built and the narrative is clearest against one concrete
shape — but every mention of either file name is really
`ManifestKind::Cargo.manifest()`/`.lockfile()`, and the same rule, the same
`Marker`/`Semver`, and the same merge driver apply verbatim to
`ManifestKind::Npm` (`package.json`/`package-lock.json`).

**`Manifest` is a kind plus a directory.** A repo's crate need not sit at the
root — a site's root `package.json` beside a Rust service in `keeper/` is the
real case — so what is versioned is a `version::Manifest` (`keeper/Cargo.toml`,
locking in `keeper/Cargo.lock`), not a bare kind. `version::Selection`, which
the `version_manifest` key resolves to (`Config::manifests`/`manifests_at`),
finds them: `Auto` discovers every *tracked* manifest (`git ls-files` in the
working tree, `git ls-tree` at a ref) with a readable version, `Kind` narrows
that to one kind, and `Paths` names them outright. A manifest with no readable
version — a tooling-only `package.json`, a member inheriting
`version.workspace` — reads the same as one that is absent, never as
`Unreadable`. Every list comes back in `Manifest::precedence` order —
shallowest first, then Cargo before npm — and the first is what names the
release tag (`tag_release` takes the worst check, which on a tie is the first)
and what the single-version displays read (`Config::version`). That order keeps
every Cargo-only repo's tags unchanged and makes a root site, not a nested
service, name a release. Every `version` free function that reads, compares or
writes (`read_version`, `version_at`, `check`, `check_all`, `check_against`,
`write_version`) takes the `Manifest` it is about; nothing in `version` detects
on its own any more. A comparison between two refs covers the manifests found
at *either* (`Selection::manifests_between`), since a branch may add one. The
one thing the selection does not reach is the merge-driver subprocess, which
has no `Config` at all and matches `Cargo.toml`/`package.json` by file name at
any depth — harmless, since the driver's job is only to settle a version-line
conflict on whichever files a merge actually touches, and the attribute lines
`wire_version_merge_driver` writes name bare file names for the same reason.
See `docs/proposals/package-json-versioning.md` for the original design. The npm
arm's one structural difference: its manifest/lockfile are JSON,
hand-formatted, so reading and rewriting goes through a small byte-level
scanner (`version::json_string_at`) instead of the `toml` crate, and a
version-only lockfile refresh needs no toolchain invoked at all (unlike
Cargo's best-effort `cargo update --workspace`), since an npm root version
change implies nothing else in the lockfile. (The proposal's claim that npm
orders a dev marker the same way `Semver`'s derived `Ord` does only holds
for "below the bare release" — semver prerelease identifiers compare
lexically, so npm itself would rank `-dev` below `-roll9`, the reverse of
`Ord`'s `Roll(_) < Dev`. This never matters to `rf`: its own `Ord` is what
every gate and comparison here actually uses, and a dev marker never reaches
a tool that would apply npm's ordering to it.)

The gate and the tag are per promotion *step*, not per invocation: a per-roll
promotion compares each roll's graduation commit against stable as that step is
reached, and tags each merge it makes. The two routes land a needed bump in
different places, because only one of them has a branch to put it on. The
whole-rolling route commits the bump on rolling *before* merging, so it rides in
with everything else. A per-roll step merges a commit that already exists on
rolling, so its bump is written into the **staged merge tree** ahead of the
gates and committed as part of the promotion merge (`run_promote_step`'s
`in_merge_bump`) — stable still only receives merge commits. Because that leaves
stable one commit ahead of rolling with a higher version, `ops::promote` then
merges stable back into rolling, exactly as a landed hotfix does; otherwise the
next whole-rolling promotion would read as LOWER.

## Dev markers and finalizing a release (`core/version.rs`, `core/merge_driver.rs`)

A `Semver` carries one of three `Marker`s: `Roll(n)` on a roll branch
(`0.2.4-roll9`), `Dev` on rolling (`0.2.4-dev`, its steady state once
`dev_versions` is on), or `None` on stable. `Marker`'s variants are declared in
that order on purpose — `Roll(_) < Dev < None` is a derived `Ord`, so a release
always outranks `-dev`, which always outranks any `-roll<N>` of the same
numbers; reordering the variants would silently flip the promotion gate's
sense. `Semver`'s own `Ord` is then also derived, comparing
`(major, minor, patch, marker)` in that field order, so the numbers dominate
the marker exactly as the gate needs.

The merge driver (`core::merge_driver::resolve`, wired up by `rf init` and
before every `rf` merge) states one rule for every direction the crate's own
version gets merged — `Cargo.toml`'s `version` line and the same value in
`Cargo.lock`'s own `[[package]]` entry alike: **keep `ours`'s marker; take the
higher of the two sides' numbers.** It is correct
as-is for `[i]`/`[I]`/`rf update` (a roll's own `-roll<N>` is already set by
`rf start`, so "ours" already carries the right marker going in). `ops::graduate`
does **not** use it, though — the very first graduation ever, rolling has never
worn `-dev`, so "keep ours's marker" would just carry `None` forward. Instead
`ops::graduate` computes its own answer — the higher of the two numbers,
unconditionally marked `-dev` (or bare, with `dev_versions` off) regardless of
what either side's marker was — and forces it into the staged tree itself
(`reconcile_staged_version`, the same fix that already exists for the far more
common "only the roll changed the line" trivial case the driver never even
sees). Once rolling has graduated once, its own `ours` marker *is* `-dev`, so
the driver's generic rule and `ops::graduate`'s own computation agree from then
on — the special-casing matters only for bootstrapping.

**Making a version-only conflict impossible.** A driver that only covers one
of the two files, or that is only configured in clones that happened to run
`rf init`, still lets a marker-vs-marker merge stop — which is exactly what
happened to `rf integrate` from one roll into another: the lockfile repeated
both markers, and the clone had never had the driver configured at all. Three
layers close that, each covering a gap in the one before:

1. **Both files.** `merge_driver::VersionFile` is `Manifest` or `Lockfile`;
   git passes `%P` so the driver knows which. In the lockfile only the
   `[[package]]` entry named after `Cargo.toml`'s `package.name` *with no
   `source` key* is touched (`version::replace_lock_package_version`) — a
   registry crate never has an empty source, and an ambiguous match counts as
   none. The driver doctors *all three* sides (ancestor too) to the resolved
   value before `git merge-file`, so the line is unchanged everywhere and
   cannot crowd an edit on a neighbouring line into a conflict; whatever still
   conflicts is real. Every version rewrite also syncs that lockfile entry
   directly (`ops::sync_lockfile_own_entry`, ahead of the best-effort `cargo
   update`), so the two files never drift apart when cargo cannot run.
2. **Wired whenever `rf` merges.** `ops::wire_version_merge_driver` writes the
   attribute lines to the clone's own `info/attributes` (via `git rev-parse
   --git-path`, shared by linked worktrees) and the driver command to local
   git config — both clone-local, neither in the tree. `run_merge`,
   `merge_gated` and `ops::integrate` call it quietly before merging, so every
   `rf` merge (integrate, `[i]`/`[I]`, update, graduate, promote, hotfix land)
   is covered on a clone that never ran `rf init`. `info/attributes` rather
   than a committed `.gitattributes` because the latter applies only on
   branches that carry it, and writing it lazily would leave an uncommitted
   file on whatever happened to be checked out.
3. **Settled in-process.** If git stops anyway — `rf` not on the `PATH` git
   sees, a read-only config — `ops::settle_version_only_conflicts` reads the
   index's conflict stages (`:1:`/`:2:`/`:3:`) for every unmerged path and
   runs the same `merge_driver::merge_texts`. It is all-or-nothing: any
   unmerged path that is not a version file, or that still conflicts with the
   version line agreed, and it touches nothing. `run_merge`/`ops::integrate`
   then commit (`--cleanup=strip`, to drop git's `# Conflicts:` comment);
   `merge_gated` just carries on to its gates, since a settled merge is
   indistinguishable from a clean `--no-commit` one — which is also why
   graduation's `reconcile_staged_version` still has the last word.

A dev marker of either kind must never reach stable, and is refused **before**
the numbers are compared, not by them: `0.2.5-roll9`/`0.2.5-dev` are
numerically above `0.2.4`, so a comparison alone would promote them — and then
tag them as-is. `VersionStatus::DevVersion` is this refusal. `rf verify` and a
non-final `rf promote` hit it directly; a *final* `rf promote` avoids it by
finalizing first (below), which is why `version::check_against` exists
alongside `check` — it takes an already-resolved head rather than reading the
branch fresh, so the gate can be run against the finalized value without
pretending the raw commit says something it doesn't.

**Finalizing.** `rf promote` asks "is this final?" before anything else
(`confirm_final_promotion` in `main.rs`; `--final` answers just this question,
`--yes` answers it along with everything else, an unattended run with neither
fails). Declining aborts the whole command. Confirming doesn't itself write
anything — it only permits `resolve_version_gate` to, which defers the actual
strip until it knows a promotion will proceed: the finalized value (rolling's
version with its marker dropped) is what the gate is evaluated against from the
start, but the `chore(release): finalize X.Y.Z for promotion` commit that
actually drops it is deferred until the function is past every early-return
that doesn't promote (Lower, an unresolvable bump), landing either at the
"already satisfied" return or immediately before the bump commit. A promotion
that ultimately fails (no bump resolved, no `--force`) therefore never leaves
rolling finalized with nothing to show for it, the same property `apply_version_bump`
already had for the bump itself.

A `--roll` step needs the same strip but has no branch to commit it on — it
merges a commit that already exists on rolling — so `run_promote_step`
generalizes the same staged-tree mechanism `in_merge_bump` already used for a
numeric bump: `raw_head` (the graduation commit's own `Cargo.toml`, still
`-dev`) and `finalized_head` (the same, marker dropped) are both read before
the gate runs; the gate itself runs against `finalized_head` via
`check_against`; and whatever must actually land — the bumped value if one was
computed, otherwise the finalized one if that differs from `raw_head` — is
written into the staged tree the same way a bump already was. A repo with
`dev_versions` off, or a graduation that was already bare, computes no write at
all and is byte-identical to before this existed.

## Per-roll promotion

`rf promote --roll <branch>` (and `[p]` on a roll row in the TUI) promotes one
graduated roll by advancing stable to **that roll's graduation merge on rolling**
— never by merging the roll branch into stable. The invariant in
[invariants.md](invariants.md) therefore still holds: the merge source is always a
commit on rolling. The consequence is that promoting a roll necessarily carries
whatever graduated ahead of it, so promotion order is graduation order and
dependencies are satisfied for free.

Each `--roll` is a separate merge behind a separate gate run; promoting the whole
rolling branch is a single merge behind a single gate run.

Carrying earlier graduations is therefore structural, not a bug — but it is not
what "promote this roll" sounds like, so it is *disclosed*: `plan_roll_steps`
fills each step's `carried` list (via `fill_carried_rolls`), and
`ops::preview_roll_promotion` hands that plan to the CLI and the TUI so the
confirmation can state it before any merge happens. The baseline for a step is
the **previous step's merge source**, not stable's tip when the command started
— otherwise `--roll a --roll b` would report `a` as something `b` dragged along,
when `a` had its own step. `carried` is disclosure only: nothing decides what to
merge from it, so a git call that cannot answer omits a line rather than
changing the promotion.

Promotion gates run against the **staged merge result**, not the pre-merge
worktree: `merge_gated` stages `git merge --no-ff --no-commit`, runs the gates,
and commits only if they pass. This is why a gate that rewrites tracked files
aborts the promotion — `git commit` would drop those changes and record a merge
whose content the gates never saw. Graduation still uses `run_merge`, which
merges and commits in one step.

## Roll graph column (`tui/rolls.rs`)

The leftmost table column (right after the current-branch chevron, left of
`#`) shows two fixed lanes — main, then rolling — rather than a dynamic
multi-lane `git log --graph` layout. `graph_glyphs(&RollState) -> (char,
char)` is a pure mapping from state to the `(main_lane, rolling_lane)` glyph
pair; `base_graph_glyphs`/`hotfix_graph_glyphs` give the same shape for the
pinned base rows and hotfix rows:

| row | main lane | rolling lane |
|---|---|---|
| stable (base row) | `●` | ` ` |
| rolling (base row) | `│` | `●` |
| `Active` | `│` | `○` |
| `Blocked` | `│` | `◌` |
| `Diverged` | `│` | `◐` |
| `Reverted` | `│` | `↺` |
| `Graduated` | `│` | `●` |
| `Promoted` | `●` | `●` |
| `Demoted` | `◐` | `●` |
| hotfix, open | `│` | `○` |
| hotfix, landed | `●` | `●` |

**Deliberately not a dependency graph.** A roll that integrated another
(`[i]`) already has a home for that fact — the `deps`/`dependants` columns and
their `⚠` stale markers (see [Dependency detection](#dependency-detection-coredependenciesrs)
above) — so this column does not draw crossing lines between arbitrary rows
for it. Two reasons: the `branch` column already "has nothing to spare" for a
wider deps column, and true lane packing needs unbounded width in the
pathological case (a long chain of integrations), which a fixed two-column
budget cannot offer. This column re-renders facts `RollState` already carries
spatially — `●` closer to main reads as "more settled" — it does not add new
ones. A future roll that wants real integration lines needs a new design, not
an extension of this table: that would be a genuine multi-lane layout problem,
not a glyph lookup.

TUI-only: there is no plain-table or `--json` equivalent, the same scoping the
existing columns already apply to narrow terminal real estate.
