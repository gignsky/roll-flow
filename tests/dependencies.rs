//! Dependency and dependant reporting across the whole roll lifecycle.
//!
//! The regression these guard: `list_rolls` used to compute `deps` only for
//! rolls in state `Active`, so the moment a roll graduated its dependencies —
//! and, by extension, every dependant link pointing at it — silently vanished
//! from `rf status`. A second, quieter bug sat behind it: the dependency scan
//! was bounded by `<stable>..<roll>`, a range that goes empty once the roll is
//! promoted and its tip is contained in stable.
//!
//! So the same two assertions are made three times — active, graduated, and
//! promoted — because each state broke for a different reason.

mod harness;

use harness::Sandbox;

/// Reported `deps` for a roll branch, from `rf list --json`.
fn deps(sb: &Sandbox, branch: &str) -> Vec<u64> {
    numbers(sb, branch, "deps")
}

/// Reported `dependants` for a roll branch, from `rf list --json`.
fn dependants(sb: &Sandbox, branch: &str) -> Vec<u64> {
    numbers(sb, branch, "dependants")
}

/// Reported `stale_deps` for a roll branch, from `rf list --json`.
fn stale_deps(sb: &Sandbox, branch: &str) -> Vec<u64> {
    numbers(sb, branch, "stale_deps")
}

fn numbers(sb: &Sandbox, branch: &str, field: &str) -> Vec<u64> {
    let json = sb.list_json();
    let roll = json
        .as_array()
        .expect("list --json is an array")
        .iter()
        .find(|r| r["branch"] == branch)
        .unwrap_or_else(|| panic!("roll {branch} not listed in {json}"));
    roll[field]
        .as_array()
        .unwrap_or_else(|| panic!("{branch} has no {field} array in {roll}"))
        .iter()
        .map(|n| n.as_u64().expect("roll number"))
        .collect()
}

/// Two rolls where the second integrates the first, so roll 2 depends on roll 1
/// and roll 1 has roll 2 as a dependant. Leaves HEAD on `rolling`.
fn sandbox_with_integration() -> Sandbox {
    let sb = Sandbox::plain();
    sb.init();

    sb.create_roll("alpha", "0611");
    sb.commit_file("alpha.txt", "a\n", "alpha work");

    sb.git(&["checkout", "main"]);
    let out = sb.create_roll("beta", "0612");
    assert!(out.success, "create beta: {}", out.combined());
    sb.commit_file("beta.txt", "b\n", "beta work");

    // roll 2 pulls roll 1 in — the one dependency signal roll-flow trusts.
    let out = sb.rf(&["integrate", "roll/1-0611-alpha"]);
    assert!(out.success, "integrate alpha into beta: {}", out.combined());

    sb.git(&["checkout", "rolling"]);
    sb
}

#[test]
fn active_roll_reports_dependency_and_dependant() {
    let sb = sandbox_with_integration();

    assert_eq!(deps(&sb, "roll/2-0612-beta"), vec![1]);
    assert_eq!(dependants(&sb, "roll/1-0611-alpha"), vec![2]);

    // The relation is not symmetric: alpha integrated nothing, and nothing
    // integrated beta.
    assert!(deps(&sb, "roll/1-0611-alpha").is_empty());
    assert!(dependants(&sb, "roll/2-0612-beta").is_empty());
}

#[test]
fn dependency_and_dependant_survive_graduation() {
    let sb = sandbox_with_integration();

    sb.git(&["checkout", "roll/1-0611-alpha"]);
    assert!(sb.rf(&["graduate"]).success, "graduate alpha");
    sb.git(&["checkout", "roll/2-0612-beta"]);
    assert!(sb.rf(&["graduate"]).success, "graduate beta");

    assert_eq!(
        sb.roll_state("roll/2-0612-beta").as_deref(),
        Some("✓ graduated")
    );
    // This is the reported bug: graduated rolls used to report nothing at all.
    assert_eq!(deps(&sb, "roll/2-0612-beta"), vec![1]);
    assert_eq!(dependants(&sb, "roll/1-0611-alpha"), vec![2]);
}

#[test]
fn dependency_and_dependant_survive_promotion() {
    let sb = sandbox_with_integration();

    sb.git(&["checkout", "roll/1-0611-alpha"]);
    assert!(sb.rf(&["graduate"]).success, "graduate alpha");
    sb.git(&["checkout", "roll/2-0612-beta"]);
    assert!(sb.rf(&["graduate"]).success, "graduate beta");

    sb.git(&["checkout", "rolling"]);
    let out = sb.rf(&["promote", "--yes"]);
    assert!(out.success, "promote: {}", out.combined());

    assert_eq!(
        sb.roll_state("roll/2-0612-beta").as_deref(),
        Some("✓ promoted")
    );
    // `<stable>..<roll>` is empty now that the roll is contained in stable, so
    // this only holds because the scan is anchored at the graduation merge.
    assert_eq!(deps(&sb, "roll/2-0612-beta"), vec![1]);
    assert_eq!(dependants(&sb, "roll/1-0611-alpha"), vec![2]);
}

