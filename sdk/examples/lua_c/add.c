/* Build from this directory in an x64 Native Tools prompt after cargo build -p island-script:
   cl /nologo /LD /MD /W4 /I..\..\..\..\island\third_party\luajit\src add.c ..\..\..\..\island\sdk\lib\lua51.lib */
#include "lua.h"
#include "lauxlib.h"

static int add(lua_State *L) {
    lua_Number left = luaL_checknumber(L, 1);
    lua_Number right = luaL_checknumber(L, 2);
    lua_pushnumber(L, left + right);
    return 1;
}

__declspec(dllexport) int luaopen_add(lua_State *L) {
    lua_pushcfunction(L, add);
    return 1;
}
