-- machine_toggle.lua: a switch of a machine. Each time the member named `from` (its core.Name:
-- its role in the machine, e.g. "button") hears `signal`, the switch flips and shows it on the
-- members named `lamp`: their look goes bright when on, dim when off. It finds its machine with
-- machine.Member and the parts by role with machine.members (docs/systems/machine.md).
--
--   machine.script {entity = "3v0", src = "core:/scripts/machine_toggle.lua",
--                   vars = {from = "button", signal = "contact_begin", lamp = "lamp"}}
--
-- vars: from (default "button"), signal (default "contact_begin": something touched it),
--       lamp (default "lamp"); on, flips (written by the script).
-- Each flip sends "toggled" {on} to the machine's root, so every script of the machine hears it.

local function root(self)
	return gv.get(self.entity, "machine.Member").machine
end

local function show(self)
	local found = gv.call("machine.members", { entity = root(self), name = self.vars.lamp })
	local k = if self.vars.on then 1.0 else 0.2
	for _, m in ipairs(found.members) do
		if m.body and gv.has(m.entity, "render.Visual") then
			gv.patch(m.entity, "render.Visual", "/tint", { k, k, k * 0.5, 1 })
		end
	end
end

function on_spawn(self)
	local v = self.vars
	v.from = v.from or "button"
	v.signal = v.signal or "contact_begin"
	v.lamp = v.lamp or "lamp"
	v.on = v.on or false
	v.flips = v.flips or 0
	show(self)
end

function on_signal(self, name, data)
	local v = self.vars
	if name ~= v.signal or data == nil or data.member == nil or not gv.exists(data.member) then
		return
	end
	if gv.get(data.member, "core.Name") ~= v.from then
		return
	end
	v.on = not v.on
	v.flips += 1
	show(self)
	gv.signal(root(self), "toggled", { on = v.on })
end
