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
   benches. `src/` and `README.md` are the published files, `src/` with patch 3.
2. `LICENSE` added. The published package ships no licence file. This is the Apache License 2.0
   text as dimforge's `nalgebra` 0.35.0 package ships it (same author and licence, sha256
   `ceacfa4d7fa67df64ab09a56fe248c50a3bfc9bc00374d69bd74ad763b14b89c`).
3. The applied impulse of a joint (every changed place is marked `[gravivarg patch]`; 6 files,
   82 lines added, 4 of them blank, 2 removed):
   - `src/dynamics/joint/impulse_joint/impulse_joint.rs`: new `JointAppliedImpulse { linear,
     angular, stamp }` and the field `ImpulseJoint::applied` (serialized with the joint).
     `linear` and `angular` are the impulse the joint gave its second body in the last solver
     substep it was solved in (`num_solver_iterations` substeps make one step), `angular` about
     the point the solver takes as that body's origin: its centre of mass, or the world origin
     when body 2 is fixed. `stamp` changes whenever the solver rewrites the value, so a reader
     can tell a joint that was solved from one that was skipped (asleep, disabled) without
     borrowing the joint set mutably (`ImpulseJointSet::get_mut` marks the joint modified and
     invalidates the solver's cached layout).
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
     (zero the value, next stamp) for the joints of a row.
   - `src/dynamics/solver/joint_constraint/joint_constraints_set.rs`: `writeback_impulses` first
     calls `begin_applied_impulse` for every row, then writes the rows back as before. The reset
     has to happen there: the solver caches its joint layout between steps.

   Not covered: joints on multibody links (generic rows, `generic_joint_constraint.rs`), which
   gv_physics never creates, and 3D (the wide part is written for `dim2`; this is rapier2d only).

   The patch changes no simulation result: nothing reads `applied` inside rapier. It does change
   the serialized `ImpulseJoint`, and with it the bytes of `physics.World`. rapier's version
   string does not show that, so gv_physics' `STATE_FORMAT` was bumped with it (4 → 5).

Tests: `crates/gv_physics/tests/joint_load.rs` (analytic loads on scalar and wide rows, natively
and as wasm).

## Updating

1. Unpack the new `rapier2d` package from crates.io next to this folder, replace `src/`,
   `README.md` and `Cargo.toml`, and redo patch 1 (drop `[[test]]` and `[dev-dependencies.*]`).
2. Re-apply patch 3: `grep -rn "gravivarg patch" src/` on the old copy lists every place. Check
   against the new solver that the write-back is still the only place row impulses leave the
   solver, that `solve_generic` still applies `-lin_jac * impulse` and `-ii_ang_jac2 * impulse` to
   body 2, and how a fixed body's frame is given to the solver
   (`GenericJoint::transform_to_solver_body_space`); gv_physics' `joint_arm` (sync.rs) depends on
   the last one.
3. Set the new version in the root `Cargo.toml` (`=x.y.z`) and here, with the new checksum.
4. Bump `STATE_FORMAT` in `crates/gv_physics/src/state.rs` (a rapier bump changes the save format
   anyway; CLAUDE.md) and update the golden hashes it names.
5. `cargo test -p gv_physics`, `cargo wtest -p gv_physics`, then `cargo xtask check`. If a number
   in `joint_load.rs` is off, the patch is wrong for the new solver: fix the patch.
