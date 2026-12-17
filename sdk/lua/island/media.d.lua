---@meta island.media

---@alias IslandMediaStatus "closed"|"opened"|"changing"|"stopped"|"playing"|"paused"

---@class IslandMediaState
---@field session_id string # Opaque control target; may change with the track ID, local player or SMTC session. Do not persist.
---@field app_id string
---@field title string
---@field artist string
---@field album string
---@field status IslandMediaStatus
---@field playing boolean
---@field is_video boolean # True when the player identifies the media as video.
---@field cover? string # Encoded image bytes for ui.image { bytes = ... }.
---@field cover_url? string # Optional HTTPS thumbnail URL for this track when cover bytes are absent.
---@field position number # Elapsed playback position in nonnegative seconds.
---@field duration number # Track duration in nonnegative seconds, 0 when unknown.
---@field playback_rate number # Media seconds per real second; 0 while not playing.
---@field can_play boolean
---@field can_pause boolean
---@field can_toggle boolean # SMTC or local play/pause toggle, independent of can_play and can_pause.
---@field can_next boolean
---@field can_previous boolean
---@field can_seek boolean # Seekable SMTC timeline or a verified local player control.

---@class IslandMediaOutput
---@field id string # Opaque default playback endpoint ID.
---@field volume number # Master volume in [0, 1], zero while muted.
---@field peak number # Output peak in [0, 1], zero if silent or unavailable.
---@field bands? number[] # Seven relative levels in [0, 1], bass to treble, when loopback is active.

---@class IslandMedia
---@field current fun(): IslandMediaState?, string? # Current SMTC session or supported local playback. Nil without an error if neither is active.
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.media") when state changes.
---@field play fun(state: IslandMediaState): boolean, string?
---@field pause fun(state: IslandMediaState): boolean, string?
---@field toggle fun(state: IslandMediaState): boolean, string?
---@field next fun(state: IslandMediaState): boolean, string?
---@field previous fun(state: IslandMediaState): boolean, string?
---@field seek fun(state: IslandMediaState, seconds: number): boolean, string? # Request [0, duration]; watch for the actual position.
---@field output fun(analyze?: boolean): IslandMediaOutput?, string? # True samples loopback, false stops it, omitted reads volume and peak only.
---@field set_volume fun(id: string, level: number): IslandMediaOutput?, string? # Set [0, 1] only if id is still the default; positive values unmute.
local media = {}

---Post full UTF-8 LRC or "" to event asynchronously. Replaces the previous lookup; pass nil to cancel.
---@overload fun(state: nil): boolean
---@param state IslandMediaState
---@param event string
---@return boolean? ok, string? err
function media.lyrics(state, event) end

return media
