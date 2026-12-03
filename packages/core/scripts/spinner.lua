-- spinner.lua: rotates the entity's core.Transform2D.
--
--   entity.spawn {components = {["core.Transform2D"] = {pos = {0, 0}},
--                               ["script.Script"] = {src = "core:/scripts/spinner.lua", vars = {speed = 2}}}}
--
-- vars: speed (radians per second, default 1), turns (full turns completed).
-- All state lives in self.vars (saved with snapshots); top-level locals are constants only.

local FULL_TURN = 2 * math.pi

function on_spawn(self)
	self.vars.speed = self.vars.speed or 1
	self.vars.turns = self.vars.turns or 0
end

function on_tick(self, dt)
	local t = gv.get(self, "core.Transform2D")
	if t == nil then
		return -- no transform (yet): nothing to rotate
	end
	local rot = t.rot + self.vars.speed * dt
	if rot >= FULL_TURN then
		rot -= FULL_TURN
		self.vars.turns += 1
	elseif rot < 0 then
		rot += FULL_TURN
		self.vars.turns -= 1
	end
	t.rot = rot
	gv.set(self, "core.Transform2D", t)
end
