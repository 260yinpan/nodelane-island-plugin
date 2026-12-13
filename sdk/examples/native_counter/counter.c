/* From an x64 Native Tools prompt in this directory:
   cl /nologo /W4 /LD /MD /I..\..\..\..\island\sdk\include counter.c /link /out:counter.dll */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include "island.h"

typedef struct Counter {
    const IslandApi *api;
    IslandPlugin plugin;
    HANDLE stop;
    HANDLE increment;
    HANDLE thread;
} Counter;

static DWORD WINAPI count_clicks(void *arg) {
    Counter *c = arg;
    HANDLE events[] = { c->stop, c->increment };
    unsigned long long count = 0;
    while (WaitForMultipleObjects(2, events, FALSE, INFINITE) == WAIT_OBJECT_0 + 1) {
        char bytes[32];
        int len = snprintf(bytes, sizeof(bytes), "%llu", ++count);
        if (len < 0 || c->api->post(c->plugin, "counter", bytes, (size_t)len) < 0)
            break;
    }
    return 0;
}

__declspec(dllexport) Counter *counter_start(const IslandApi *api, IslandPlugin plugin) {
    if (!api || api->abi_version < ISLAND_ABI_VERSION || api->size < sizeof(IslandApi))
        return NULL;
    Counter *c = calloc(1, sizeof(*c));
    if (!c) return NULL;
    c->api = api;
    c->plugin = plugin;
    c->stop = CreateEventW(NULL, TRUE, FALSE, NULL);
    c->increment = CreateSemaphoreW(NULL, 0, LONG_MAX, NULL);
    if (c->stop && c->increment)
        c->thread = CreateThread(NULL, 0, count_clicks, c, 0, NULL);
    if (c->thread) return c;
    if (c->stop) CloseHandle(c->stop);
    if (c->increment) CloseHandle(c->increment);
    free(c);
    return NULL;
}

__declspec(dllexport) void counter_increment(Counter *c) {
    ReleaseSemaphore(c->increment, 1, NULL);
}

__declspec(dllexport) void counter_stop(Counter *c) {
    SetEvent(c->stop);
    WaitForSingleObject(c->thread, INFINITE);
    CloseHandle(c->thread);
    CloseHandle(c->increment);
    CloseHandle(c->stop);
    free(c);
}
