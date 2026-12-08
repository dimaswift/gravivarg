-- clockwork:/scripts/main.lua: the clockwork bundle's mod. Its `api` is what other Lua code
-- (gv.import("clockwork") inside hooks) and agents (script.call {package = "clockwork",
-- function = ..., args = {...}}) use. README.md documents it.
--
-- The api keeps no state: a clock's state lives in its movement entity's vars. Functions that
-- change a clock send that entity a signal (its script applies it the same tick, or at once
-- from script.call) and return immediately.

local MOVEMENT = "clockwork:/scripts/movement.lua"
local PREFAB = "clockwork:/prefabs/clock.prefab.json"
local CAPACITY = 12
local MIN_SPEED, MAX_SPEED = 0.5, 12

local function vars_of(id, fn)
	local s = type(id) == "string" and gv.exists(id) and gv.get(id, "script.Script")
	if not s or s.src ~= MOVEMENT then
		error("clockwork." .. fn .. ": " .. tostring(id) .. " is not a clockwork movement (api.build returns one, api.find lists them)", 3)
	end
	return s.vars
end

api = {}

api.CAPACITY = CAPACITY

--- Build a clock at (x, y) metres, wound `wound` turns (default 0). Returns its movement entity.
--- Sets physics.Settings for centimetre parts (length_unit 0.05, 8 solver iterations), as the
--- core showcase does. Clocks closer than 0.3 m apart would mesh their gears: keep them apart.
function api.build(x, y, wound)
	gv.call("physics.settings", { length_unit = 0.05, num_solver_iterations = 8 })
	local r = gv.call("scene.spawn", {
		prefab = PREFAB,
		at = { pos = { x or 0, y or 0 } },
		vars = { wound = math.clamp(wound or 0, 0, CAPACITY) },
	})
	return r.root
end

--- Every clockwork movement in the world, in entity order.
function api.find()
	local out = {}
	for _, e in ipairs(gv.query({ with = { "script.Script" } })) do
		if gv.get(e, "script.Script").src == MOVEMENT then
			table.insert(out, e)
		end
	end
	return out
end

--- Wind the mainspring by `turns` (default: full). Capped at api.CAPACITY turns.
function api.wind(id, turns)
	vars_of(id, "wind")
	turns = turns or CAPACITY
	if type(turns) ~= "number" or turns <= 0 or turns ~= turns then
		error("clockwork.wind: turns must be a positive number (got " .. tostring(turns) .. ")", 2)
	end
	gv.signal(id, "wind", { turns = turns })
	return true
end

--- Set the escapement rate: the pinion's speed in rad/s while the spring drives it.
function api.set_speed(id, rad_s)
	vars_of(id, "set_speed")
	if type(rad_s) ~= "number" or rad_s < MIN_SPEED or rad_s > MAX_SPEED then
		error("clockwork.set_speed: rad/s must be in " .. MIN_SPEED .. ".." .. MAX_SPEED .. " (got " .. tostring(rad_s) .. ")", 2)
	end
	gv.signal(id, "set_speed", { speed = rad_s })
	return true
end

--- Hold the train (the spring keeps its wind) / let it run again.
function api.stop(id)
	vars_of(id, "stop")
	gv.signal(id, "stop", {})
	return true
end

function api.start(id)
	vars_of(id, "start")
	gv.signal(id, "start", {})
	return true
end

--- The time the hand shows, "H:MM" (one wheel turn is an hour; it starts at 12:00).
function api.time(id)
	local turns = vars_of(id, "time").turns or 0
	local whole = math.floor(turns)
	local hour = whole % 12
	if hour == 0 then
		hour = 12
	end
	local minutes = math.floor((turns - whole) * 60)
	return string.format("%d:%02d", hour, minutes)
end

--- Everything about a clock, as plain data.
function api.state(id)
	local v = vars_of(id, "state")
	return {
		wound = v.wound,
		capacity = CAPACITY,
		speed = v.speed,
		running = v.running,
		stopped = v.stopped,
		turns = v.turns,
		beats = v.beats,
		strikes = v.strikes,
		winds = v.winds,
		time = api.time(id),
	}
end
