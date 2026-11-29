local mt = {__index = function(t, k) return k .. "!" end, __add = function(a, b) return 42 end,
  __call = function(self, x) return x * 2 end, __len = function() return 7 end,
  __concat = function(a, b) return "cat" end, __eq = function() return true end,
  __lt = function() return true end, __le = function() return false end,
  __close = function() end, __tostring = function() return "T" end, __name = "My"}
local a = setmetatable({}, mt)
local b <close> = setmetatable({}, mt)
return a.foo, a + 1, a(21), #a, a .. "x", a == setmetatable({}, mt), a < a, tostring(a)
