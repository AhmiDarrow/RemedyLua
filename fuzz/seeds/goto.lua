local i, acc = 1, 0
::top::
if i <= 5 then acc = acc + i; i = i + 1; goto top end
do goto skip; local _ = 1 ::skip:: end
for k = 1, 3 do for j = 1, 3 do if j == 2 then goto continue end acc = acc + j ::continue:: end end
local t = setmetatable({}, {__index = table})
t:insert(3); t:insert(1); t:sort()
return acc, t[1], next({}), rawlen({1, 2}), rawequal(t, t), select(-1, 1, 2, 3)
