-- Cloudline / Island 0.4.6, Windows LuaJIT. Call at cover change, not per frame.
local M = {}
local W,H = 16,12
local function allowed(w,h)
    return w>0 and h>0 and w<=4096 and h<=4096 and w*h<=8388608
end

-- Reject oversized dimensions before passing compressed data to GDI+.
local function dimensions(s)
    local function word(i) return s:byte(i)*256+s:byte(i+1) end
    local function long(i) return word(i)*65536+word(i+2) end
    if s:sub(1,16)=='\137PNG\r\n\26\n\0\0\0\13IHDR' then
        local i=34
        while i+11<=#s do
            local n,tag=long(i),s:sub(i+4,i+7)
            if tag=='IEND' and s:sub(i)=='\0\0\0\0IEND\174B`\130' then return long(17),long(21) end
            if tag=='IHDR' or tag=='acTL' then return end
            i=i+12+n
        end
    elseif s:sub(1,2)=='\255\216' and s:sub(-2)=='\255\217' then
        local i=3
        while i+8<=#s and s:byte(i)==255 do
            i=i+1
            while s:byte(i)==255 do i=i+1 end
            if i+7>#s then return end
            local tag,n=s:byte(i),word(i+1)
            if n<2 or i+n>=#s or tag==218 then return end
            if tag==192 or tag==193 or tag==194 then
                if n>=8 then return word(i+6),word(i+4) end
                return
            end
            i=i+n+1
        end
    end
end

local ffi,gd,shell,Startup
local function init()
    ffi=require 'ffi'
    assert(ffi.os=='Windows')
    ffi.cdef[[
        int __stdcall GdiplusStartup(uintptr_t*,const void*,void*);
        void __stdcall GdiplusShutdown(uintptr_t);
        void* __stdcall SHCreateMemStream(const unsigned char*,unsigned int);
        int __stdcall GdipLoadImageFromStream(void*,void**);
        int __stdcall GdipGetImageWidth(void*,unsigned int*);
        int __stdcall GdipGetImageHeight(void*,unsigned int*);
        int __stdcall GdipCreateBitmapFromScan0(int,int,int,int,unsigned char*,void**);
        int __stdcall GdipGetImageGraphicsContext(void*,void**);
        int __stdcall GdipSetInterpolationMode(void*,int);
        int __stdcall GdipDrawImageRectI(void*,void*,int,int,int,int);
        int __stdcall GdipDeleteGraphics(void*);
        int __stdcall GdipDisposeImage(void*);
    ]]
    Startup=ffi.typeof('struct {uint32_t ver; void *debug; int thread, codecs;}')
    shell=ffi.load('shlwapi')
    gd=ffi.load('gdiplus')
end

