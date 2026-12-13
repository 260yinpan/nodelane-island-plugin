---@meta island.media

---@alias IslandMediaStatus "closed"|"opened"|"changing"|"stopped"|"playing"|"paused"

---@class IslandMediaState
---@field session_id string # Opaque identity for this module's current session; do not persist.
---@field app_id string
---@field title string
---@field artist string
---@field album string
---@field status IslandMediaStatus
---@field playing boolean
---@field cover? string # Encoded image bytes for ui.image { bytes = ... }.
---@field position number # Elapsed playback position in nonnegative seconds.
---@field duration number # Track duration in nonnegative seconds, 0 when unknown.
---@field can_play boolean
---@field can_pause boolean
---@field can_toggle boolean # Native play/pause toggle, independent of can_play and can_pause.
---@field can_next boolean
---@field can_previous boolean
---@field can_seek boolean

---@class IslandMedia
---@field current fun(): IslandMediaState?, string? # Nil without an error when no session is active.
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.media") when state changes.
---@field play fun(state: IslandMediaState): boolean, string?
---@field pause fun(state: IslandMediaState): boolean, string?
---@field toggle fun(state: IslandMediaState): boolean, string?
---@field next fun(state: IslandMediaState): boolean, string?
---@field previous fun(state: IslandMediaState): boolean, string?
---@field seek fun(state: IslandMediaState, seconds: number): boolean, string?
local media = {}

return media
