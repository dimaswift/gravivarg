-- machine_impacts.lua: counts the hits any part of its machine takes. A script entity of a
-- machine (docs/systems/machine.md); it hears the members' `impact` signals through the relay,
-- with `member` (the part that was hit) in the data. The machine must listen for "impact"
-- (parts send it only when asked; each costs a little to make):
--
--   machine.script {entity = "3v0", src = "core:/scripts/machine_impacts.lua", listen = {"impact"}}
--
-- vars (written by the script; saved with snapshots):
--   impacts   hits so far
--   last      the role of the part hit last: its core.Name, else its kind (never its id: a copy
--             of the machine would not remap an id kept here)
--   hardest   the largest force of a hit so far, N

local function role(e)
	local name = gv.get(e, "core.Name")
	if name ~= nil then
		return name
	end
	local part = gv.get(e, "build.Part")
	return part and part.kind or "?"
end

function on_spawn(self)
	self.vars.impacts = self.vars.impacts or 0
	self.vars.hardest = self.vars.hardest or 0
end

function on_impact(self, data)
	local v = self.vars
	v.impacts += 1
	if data.member ~= nil and gv.exists(data.member) then
		v.last = role(data.member)
	end
	if (data.force or 0) > v.hardest then
		v.hardest = data.force
	end
end
