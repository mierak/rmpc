use std::{collections::HashMap, fmt, time::Duration};

use mlua::{AnyUserData, ExternalResult, Lua, LuaSerdeExt, Table, Value};
use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use tracing::{trace, warn};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
const USER_AGENT: &str = concat!("rmpcd/", env!("CARGO_PKG_VERSION"));

pub fn create(lua: &Lua) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;

    // reqwest is built without a bundled crypto provider; use ring. Fails only
    // if a provider was already installed, which is fine.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(DEFAULT_TIMEOUT)
        .build()
        .into_lua_err()?;
    lua.set_app_data(client);

    let call = lua.create_async_function(async |lua, (url, opts): (String, Option<Value>)| {
        let opts: RequestOpts =
            opts.map_or_else(|| Ok(RequestOpts::default()), |v| lua.from_value(v))?;

        do_call(lua, &url, Some(opts)).await
    })?;

    let get = lua.create_async_function(async |lua, (url, opts): (String, Option<Value>)| {
        let opts: GetOpts = opts.map_or_else(|| Ok(GetOpts::default()), |v| lua.from_value(v))?;

        do_call(lua, &url, Some(RequestOpts { method: Method::Get, ..opts.into() })).await
    })?;

    let post = lua.create_async_function(async |lua, (url, opts): (String, Option<Value>)| {
        let opts: PostOpts = opts.map_or_else(|| Ok(PostOpts::default()), |v| lua.from_value(v))?;

        do_call(lua, &url, Some(RequestOpts { method: Method::Post, ..opts.into() })).await
    })?;

    tbl.set("call", call)?;
    tbl.set("get", get)?;
    tbl.set("post", post)?;

    Ok(tbl)
}

async fn do_call(lua: Lua, url: &str, opts: Option<RequestOpts>) -> mlua::Result<Table> {
    let opts = opts.unwrap_or_default();
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    trace!(method = ?opts.method, host = %host, "Sending HTTP request");

    let result = create_result(&lua)?;

    let mut client = lua
        .try_app_data_ref::<reqwest::Client>()
        .into_lua_err()?
        .expect("Expected http client to exist in lua")
        .request(opts.method.into(), url);

    for (k, v) in opts.headers {
        client = client.header(k, v);
    }

    if !opts.params.is_empty() {
        client = client.query(&opts.params);
    }

    if let Some(multipart) = opts.multipart {
        let mut parts = reqwest::multipart::Form::new();
        for field in multipart {
            let mut part = reqwest::multipart::Part::bytes(field.value.unwrap_or_default());
            if let Some(filename) = field.filename {
                part = part.file_name(filename);
            }
            if let Some(content_type) = field.content_type {
                part = part.mime_str(&content_type).map_err(|_| {
                    mlua::Error::runtime(format!("Invalid multipart content_type: {content_type}"))
                })?;
            }
            parts = parts.part(field.name, part);
        }
        client = client.multipart(parts);
    } else if let Some(form) = opts.form {
        client = client.form(&form);
    } else if let Some(body) = opts.body {
        client = client.body(body);
    }

    if let Some(ms) = opts.timeout_ms {
        client = client.timeout(Duration::from_millis(ms));
    }

    let response = match client.send().await {
        Ok(resp) => resp,
        Err(e) => {
            set_error(&result, &host, "HTTP request failed", e)?;
            return Ok(result);
        }
    };

    result.set("code", response.status().as_u16())?;

    let headers = lua.create_table()?;
    for name in response.headers().keys() {
        let values: Vec<&[u8]> = response
            .headers()
            .get_all(name)
            .iter()
            .map(reqwest::header::HeaderValue::as_bytes)
            .collect();
        headers.raw_set(name.as_str(), lua.create_string(values.join(b", ".as_slice()))?)?;
    }
    let lowercase_lookup = lua.create_function(|_, (headers, name): (Table, String)| {
        headers.raw_get::<Value>(name.to_ascii_lowercase())
    })?;
    headers.set_metatable(Some(lua.create_table_from([("__index", lowercase_lookup)])?))?;
    result.set("headers", headers)?;

    if let Err(e) = response.error_for_status_ref() {
        set_error(&result, &host, "HTTP request failed", e)?;
    }

    result.raw_set("response", lua.create_any_userdata(response)?)?;

    Ok(result)
}

