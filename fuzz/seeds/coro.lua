local co = coroutine.wrap(function(a, ...)
  local x = coroutine.yield(a + 1)
  for i = 1, 3 do x = x + coroutine.yield(i) end
  return x, select('#', ...)
end)
local r = {co(1, 2, 3), co(10), co(1), co(1), co(1)}
local ok, e = pcall(error, {code = 1})
local ok2, e2 = xpcall(function() error("boom", 2) end, debug.traceback)
return #r, ok, e.code, ok2, type(e2)
