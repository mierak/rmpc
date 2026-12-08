---@meta

---Set of random utilities that do not fit anywhere else. Available on the global scope by accessing
---the `util` table.
---@class Util
local util = {}

---Dump table to the logger
---@param tbl table Table to dump
function util.dump_table(tbl) end

---Compute an md5 hash of a value
---@param data string Data to hash
---@return string # The md5 hash
function util.md5(data) end

---Check whether a program exists in path
---@param prog string The program
---@return boolean # Whether the program exists
function util.which(prog) end

---Check whether a value is nil or null, useful to for example validate HTTP responses
---@param value any The value
---@return boolean # Whether the value is nil or null
function util.nil_or_null(value) end

---Deserialize a ron value. RON `None` and `()` decode to a null value, see `nil_or_null`
---@param data integer[] Input bytes
---@return any|nil # Deserialized value if success
---@return string|nil # Error message if any
function util.deserialize_ron(data) end

---Encode a value as JSON. Empty tables become objects, sequences become arrays
---@param value any Value to encode
---@return string|nil # JSON text if successful
---@return string|nil # Error message if any
function util.json_encode(value) end

---Decode JSON text. JSON `null` decodes to a null value, see `nil_or_null`
---@param text string JSON text
---@return any|nil # Decoded value if successful
---@return string|nil # Error message if any
function util.json_decode(text) end

---@class _G
---@field util Util

_G.util = util
return util
