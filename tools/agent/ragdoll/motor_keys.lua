-- motor_keys.lua: keys drive a machine's motors (a QWOP-style controller).
-- Attach to the machine (any member); it finds its parts by role (core.Name), so a copy or a
-- saved kind spawned again drives its own motors:
--
--   machine.script {entity = "<torso>", src = "core:/scripts/motor_keys.lua", name = "controller"}
--
-- vars (all optional; the defaults are the ragdoll's):
--   joints  {name = {parent = role, child = role, min = rad, max = rad}}: each a motor pin
--           between two parts; its angle is child's minus parent's, 0 as built, and the script
--           stops driving it past min / max (soft limits)
--   keys    {key = {joint = +1 | -1, ...}}: while key is held, the joint turns its child
--           counter-clockwise (+1) or clockwise (-1) relative to its parent
--   speed   rad/s while driven (default 1.5); torque: N·m while driven (default 0.02)
--   idle    "hold" (default: a joint nobody drives is parked where it is) or "free" (limp)
--   (written by the script) found = {root, pins = {joint = {pin, sign}}}, last = {joint = cmd}
-- Keys are input.State names ("a", "left"). The hand uses e q x z f t r, the spawn keys
-- 0-8 b m n o s u w and Space: pick others.

local function defaults(v)
	v.joints = v.joints
		or {
			hip_l = { parent = "torso", child = "thigh_l", min = -1.7, max = 1.7 },
			hip_r = { parent = "torso", child = "thigh_r", min = -1.7, max = 1.7 },
			knee_l = { parent = "thigh_l", child = "calf_l", min = -2.4, max = 0.05 },
			knee_r = { parent = "thigh_r", child = "calf_r", min = -2.4, max = 0.05 },
		}
	-- A / D swing the thighs, J / L the calves, each pair against the other leg.
	v.keys = v.keys
		or {
			a = { hip_l = 1, hip_r = -1 },
			d = { hip_l = -1, hip_r = 1 },
			j = { knee_l = -1, knee_r = 1 },
			l = { knee_l = 1, knee_r = -1 },
		}
	v.speed = v.speed or 1.5
	v.torque = v.torque or 0.02
	v.idle = v.idle or "hold"
	v.last = v.last or {}
end

local function wrap(a)
	while a > math.pi do
		a -= 2 * math.pi
	end
	while a < -math.pi do
		a += 2 * math.pi
	end
	return a
end

-- The motor pin between parent and child, and the sign that turns child against parent.
local function find(self, root)
	local roles = {}
	for _, m in ipairs(gv.call("machine.members", { entity = root }).members) do
		if m.body and m.name then
			roles[m.name] = m.entity
		end
	end
	local pins = {}
	for name, j in pairs(self.vars.joints) do
		local parent, child = roles[j.parent], roles[j.child]
		if parent and child then
			for _, c in ipairs(gv.call("joint.list", { entity = child }).connectors) do
				-- A hinge's `a` is what it turns on, `b` the part that turns on it.
				if c.kind == "hinge" and ((c.a == parent and c.b == child) or (c.a == child and c.b == parent)) then
					pins[name] = { pin = c.connector, sign = if c.b == child then 1 else -1, parent = parent, child = child }
				end
			end
		end
	end
	return { root = root, pins = pins }
end

function on_spawn(self)
	defaults(self.vars)
	-- A saved kind or a copy brings the original's vars: find this machine's own pins.
	self.vars.found = nil
	self.vars.last = {}
end

function on_tick(self, dt)
	local v = self.vars
	defaults(v)
	local member = gv.get(self.entity, "machine.Member")
	if member == nil then
		return
	end
	local root = member.machine
	if v.found == nil or v.found.root ~= root then
		v.found = find(self, root)
		v.last = {}
	end
	local input = gv.call("world.resource", { name = "input.State" })
	local held = {}
	for _, k in ipairs(input.keys) do
		held[k] = true
	end
	for name, p in pairs(v.found.pins) do
		if not (gv.exists(p.pin) and gv.exists(p.parent) and gv.exists(p.child)) then
			continue
		end
		local drive = 0
		for key, map in pairs(v.keys) do
			if held[key] and map[name] then
				drive += map[name]
			end
		end
		drive = math.clamp(drive, -1, 1)
		local j = v.joints[name]
		local angle = wrap(gv.get(p.child, "core.Transform2D").rot - gv.get(p.parent, "core.Transform2D").rot)
		if (drive > 0 and angle >= j.max) or (drive < 0 and angle <= j.min) then
			drive = 0
		end
		local cmd
		if drive ~= 0 then
			cmd = { anchor = p.pin, on = true, speed = drive * v.speed * p.sign, max_torque = v.torque }
		elseif v.idle == "free" then
			cmd = { anchor = p.pin, on = false }
		else
			cmd = { anchor = p.pin, on = true, speed = 0 }
		end
		local key = tostring(cmd.on) .. ":" .. tostring(cmd.speed or 0)
		if v.last[name] ~= key then
			gv.call("build.motor", cmd)
			v.last[name] = key
		end
	end
end
