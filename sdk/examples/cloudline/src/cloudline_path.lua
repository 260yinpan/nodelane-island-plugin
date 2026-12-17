-- Opt in with a local, absolute CloudMusic directory in the Island process environment.
local ffi = require 'ffi'
if ffi.os ~= 'Windows' then return false end
ffi.cdef[[unsigned long __stdcall GetEnvironmentVariableA(const char*, char*, unsigned long);]]
local buf = ffi.new('char[32768]')
local n = ffi.C.GetEnvironmentVariableA('ISLAND_CLOUDMUSIC_DIR', buf, 32768)
if n == 0 or n >= 32768 then return false end
local root = ffi.string(buf, n):gsub('\\+$', '')
if not root:match('^%a:\\.+') or root:find('[%c"]') or root:find('%.%.') then return false end
return root