fn create_result(lua: &Lua) -> mlua::Result<Table> {
    let result = lua.create_table()?;

    let json = lua.create_async_function(async |lua, this: Table| {
        let Some(body) = read_body(&lua, &this, false).await? else {
            return Ok((Value::Nil, None));
        };
        let json = match serde_json::from_slice::<serde_json::Value>(&body.as_bytes()) {
            Ok(json) => json,
            Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
        };
        match lua.to_value(&json) {
            Ok(val) => Ok((val, None)),
            Err(err) => Ok((Value::Nil, Some(err.to_string()))),
        }
    })?;
    let text =
        lua.create_async_function(async |lua, this: Table| read_body(&lua, &this, false).await)?;
    let bytes =
        lua.create_async_function(async |lua, this: Table| read_body(&lua, &this, true).await)?;
    let body = lua.create_async_function(async |lua, (this, key): (Table, Value)| {
        if key.as_string().is_none_or(|key| key != "body") {
            return Ok(None);
        }
        read_body(&lua, &this, false).await
    })?;

    result.set("json", json)?;
    result.set("text", text)?;
    result.set("bytes", bytes)?;
    result.set_metatable(Some(lua.create_table_from([("__index", body)])?))?;

    Ok(result)
}

async fn read_body(lua: &Lua, result: &Table, raw: bool) -> mlua::Result<Option<mlua::String>> {
    let Some(unread) = result.raw_get::<Option<AnyUserData>>("response")? else {
        return result.raw_get("body");
    };
    result.raw_remove("response")?;
    let response = unread.take::<reqwest::Response>()?;
    let host = response.url().host_str().unwrap_or_default().to_owned();

    let body = if raw {
        response.bytes().await.map(Vec::from)
    } else {
        response.text().await.map(String::into_bytes)
    };

    match body {
        Ok(body) => {
            let body = lua.create_string(body)?;
            result.raw_set("body", &body)?;
            Ok(Some(body))
        }
        Err(e) => {
            set_error(result, &host, "Failed to read response body", e)?;
            Ok(None)
        }
    }
}

fn set_error(result: &Table, host: &str, context: &str, e: reqwest::Error) -> mlua::Result<()> {
    let e = e.without_url();
    warn!(host = %host, "{context}: {e}");

    if result.contains_key("error")? {
        return Ok(());
    }
    result.set("error", e.to_string())
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Method {
    #[default]
    Get,
    Post,
    Put,
    Delete,
    Patch,
    Head,
    Options,
    Connect,
    Trace,
}

impl From<Method> for reqwest::Method {
    fn from(value: Method) -> Self {
        match value {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Delete => reqwest::Method::DELETE,
            Method::Patch => reqwest::Method::PATCH,
            Method::Head => reqwest::Method::HEAD,
            Method::Options => reqwest::Method::OPTIONS,
            Method::Connect => reqwest::Method::CONNECT,
            Method::Trace => reqwest::Method::TRACE,
        }
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
struct RequestOpts {
    #[serde(default)]
    method: Method,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_bytes")]
    body: Option<Vec<u8>>,
    form: Option<HashMap<String, String>>,
    multipart: Option<Vec<MultipartPart>>,
    #[serde(default)]
    params: HashMap<String, String>,
    timeout_ms: Option<u64>,
}

#[derive(Default, Debug, Serialize, Deserialize)]
struct GetOpts {
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    params: HashMap<String, String>,
    timeout_ms: Option<u64>,
}

#[derive(Default, Debug, Serialize, Deserialize)]
struct PostOpts {
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_bytes")]
    body: Option<Vec<u8>>,
    form: Option<HashMap<String, String>>,
    multipart: Option<Vec<MultipartPart>>,
    #[serde(default)]
    params: HashMap<String, String>,
    timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct MultipartPart {
    name: String,
    #[serde(default, deserialize_with = "deserialize_bytes")]
    value: Option<Vec<u8>>,
    filename: Option<String>,
    content_type: Option<String>,
}

fn deserialize_bytes<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<u8>>, D::Error> {
    struct BytesVisitor;

    impl Visitor<'_> for BytesVisitor {
        type Value = Option<Vec<u8>>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a string")
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.into()))
        }

        fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
            Ok(Some(v.to_vec()))
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }

    deserializer.deserialize_bytes(BytesVisitor)
}

