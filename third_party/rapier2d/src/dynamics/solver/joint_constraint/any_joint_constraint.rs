use crate::dynamics::JointGraphEdge;
use crate::dynamics::solver::joint_constraint::generic_joint_constraint::GenericJointConstraint;
use crate::dynamics::solver::joint_constraint::joint_velocity_constraint::JointConstraint;
use crate::math::Real;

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
    /// not measured.
    pub fn begin_applied_impulse(&mut self, joints_all: &mut [JointGraphEdge]) {
        match self {
            Self::Rigid(c) => joints_all[c.joint_id[0]].weight.applied.begin(),
            Self::SimdRigid(c) => {
                for joint_id in c.joint_id {
                    joints_all[joint_id].weight.applied.begin();
                }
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
