//! `physics.Settings`: the rapier integration parameters that change simulation results (world
//! length unit, solver iteration counts, CCD substeps, joint warm-starting, contact recycling)
//! and the number of physics steps per tick (`substeps`).
//!
//! A serialized resource (snapshots, state hash), set by NAME like any resource
//! (`world.set_resource`, a scene's `"resources"` section, Lua) or through `physics.settings`.
//! The sync system (Tick 490) copies it into `IntegrationParameters` whenever it differs from what
//! the rapier world uses, so a restored snapshot, a JSON import or a world rebuilt from components
//! always steps with the settings of the resource. Defaults are rapier's defaults.
use crate::components::check;
use gv_core::{JsonSchema, Resource, json};
use rapier2d::prelude::IntegrationParameters;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

/// Valid ranges of the iteration counts (inclusive).
pub const SOLVER_ITERATIONS: (u32, u32) = (1, 64);
pub const INTERNAL_PGS_ITERATIONS: (u32, u32) = (1, 16);
pub const STABILIZATION_ITERATIONS: (u32, u32) = (0, 16);
pub const CCD_SUBSTEPS: (u32, u32) = (0, 16);
pub const SUBSTEPS: (u32, u32) = (1, 8);
/// Valid range of `contact_frequency`, Hz (inclusive).
pub const CONTACT_FREQUENCY: (f32, f32) = (1.0, 1000.0);

fn in_range<'de, D: Deserializer<'de>>(d: D, (lo, hi): (u32, u32)) -> Result<u32, D::Error> {
    let v = u32::deserialize(d)?;
    if (lo..=hi).contains(&v) { Ok(v) } else { Err(D::Error::custom(format!("expected an integer in {lo}..={hi}, got {v}"))) }
}
fn solver_iterations<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    in_range(d, SOLVER_ITERATIONS)
}
fn pgs_iterations<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    in_range(d, INTERNAL_PGS_ITERATIONS)
}
fn stabilization_iterations<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    in_range(d, STABILIZATION_ITERATIONS)
}
fn ccd_substeps<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    in_range(d, CCD_SUBSTEPS)
}
fn substeps<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    in_range(d, SUBSTEPS)
}
fn contact_frequency<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    let v = f32::deserialize(d)?;
    let (lo, hi) = CONTACT_FREQUENCY;
    if (lo..=hi).contains(&v) { Ok(v) } else { Err(D::Error::custom(format!("expected a number in {lo}..={hi}, got {v}"))) }
}

/// `physics.Settings`: rapier integration parameters (names as in rapier's
/// `IntegrationParameters`). Every field is optional; `{}` = rapier defaults. Applied at the next
/// physics sync (Tick 490), or immediately through `physics.settings`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// Size of a typical object in metres (rapier `length_unit`, default 1, must be > 0). Scales
    /// every length tolerance: contact prediction distance (0.02 × unit), allowed penetration
    /// (0.005 ×), max corrective velocity (3 × per second), contact-recycling distance (0.05 ×),
    /// sleep velocity thresholds. Use ~0.05 for centimetre-scale CAD parts (gears with 4 mm teeth):
    /// with 1, contacts between such parts are predicted 2 cm early and recycled across whole teeth.
    #[serde(deserialize_with = "check::positive")]
    pub length_unit: f32,
    /// Constraint-solver iterations per step (rapier `num_solver_iterations`, default 4, 1..=64).
    /// More = stiffer joints and contacts (machinery: 8..12), proportionally slower. Loose
    /// parts that land on several points at once settle better with 1 iteration, several
    /// sweeps (the two fields below) and more `substeps`.
    #[serde(deserialize_with = "solver_iterations")]
    pub num_solver_iterations: u32,
    /// Projected Gauss-Seidel sweeps inside each solver iteration (rapier
    /// `num_internal_pgs_iterations`, default 1, 1..=16).
    #[serde(deserialize_with = "pgs_iterations")]
    pub num_internal_pgs_iterations: u32,
    /// Unbiased stabilization sweeps per solver iteration (rapier
    /// `num_internal_stabilization_iterations`, default 1, 0..=16; 0 = no relax pass).
    #[serde(deserialize_with = "stabilization_iterations")]
    pub num_internal_stabilization_iterations: u32,
    /// Maximum CCD substeps per step (rapier `max_ccd_substeps`, default 1, 0..=16). 0 disables
    /// all continuous collision detection in the world.
    #[serde(deserialize_with = "ccd_substeps")]
    pub max_ccd_substeps: u32,
    /// Warm-start joint impulses from the previous step (rapier `warmstart_joints`, default
    /// false). Helps stiff joint assemblies (gear trains, linkages) converge.
    pub warmstart_joints: bool,
    /// Reuse the contacts of pairs that barely moved since their last full narrow-phase update
    /// (rapier `contact_recycling`, default true; the distance is 0.05 × length_unit). Turn it off
    /// for precise meshing of small, fast-moving parts.
    pub contact_recycling: bool,
    /// Physics steps per simulation tick (default 1, 1..=8), each over `core.Time.dt / substeps`:
    /// collision detection, the solver and CCD all run that many times, so a body travels that
    /// much less between two collision checks and stacks, piles and meshing parts are solved at
    /// the shorter step. Costs about that many times the step time. Not a rapier parameter:
    /// the step system reads it from this resource every tick.
    #[serde(deserialize_with = "substeps")]
    pub substeps: u32,
    /// How stiff contacts are: the natural frequency in Hz of the spring that pushes two
    /// touching bodies apart (rapier `contact_softness.natural_frequency`, default 30, 1..=1000;
    /// contacts with a fixed body use twice this, as rapier does). A body resting under gravity
    /// g sinks about g / (2π·f)² into what carries it, whatever its size: 0.28 mm at 30 Hz,
    /// 0.017 mm at 120 Hz, and several times that at the bottom of a pile. Raise it for small
    /// parts. The spring is integrated implicitly, so every value is stable; above the solver
    /// rate (substeps × num_solver_iterations / dt) raising it further gains little.
    #[serde(deserialize_with = "contact_frequency")]
    pub contact_frequency: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings::from_params(&IntegrationParameters::default())
    }
}