impl From<GetOpts> for RequestOpts {
    fn from(value: GetOpts) -> Self {
        Self {
            method: Method::Get,
            headers: value.headers,
            body: None,
            form: None,
            multipart: None,
            params: value.params,
            timeout_ms: value.timeout_ms,
        }
    }
}

impl From<PostOpts> for RequestOpts {
    fn from(value: PostOpts) -> Self {
        Self {
            method: Method::Post,
            headers: value.headers,
            body: value.body,
            form: value.form,
            multipart: value.multipart,
            params: value.params,
            timeout_ms: value.timeout_ms,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mlua::Lua;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpSocket},
    };

    fn lua_with_url(url: String) -> Lua {
        let lua = Lua::new();
        lua.globals().set("http", super::create(&lua).unwrap()).unwrap();
        lua.globals().set("url", url).unwrap();
        lua
    }

    fn closed_port() -> (TcpSocket, String) {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let url = format!("http://{}/", socket.local_addr().unwrap());
        (socket, url)
    }

    async fn get_with_secret(url: String) -> (Option<u16>, Option<String>, Option<String>) {
        lua_with_url(url)
            .load("local r = http.get(url, { params = { sk = 'secret' } }) return r.code, r.error, r:text()")
            .eval_async()
            .await
            .unwrap()
    }

