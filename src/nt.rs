use std::io::{self, ErrorKind};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use rmpv::Value as Pack;
use serde_json::{Map, Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

const PROTOCOLS: &str = "v4.1.networktables.first.wpi.edu, networktables.first.wpi.edu";
const TIMEOUT: Duration = Duration::from_secs(3);

pub enum Msg {
    Announce {
        id: i64,
        name: String,
        ty: String,
        properties: Value,
    },
    Unannounce {
        id: i64,
    },
    Properties {
        name: String,
        update: Map<String, Value>,
    },
    Value {
        id: i64,
        t: i64,
        value: Pack,
    },
    Pong {
        server: i64,
        client: i64,
    },
}

pub struct Client {
    ws: WebSocket<TcpStream>,
    epoch: Instant,
}

fn idle(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

impl Client {
    pub fn connect(host: &str, port: u16) -> io::Result<Client> {
        let fail = |e: &dyn std::fmt::Display| {
            io::Error::other(format!("cannot connect to {host}:{port}: {e}"))
        };
        let mut last = io::Error::other("no address found");
        let stream = (host, port)
            .to_socket_addrs()
            .map_err(|e| fail(&e))?
            .find_map(|addr| {
                TcpStream::connect_timeout(&addr, TIMEOUT)
                    .map_err(|e| last = e)
                    .ok()
            })
            .ok_or_else(|| fail(&last))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        let mut request = format!("ws://{host}:{port}/nt/nt2json")
            .into_client_request()
            .map_err(|e| fail(&e))?;
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(PROTOCOLS),
        );
        let (ws, _) = tungstenite::client(request, stream).map_err(|e| fail(&e))?;
        ws.get_ref()
            .set_read_timeout(Some(Duration::from_millis(100)))?;
        Ok(Client {
            ws,
            epoch: Instant::now(),
        })
    }

    pub fn now(&self) -> i64 {
        self.epoch.elapsed().as_micros() as i64
    }

    fn send(&mut self, message: Message) -> io::Result<()> {
        self.ws
            .send(message)
            .map_err(|e| io::Error::other(format!("cannot send to the server: {e}")))
    }

    fn send_json(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.send(Message::text(
            json!([{"method": method, "params": params}]).to_string(),
        ))
    }

    pub fn subscribe(&mut self, topics: &[String], options: Value) -> io::Result<()> {
        self.send_json(
            "subscribe",
            json!({"topics": topics, "subuid": 1, "options": options}),
        )
    }

    pub fn publish(&mut self, name: &str, ty: &str) -> io::Result<()> {
        self.send_json(
            "publish",
            json!({"name": name, "pubuid": 1, "type": ty, "properties": {"retained": true}}),
        )
    }

    pub fn send_value(&mut self, id: i64, t: i64, ty: u8, value: Pack) -> io::Result<()> {
        let mut buf = Vec::new();
        rmpv::encode::write_value(
            &mut buf,
            &Pack::Array(vec![id.into(), t.into(), ty.into(), value]),
        )?;
        self.send(Message::binary(buf))
    }

    pub fn ping(&mut self) -> io::Result<()> {
        let now = self.now();
        self.send_value(-1, 0, 2, now.into())
    }

    pub fn recv(&mut self, deadline: Option<Instant>) -> io::Result<Option<Vec<Msg>>> {
        loop {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Ok(None);
            }
            match self.ws.read() {
                Ok(Message::Text(t)) => return Ok(Some(text(&t))),
                Ok(Message::Binary(b)) => return Ok(Some(binary(&b))),
                Ok(Message::Close(_)) => {
                    return Err(io::Error::other("the server closed the connection"));
                }
                Ok(_) => {}
                Err(e) if idle(&e) => {}
                Err(e) => return Err(io::Error::other(format!("lost the connection: {e}"))),
            }
        }
    }

    pub fn close(&mut self) {
        let _ = self.ws.close(None);
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match self.ws.read() {
                Ok(_) => {}
                Err(e) if idle(&e) && Instant::now() < deadline => {}
                Err(_) => return,
            }
        }
    }
}

fn text(s: &str) -> Vec<Msg> {
    let Ok(Value::Array(items)) = serde_json::from_str(s) else {
        return Vec::new();
    };
    let parse = |m: Value| {
        let p = &m["params"];
        Some(match m["method"].as_str()? {
            "announce" => Msg::Announce {
                id: p["id"].as_i64()?,
                name: p["name"].as_str()?.to_string(),
                ty: p["type"].as_str()?.to_string(),
                properties: p["properties"].clone(),
            },
            "unannounce" => Msg::Unannounce {
                id: p["id"].as_i64()?,
            },
            "properties" => Msg::Properties {
                name: p["name"].as_str()?.to_string(),
                update: p["update"].as_object()?.clone(),
            },
            _ => return None,
        })
    };
    items.into_iter().filter_map(parse).collect()
}

fn binary(mut b: &[u8]) -> Vec<Msg> {
    let mut msgs = Vec::new();
    while let Ok(v) = rmpv::decode::read_value(&mut b) {
        let Pack::Array(a) = v else { continue };
        let Ok([id, t, _, value]) = <[Pack; 4]>::try_from(a) else {
            continue;
        };
        let (Some(id), Some(t)) = (id.as_i64(), t.as_i64()) else {
            continue;
        };
        msgs.push(match (id, value.as_i64()) {
            (-1, Some(client)) => Msg::Pong { server: t, client },
            _ => Msg::Value { id, t, value },
        });
    }
    msgs
}
