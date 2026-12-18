-- build.luau: the ragdoll robot, built in the workshop as an agent built it (gv-mcp code mode:
-- MCP `run {code}` with this file's text, on an engine that booted the workshop).
-- Needs the controller at core:/scripts/motor_keys.lua (this folder's motor_keys.lua copied
-- into packages/core/scripts/, or written with machine.write_script: see README.md).
--
-- Side view: the far leg (thigh layer 3, calf and foot layer 2) and the near leg (thigh 5,
-- calf and foot 6) on layers of their own, so they pass each other; torso and gear head on
-- layer 4; arms on free axles (layers 3 and 5). Motors (0.02 N·m) at the hips and knees.
-- Every part is named by its role: the controller finds its motors by these names.

local X = -0.06 -- where it stands (the middle of the view is x 0)
local T = 0.02 -- motor torque while driven, N·m
local R, g = math.pi / 2, 0.0005 -- upright; a gap so parts do not start touching

local foot_y = 0.0055 + g -- rod_7 feet on the bench (half thickness 5.5 mm)
local foot_top = foot_y + 0.0055
local calf_y = foot_top + g + 0.026 -- rod_5: holes 20 mm either side of the middle
local knee = calf_y + 0.020
local thigh_y = knee + 0.020
local hip = thigh_y + 0.020
local torso_y = hip + 0.030 -- rod_7: holes 30 mm either side
local shoulder = torso_y + 0.030
local top = torso_y + 0.036
local head_y = top + g + 0.0145 -- gear_12, 14.5 mm radius
local arm_y = shoulder - 0.020

local function part(kind, x, y, layer, rot, name)
	local r = build.spawn({ kind = kind, pos = { x, y }, layer = layer, rot = rot })
	gv.set(r.entity, "core.Name", name)
	return r.entity
end

local B = {}
B.foot_l = part("rod_7", X, foot_y, 2, 0, "foot_l")
B.calf_l = part("rod_5", X, calf_y, 2, R, "calf_l")
B.thigh_l = part("rod_5", X, thigh_y, 3, R, "thigh_l")
B.arm_l = part("rod_5", X, arm_y, 3, R, "arm_l")
B.torso = part("rod_7", X, torso_y, 4, R, "torso")
B.head = part("gear_12", X, head_y, 4, 0, "head")
B.thigh_r = part("rod_5", X, thigh_y, 5, R, "thigh_r")
B.arm_r = part("rod_5", X, arm_y, 5, R, "arm_r")
B.calf_r = part("rod_5", X, calf_y, 6, R, "calf_r")
B.foot_r = part("rod_7", X, foot_y, 6, 0, "foot_r")

joint.make({ kind = "weld", a = B.foot_l, b = B.calf_l, at = { X, foot_top + 0.00025 } })
joint.make({ kind = "weld", a = B.foot_r, b = B.calf_r, at = { X, foot_top + 0.00025 } })
joint.make({ kind = "weld", a = B.head, b = B.torso, at = { X, top + 0.00025 } })

-- build.axle puts the part at `at` on what is right behind it (one layer back): on the far
-- side the torso turns on the thigh and the thigh on the calf, on the near side the thigh on
-- the torso and the calf on the thigh. The controller works out each motor's direction.
local M = {}
M.hip_l = build.axle({ at = { X, hip }, part = B.torso, motor = true, max_torque = T }).pin
M.hip_r = build.axle({ at = { X, hip }, part = B.thigh_r, motor = true, max_torque = T }).pin
M.knee_l = build.axle({ at = { X, knee }, part = B.thigh_l, motor = true, max_torque = T }).pin
M.knee_r = build.axle({ at = { X, knee }, part = B.calf_r, motor = true, max_torque = T }).pin
build.axle({ at = { X, shoulder }, part = B.torso }) -- the arms swing free
build.axle({ at = { X, shoulder }, part = B.arm_r })

-- Steel on the pale board hardly shows (docs/agent-friction.md 183): paint it.
local far, near = { 0.28, 0.34, 0.5, 1 }, { 0.45, 0.58, 0.9, 1 }
local paint = {
	torso = { 1.0, 0.55, 0.2, 1 },
	head = { 1.0, 0.75, 0.3, 1 },
	thigh_l = far, calf_l = far, foot_l = far, arm_l = far,
	thigh_r = near, calf_r = near, foot_r = near, arm_r = near,
}
for role, tint in pairs(paint) do
	gv.patch(B[role], "render.Visual", "/tint", tint)
end

local named = machine.name({ entity = B.torso, name = "ragdoll", kind = "ragdoll" })
machine.script({ entity = B.torso, src = "core:/scripts/motor_keys.lua", name = "controller" })
gv.step(30) -- it stands (motors parked: they hold where they are)
return { machine = named.root, parts = B, motors = M }
