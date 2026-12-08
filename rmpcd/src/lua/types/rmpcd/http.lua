---@meta

---@alias HttpMethod "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"

---A part of a multipart/form-data body.
---@class HttpMultipartPart
---@field name string Form field name
---@field value string Part content, may contain raw bytes, e.g. from `bytes()` of another response
---@field filename? string File name of the part, e.g. for file uploads
---@field content_type? string MIME type of the part. Raises an error if it is not a valid MIME type.

---Options for `http.call`.
---@class HttpRequestOpts
---@field method? HttpMethod HTTP method. Defaults to `GET`.
---@field headers? table<string, string> HTTP headers
---@field body? string Request body
---@field form? table<string, string> Sent as an application/x-www-form-urlencoded body. Takes precedence over `body`.
---@field multipart? HttpMultipartPart[] Sent as a multipart/form-data body. Takes precedence over `form` and `body`.
---@field params? table<string, string> Query parameters
---@field timeout_ms? integer Request timeout in milliseconds. The response has `error` set when it is exceeded. Defaults to 60000.

---Options for `http.get`.
---@class HttpGetOpts
---@field headers? table<string, string> HTTP headers
---@field params? table<string, string> Query parameters
---@field timeout_ms? integer Request timeout in milliseconds. The response has `error` set when it is exceeded. Defaults to 60000.

---Options for `http.post`.
---@class HttpPostOpts
---@field headers? table<string, string> HTTP headers
---@field body? string Request body
---@field form? table<string, string> Sent as an application/x-www-form-urlencoded body. Takes precedence over `body`.
---@field multipart? HttpMultipartPart[] Sent as a multipart/form-data body. Takes precedence over `form` and `body`.
---@field params? table<string, string> Query parameters
---@field timeout_ms? integer Request timeout in milliseconds. The response has `error` set when it is exceeded. Defaults to 60000.

---Response returned by `http.call`, `http.get` and `http.post`.
---@class HttpResponse
---@field code integer|nil HTTP response code
---@field error string|nil Error message if any. Also set for 4xx and 5xx responses, `code`, `headers` and the body are still available then.
---@field headers table<string, string>|nil Response headers, case insensitive.
local HttpResponse = {}

---Decodes the body as JSON. JSON `null` decodes to a null value, see `nil_or_null`. Sets `error` if
---the body cannot be read.
---@return any|nil # The JSON value, nil if no response was received, the body could not be read or is not valid JSON
---@return string|nil # Error message if the body is not valid JSON
function HttpResponse:json() end

---Gets the body text. Sets `error` if the body cannot be read.
---@return string|nil # The body, nil if no response was received or the body could not be read
function HttpResponse:text() end

---Gets the raw body, e.g. for images. The body is read once, by the first of `text()`, `json()` or
---`bytes()`; later calls return that same body, so call it first to get the undecoded bytes. Sets
---`error` if the body cannot be read.
---@return string|nil # The body, nil if no response was received or the body could not be read
function HttpResponse:bytes() end

---A simple HTTP client. Available on the global scope by accessing the `http` table.
---@class RmpcdHttp
local http = {}

---Do an HTTP call
---@param url string URL to call to
---@param opts? HttpRequestOpts Options for the HTTP request
---@return HttpResponse # The response
function http.call(url, opts) end

---Do a GET request
---@param url string URL to call to
---@param opts? HttpGetOpts Options for the GET HTTP request
---@return HttpResponse # The response
function http.get(url, opts) end

---Do a POST request
---@param url string URL to call to
---@param opts? HttpPostOpts Options for the POST HTTP request
---@return HttpResponse # The response
function http.post(url, opts) end

---@class _G
---@field http RmpcdHttp

_G.http = http
return http
