---@meta island.resources

---@class IslandResourceOptions
---@field cpu? boolean
---@field gpu? boolean
---@field memory? boolean
---@field disk? boolean

---@class IslandResourceSnapshot
---@field uptime integer # Seconds since system start, including sleep.
---@field boot_time? integer # Estimated Unix timestamp of system start.
---@field cpu? number # Busy time, 0–1.
---@field processors? integer # Logical processors.
---@field cpu_mhz? number # Actual processor frequency.
---@field requested_mhz? number # OS-requested frequency if actual frequency is unavailable.
---@field cpu_watts? number # Sum of RAPL package power, excluding overlapping core meters.
---@field gpu? number # Busiest physical GPU engine across adapters, 0–1.
---@field gpu_dedicated? number # Dedicated memory used by all adapters, bytes.
---@field gpu_shared? number # Shared memory used by all adapters, bytes.
---@field memory? number # Physical memory in use, 0–1.
---@field memory_used? number # Bytes.
---@field memory_total? number # Bytes.
---@field disk? number # Mean active time across physical disks, 0–1.
---@field disk_read? number # Total bytes read per second.
---@field disk_write? number # Total bytes written per second.
---@field meter_watts? number # Highest individual hardware power meter reading.
---@field battery_watts? number # Battery discharge rate, only while discharging.

---@class IslandResourceSampler
---@field sample fun(self: IslandResourceSampler): IslandResourceSnapshot # Synchronous. Missing, disabled or not yet primed counters are omitted. Allow about a second between samples.
---@field close fun(self: IslandResourceSampler) # Idempotent; closes the query and discards the baseline.

---@class IslandResources
---@field open fun(options?: IslandResourceOptions): IslandResourceSampler # All four switches default to true.
local resources = {}

return resources
