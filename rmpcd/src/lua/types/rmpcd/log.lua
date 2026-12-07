---@meta

---Logging facilities. Available on the global scope by accessing the `log` table.
---@class Log
local log = {}

---Log at the info level
---@param msg string String content to log
function log.info(msg) end

---Log at the warn level
---@param msg string String content to log
function log.warn(msg) end

---Log at the error level
---@param msg string String content to log
function log.error(msg) end

---Log at the debug level
---@param msg string String content to log
function log.debug(msg) end

---Log at the trace level
---@param msg string String content to log
function log.trace(msg) end

---@class _G
---@field log Log

_G.log = log
return log