impl Resource for Settings {
    const NAME: &'static str = "physics.Settings";
}

/// A rejected settings value: which field, why, and what to do.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsError {
    pub field: &'static str,
    pub message: String,
    pub hint: String,
}

impl Settings {
    /// The settings a rapier `IntegrationParameters` currently uses (`substeps`, which rapier
    /// does not hold, is 1).
    pub fn from_params(ip: &IntegrationParameters) -> Settings {
        Settings {
            substeps: 1,
            contact_frequency: ip.contact_softness.natural_frequency,
            length_unit: ip.length_unit,
            num_solver_iterations: ip.num_solver_iterations as u32,
            num_internal_pgs_iterations: ip.num_internal_pgs_iterations as u32,
            num_internal_stabilization_iterations: ip.num_internal_stabilization_iterations as u32,
            max_ccd_substeps: ip.max_ccd_substeps as u32,
            warmstart_joints: ip.warmstart_joints,
            contact_recycling: ip.contact_recycling,
        }
    }

    /// Write these settings into `ip` (all but `substeps`). Returns true if anything changed.
    pub fn apply(&self, ip: &mut IntegrationParameters) -> bool {
        let before = *ip;
        ip.length_unit = self.length_unit;
        ip.num_solver_iterations = self.num_solver_iterations as usize;
        ip.num_internal_pgs_iterations = self.num_internal_pgs_iterations as usize;
        ip.num_internal_stabilization_iterations = self.num_internal_stabilization_iterations as usize;
        ip.max_ccd_substeps = self.max_ccd_substeps as usize;
        ip.warmstart_joints = self.warmstart_joints;
        ip.contact_recycling = self.contact_recycling;
        ip.contact_softness.natural_frequency = self.contact_frequency;
        ip.static_contact_softness.natural_frequency = 2.0 * self.contact_frequency;
        before != *ip
    }

    /// Check every field (the same rules the deserializer enforces), with an actionable hint.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if !(self.length_unit.is_finite() && self.length_unit > 0.0) {
            return Err(SettingsError {
                field: "length_unit",
                message: format!("length_unit must be a finite number > 0, got {}", self.length_unit),
                hint: "length_unit is the size of a typical object in metres: 1 for human-scale bodies (rapier default), \
                       ~0.05 for centimetre CAD parts (gears, beams), 0.01 for millimetre parts"
                    .into(),
            });
        }
        let (lo, hi) = CONTACT_FREQUENCY;
        if !(lo..=hi).contains(&self.contact_frequency) {
            return Err(SettingsError {
                field: "contact_frequency",
                message: format!("contact_frequency must be in {lo}..={hi} Hz, got {}", self.contact_frequency),
                hint: "30 (rapier default); 120..480 for centimetre parts with substeps 4..8 (a resting body sinks g / (2π·f)² into its support)"
                    .into(),
            });
        }
        let counts = [
            ("num_solver_iterations", self.num_solver_iterations, SOLVER_ITERATIONS, "4 (rapier default); 8..12 for machinery"),
            ("num_internal_pgs_iterations", self.num_internal_pgs_iterations, INTERNAL_PGS_ITERATIONS, "1 (rapier default)"),
            (
                "num_internal_stabilization_iterations",
                self.num_internal_stabilization_iterations,
                STABILIZATION_ITERATIONS,
                "1 (rapier default); 0 = no relax pass",
            ),
            ("max_ccd_substeps", self.max_ccd_substeps, CCD_SUBSTEPS, "1 (rapier default); 0 disables CCD"),
            ("substeps", self.substeps, SUBSTEPS, "1 (default); 4..8 for small fast parts, piles and machinery"),
        ];
        for (field, v, (lo, hi), typical) in counts {
            if !(lo..=hi).contains(&v) {
                return Err(SettingsError {
                    field,
                    message: format!("{field} must be in {lo}..={hi}, got {v}"),
                    hint: format!("typical: {typical}"),
                });
            }
        }
        Ok(())
    }

    /// Derived tolerances (metres) that rapier computes from `length_unit`, for diagnostics.
    pub fn derived_json(ip: &IntegrationParameters) -> serde_json::Value {
        json!({
            "prediction_distance": ip.prediction_distance(),
            "allowed_linear_error": ip.allowed_linear_error(),
            "max_corrective_velocity": ip.max_corrective_velocity(),
            "contact_recycle_distance": ip.contact_recycle_distance(),
        })
    }
}
