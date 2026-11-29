//! Debuggable web pages: Chrome's tabs and the WebViews of apps that enabled debugging. Each listens on an abstract
//! unix socket named `…devtools_remote…` (`chrome_devtools_remote`, `webview_devtools_remote_<pid>`,
//! `<package>_devtools_remote`) that speaks the Chrome DevTools protocol: `GET /json` lists the pages, and a
//! WebSocket at `/devtools/page/<id>` takes commands. Both go through an adb `localabstract:` stream; no port is
//! forwarded on the host.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

use crate::display::{SEP, sections};
use crate::{Device, DeviceError, QUERY, Result, limit};

/// One debuggable page
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WebTarget {
    pub id: String,
    pub title: String,
    pub url: String,
    /// The abstract socket name, without the `@`
    pub socket: String,
    /// The app the socket's NAME points at, for showing: `chrome`, the process name of the pid in a WebView socket's
    /// name, or the package in `<package>_devtools_remote`. Not proof of who listens: any app can give an abstract
    /// socket any name (the bank's pid in `webview_devtools_remote_<pid>`, `chrome_devtools_remote` itself), and
    /// without root the listening process can't be told (`/proc/<pid>/fd` of another app is closed to adb's shell)
    pub app: String,
    /// DevTools' type: `page`, `iframe`, `service_worker`, `other`…
    pub kind: String,
}

const SOCKET_MARK: &str = "devtools_remote";
const CHROME_SOCKET: &str = "chrome_devtools_remote";
const WEBVIEW_PREFIX: &str = "webview_devtools_remote_";
/// One socket's page list: a frozen app must not hold up the others
const LIST_ONE: Duration = Duration::from_secs(5);
/// Biggest `/json` answer read (a browser with hundreds of tabs is still far below)
const MAX_JSON: usize = 8 * 1024 * 1024;
/// The id of the one DevTools command sent per connection
const EVAL_ID: u64 = 1;

/// The DevTools socket names in `/proc/net/unix` (the last column, `@name` for abstract sockets), each once
pub(crate) fn parse_sockets(proc_net_unix: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in proc_net_unix.lines() {
        if let Some(name) = line.split_whitespace().last().and_then(|p| p.strip_prefix('@'))
            && name.contains(SOCKET_MARK)
            && !out.iter().any(|o| o == name)
        {
            out.push(name.to_owned());
        }
    }
    out
}

/// The pid in a WebView socket name
fn webview_pid(socket: &str) -> Option<u32> {
    socket.strip_prefix(WEBVIEW_PREFIX)?.parse().ok()
}

/// The app a socket's name points at ([`WebTarget::app`]: a label, not proof of ownership): `chrome`, the process
/// name of a WebView's pid (from `cmdline`), or the package in `<package>_devtools_remote`
pub(crate) fn app_of(socket: &str, cmdline: Option<&str>) -> String {
    if socket == CHROME_SOCKET {
        return "chrome".to_owned();
    }
    if webview_pid(socket).is_some() {
        // process names of secondary processes are `package:name`
        let name = cmdline.unwrap_or_default().split(['\0', ' ', ':']).next().unwrap_or_default().trim();
        return if name.is_empty() { socket.to_owned() } else { name.to_owned() };
    }
    match socket.find(&format!("_{SOCKET_MARK}")) {
        Some(at) if at > 0 => socket[..at].to_owned(),
        _ => socket.to_owned(),
    }
}

/// Reads an HTTP/1.1 response: status, then a body of `Content-Length` bytes (or up to the end of the stream)
pub(crate) async fn read_http<S: AsyncRead + Unpin>(s: &mut S) -> Result<(u16, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = s.read(&mut chunk).await?;
        if n == 0 || buf.len() > MAX_JSON {
            return Err(DeviceError::Refused("DevTools: incomplete HTTP response".into()));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let status = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let length = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
    });
    let mut body = buf[head_end + 4..].to_vec();
    match length {
        Some(n) if n <= MAX_JSON => {
            while body.len() < n {
                let r = s.read(&mut chunk).await?;
                if r == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..r]);
            }
            body.truncate(n);
        }
        _ => {
            s.take(MAX_JSON as u64).read_to_end(&mut body).await?;
        }
    }
    Ok((status, body))
}

#[derive(serde::Deserialize)]
struct JsonTarget {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default, rename = "type")]
    kind: String,
}

