//! MCP stdio adapter. Discovery does not require the desktop to be running.
#[path = "../mcp_protocol.rs"]
mod protocol;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value as V};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    time::Duration,
};
fn call(p: &V) -> Result<V> {
    let name = p["name"].as_str().context("Expected tool name")?;
    let args = p.get("arguments").cloned().unwrap_or(json!({}));
    protocol::validate(name, &args)?;
    let session: V = serde_json::from_slice(
        &std::fs::read(protocol::endpoint()?)
            .context("请在 GP Studio 设置 → 智能体 MCP 中启用连接")?,
    )?;
    let port = u16::try_from(session["port"].as_u64().context("Invalid session")?)?;
    let mut stream =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3))
            .context("GP Studio 未连接，请重新启用 MCP")?;
    stream.set_read_timeout(Some(Duration::from_secs(180)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut request =
        serde_json::to_vec(&json!({"token":session["token"],"name":name,"args":args}))?;
    request.push(b'\n');
    ensure!(
        request.len() <= protocol::MAX_REQUEST,
        "Request exceeds 8 MiB"
    );
    stream.write_all(&request)?;
    let mut line = String::new();
    BufReader::new(stream.take(8 << 20)).read_line(&mut line)?;
    let v: V = serde_json::from_str(&line).context("连接中断，请重新查询当前状态")?;
    ensure!(
        v.get("result").is_some(),
        "{}",
        v["error"].as_str().unwrap_or("Invalid response")
    );
    Ok(v["result"].clone())
}
fn reply(q: V) -> Option<V> {
    let id = &q["id"];
    let err = |code: i32, message: &str| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    if q["jsonrpc"] != "2.0" || !q["method"].is_string() {
        return Some(err(-32600, "Invalid Request"));
    }
    q.get("id")?;
    let p = &q["params"];
    let result = match q["method"].as_str()? {
        "initialize" => {
            let version = match p["protocolVersion"].as_str() {
                Some(s @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")) => s,
                _ => "2025-11-25",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"gp-studio","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":protocol::tools()}),
        "tools/call" => match call(p) {
            Ok(data) => {
                json!({"content":[{"type":"text","text":data.to_string()}],"structuredContent":data})
            }
            Err(e) => json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]}),
        },
        _ => return Some(err(-32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let response = match serde_json::from_str(&line?) {
            Ok(q) => reply(q),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(v) = response {
            writeln!(out, "{v}")?;
            out.flush()?
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_works_offline() {
        let request = |method: &str| {
            reply(json!({"id":"client-1","method":method,"jsonrpc":"2.0","params":{"protocolVersion":"2025-06-18"}})).unwrap()
        };
        assert_eq!(
            request("initialize")["result"]["protocolVersion"],
            "2025-06-18"
        );
        let list = request("tools/list");
        assert_eq!(list["id"], "client-1");
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 14);
        assert!(reply(json!({"method":"notifications/initialized","jsonrpc":"2.0"})).is_none());
        assert_eq!(request("unknown")["error"]["code"], -32601);
    }
    #[test]
    fn reject_invalid_arguments_before_connecting() {
        for args in [
            json!({"track":1,"measure":1,"count":9}),
            json!({"track":1,"measure":1,"filename":"other"}),
            json!({"track":1,"measure":1.5}),
        ] {
            assert!(protocol::validate("read_measures", &args).is_err());
        }
        assert!(protocol::validate("set_settings", &json!({"speed":-1})).is_err());
        assert!(protocol::validate("studio_status", &json!({})).unwrap());
    }
}
