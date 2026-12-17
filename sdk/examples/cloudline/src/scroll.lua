-- Render once at 2x, then move a fixed viewport, never split a UTF-8 sequence.
local ffi=require 'ffi'
local M={}
function M.offset(width, viewport, elapsed, duration)
    local distance=math.max(0,width-viewport)
    local span=math.max(.10,math.min(12,duration))
    local head=math.min(.32,span*.09)
    local tail=math.min(.45,span*.14)
    local t=math.min(1,math.max(0,(elapsed-head)/(span-head-tail)))
    return math.floor(distance*t+.5)
end
if ffi.os~='Windows' then return M end
local g=ffi.load('gdi32')
ffi.cdef[[
int __stdcall MultiByteToWideChar(unsigned int,unsigned int,const char*,int,unsigned short*,int);
void* __stdcall CreateCompatibleDC(void*);
int __stdcall DeleteDC(void*);
void* __stdcall CreateFontW(int,int,int,int,int,unsigned int,unsigned int,unsigned int,unsigned int,unsigned int,unsigned int,unsigned int,unsigned int,const unsigned short*);
void* __stdcall SelectObject(void*,void*);
int __stdcall DeleteObject(void*);
int __stdcall GetTextExtentPoint32W(void*,const unsigned short*,int,int*);
void* __stdcall CreateDIBSection(void*,const void*,unsigned int,void**,void*,unsigned int);
unsigned int __stdcall SetTextColor(void*,unsigned int);
unsigned int __stdcall SetBkColor(void*,unsigned int);
int __stdcall TextOutW(void*,int,int,const unsigned short*,int);
int __stdcall GdiFlush(void);
]]
local function wide(str)
    local buf=ffi.new('unsigned short[?]',#str+1)
    local n=ffi.C.MultiByteToWideChar(65001,8,str,#str,buf,#str)
    return buf,n
end
local H=40
local function raster(text)
    if #text>4096 then return end
    local u,n=wide(text);if n<=0 then return end
    local face=wide('Microsoft YaHei UI')
    local dc=g.CreateCompatibleDC(nil); if dc==nil then return end
    local font=g.CreateFontW(-30,0,0,0,600,0,0,0,1,0,0,4,0,face)
    if font==nil then g.DeleteDC(dc);return end
    local old=g.SelectObject(dc,font)
    local sz=ffi.new('int[2]');g.GetTextExtentPoint32W(dc,u,n,sz)
    local w=tonumber(sz[0])+6;local pixels
    if w>6 and w<=8192 then
        local info=ffi.new('int[11]');info[0]=40;info[1]=w;info[2]=-H;info[3]=2097153
        local addr=ffi.new('void*[1]');local bmp=g.CreateDIBSection(dc,info,0,addr,nil,0)
        if bmp~=nil and addr[0]~=nil then
            local prior=g.SelectObject(dc,bmp);ffi.fill(addr[0],w*H*4)
            g.SetBkColor(dc,0);g.SetTextColor(dc,0xffffff)
            local ok=g.TextOutW(dc,3,math.floor((H-sz[1])/2),u,n);g.GdiFlush()
            if ok~=0 then pixels=ffi.string(addr[0],w*H*4) end
            g.SelectObject(dc,prior);g.DeleteObject(bmp)
        end
    end
    g.SelectObject(dc,old);g.DeleteObject(font);g.DeleteDC(dc)
    if pixels then return {width=w,pixels=pixels} end
end
local rasters, order, disabled = {}, {}, false
local brushes = {}
local function palette(color)
    local rgb = (color or '#FFFFFF'):match('^#(%x%x%x%x%x%x)') or 'FFFFFF'
    if brushes[rgb] then return brushes[rgb] end
    local set={}
    for i=1,15 do set[i]={color=('#%s%02X'):format(rgb,i*17)} end
    if next(brushes) and (brushes.count or 0)>=24 then brushes={} end
    brushes[rgb],brushes.count=set,(brushes.count or 0)+1
    return set
end

-- Quantize the antialiased mask to 15 opacity levels and coalesce horizontal spans.
-- Canvas updates use an instant transition; an Image update would crossfade old and new pixels.
local function spans(mask)
    local result, pixels={},ffi.cast('const uint8_t*',mask.pixels)
    for y=0,H-1 do
        local row={};local prev,first=0,0
        for x=0,mask.width do
            local a=x<mask.width and math.floor((pixels[(y*mask.width+x)*4]+8)/17) or 0
            if a~=prev then
                if prev>0 then row[#row+1]={first,x,prev} end
                prev,first=a,x
            end
        end
        result[y+1]=row
    end
    return result
end
local function render(ui,text,seconds,span,color,viewport,slot,fixed,opacity,align)
    local cache=rasters[text]
    if not cache then
        cache=raster(text);if not cache then return end
        cache.rows=spans(cache);cache.pixels=nil
        rasters[text]=cache;order[#order+1]=text
        if #order>10 then rasters[table.remove(order,1)]=nil end
    end
    -- Measure the full line once, never its changing visible pixels. Keep the same
    -- height and glyph mask when the compact capsule returns to its minimum.
    if slot=='rolling' then
        viewport=math.min(viewport,math.max(34,math.ceil(cache.width/2)))
    end
    local w=viewport*2
    if cache.width<=w and not fixed then return end
    local x=M.offset(cache.width,w,seconds,span)
    local travel=math.max(0,cache.width-w)
    local pad=align=='center' and math.floor(math.max(0,w-cache.width)/2) or 0
    local tag=cache[slot]
    if tag and tag.x==x and tag.w==w and tag.color==color and tag.opacity==opacity and tag.pad==pad then
        return tag.view,x,travel
    end
    local inks=palette(color)
    local view=ui.canvas(viewport,H/2,function(g)
        for j,row in ipairs(cache.rows) do
            for _,p in ipairs(row) do
                if p[1]>=x+w then break end
                local left=math.max(0,p[1]-x+pad)
                local right=math.min(w,p[2]-x+pad)
                if right>left then g:rect(left/2,(j-1)/2,(right-left)/2,.5,inks[p[3]]) end
            end
        end
    end,{key=slot,transition='none',shrink=false,opacity=opacity})
    cache[slot]={x=x,w=w,color=color,opacity=opacity,pad=pad,view=view}
    return view,x,travel
end
function M.draw(...)
    if disabled then return end
    local ok,v,x,travel=pcall(render,...)
    if ok then return v,x,travel end
    disabled=true;island.log.warn('Cloudline canvas fallback: '..tostring(v))
end
return M
