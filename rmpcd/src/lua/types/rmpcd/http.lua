---@meta

---@alias HttpMethod
---| "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"

---@class HttpMultipartPart
---@field name string
---@field value string
---@field filename? string
---@field content_type? string

---@class HttpRequestOpts
---@field method? HttpMethod
---@field headers? table<string, string>
---@field body? string
---@field form? table<string, string> Sent as an application/x-www-form-urlencoded body.
---@field multipart? HttpMultipartPart[] Sent as a multipart/form-data body.
---@field params? table<string, string>
---@field timeout_ms? integer Defaults to 60000.

---@class HttpGetOpts
---@field headers? table<string, string>
---@field params? table<string, string>
---@field timeout_ms? integer Defaults to 60000.

---@class HttpPostOpts
---@field headers? table<string, string>
---@field body? string
---@field form? table<string, string> Sent as an application/x-www-form-urlencoded body.
---@field multipart? HttpMultipartPart[] Sent as a multipart/form-data body.
---@field params? table<string, string>
---@field timeout_ms? integer Defaults to 60000.

---@class HttpResponse
---@field code integer|nil
---@field error string|nil
---@field headers table<string, string>|nil Response headers, case insensitive.
---@field json fun(self: HttpResponse): (any|nil) Decoded body, nil if the request failed before a body was read. Raises if the body is not valid JSON.
---@field text fun(self: HttpResponse): (string|nil) The body, nil if the request failed before a body was read.
---@field bytes fun(self: HttpResponse): (string|nil) The raw body, e.g. for images. The body is read once, by the first of `text()`, `json()` or `bytes()`; later calls return that same body.

---@class RmpcdHttp
---@field call fun(url: string, opts?: HttpRequestOpts): HttpResponse
---@field get fun(url: string, opts?: HttpGetOpts): HttpResponse
---@field post fun(url: string, opts?: HttpPostOpts): HttpResponse

---@type RmpcdHttp
---@diagnostic disable-next-line: lowercase-global

---@class _G
---@field http RmpcdHttp

local http = {}
_G.http = http
return http
