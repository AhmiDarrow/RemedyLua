local f = load("local a, b = ... return a + b, _ENV ~= nil")
local env = {x = 5}
local g = load("return x", "=chunk", "t", env)
local ok, err = load("return +")
local co = coroutine.create(function() return require("m").f(9) end)
return f(1, 2), g(), ok, err, coroutine.resume(co), collectgarbage("count") > 0, os.time{year=2024, month=1, day=1, hour=0}, os.date("!%Y-%m-%d", 0)
