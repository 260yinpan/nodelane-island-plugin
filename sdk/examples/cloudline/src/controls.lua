-- Companion: CloudControls.exe (Windows x64, .NET Framework; no shell, no focus).
local ffi, bit = require 'ffi', require 'bit'
local M = {}
local function unavailable() return nil,'unsupported' end
if ffi.os~='Windows' or not ffi.abi('64bit') then
    M.command,M.status,M.start=unavailable,unavailable,unavailable
    M.new=function() return M end
    return M
end
local k=ffi.load('kernel32')
if not pcall(ffi.typeof,'CL04_STARTUPINFO') then
    ffi.cdef[[
    typedef struct {
        uint32_t cb; void *reserved, *desktop, *title;
        uint32_t x,y,cx,cy,cols,rows,fill,flags;
        uint16_t show,extra; void *data,*input,*output,*err;
    } CL04_STARTUPINFO;
    typedef struct {void *process,*thread; uint32_t pid,tid;} CL04_PROCESS;
    int __stdcall MultiByteToWideChar(unsigned int,unsigned int,const char*,int,unsigned short*,int);
    int __stdcall CreateProcessW(const unsigned short*,unsigned short*,void*,void*,int,uint32_t,void*,const unsigned short*,void*,void*);
    uint32_t __stdcall WaitForSingleObject(void*,uint32_t);
    int __stdcall GetExitCodeProcess(void*,uint32_t*);
    int __stdcall TerminateProcess(void*,uint32_t);
    int __stdcall CloseHandle(void*);
    uint64_t __stdcall GetTickCount64(void);
    ]]
end
local function wide(s)
    local buf=ffi.new('unsigned short[?]',#s+1)
    if k.MultiByteToWideChar(65001,8,s,#s,buf,#s)==0 then return nil end
    return buf
end
local actions={previous=true,toggle=true,next=true,like=true}
local errors={[64]='arguments',[65]='identity',[66]='host',[67]='group',
              [68]='unavailable',[69]='timeout',[70]='provider'}
local function decode(action,code)
    if code>31 then return nil,errors[code] or 'helper' end
    if action~='status' then
        if code==0 then return true end
        return nil,'helper'
    end
    return {mask=code,previous=bit.band(code,1)~=0,toggle=bit.band(code,2)~=0,
            next=bit.band(code,4)~=0,like=bit.band(code,8)~=0,
            playing=bit.band(code,16)~=0,liked=nil}
end
local function close(h) k.CloseHandle(h) end
local function now() return tonumber(k.GetTickCount64()) end
function M.new(path)
    local api={}
    -- Only an explicit, trusted, absolute path; no working-directory / PATH search.
    local valid=type(path)=='string' and path:match('^%a:[/\\]') and
        not path:find('[%c"]') and path:lower():match('[/\\]cloudcontrols%.exe$')
    local app=valid and wide(path)
    function api.start(pid,action)
        if action~='status' and not actions[action] then return nil,'arguments' end
        if type(pid)=='string' and pid:match('^%d+$') then pid=tonumber(pid) end
        if type(pid)~='number' or not (pid>=1 and pid<=2147483647 and pid%1==0) then
            return nil,'arguments'
        end
        if not app then return nil,'path' end
        local cmd=wide(('"%s" %d %s'):format(path,pid,action))
        if not cmd then return nil,'path' end
        local si=ffi.new('CL04_STARTUPINFO[1]')
        si[0].cb=ffi.sizeof(si[0]); si[0].flags=1 -- STARTF_USESHOWWINDOW, SW_HIDE
        local pi=ffi.new('CL04_PROCESS[1]')
        if k.CreateProcessW(app,cmd,nil,nil,0,0x08000000,nil,nil,si,pi)==0 then
            return nil,'launch'
        end
        close(pi[0].thread)
        local h=ffi.gc(pi[0].process,close)
        local endAt=now()+3500
        return function(wait)
            if not h then return true,nil,'closed' end
            local remaining=math.max(0,endAt-now())
            local rc=k.WaitForSingleObject(h,math.min(remaining,math.max(0,wait or 0)))
            if rc==258 and now()<endAt then return false end
            local code=ffi.new('uint32_t[1]')
            local ok=rc==0 and k.GetExitCodeProcess(h,code)~=0
            if rc==258 then k.TerminateProcess(h,69) end -- only our own child, never the player
            close(ffi.gc(h,nil)); h=nil
            if not ok then return true,nil,rc==258 and 'timeout' or 'wait' end
            return true,decode(action,tonumber(code[0]))
        end
    end
    local function sync(pid,action)
        local poll,err=api.start(pid,action)
        if not poll then return nil,err end
        repeat
            local done,res,why=poll(3500)
            if done then return res,why end
        until false
    end
    function api.status(pid) return sync(pid,'status') end
    function api.command(pid,action)
        if not actions[action] then return nil,'arguments' end
        return sync(pid,action)
    end
    return api
end
local src=debug and debug.getinfo and debug.getinfo(1,'S').source or ''
-- Island's first package.path entry is the plugin's own absolute Lua template.
-- Use this also when debug was omitted or a module was loaded from an in-memory chunk.
local dir=src:match('^@(%a:[/\\].*[/\\])')
if not dir then dir=package.path:match('^(%a:[/\\][^;]*[/\\])%?%.lua;') end
local api=M.new(dir and dir..'CloudControls.exe')
M.start,M.command,M.status=api.start,api.command,api.status
return M