/// The pages in a `/json` answer
pub(crate) fn parse_targets(body: &[u8], socket: &str, app: &str) -> Result<Vec<WebTarget>> {
    let list: Vec<JsonTarget> =
        serde_json::from_slice(body).map_err(|e| DeviceError::Refused(format!("DevTools /json: {e}")))?;
    Ok(list
        .into_iter()
        .filter(|t| !t.id.is_empty())
        .map(|t| WebTarget {
            id: t.id,
            title: t.title,
            url: t.url,
            socket: socket.to_owned(),
            app: app.to_owned(),
            kind: t.kind,
        })
        .collect())
}

/// `GET /json` over one socket. Chrome refuses a `Host` that is not an IP address or `localhost` (DNS rebinding)
async fn list_socket(dev: &Device, socket: &str, app: &str) -> Result<Vec<WebTarget>> {
    let mut s = crate::adb::open(&dev.serial, &format!("localabstract:{socket}")).await?;
    s.write_all(b"GET /json HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await?;
    let (status, body) = read_http(&mut s).await?;
    if status != 200 {
        return Err(DeviceError::Refused(format!("DevTools /json: HTTP {status}")));
    }
    parse_targets(&body, socket, app)
}

pub(crate) async fn targets(dev: &Device) -> Result<Vec<WebTarget>> {
    let (_, out) = dev.shell_status(&format!("cat /proc/net/unix | grep {SOCKET_MARK}; true"), QUERY).await?;
    let sockets = parse_sockets(&out);
    let pids: Vec<u32> = sockets.iter().filter_map(|s| webview_pid(s)).collect();
    // every WebView's process name in one round trip
    let cmdlines = if pids.is_empty() {
        Vec::new()
    } else {
        let cmd = pids
            .iter()
            .map(|p| format!("cat /proc/{p}/cmdline 2>/dev/null | tr '\\0' ' '; echo; echo {SEP}"))
            .collect::<Vec<_>>()
            .join("; ");
        let (_, out) = dev.shell_status(&format!("{cmd}; true"), QUERY).await?;
        sections(&out, pids.len())
    };
    let mut out = Vec::new();
    for socket in &sockets {
        let cmdline = webview_pid(socket).and_then(|p| pids.iter().position(|q| *q == p)).map(|i| cmdlines[i].trim());
        let app = app_of(socket, cmdline);
        match limit(
            actl_l10n::textf!("读取 {} 的网页列表", "list the pages of {}", app),
            LIST_ONE,
            list_socket(dev, socket, &app),
        )
        .await
        {
            Ok(mut t) => out.append(&mut t),
            // a socket of an app that is shutting down, or busy: the others still count
            Err(e) => tracing::debug!(socket, "DevTools list failed: {e}"),
        }
    }
    Ok(out)
}

/// `Runtime.evaluate` with promises awaited and the value returned as JSON
pub(crate) fn evaluate_request(js: &str) -> String {
    serde_json::json!({
        "id": EVAL_ID,
        "method": "Runtime.evaluate",
        "params": { "expression": js, "awaitPromise": true, "returnByValue": true },
    })
    .to_string()
}

/// The answer to [`evaluate_request`] as text: a string as is, anything else as JSON (`undefined` for no value);
/// a thrown exception or a protocol error is [`DeviceError::Refused`]. `None` for other messages (events)
pub(crate) fn evaluate_result(msg: &str) -> Option<Result<String>> {
    let v: serde_json::Value = serde_json::from_str(msg).ok()?;
    if v.get("id").and_then(|i| i.as_u64()) != Some(EVAL_ID) {
        return None;
    }
    if let Some(e) = v.get("error") {
        let m = e.get("message").and_then(|m| m.as_str()).unwrap_or("DevTools error");
        return Some(Err(DeviceError::Refused(m.to_owned())));
    }
    let result = v.get("result")?;
    if let Some(ex) = result.get("exceptionDetails") {
        let text = ex
            .pointer("/exception/description")
            .and_then(|d| d.as_str())
            .or_else(|| ex.get("text").and_then(|t| t.as_str()))
            .unwrap_or("exception");
        return Some(Err(DeviceError::Refused(text.to_owned())));
    }
    let r = result.get("result")?;
    Some(Ok(match r.get("value") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => match r.get("type").and_then(|t| t.as_str()) {
            Some("undefined") | None => "undefined".to_owned(),
            Some(_) => r.get("description").and_then(|d| d.as_str()).unwrap_or("").to_owned(),
        },
    }))
}

