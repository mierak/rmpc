---@meta

---Handle returned by `set_timeout` and `set_interval`.
---@class TimeoutHandle
local TimeoutHandle = {}

---Cancels the timeout or interval
function TimeoutHandle:cancel() end

---Execute things asynchronously. Available on the global scope by accessing the `sync` table.
---@class Sync
local sync = {}

---Schedule a function to run at some later time
---@param timeout_ms integer Timeout in milliseconds
---@param callback fun() A function to run when the timeout expires
---@return TimeoutHandle # A handle to the timeout, call handle:cancel() to cancel the timeout
function sync.set_timeout(timeout_ms, callback) end

---Schedule a function to run repeatedly with an interval. Runs the callback immediately, then every
---interval
---@param interval_ms integer Interval in milliseconds, must be greater than 0
---@param callback fun(handle: TimeoutHandle) A function to run every interval tick
---@return TimeoutHandle # A handle to the interval, call handle:cancel() to cancel the interval
function sync.set_interval(interval_ms, callback) end

---Create a debounced version of a function
---@generic T
---@param interval_ms integer Interval in milliseconds
---@param callback T A function to run when the debounce timeout expires
---@return T # The debounced function, takes the same arguments as `callback` and returns nothing
function sync.debounce(interval_ms, callback) end

---Suspend the plugin for the given time. The plugin does not process any events while sleeping
---@param ms integer Time in milliseconds
function sync.sleep(ms) end

---@class _G
---@field sync Sync

_G.sync = sync
return sync
