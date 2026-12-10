-- machine_spare.lua: keeps spares of a part of its machine. A script entity of a machine
-- (docs/systems/machine.md). Each time it hears `signal` ("spare": send it to the machine's
-- root or to any member), it copies the member named `part` (its core.Name: its role in the
-- machine) with body.copy, `by` away from it. When that member is destroyed (body.destroy, or
-- machine.delete of the whole), it hears `destroyed` through the relay while the part is still
-- there to read, and leaves a copy of it behind, `by` away, before it goes.
--
--   machine.script {entity = "3v0", src = "core:/scripts/machine_spare.lua",
--                   vars = {part = "fuse", by = {0, 0.05}}}
--
-- vars: part (default "spare"), signal (default "spare"), by (default {0, 0.04});
--       made, refused (counts) and why (the last refusal: no room, the workshop full; written
--       by the script). It keeps no ids: a copy of the machine copies this script with its vars.

local function root(self)
	return gv.get(self.entity, "machine.Member").machine
end

local function copy(self, part)
	local made, err = gv.try_call("body.copy", { entity = part, by = self.vars.by })
	if err ~= nil then
		self.vars.refused += 1
		self.vars.why = err.message
		return
	end
	self.vars.made += 1
	gv.signal(root(self), "spared", { part = self.vars.part, copy = made.entity })
end

function on_spawn(self)
	local v = self.vars
	v.part = v.part or "spare"
	v.signal = v.signal or "spare"
	v.by = v.by or { 0, 0.04 }
	v.made = v.made or 0
	v.refused = v.refused or 0
end

function on_signal(self, name, data)
	local v = self.vars
	if name == v.signal then
		-- The member to copy, found by its role.
		local found = gv.call("machine.members", { entity = root(self), name = v.part })
		for _, m in ipairs(found.members) do
			if m.body then
				copy(self, m.entity)
			end
		end
	elseif name == "destroyed" and data ~= nil and data.member ~= nil and gv.exists(data.member) then
		if gv.get(data.member, "core.Name") == v.part then
			copy(self, data.member)
		end
	end
end
