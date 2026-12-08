-- clockwork:/scripts/movement.lua: the mainspring and escapement of one clockwork movement.
-- It runs on the movement entity, the root of clockwork:/prefabs/clock.prefab.json, which is
-- also the motor joint from the frame to the z12 pinion. The pinion drives the z32 great wheel
-- (the hand is welded to it), and the wheel drives a slider-crank hammer.
--
-- All state is in self.vars, so snapshots and saves keep it. main.lua's api never writes it: it
-- sends this entity signals (wind, set_speed, stop, start) and reads the vars back.
--
-- vars:
--   wound    mainspring turns, 0..CAPACITY; the pinion unwinds it (BARREL pinion turns a turn)
--   speed    pinion speed while running, rad/s (the escapement rate)
--   torque   motor torque at full wind, N*m; a spring below 2 turns gives less (min 35 %)
--   running  driving now (wound and not stopped); stopped: held by api.stop
--   turns    great-wheel (hand) turns, clockwise positive; beats: escapement beats
--   strikes  hammer strikes on the bell; winds: wind signals received
--   wheel_axle, rail, pinion, wheel: the entities it reads (filled in by the prefab)
-- Signals it sends to itself (its audio.Emitter plays them): tick, strike, rundown. The wind
-- signal it receives plays the ratchet.

local TWO_PI = 2 * math.pi
local CAPACITY = 12 -- mainspring turns
local BARREL = 4 -- pinion turns per mainspring turn
local BEATS = 12 -- escapement beats per wheel turn (one every "5 minutes")
local RATIO = 32 / 12 -- pinion turns per wheel turn
local BELL = 0.036 -- hammer travel (m along the rail) where it hits the bell
local REARM = 0.0 -- and where it is lifted off again

local function joint_position(e)
	local j = gv.try_call("physics.joint", { joint = e })
	return j and j.position
end

-- The motor is the spring: speed while running, a weak holding brake otherwise.
local function drive(self)
	local v = self.vars
	local vel, force = 0, v.torque * 0.25
	if v.running then
		vel = v.speed
		force = v.torque * math.clamp(v.wound / 2, 0.35, 1)
	end
	if vel ~= v.motor_vel or force ~= v.motor_force then
		gv.call("physics.joint_motor", { joint = self.entity, target_vel = vel, max_force = force })
		v.motor_vel, v.motor_force = vel, force
	end
end

local function update_running(self)
	local v = self.vars
	v.running = v.wound > 0 and not v.stopped
	drive(self)
end

function on_spawn(self)
	local v = self.vars
	v.wound = math.clamp(v.wound or 0, 0, CAPACITY)
	v.speed = v.speed or 6
	v.torque = v.torque or 0.2
	v.turns = v.turns or 0
	v.beats = v.beats or 0
	v.strikes = v.strikes or 0
	v.winds = v.winds or 0
	v.stopped = v.stopped or false
	v.bell = false
	v.angle = joint_position(v.wheel_axle) or 0
	update_running(self)
end

function on_tick(self, dt)
	local v = self.vars
	local a = joint_position(v.wheel_axle)
	if a == nil then
		return
	end
	local d = a - v.angle
	if d > math.pi then
		d -= TWO_PI
	elseif d < -math.pi then
		d += TWO_PI
	end
	v.angle = a
	local before = v.turns
	v.turns += -d / TWO_PI

	-- the mainspring unwinds with the pinion
	if v.running then
		v.wound = math.max(0, v.wound - math.abs(d) / TWO_PI * RATIO / BARREL)
		if v.wound <= 0 then
			v.running = false
			gv.signal(self, "rundown", { turns = v.turns })
		end
	end

	-- escapement: a beat every 1/BEATS of a wheel turn
	local b0, b1 = math.floor(before * BEATS), math.floor(v.turns * BEATS)
	if b1 ~= b0 then
		v.beats += math.abs(b1 - b0)
		gv.signal(self, "tick", { beat = v.beats })
	end

	-- the hammer strikes once each time the slider reaches the bell end of its stroke
	local h = joint_position(v.rail)
	if h ~= nil then
		if not v.bell and h > BELL then
			v.bell = true
			v.strikes += 1
			gv.signal(self, "strike", { strikes = v.strikes })
		elseif v.bell and h < REARM then
			v.bell = false
		end
	end
	drive(self)
end

function on_wind(self, data)
	local v = self.vars
	v.wound = math.min(CAPACITY, v.wound + data.turns)
	v.winds += 1
	update_running(self)
end

function on_set_speed(self, data)
	self.vars.speed = data.speed
	drive(self)
end

function on_stop(self)
	self.vars.stopped = true
	update_running(self)
end

function on_start(self)
	self.vars.stopped = false
	update_running(self)
end