/// Integrating the rolling branch itself (`[I]` / `rf integrate rolling`) must
/// surface every roll already graduated onto it as a dependency, even though
/// the merge's own subject names rolling, not a roll — the gap this test
/// guards against is `rf integrate rolling` reporting no new dependencies at
/// all.
#[test]
fn integrating_rolling_reports_every_graduated_roll_as_a_dependency() {
    let sb = Sandbox::plain();
    sb.init();

    sb.create_roll("alpha", "0611");
    sb.commit_file("alpha.txt", "a\n", "alpha work");
    assert!(sb.rf(&["graduate"]).success, "graduate alpha");

    sb.git(&["checkout", "main"]);
    sb.create_roll("beta", "0612");
    sb.commit_file("beta.txt", "b\n", "beta work");
    assert!(sb.rf(&["graduate"]).success, "graduate beta");

    sb.git(&["checkout", "main"]);
    sb.create_roll("gamma", "0613");
    sb.commit_file("gamma.txt", "c\n", "gamma work");

    // Bring rolling (with alpha and beta already graduated onto it) into
    // gamma directly, the way `[I]` does.
    let out = sb.rf(&["integrate", "rolling"]);
    assert!(
        out.success,
        "integrate rolling into gamma: {}",
        out.combined()
    );

    let mut got = deps(&sb, "roll/3-0613-gamma");
    got.sort_unstable();
    assert_eq!(got, vec![1, 2]);
    assert_eq!(dependants(&sb, "roll/1-0611-alpha"), vec![3]);
    assert_eq!(dependants(&sb, "roll/2-0612-beta"), vec![3]);
}

/// The false positive the ancestry fallback must not reintroduce: a roll that
/// forks from stable *after* an old roll was promoted already has that roll's
/// commits as ancestors through stable, with no `[I]` merge involved at all.
/// A later, unrelated `[I]` merge on a *different* roll must not read that
/// pre-existing ancestry as a dependency it just acquired — only graduations
/// genuinely new to the merge's own `base..roll` range count.
#[test]
fn integrating_rolling_does_not_claim_a_dependency_already_baked_in_via_stable() {
    let sb = Sandbox::plain();
    sb.init();

    sb.create_roll("alpha", "0611");
    sb.commit_file("alpha.txt", "a\n", "alpha work");
    assert!(sb.rf(&["graduate"]).success, "graduate alpha");
    sb.git(&["checkout", "rolling"]);
    assert!(
        sb.rf(&["promote", "--yes"]).success,
        "promote alpha to stable"
    );

    // beta forks from stable *after* the promotion, so alpha's commit is
    // already its ancestor — unrelated to anything beta merges from rolling.
    sb.git(&["checkout", "main"]);
    sb.create_roll("beta", "0612");
    sb.commit_file("beta.txt", "b\n", "beta work");

    let out = sb.rf(&["integrate", "rolling"]);
    assert!(
        out.success,
        "integrate rolling into beta: {}",
        out.combined()
    );

    assert!(
        deps(&sb, "roll/2-0612-beta").is_empty(),
        "beta's ancestry already contains alpha via stable; the [I] merge introduced nothing new"
    );
    assert!(dependants(&sb, "roll/1-0611-alpha").is_empty());
}

#[test]
fn status_table_shows_both_columns_by_default() {
    let sb = sandbox_with_integration();

    let out = sb.rf(&["status", "--no-tui"]);
    assert!(out.success, "status: {}", out.combined());
    assert!(
        out.stdout.contains("deps") && out.stdout.contains("dependants"),
        "status should show both columns by default: {}",
        out.combined()
    );

    let out = sb.rf(&["status", "--no-tui", "--no-deps"]);
    assert!(out.success, "status --no-deps: {}", out.combined());
    assert!(
        !out.stdout.contains("dependants"),
        "--no-deps should hide the columns: {}",
        out.combined()
    );
}

/// `stale_deps` must be an ancestry check, not a `RollState` lookup: a
/// dependency that keeps gaining commits is stale whether or not it has ever
/// graduated. This is the scenario that matters before merging a batch of
/// dependent rolls against a dependency someone keeps pushing to.
#[test]
fn stale_deps_empty_right_after_integration() {
    let sb = sandbox_with_integration();
    assert!(stale_deps(&sb, "roll/2-0612-beta").is_empty());
}

