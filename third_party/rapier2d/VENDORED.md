# Vendored: rapier2d 0.36.1

- Upstream: https://github.com/dimforge/rapier (`crates/rapier2d`), crate `rapier2d` on crates.io
- Version: `0.36.1`, the package as published on crates.io
  (sha256 of `rapier2d-0.36.1.crate`, the `checksum` Cargo.lock held for it:
  `b73d84c8e78f4fbd46fb5c800bbdb15cad6ef2bd517de6a4d31fe60edd838f8d`).
  The package's `.cargo_vcs_info.json` names upstream commit
  `475caa3ff4646fd9a796b67d14116256f4962bc7`, marked dirty: the published sources are the reference,
  not that commit.
- Licence: Apache-2.0 (`license` in `Cargo.toml`; text in `LICENSE`, see patch 2).
- Used through `[patch.crates-io]` in the root `Cargo.toml`; the dependency stays
  `rapier2d = "=0.36.1"` with `serde-serialize` and `enhanced-determinism`. Cargo.lock then has no
  `source`/`checksum` for it. The folder is in `[workspace] exclude`: it is a plain path
  dependency, not a workspace member, so `cargo fmt`, `cargo clippy --workspace` and
  `cargo test --workspace` leave it alone (no `#![allow(clippy::all)]` needed, unlike sokol-rust),
  and it keeps the dependency optimisation level (`[profile.dev.package."*"]`).

Why it is vendored: gv_physics reports the load of every joint (docs/systems/physics.md, "Joint
load"), and rapier does not keep what that needs. `ImpulseJoint::impulses` are the multipliers
of orthogonalized rows, in an order that differs between rapier's scalar and wide constraint
builders; without the rows' jacobians they are not a force or a torque.

## Local patches

1. Packaging. `Cargo.toml` is the published (normalized) manifest without its 44 `[[test]]`
   entries and its 4 `[dev-dependencies.*]` tables; `tests/`, `Cargo.lock`, `Cargo.toml.orig`,
   `.cargo_vcs_info.json` and `.cargo-ok` are not vendored. The package has no examples or
   benches. `src/` and `README.md` are the published files, `src/` with patches 3 and 4.
2. `LICENSE` added. The published package ships no licence file. This is the Apache License 2.0
   text as dimforge's `nalgebra` 0.35.0 package ships it (same author and licence, sha256
   `ceacfa4d7fa67df64ab09a56fe248c50a3bfc9bc00374d69bd74ad763b14b89c`).