local function sample(s,w,h)
    if not gd then init() end
    local startup=Startup(1,nil,0,1)
    local token=ffi.new('uintptr_t[1]')
    local src,dst,ctx=ffi.new('void*[1]'),ffi.new('void*[1]'),ffi.new('void*[1]')
    local pixels=ffi.new('uint8_t[?]',W*H*4)
    local stream
    if gd.GdiplusStartup(token,startup,nil)~=0 then return end
    local ok=pcall(function()
        stream=shell.SHCreateMemStream(s,#s)
        assert(stream~=nil and gd.GdipLoadImageFromStream(stream,src)==0)
        local size=ffi.new('unsigned int[1]')
        assert(gd.GdipGetImageWidth(src[0],size)==0 and size[0]==w)
        assert(gd.GdipGetImageHeight(src[0],size)==0 and size[0]==h)
        -- PixelFormat32bppARGB, straight alpha, little-endian BGRA.
        assert(gd.GdipCreateBitmapFromScan0(W,H,W*4,0x26200A,pixels,dst)==0)
        assert(gd.GdipGetImageGraphicsContext(dst[0],ctx)==0)
        assert(gd.GdipSetInterpolationMode(ctx[0],7)==0) -- high quality bilinear
        assert(gd.GdipDrawImageRectI(ctx[0],src[0],0,0,W,H)==0)
    end)
    if ctx[0]~=nil then gd.GdipDeleteGraphics(ctx[0]) end
    if dst[0]~=nil then gd.GdipDisposeImage(dst[0]) end
    if src[0]~=nil then gd.GdipDisposeImage(src[0]) end
    if stream~=nil then
        local vtbl=ffi.cast('void***',stream)[0]
        ffi.cast('unsigned long (__stdcall *)(void*)',vtbl[2])(stream) -- IUnknown::Release
    end
    gd.GdiplusShutdown(token[0])
    if ok then return pixels end
end

local floor,min,max = math.floor,math.min,math.max
local function hex(r,g,b)
    return string.format('#%02X%02X%02X',floor(r+.5),floor(g+.5),floor(b+.5))
end

-- Prefer large regions of vivid colour over black borders or white lettering.
local function palette(p)
    local bins,best={},nil
    for i=0,W*H*4-1,4 do
        local b,g,r,a=p[i],p[i+1],p[i+2],p[i+3]
        if a>=32 then
            local spread=max(r,g,b)-min(r,g,b)
            local weight=a*(.05+(spread/128)^2)
            local id=floor(r/64)*16+floor(g/64)*4+floor(b/64)
            local bin=bins[id] or {0,0,0,0}
            bins[id]=bin
            bin[1],bin[2],bin[3]=bin[1]+weight*r,bin[2]+weight*g,bin[3]+weight*b
            bin[4]=bin[4]+weight
            if not best or bin[4]>best[4] then best=bin end
        end
    end
    if not best then return end
    local r,g,b=best[1]/best[4],best[2]/best[4],best[3]/best[4]
    local lo,hi=min(r,g,b),max(r,g,b)
    if hi-lo<12 then return '#E4E4E9' end
    -- Brightest backdrop #3E3F42 vs darkest possible tint #A4A4FF: >4.6:1.
    local function tint(v) return 255-91*(hi-v)/max(hi-lo,55) end
    return hex(tint(r),tint(g),tint(b))
end

-- Blur the thumbnail in both axes. Fade transparent pixels into the dark base.
local function wallpaper(ui,p)
    local rows=H*2
    return ui.canvas(384,240,function(g)
        for row=0,rows-1 do
            local stops={}
            local cy=(row+.5)*H/rows-.5
            local gain=.215-.06*row/(rows-1)
            for x=0,W-1 do
                local r,green,b,total=0,0,0,0
                for j=max(0,floor(cy)-2),min(H-1,floor(cy)+3) do
                    for i=max(0,x-2),min(W-1,x+2) do
                        local k=(j*W+i)*4
                        local weight=(3-math.abs(i-x))*(3-math.abs(j-cy))
                        local a=weight*p[k+3]/255
                        total=total+weight
                        r,green,b=r+a*p[k+2],green+a*p[k+1],b+a*p[k]
                    end
                end
                local m=gain/total
                stops[x+1]={x/(W-1),hex(7+m*r,8+m*green,11+m*b)}
            end
            local brush=g:linear_gradient(0,0,384,0,stops)
            -- Overlap to avoid transparent seams under fractional DPI scaling.
            g:rect(0,row*10,384,row==rows-1 and 10 or 12,{color=brush})
        end
    end,{key='cloudline_art'})
end

local function build(ui,s)
    local w,h=dimensions(s)
    if not w or not allowed(w,h) then return end
    local pixels=sample(s,w,h)
    local accent=pixels and palette(pixels)
    if not accent then return end
    local view=wallpaper(ui,pixels)
    if view then return {accent=accent,background=view,wallpaper=view} end
end

-- Keep only the current cover; never share a canvas between UI contexts.
local lastUI,lastBytes,lastResult
function M.build(ui,s)
    if type(s)~='string' or #s<24 or #s>512*1024 then return nil end
    if s==lastBytes and ui==lastUI then return lastResult end
    local ok,result=pcall(build,ui,s)
    if not ok then return nil end
    lastUI,lastBytes,lastResult=ui,s,result
    return result
end
return M
