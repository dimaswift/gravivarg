use crate::dynamics::{ImpulseJoint, JointGraphEdge, RigidBodySet};
use crate::dynamics::solver::joint_constraint::generic_joint_constraint::GenericJointConstraint;
use crate::dynamics::solver::joint_constraint::joint_velocity_constraint::JointConstraint;
use crate::math::{Real, Vector};

use crate::math::{SIMD_WIDTH, SimdReal};

#[derive(Debug)]
pub enum AnyJointConstraintMut<'a> {
    Generic(&'a mut GenericJointConstraint),
    Rigid(&'a mut JointConstraint<Real, 1>),
    SimdRigid(&'a mut JointConstraint<SimdReal, SIMD_WIDTH>),
}

impl AnyJointConstraintMut<'_> {
    /// [gravivarg patch] Starts a new `ImpulseJoint::applied` measurement on the joint(s) of
    /// this row; `writeback_impulses` then adds every row up. Generic (multibody) rows are
    /// not measured. `last` holds the joints of the row begun before this one (start a pass
    /// with `[usize::MAX; SIMD_WIDTH]`): a joint's rows follow each other, and its arm is
    /// worked out for the first of them only.
    pub fn begin_applied_impulse(
        &mut self,
        joints_all: &mut [JointGraphEdge],
        bodies: &RigidBodySet,
        last: &mut [usize; SIMD_WIDTH],
    ) {
        // From the solver's origin of body 2 (its centre of mass, or the world origin when it
        // is fixed) to the joint's anchor on it. The bodies still hold the poses this solver
        // pass began with: the solver writes `next_position` only.
        let begin = |joint: &mut ImpulseJoint, known: bool| {
            let arm = if known {
                joint.applied.arm
            } else {
                let anchor = joint.data.local_frame2.translation;
                match bodies.get(joint.body2) {
                    Some(b2) if b2.is_fixed() => b2.position().transform_point(anchor),
                    Some(b2) => b2
                        .position()
                        .rotation
                        .transform_vector(anchor - b2.mass_properties().local_mprops.local_com),
                    None => Vector::ZERO,
                }
            };
            joint.applied.begin(arm);
        };
        match self {
            Self::Rigid(c) => {
                let joint_id = c.joint_id[0];
                begin(&mut joints_all[joint_id].weight, last.contains(&joint_id));
                *last = [joint_id; SIMD_WIDTH];
            }
            Self::SimdRigid(c) => {
                for joint_id in c.joint_id {
                    begin(&mut joints_all[joint_id].weight, last.contains(&joint_id));
                }
                *last = c.joint_id;
            }
            Self::Generic(_) => {}
        }
    }

    pub fn writeback_impulses(&mut self, joints_all: &mut [JointGraphEdge]) {
        match self {
            Self::Rigid(c) => c.writeback_impulses(joints_all),
            Self::Generic(c) => c.writeback_impulses(joints_all),
            Self::SimdRigid(c) => c.writeback_impulses(joints_all),
        }
    }
}
