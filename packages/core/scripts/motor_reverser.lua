-- motor_reverser.lua: drives a revolute joint's motor and reverses it periodically.
-- Attach to the JOINT entity (the one carrying physics.Joint), e.g. the sandbox's "motor":
--
--   "script.Script": {"src": "core:/scripts/motor_reverser.lua",
--                     "vars": {"speed": 6.0, "period": 240, "hum_every": 60}}
--
-- vars (saved with snapshots):
--   speed      target speed, rad/s (default 6)
--   period     ticks between reversals (default 240 = 4 s at 60 Hz; 0 = never reverse)
--   hum_every  ticks between "hum" signals (default 60; an audio.Emitter on this entity can play
--              a 1 s motor loop on each, so the motor hums continuously; 0 = no hum)
--   dir        current direction, +1 / -1 (written by the script)
--   ticks      ticks since spawn; reversals: how many so far
--
-- Signals sent to this entity: "hum" {speed}, "reverse" {dir, speed} (e.g. a clank).

local function apply(self)
	gv.call("physics.joint_motor", { joint = self.entity, target_vel = self.vars.dir * self.vars.speed })
end

function on_spawn(self)
	self.vars.speed = self.vars.speed or 6
	self.vars.period = self.vars.period or 240
	self.vars.hum_every = self.vars.hum_every or 60
	self.vars.dir = self.vars.dir or 1
	self.vars.ticks = self.vars.ticks or 0
	self.vars.reversals = self.vars.reversals or 0
	apply(self)
	gv.signal(self, "hum", { speed = self.vars.speed })
end

function on_tick(self, dt)
	local v = self.vars
	v.ticks += 1
	if v.period > 0 and v.ticks % v.period == 0 then
		v.dir = -v.dir
		v.reversals += 1
		apply(self)
		gv.signal(self, "reverse", { dir = v.dir, speed = v.speed })
	end
	if v.hum_every > 0 and v.ticks % v.hum_every == 0 then
		gv.signal(self, "hum", { speed = v.speed })
	end
end
