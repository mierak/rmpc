---@meta

---Spawn external processes. Available on the global scope by accessing the `process` table.
---@class Process
local process = {}

---Spawn an external process
---@param cmd string[] First element is the program to spawn, rest are passed in as arguments
---@return integer|nil # The child process PID
---@return string|nil # Error message if any
function process.spawn(cmd) end

---Get the PID of rmpcd itself
---@return integer # The process ID
function process.pid() end

---@class _G
---@field process Process

_G.process = process
return process
