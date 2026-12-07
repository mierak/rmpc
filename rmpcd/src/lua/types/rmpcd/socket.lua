---@meta

---@class UnixSocketHandlers
---@field on_data fun(data: string) Called with raw bytes as they arrive.
---@field on_close fun(reason: string | nil) | nil Called once when the peer closes the connection (`nil`) or it fails (error message). Not called after `close` or when a `write` timeout closes the socket.
---@field write_timeout_ms integer|nil How long a single `write` may take in milliseconds, 5000 by default. The socket is closed on timeout.

---The socket returned by `connect_unix`. Call its functions with `:`.
---@class UnixSocket
local UnixSocket = {}

---Write raw bytes to the socket
---@param data string Bytes to write
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any. `"closed"` once the socket is closed, `"timeout"` when the peer did not read in time
function UnixSocket:write(data) end

---Close the socket, no handlers are called after this. Always call it when done, a socket that is
---merely dropped is only closed by the garbage collector
function UnixSocket:close() end

---Unix domain socket client. Available on the global scope by accessing the `socket` table.
---
---Chunk boundaries are arbitrary, framing is up to the plugin.
---
---```lua
---local sock, err = socket.connect_unix("/run/user/1000/app.sock", {
---    on_data = function(data)
---        log.info("received " .. #data .. " bytes")
---    end,
---    on_close = function(reason)
---        log.warn("socket closed: " .. (reason or "by peer"))
---    end,
---})
---if sock == nil then
---    log.error("connect failed: " .. err)
---    return
---end
---sock:write("hello")
---```
---@class Socket
local socket = {}

---Connect to a Unix domain socket
---@param path string Path to the socket file
---@param handlers UnixSocketHandlers Handlers and options
---@return UnixSocket|nil # The connected socket if successful
---@return string|nil # Error message if any
function socket.connect_unix(path, handlers) end

---@class _G
---@field socket Socket

_G.socket = socket
return socket
