---@meta
---@module "rmpcd.mpd"

---These functions correspond to the [MPD protocol](https://mpd.readthedocs.io/en/latest/protocol.html),
---see its documentation for more details.
---
---They are available on global scope by accessing the `mpd` table.
---@class Mpd
local mpd = {}

---Get song by its URI
---@param uri string Song URI
---@return Song|nil # The song object if found
---@return string|nil # Error message if any
function mpd.get_song(uri) end

---Get song by its ID in the current queue
---@param id integer Song ID
---@return QueuedSong|nil # The song object, nil if no song in the queue has this ID
---@return string|nil # Error message if any
function mpd.get_song_by_id(id) end

---Get the currently playing song
---@return QueuedSong|nil # The song object if found
---@return string|nil # Error message if any
function mpd.get_current_song() end

---Get all songs in the current queue
---@return QueuedSong[]|nil # The queued songs, empty if the queue is empty
---@return string|nil # Error message if any
function mpd.get_queue() end

---List the stored playlists
---@return Playlist[]|nil # The stored playlists
---@return string|nil # Error message if any
function mpd.list_playlists() end

---List the song URIs of a playlist
---@param name string Stored playlist name, or URI of a playlist file in the music directory
---@return string[]|nil # Song URIs, relative to the music directory
---@return string|nil # Error message if any
function mpd.list_playlist(name) end

---Save the current queue as a stored playlist
---@param name string Stored playlist name
---@param mode? SaveMode Defaults to `create`
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.save_queue_as_playlist(name, mode) end

---Delete a stored playlist
---@param name string Stored playlist name
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.delete_playlist(name) end

---Rename a stored playlist
---@param name string Stored playlist name
---@param new_name string New playlist name
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.rename_playlist(name, new_name) end

---Set a song sticker
---@param uri string Song URI
---@param name string Sticker name
---@param value string Sticker value
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_song_sticker(uri, name, value) end

---Get a song sticker value
---@param uri string Song URI
---@param name string Sticker name
---@return string|nil # The sticker value, nil if the sticker does not exist or the call failed
---@return string|nil # Error message if any
function mpd.get_song_sticker(uri, name) end

---Set the consume state
---@param value OnOffOneshot The consume state
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_consume(value) end

---Set crossfade duration
---@param seconds integer Crossfade duration in seconds
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_crossfade(seconds) end

---Set the random state
---@param value boolean Whether to enable or disable random
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_random(value) end

---Set the repeat state
---@param value boolean Whether to enable or disable repeat
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_repeat(value) end

---Set the single state
---@param value OnOffOneshot The single state
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_single(value) end

---Set MPD's volume
---@param volume integer Volume between 0 and 100
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.set_volume(volume) end

---Get MPD's current volume
---@return integer|nil # The volume value if successful
---@return string|nil # Error message if any
function mpd.get_volume() end

---Set MPD's volume, supports relative change
---@param value ValueChange `+5` to increase volume by 5, `-5` to decrease by 5 and `5` to set to 5
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.volume(value) end

---Switch to the previous song
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.prev() end

---Switch to the next song
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.next() end

---Start playback
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.play() end

---Pause playback
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.pause() end

---Stop playback
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.stop() end

---Toggle pause state on/off
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.toggle_pause() end

---Seek the current song
---@param value ValueChange `+5` to seek forward by 5 seconds, `-5` to seek backwards by 5 seconds and `5` to seek to the 5th second directly
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.seek_current(value) end

---Returns MPD's current status info
---@return MpdStatus|nil # MPD's current status if successful
---@return string|nil # Error message if any
function mpd.get_status() end

---Get song's album art by searching the song's directory for cover.png, cover.jpg, cover.jxl or
---cover.webp. The exact list depends on the MPD version
---@param uri string The song URI
---@return string|nil # Raw bytes of the image if successful, nil if MPD found no cover file
---@return string|nil # Error message if any
function mpd.album_art(uri) end

---Get song's embedded image
---@param uri string The song URI
---@return string|nil # Raw bytes of the image if successful, nil if the song has none or does not exist
---@return string|nil # Error message if any
function mpd.read_picture(uri) end

---Subscribe to a channel
---@param channel string Channel name
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.subscribe(channel) end

---Unsubscribe from a channel
---@param channel string Channel name
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.unsubscribe(channel) end

---List of currently active channels
---@return string[]|nil # List of active channels if successful
---@return string|nil # Error message if any
function mpd.channels() end

---Send message to a channel
---@param channel string Channel name
---@param message string Message to send
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function mpd.send_message(channel, message) end

---Read messages from all channels that rmpcd is currently subscribed to, this probably should not be
---used directly unless you know what you are doing
---@return table<string, string[]>|nil # Messages if successful
---@return string|nil # Error message if any
function mpd.read_messages() end

---@class Playlist
---@field name string Stored playlist name
---@field last_modified string Last modification time, ISO 8601

---@alias SaveMode "create" | "append" | "replace"

---e.g. "+5", "-10", "50"
---@alias ValueChange string

---@class _G
---@field mpd Mpd

_G.mpd = mpd
return mpd
