---@meta

---Filesystem API. These are available on global scope by accessing the `fs` table.
---@class Fs
local fs = {}

---Check whether a file or directory exists
---@param path string Path to check
---@return boolean # true if the path exists
---@return string|nil # Error message if any
function fs.exists(path) end

---Create all directories in the path if they do not exist already
---@param path string Directory path
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function fs.create_dir_all(path) end

---Create a directory
---@param path string Directory path
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function fs.create_dir(path) end

---Write raw bytes to a file
---@param path string File path
---@param contents integer[] Raw bytes
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function fs.write(path, contents) end

---Write a string to a file
---@param path string File path
---@param contents string Content to write
---@return boolean # Whether the call was successful
---@return string|nil # Error message if any
function fs.write_str(path, contents) end

---Read raw bytes from a file
---@param path string File path
---@return integer[]|nil # Raw bytes if successful
---@return string|nil # Error message if any
function fs.read(path) end

---Read file as string
---@param path string File path
---@return string|nil # String content if successful
---@return string|nil # Error message if any
function fs.read_str(path) end

---Delete a file
---@param path string File path
---@return boolean # Whether the file was deleted
---@return string|nil # Error message if any
function fs.delete(path) end

---Remove a directory
---@param path string Directory path
---@return boolean # Whether the directory was deleted
---@return string|nil # Error message if any
function fs.remove_dir(path) end

---Remove a directory recursively
---@param path string Directory path
---@return boolean # Whether the directory was deleted
---@return string|nil # Error message if any
function fs.remove_dir_all(path) end

---List the entries of a directory, not recursive
---@param path string Directory path
---@return string[]|nil # Names of the files and directories inside the directory
---@return string|nil # Error message if any
function fs.list_dir(path) end

---@class _G
---@field fs Fs

_G.fs = fs
return fs