3. The applied impulse of a joint (every changed place is marked `[gravivarg patch]`; 7 files,
   128 lines added, 4 of them blank, 6 removed):
   - `src/dynamics/joint/impulse_joint/impulse_joint.rs`: new `JointAppliedImpulse { linear,
     angular, stamp, arm }` and the field `ImpulseJoint::applied` (serialized with the joint,
     without `arm`). `linear` and `angular` are the impulse the joint gave its second body in
     the last solver substep it was solved in (`num_solver_iterations` substeps make one step),
     `angular` about the point the solver takes as that body's origin: its centre of mass, or
     the world origin when body 2 is fixed. `stamp` changes whenever the solver rewrites the
     value, so a reader can tell a joint that was solved from one that was skipped (asleep,
     disabled) without borrowing the joint set mutably (`ImpulseJointSet::get_mut` marks the
     joint modified and invalidates the solver's cached layout). `arm` goes from that origin
     to the joint's anchor on body 2, in world axes, with the body where it was when the
     solver pass began; a reader needs it to move `angular` to the anchor and would otherwise
     have to visit every joint before every step to note it. It is `serde(skip)`: the bytes of
     a serialized joint are those of the first version of this patch, and a restored joint has
     a zero arm until it is solved again (its stamp tells a reader that it has not been).
   - `src/dynamics/joint/impulse_joint/mod.rs`: exports `JointAppliedImpulse`.
   - `src/dynamics/joint/impulse_joint/impulse_joint_set.rs`: `insert` initializes the field.
   - `src/dynamics/solver/joint_constraint/joint_velocity_constraint.rs`: both
     `writeback_impulses` (scalar rows, and wide rows per lane) add `-lin_jac * impulse` and
     `-ang_jac2 * impulse` of every row (locked axis, limit, motor, coupled rows such as a
     rope's) to the joint's `applied`. That is what `solve_generic` applied to body 2: the
     jacobians are the raw ones as the orthogonalization left them, `ii_ang_jac2` being the
     inverse inertia times `ang_jac2`. A wide chunk with fewer than 4 joints repeats its first
     joint in the spare lanes; that joint is counted once.
   - `src/dynamics/solver/joint_constraint/any_joint_constraint.rs`: `begin_applied_impulse`
     (zero the value, next stamp, the arm) for the joints of a row. It takes the body set to
     read body 2's pose and centre of mass, and the joints of the row begun before, so that
     the arm is worked out once per joint and not once per row (a weld has three rows; the
     stamp still advances once per row, as it did, because it is serialized).
   - `src/dynamics/solver/joint_constraint/joint_constraints_set.rs`: `writeback_impulses`
     (which now takes the body set) first calls `begin_applied_impulse` for every row, then
     writes the rows back as before. The reset has to happen there: the solver caches its
     joint layout between steps.
   - `src/dynamics/solver/staged_island_solver/worker.rs`: passes the body set to
     `writeback_impulses`. The bodies are only read there, and they still hold the poses the
     pass began with: the solver works on its own copies and writes `next_position` later.

   Not covered: joints on multibody links (generic rows, `generic_joint_constraint.rs`), which
   gv_physics never creates, and 3D (the wide part is written for `dim2`; this is rapier2d only).

   The patch changes no simulation result: nothing reads `applied` inside rapier. It does change
   the serialized `ImpulseJoint`, and with it the bytes of `physics.World`. rapier's version
   string does not show that, so gv_physics' `STATE_FORMAT` was bumped with it (4 → 5). The
   arm, added later, changed neither (it is not serialized): every golden hash stayed.

   Cost of the arm, measured in gv_physics' dev profile with 1000 awake joints: 13–40 ns per
   joint per tick with 8 physics steps a tick, about 5 ns with one; nothing for a joint that
   is not solved.

   Tests: `crates/gv_physics/tests/joint_load.rs` (analytic loads on scalar and wide rows,
   natively and as wasm) and `crates/gv_physics/tests/mechanics.rs` (loads in scenes where
   nothing is centred, so a wrong arm shows; golden hashes of the measured bits).

4. The island edits a joint set keeps for the next step (every changed place is marked
   `[gravivarg patch]`; 2 files, 50 lines added, 5 of them blank, none removed):
   - `src/dynamics/joint/impulse_joint/impulse_joint_set.rs`: new `PendingIslandEdits`
     (serializable, opaque) and `ImpulseJointSet::has_pending_island_edits`,
     `pending_island_edits` (a copy) and `set_pending_island_edits`. They read and write
     `island_events` (the `Link`/`Unlink` of every joint inserted, removed or rewired since the
     last step, in order), `modified_joints` and `all_joints_modified` (joints accessed mutably,
     whose links the step refreshes first): three fields that are `serde(skip)`, and that the
     step's user-change phase drains (`pipeline/physics_pipeline/substep.rs`:
     `flush_modified_joints`, then the loop over `island_events`).
   - `src/dynamics/joint/impulse_joint/mod.rs`: exports `PendingIslandEdits`.

   Why: a joint set serialized between an edit and the next step loses those fields, and the
   restored island manager then keeps the link of a joint that is gone (rapier's
   `assert_consistent` fails some hundred steps later in a debug build; without it the islands
   are silently wrong) or never links a joint made between two bodies it already knew.
   gv_physics writes the value after its payload when it is not empty and gives it back after
   reading (`STATE_FORMAT_EDITS` = 6 in `crates/gv_physics/src/state.rs`;
   docs/systems/physics.md, "A sync that no step follows").

   Why the events are saved and not applied when the edit is made: `Link` needs both bodies to
   be island members, and a body inserted since the last step becomes one only in the step's
   body pass, which runs before the events. Applied earlier, the link of a new body would be
   dropped (`link_joint` records nothing between two non-members), and the order of wake-ups
   and island merges would change for every world that is edited between two steps. Saving
   the queue changes nothing in a step.

   The patch changes no simulation result and no byte of a serialized joint set: every golden
   hash stayed. Not covered: `MultibodyJointSet::island_chain_events` and
   `SoftBodySet::island_events` (with the soft-body adjacency), which are skipped the same
   way; gv_physics creates no multibody joint and no soft body.

   Tests: `crates/gv_physics/tests/state.rs`
   (`a_sync_that_no_step_follows_leaves_nothing_outside_the_snapshot`,
   `a_world_restored_after_a_sync_that_removed_joints_steps_on`,
   `the_pending_island_edits_have_one_encoding`) and the layout pin in `state.rs`.

## Updating

1. Unpack the new `rapier2d` package from crates.io next to this folder, replace `src/`,
   `README.md` and `Cargo.toml`, and redo patch 1 (drop `[[test]]` and `[dev-dependencies.*]`).
2. Re-apply patches 3 and 4: `grep -rn "gravivarg patch" src/` on the old copy lists every place.
   For patch 4, check which fields of `ImpulseJointSet` are `serde(skip)` and drained by the
   step: all of them belong in `PendingIslandEdits` (a new one changes its layout: give
   `STATE_FORMAT_EDITS` another number; the pin in `state.rs` says when). For patch 3, check
   against the new solver that the write-back is still the only place row impulses leave the
   solver, that `solve_generic` still applies `-lin_jac * impulse` and `-ii_ang_jac2 * impulse` to
   body 2, and how a fixed body's frame is given to the solver
   (`GenericJoint::transform_to_solver_body_space`); the arm in `begin_applied_impulse` and
   gv_physics' `joint_arm` (sync.rs), which are the same formula, depend on the last one. Check
   too that the body set still holds the pre-step poses when the impulses are written back.
3. Set the new version in the root `Cargo.toml` (`=x.y.z`) and here, with the new checksum.
4. Bump `STATE_FORMAT` in `crates/gv_physics/src/state.rs` (a rapier bump changes the save format
   anyway; CLAUDE.md) and update the golden hashes it names.
5. `cargo test -p gv_physics`, `cargo wtest -p gv_physics`, then `cargo xtask check`. If a number
   in `joint_load.rs` is off, the patch is wrong for the new solver: fix the patch.
