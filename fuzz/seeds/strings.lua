local s = string.rep("ab", 10, ",")
local t = {}
for w in s:gmatch("%a+") do t[#t + 1] = w:upper() end
local f = string.format("%5.2f|%d|%s|%q|%x|%g|%a", 3.14159, 42, "hi", "a\n\0b", 255, 1e300, 1.5)
local p = string.pack("<i4 z s1 d", 7, "zz", "s", 2.5)
return table.concat(t, "-"), f, #p, string.unpack("<i4 z s1 d", p), s:gsub("(a)(b)", "%2%1", 3),
  utf8.char(72, 228, 8364), utf8.len("häx"), ("x"):byte(), math.tointeger(3.0), 7 // 2, -7 % 3, 1 << 63, ~0
