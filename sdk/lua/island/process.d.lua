---@meta island.process

---@alias IslandCommand string|string[] # Command line, or executable followed by literal arguments.

---@class IslandSpawnOptions
---@field cwd? string
---@field env? table<string, string> # Overrides the inherited environment, case-insensitively.
---@field stdin? string # Bytes.

---@class IslandRunOptions: IslandSpawnOptions
---@field timeout_ms? integer # Positive milliseconds, default 10000.

---@class IslandProcessResult
---@field ok boolean # code == 0
---@field code integer
---@field stdout string # Bytes.
---@field stderr string # Bytes.

---@class IslandProcess
---@field run fun(cmd: IslandCommand, opts?: IslandRunOptions): IslandProcessResult?, string?
---@field spawn fun(cmd: IslandCommand, opts?: IslandSpawnOptions): { pid: integer }?, string?
local process = {}

return process
