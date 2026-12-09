use crate::dynamics::{GenericJoint, ImpulseJointHandle, RigidBodyHandle};
use crate::math::{AngVector, SpatialVector, Vector};

/// [gravivarg patch] The impulse a joint applied to its second body the last time the solver
/// wrote its impulses back: the sum over every row of the joint (locked axes, limits, motors)
/// of what that row did to body 2 in the last solver substep (`num_solver_iterations` of them
/// make one step; with joint warm-starting off, each starts its rows from zero).
///
/// Unlike [`ImpulseJoint::impulses`], which are multipliers of orthogonalized rows in an order
/// that depends on the constraint builder, this is a physical quantity: divide it by the
/// substep length (`dt / num_solver_iterations`) to get a force and a torque. Body 1 received
/// the opposite linear impulse.
///
/// Not written for a joint attached to a multibody link (generic constraint rows).
#[cfg_attr(feature = "serde-serialize", derive(Serialize, Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct JointAppliedImpulse {
    /// Linear impulse applied to body 2, world space.
    pub linear: Vector,
    /// Angular impulse applied to body 2 about the point the solver takes as its origin: its
    /// center of mass, or the world origin when body 2 is fixed (a fixed body has no solver
    /// body, see `GenericJoint::transform_to_solver_body_space`).
    pub angular: AngVector,
    /// Changes every time the solver rewrites this value (wrapping; compare for equality
    /// only). A joint that was not solved in a step (disabled, or a body asleep) keeps both
    /// the value and the stamp.
    pub stamp: u32,
    /// From the point `angular` is taken about to the joint's anchor on body 2
    /// (`local_frame2`), world axes, with body 2 where it was when the solver pass that wrote
    /// this value began: `angular - arm × linear` is the angular impulse about the anchor.
    /// Written with the value; not serialized (zero until the joint is solved again).
    #[cfg_attr(feature = "serde-serialize", serde(skip))]
    pub arm: Vector,
}

impl JointAppliedImpulse {
    /// Starts a new measurement: zero impulse, next stamp, the arm of this solver pass.
    #[inline]
    pub(crate) fn begin(&mut self, arm: Vector) {
        *self = Self {
            stamp: self.stamp.wrapping_add(1),
            arm,
            ..Self::default()
        };
    }
}

#[cfg_attr(feature = "serde-serialize", derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
/// An impulse-based joint attached to two bodies.
pub struct ImpulseJoint {
    /// Handle to the first body attached to this joint.
    ///
    /// Kept crate-private so the attached bodies can only be changed via
    /// [`ImpulseJointSet::set_bodies`], which also updates the interaction
    /// graph and island-manager bookkeeping. Read it through
    /// [`ImpulseJoint::body1`].
    pub(crate) body1: RigidBodyHandle,
    /// Handle to the second body attached to this joint. See
    /// [`ImpulseJoint::body1`] for why this is not directly writeable.
    pub(crate) body2: RigidBodyHandle,

    /// The joint’s description.
    pub data: GenericJoint,

    /// The impulses applied by this joint.
    pub impulses: SpatialVector,

    /// [gravivarg patch] The impulse this joint applied to its second body in the last solver
    /// substep it was solved in. See [`JointAppliedImpulse`].
    pub applied: JointAppliedImpulse,

    // A joint needs to know its handle to simplify its removal.
    pub(crate) handle: ImpulseJointHandle,

    /// The solver-body index (`active_set_id`) of each attached body, or
    /// `u32::MAX` for a side that is world-attached from the solver's point of
    /// view (fixed or sleeping).
    #[cfg_attr(
        feature = "serde-serialize",
        serde(skip, default = "default_solver_body_ids")
    )]
    pub(crate) solver_body_ids: [u32; 2],
    /// The solver graph color assigned to this joint.
    #[cfg_attr(feature = "serde-serialize", serde(default = "default_solver_color"))]
    pub(crate) solver_color: u8,
}

#[cfg(feature = "serde-serialize")]
fn default_solver_color() -> u8 {
    crate::geometry::contact_pair::SOLVER_COLOR_UNCOLORED
}

#[cfg(feature = "serde-serialize")]
fn default_solver_body_ids() -> [u32; 2] {
    [u32::MAX; 2]
}

impl ImpulseJoint {
    /// Handle to the first body attached to this joint.
    #[inline]
    pub fn body1(&self) -> RigidBodyHandle {
        self.body1
    }

    /// Handle to the second body attached to this joint.
    #[inline]
    pub fn body2(&self) -> RigidBodyHandle {
        self.body2
    }
}