    async fn serve_once(response: impl AsRef<[u8]> + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 4096]).await.unwrap();
            stream.write_all(response.as_ref()).await.unwrap();
        });
        url
    }

    #[tokio::test]
    async fn error_status_keeps_body_and_hides_query() {
        let url = serve_once(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"error\":9}",
        )
        .await;

        let (code, error, body) = get_with_secret(url).await;

        assert_eq!(code, Some(403));
        assert_eq!(body.as_deref(), Some(r#"{"error":9}"#));
        let error = error.expect("4xx should still set error");
        assert!(error.contains("403"), "error should describe the status: {error}");
        assert!(!error.contains("secret"), "error leaks the query string: {error}");
    }

    #[tokio::test]
    async fn failed_body_read_keeps_status_error() {
        let url =
            serve_once("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 100\r\n\r\nshort")
                .await;

        let (code, error, body) = get_with_secret(url).await;

        assert_eq!(code, Some(500));
        assert_eq!(body, None);
        let error = error.expect("5xx should set error");
        assert!(error.contains("500"), "status error was overwritten: {error}");
    }

    #[tokio::test]
    async fn connection_error_hides_query() {
        let (_port, url) = closed_port();
        let (code, error, _) = get_with_secret(url).await;

        assert_eq!(code, None);
        let error = error.expect("connection failure should set error");
        assert!(!error.contains("secret"), "error leaks the query string: {error}");
    }

    #[tokio::test]
    async fn text_and_json_return_nil_without_body() {
        let (_port, url) = closed_port();
        let (text_is_nil, json_is_nil): (bool, bool) = lua_with_url(url)
            .load("local r = http.get(url) return r:text() == nil, r:json() == nil")
            .eval_async()
            .await
            .unwrap();

        assert!(text_is_nil);
        assert!(json_is_nil);
    }

    #[tokio::test]
    async fn json_returns_error_on_invalid_body() {
        let url =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nnot j")
                .await;

        let (value_is_nil, err, resp_error): (bool, Option<String>, Option<String>) =
            lua_with_url(url)
                .load(
                    "local r = http.get(url) local v, err = r:json() return v == nil, err, r.error",
                )
                .eval_async()
                .await
                .unwrap();

        assert!(value_is_nil);
        assert!(err.is_some());
        assert_eq!(resp_error, None);
    }

    #[tokio::test]
    async fn bytes_keeps_binary_body() {
        let url = serve_once(
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n\xff\xd8\xff\xe0",
        )
        .await;

        let lua = lua_with_url(url);
        let body: mlua::String =
            lua.load("return http.get(url):bytes()").eval_async().await.unwrap();

        assert_eq!(body.as_bytes().to_vec(), b"\xff\xd8\xff\xe0");
    }

    #[tokio::test]
    async fn body_can_be_read_repeatedly() {
        let url = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
        )
        .await;

        let (first, second, body): (bool, bool, String) = lua_with_url(url)
            .load(
                "local r = http.get(url) local body = r.body return r:json().ok, r:json().ok, body",
            )
            .eval_async()
            .await
            .unwrap();

        assert!(first);
        assert!(second);
        assert_eq!(body, r#"{"ok":true}"#);
    }

    #[tokio::test]
    async fn post_accepts_binary_body() {
        let url =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;

        let code: Option<u16> = lua_with_url(url)
            .load(r"return http.post(url, { body = '\xff\xd8\xff\xe0' }).code")
            .eval_async()
            .await
            .unwrap();

        assert_eq!(code, Some(200));
    }

    #[tokio::test]
    async fn post_accepts_string_body() {
        let url =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;

        let code: Option<u16> = lua_with_url(url)
            .load(r#"return http.post(url, { body = '{"a":"café"}' }).code"#)
            .eval_async()
            .await
            .unwrap();

        assert_eq!(code, Some(200));
    }

    #[tokio::test]
    async fn exposes_response_headers() {
        let url = serve_once(
            "HTTP/1.1 200 OK\r\nRetry-After: 120\r\nX-Tag: a\r\nX-Tag: b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;

        let (retry_after, mixed_case, tags): (String, String, String) = lua_with_url(url)
            .load("local r = http.get(url) return r.headers['retry-after'], r.headers['Retry-After'], r.headers['x-tag']")
            .eval_async()
            .await
            .unwrap();

        assert_eq!(retry_after, "120");
        assert_eq!(mixed_case, "120");
        assert_eq!(tags, "a, b");
    }

    #[tokio::test]
    async fn post_sends_form_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let len = stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8_lossy(&request[..len]).into_owned()
        });

        lua_with_url(url)
            .load("http.post(url, { form = { artist = 'Foo Bar' } })")
            .exec_async()
            .await
            .unwrap();

        let request = server.await.unwrap();
        assert!(
            request.contains("content-type: application/x-www-form-urlencoded\r\n"),
            "{request}"
        );
        assert!(request.ends_with("\r\n\r\nartist=Foo+Bar"), "{request}");
    }

    #[tokio::test]
    async fn post_sends_multipart_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"--\r\n") {
                let mut chunk = [0; 4096];
                let len = stream.read(&mut chunk).await.unwrap();
                if len == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..len]);
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            request
        });

        lua_with_url(url)
            .load(
                r"http.post(url, { multipart = {
                    { name = 'title', value = 'hello' },
                    { name = 'cover', value = '\xff\xd8\xff\xe0', filename = 'cover.jpg', content_type = 'image/jpeg' },
                } })",
            )
            .exec_async()
            .await
            .unwrap();

        let request = server.await.unwrap();
        let position =
            |needle: &[u8]| request.windows(needle.len()).position(|window| window == needle);
        assert!(position(b"content-type: multipart/form-data; boundary=").is_some());
        let title = position(b"Content-Disposition: form-data; name=\"title\"\r\n\r\nhello\r\n");
        let cover = position(
            b"Content-Disposition: form-data; name=\"cover\"; filename=\"cover.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n\xff\xd8\xff\xe0\r\n",
        );
        assert!(title.unwrap() < cover.unwrap());
    }
}
