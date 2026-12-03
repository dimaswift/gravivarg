-- main.lua: mod main script of the "core" package. Load it with
-- ScriptPlugin::default().with_mod("core", "core:/scripts/main.lua") or
-- script.load_mod {package = "core", src = "core:/scripts/main.lua"}.
--
-- A mod script runs once per package, not per entity. Globals it defines are read-only after
-- load and visible to every entity script of the package. Its state is self.vars (saved in the
-- script.Mods resource). Hooks: on_load(self), on_tick(self, dt), on_signal(self, entity, name, data).

CORE = { version = "0.1", greeting = "hello from core" }

function CORE.clamp(x, lo, hi)
	return math.max(lo, math.min(hi, x))
end

function on_load(self)
	self.vars.loaded_at = gv.tick()
	self.vars.ticks = 0
	self.vars.signals = {}
	gv.log("info", CORE.greeting)
end

function on_tick(self, dt)
	self.vars.ticks += 1
end

-- Sees every signal delivered to scripts (after the target entity's own handler).
function on_signal(self, entity, name, data)
	self.vars.signals[name] = (self.vars.signals[name] or 0) + 1
end
