-- wanderer.lua: random walk inside a square arena. Exercises the deterministic parts of the
-- script runtime: core.Rng (gv.rng, math.random), libm trigonometry and signals.
--
-- vars: heading (radians), speed (m/s), bumps (times it hit the arena wall), last_bump (tick),
-- dist (distance from the centre at the last bump).

local ARENA = 8 -- half-size of the arena in metres (a constant: fine as an upvalue)

function on_spawn(self)
	local v = self.vars
	v.heading = gv.rng():range(0, 2 * math.pi)
	v.speed = 1 + math.random(0, 3) * 0.5
	v.bumps = 0
end

function on_tick(self, dt)
	local v = self.vars
	local t = gv.get(self, "core.Transform2D")
	if t == nil then
		return
	end
	v.heading += (gv.rng():float() - 0.5) * 0.6
	local x = t.pos[1] + math.cos(v.heading) * v.speed * dt
	local y = t.pos[2] + math.sin(v.heading) * v.speed * dt
	if math.abs(x) > ARENA or math.abs(y) > ARENA then
		-- turn back toward the centre, a little off-axis
		v.heading = math.atan2(-y, -x) + (math.random() - 0.5) * 0.2
		gv.signal(self, "bump", { tick = gv.tick(), x = x, y = y })
	end
	t.pos = { x, y }
	t.rot = v.heading
	gv.set(self, "core.Transform2D", t)
end

function on_bump(self, data)
	self.vars.bumps += 1
	self.vars.last_bump = data.tick
	self.vars.dist = math.sqrt(data.x * data.x + data.y * data.y)
end