#[test]
fn active_dependency_that_keeps_moving_is_reported_stale() {
    let sb = sandbox_with_integration();

    // roll/1 gains a commit beta never picked up, and never graduates — it
    // stays `active`. Staleness must not depend on that state transition.
    sb.git(&["checkout", "roll/1-0611-alpha"]);
    sb.commit_file("alpha2.txt", "a2\n", "more alpha work");
    sb.git(&["checkout", "rolling"]);

    assert_eq!(
        sb.roll_state("roll/1-0611-alpha").as_deref(),
        Some("active")
    );
    assert_eq!(stale_deps(&sb, "roll/2-0612-beta"), vec![1]);

    // Visible from the plain table too, not just --json.
    let out = sb.rf(&["list", "--no-tui", "--deps"]);
    assert!(out.success, "list: {}", out.combined());
    assert!(
        out.stdout.contains("1⚠"),
        "a stale dep should carry a ⚠ marker: {}",
        out.combined()
    );
}

#[test]
fn reintegrating_clears_staleness() {
    let sb = sandbox_with_integration();

    sb.git(&["checkout", "roll/1-0611-alpha"]);
    sb.commit_file("alpha2.txt", "a2\n", "more alpha work");
    sb.git(&["checkout", "roll/2-0612-beta"]);
    let out = sb.rf(&["integrate", "roll/1-0611-alpha"]);
    assert!(
        out.success,
        "re-integrate alpha into beta: {}",
        out.combined()
    );
    sb.git(&["checkout", "rolling"]);

    assert!(stale_deps(&sb, "roll/2-0612-beta").is_empty());
}

// ── A roll cut from rolling inherits rolling's graduations ────────────────────
//
// The regression these guard (ready-room roll 50): a roll branched from the
// rolling branch, not from stable, carries rolling's own first-parent history —
// every `Graduate roll/N-… into rolling` merge that landed before it was cut.
// Those subjects name rolls the new roll never integrated, so the dependency
// scan used to report all of them as dependencies, including rolls long since
// promoted and pruned, or whose numbers were reused. `rf graduate` then refused
// with "depends on roll N, which does not exist" and wanted `--force`.

/// Roll 1 graduated onto rolling; roll 2 is then cut from `rolling` (not from
/// `main`) and has done nothing but its own work. Leaves HEAD on `rolling`.
fn sandbox_with_roll_cut_from_rolling() -> Sandbox {
    let sb = Sandbox::plain();
    sb.init();

    sb.create_roll("alpha", "0611");
    sb.commit_file("alpha.txt", "a\n", "alpha work");
    assert!(sb.rf(&["graduate"]).success, "graduate alpha");

    sb.git(&["checkout", "rolling"]);
    sb.git(&["checkout", "-b", "roll/2-0612-beta"]);
    sb.commit_file("beta.txt", "b\n", "beta work");
    sb.git(&["checkout", "rolling"]);
    sb
}

#[test]
fn a_roll_cut_from_rolling_does_not_depend_on_rolls_graduated_before_it() {
    let sb = sandbox_with_roll_cut_from_rolling();

    assert!(deps(&sb, "roll/2-0612-beta").is_empty());
    assert!(dependants(&sb, "roll/1-0611-alpha").is_empty());
}

#[test]
fn a_graduated_roll_whose_branch_is_gone_is_no_phantom_dependency() {
    let sb = sandbox_with_roll_cut_from_rolling();
    // Roll 1 promoted and pruned, or its number reused: nothing named roll/1 is left.
    sb.git(&["branch", "-D", "roll/1-0611-alpha"]);

    assert!(deps(&sb, "roll/2-0612-beta").is_empty());
    assert_eq!(sb.roll_state("roll/2-0612-beta").as_deref(), Some("active"));
}

#[test]
fn a_real_integration_still_counts_in_a_roll_cut_from_rolling() {
    let sb = sandbox_with_roll_cut_from_rolling();
    sb.git(&["checkout", "main"]);
    sb.create_roll("gamma", "0613");
    sb.commit_file("gamma.txt", "g\n", "gamma work");
    sb.git(&["checkout", "roll/2-0612-beta"]);
    let out = sb.rf(&["integrate", "roll/3-0613-gamma"]);
    assert!(out.success, "integrate gamma into beta: {}", out.combined());
    sb.git(&["checkout", "rolling"]);

    assert_eq!(deps(&sb, "roll/2-0612-beta"), vec![3]);
}
