-- echo.lua: signal echo. Answers every "ping" with a "ping" back to the sender (data.from)
-- until data.n reaches vars.max (default 3); counts everything it hears.
--
--   gv.signal(echo_entity, "ping", {n = 0, from = self.entity})   -- from Lua
--   script.signal {entity = "3v0", name = "ping", data = {n = 0}}  -- from an agent
--
-- vars: pings (pings received), heard (other signals), last (name of the last other signal).

function on_ping(self, data)
	self.vars.pings = (self.vars.pings or 0) + 1
	local n = data and data.n or 0
	local from = data and data.from
	if from ~= nil and n < (self.vars.max or 3) then
		gv.signal(from, "ping", { n = n + 1, from = self.entity })
	end
end

-- Any other signal (on_<name> wins when defined).
function on_signal(self, name, data)
	self.vars.heard = (self.vars.heard or 0) + 1
	self.vars.last = name
end
