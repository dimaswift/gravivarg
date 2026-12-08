-- keeper:/scripts/keeper.lua: an automatic winder from ANOTHER package, written in the engine
-- that imported the clockwork bundle. It drives the machine only through its api
-- (gv.import("clockwork")), inside the same sandbox and budget as every hook.
--
-- vars: clock (the movement entity), low (wind when fewer turns are left, default 1),
--       turns (how much to wind, default 6); winds counts what it did.
function on_tick(self)
	local clock = gv.import("clockwork")
	local s = clock.state(self.vars.clock)
	if s.wound < (self.vars.low or 1) then
		clock.wind(self.vars.clock, self.vars.turns or 6)
		self.vars.winds = (self.vars.winds or 0) + 1
	end
end