/// Sends one evaluation over a connected WebSocket and waits for its answer
pub(crate) async fn eval_over<S: AsyncRead + AsyncWrite + Unpin>(stream: S, id: &str, js: &str) -> Result<String> {
    let url = format!("ws://127.0.0.1/devtools/page/{id}");
    let (mut ws, _) = tokio_tungstenite::client_async(url, stream)
        .await
        .map_err(|e| DeviceError::Refused(format!("DevTools WebSocket: {e}")))?;
    ws.send(Message::text(evaluate_request(js))).await.map_err(|e| DeviceError::Refused(format!("DevTools: {e}")))?;
    while let Some(msg) = ws.next().await {
        let msg = msg.map_err(|e| DeviceError::Refused(format!("DevTools: {e}")))?;
        if let Message::Text(t) = &msg
            && let Some(r) = evaluate_result(t.as_str())
        {
            let _ = ws.close(None).await;
            return r;
        }
    }
    Err(DeviceError::Refused("DevTools: the page closed the connection".into()))
}

pub(crate) async fn eval(dev: &Device, target: &WebTarget, js: &str, d: Duration) -> Result<String> {
    limit(actl_l10n::textf!("在网页 {} 里运行脚本", "run the script in page {}", target.title), d, async {
        let s = crate::adb::open(&dev.serial, &format!("localabstract:{}", target.socket)).await?;
        eval_over(s, &target.id, js).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::fake::{self, Reply};
    use crate::adb::with_server;
    use std::sync::Arc;
    use tokio::net::TcpStream;

    const PROC_NET_UNIX: &str = "\
0000000000000000: 00000002 00000000 00010000 0001 01 3263361 @chrome_devtools_remote
0000000000000000: 00000002 00000000 00010000 0001 01 3271102 @webview_devtools_remote_12345
0000000000000000: 00000003 00000000 00000000 0001 03 3280000 @webview_devtools_remote_12345
0000000000000000: 00000002 00000000 00010000 0001 01 3290000 @com.brave.browser_devtools_remote
";

    #[test]
    fn sockets_and_their_apps() {
        let s = parse_sockets(PROC_NET_UNIX);
        assert_eq!(
            s,
            vec!["chrome_devtools_remote", "webview_devtools_remote_12345", "com.brave.browser_devtools_remote"]
        );
        assert_eq!(app_of(&s[0], None), "chrome");
        assert_eq!(app_of(&s[1], Some("com.example.shop ")), "com.example.shop");
        assert_eq!(app_of(&s[1], Some("com.example.shop:web")), "com.example.shop");
        assert_eq!(app_of(&s[1], None), "webview_devtools_remote_12345");
        assert_eq!(app_of(&s[2], None), "com.brave.browser");
    }

    const JSON: &str = r#"[ {
   "description": "",
   "devtoolsFrontendUrl": "https://chrome-devtools-frontend.appspot.com/serve_rev/@abc/inspector.html?ws=127.0.0.1/devtools/page/1A2B",
   "id": "1A2B",
   "title": "Example Domain",
   "type": "page",
   "url": "https://example.com/",
   "webSocketDebuggerUrl": "ws://127.0.0.1/devtools/page/1A2B"
}, {
   "id": "SW9",
   "title": "Service Worker https://example.com/sw.js",
   "type": "service_worker",
   "url": "https://example.com/sw.js"
} ]"#;

    #[test]
    fn json_list_of_pages() {
        let t = parse_targets(JSON.as_bytes(), "chrome_devtools_remote", "chrome").unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(
            t[0],
            WebTarget {
                id: "1A2B".into(),
                title: "Example Domain".into(),
                url: "https://example.com/".into(),
                socket: "chrome_devtools_remote".into(),
                app: "chrome".into(),
                kind: "page".into()
            }
        );
        assert_eq!(t[1].kind, "service_worker");
        assert!(parse_targets(b"not json", "s", "a").is_err());
    }

    #[test]
    fn evaluation_answers() {
        assert!(evaluate_request("1+1").contains("\"awaitPromise\":true"));
        assert!(evaluate_result(r#"{"method":"Runtime.consoleAPICalled","params":{}}"#).is_none());
        let s =
            evaluate_result(r#"{"id":1,"result":{"result":{"type":"string","value":"Example"}}}"#).unwrap().unwrap();
        assert_eq!(s, "Example");
        let o =
            evaluate_result(r#"{"id":1,"result":{"result":{"type":"object","value":{"a":[1,2]}}}}"#).unwrap().unwrap();
        assert_eq!(o, r#"{"a":[1,2]}"#);
        let u = evaluate_result(r#"{"id":1,"result":{"result":{"type":"undefined"}}}"#).unwrap().unwrap();
        assert_eq!(u, "undefined");
        let e = evaluate_result(
            r#"{"id":1,"result":{"result":{"type":"object","subtype":"error"},"exceptionDetails":{"text":"Uncaught","exception":{"description":"ReferenceError: foo is not defined"}}}}"#,
        )
        .unwrap();
        assert!(matches!(e, Err(DeviceError::Refused(m)) if m.starts_with("ReferenceError")));
        let p = evaluate_result(r#"{"id":1,"error":{"code":-32000,"message":"Cannot find context"}}"#).unwrap();
        assert!(matches!(p, Err(DeviceError::Refused(m)) if m == "Cannot find context"));
    }

    #[tokio::test]
    async fn http_with_and_without_content_length() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            b.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]extra")
                .await
                .unwrap();
        });
        assert_eq!(read_http(&mut a).await.unwrap(), (200, b"[]".to_vec()));
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            b.write_all(b"HTTP/1.1 404 Not Found\r\n\r\nnope").await.unwrap();
        });
        assert_eq!(read_http(&mut a).await.unwrap(), (404, b"nope".to_vec()));
    }

    /// A DevTools socket behind the fake adb server: answers `/json`, or a WebSocket that evaluates `1+1` to 2
    fn devtools() -> Reply {
        Reply::Custom(Arc::new(|mut s: TcpStream| {
            Box::pin(async move {
                let mut peek = [0u8; 64];
                let n = s.peek(&mut peek).await.unwrap();
                let head = String::from_utf8_lossy(&peek[..n]).into_owned();
                if head.starts_with("GET /json ") {
                    let mut req = vec![0u8; 1024];
                    let _ = s.read(&mut req).await;
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{JSON}", JSON.len());
                    s.write_all(resp.as_bytes()).await.unwrap();
                    return;
                }
                let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                // an event first: the client must skip it
                ws.send(Message::text(r#"{"method":"Runtime.executionContextCreated","params":{}}"#)).await.unwrap();
                let Some(Ok(Message::Text(req))) = ws.next().await else { panic!("no request") };
                let v: serde_json::Value = serde_json::from_str(req.as_str()).unwrap();
                assert_eq!(v["method"], "Runtime.evaluate");
                assert_eq!(v["params"]["expression"], "1+1");
                ws.send(Message::text(r#"{"id":1,"result":{"result":{"type":"number","value":2}}}"#)).await.unwrap();
                let _ = ws.next().await;
            })
        }))
    }

    #[tokio::test]
    async fn targets_and_eval_through_adb() {
        let f = fake::start(|req| match req {
            r if r.ends_with(":features") => Reply::Message("shell_v2".into()),
            r if r.starts_with("shell,v2,raw:cat /proc/net/unix") => fake::shell(PROC_NET_UNIX, 0),
            r if r.contains("/proc/12345/cmdline") => fake::shell(&format!("com.example.shop \n{SEP}\n"), 0),
            "localabstract:chrome_devtools_remote" | "localabstract:webview_devtools_remote_12345" => devtools(),
            // an app shutting down: its socket refuses, the others still list
            "localabstract:com.brave.browser_devtools_remote" => Reply::Fail("closed".into()),
            other => Reply::Fail(format!("unexpected {other}")),
        })
        .await;
        let dev = Device { serial: "S".into() };
        let t = with_server(f.addr, dev.web_targets()).await.unwrap();
        assert_eq!(t.len(), 4);
        assert_eq!(t.iter().filter(|t| t.app == "chrome").count(), 2);
        assert_eq!(t.iter().filter(|t| t.app == "com.example.shop").count(), 2);
        let r = with_server(f.addr, dev.web_eval(&t[0], "1+1", QUERY)).await.unwrap();
        assert_eq!(r, "2");
    }
}
