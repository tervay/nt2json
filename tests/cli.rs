use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use rmpv::Value as Pack;
use serde_json::{Value, json};
use tungstenite::handshake::server::{Request, Response};
use tungstenite::{Message, accept_hdr};

const INNER: &str = "double x;double y";
const OUTER: &str = "Inner pos; enum {OFF=0, ON=1} int8 mode; uint8 a:3; uint8 b:5; bool c:1; int16 s:4; char tag[4]; float vals[2]";
const S: i64 = 1_000_000;
const SERVER_TIME: i64 = 5 * S;

struct Topic {
    name: &'static str,
    ty: &'static str,
    properties: Value,
    values: Vec<(i64, Pack)>,
}

fn topic(name: &'static str, ty: &'static str, values: Vec<(i64, Pack)>) -> Topic {
    Topic {
        name,
        ty,
        properties: json!({}),
        values,
    }
}

fn bin(b: &[u8]) -> Pack {
    Pack::Binary(b.to_vec())
}

fn f64s(values: &[f64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn topics() -> Vec<Topic> {
    let outer = [
        &f64s(&[1.5, -2.0])[..],
        &[1, 5 | 17 << 3, 1],
        &13i16.to_le_bytes(),
        b"ab\0\0",
        &[0.5f32, 2.5].map(f32::to_le_bytes).concat(),
    ]
    .concat();
    let mut packed = Vec::new();
    rmpv::encode::write_value(&mut packed, &Pack::Map(vec![("a".into(), 1.into())])).unwrap();
    vec![
        topic(
            "/.schema/struct:Inner",
            "structschema",
            vec![(1, bin(INNER.as_bytes()))],
        ),
        topic(
            "/.schema/struct:Outer",
            "structschema",
            vec![(1, bin(OUTER.as_bytes()))],
        ),
        topic(
            "/Robot/.schema/struct:Scoped",
            "structschema",
            vec![(1, bin(b"int32 v"))],
        ),
        topic("/bool", "boolean", vec![(S, true.into())]),
        topic("/int", "int", vec![(S, (-42).into())]),
        topic("/float", "float", vec![(S, Pack::F32(0.5))]),
        topic(
            "/double",
            "double",
            vec![
                (S, 1.0.into()),
                (S + S / 20, 2.0.into()),
                (S + S / 5, 3.0.into()),
            ],
        ),
        topic("/string", "string", vec![(S, "hi".into())]),
        topic(
            "/bools",
            "boolean[]",
            vec![(S, Pack::Array(vec![true.into(), false.into()]))],
        ),
        topic(
            "/ints",
            "int[]",
            vec![(S, Pack::Array(vec![1.into(), (-2).into()]))],
        ),
        topic(
            "/doubles",
            "double[]",
            vec![(S, Pack::Array(vec![0.25.into(), f64::INFINITY.into()]))],
        ),
        topic(
            "/strings",
            "string[]",
            vec![(S, Pack::Array(vec!["a".into(), "b".into()]))],
        ),
        topic("/json", "json", vec![(S, r#"{"k": [1, 2]}"#.into())]),
        topic("/msgpack", "msgpack", vec![(S, bin(&packed))]),
        topic("/raw", "raw", vec![(S, bin(&[0xde, 0xad]))]),
        topic("/outer", "struct:Outer", vec![(S, bin(&outer))]),
        topic(
            "/inners",
            "struct:Inner[]",
            vec![(S, bin(&f64s(&[1.0, 2.0, 3.0, 4.0])))],
        ),
        topic("/missing", "struct:Missing", vec![(S, bin(&[1, 2]))]),
        topic(
            "/Robot/Arm/scoped",
            "struct:Scoped",
            vec![(S, bin(&7i32.to_le_bytes()))],
        ),
        Topic {
            name: "/props",
            ty: "double",
            properties: json!({"unit": "m"}),
            values: vec![],
        },
    ]
}

type Log = Arc<Mutex<Vec<(String, Pack)>>>;

fn serve() -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let log = Log::default();
    let shared = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = shared.clone();
            std::thread::spawn(move || session(stream, &topics(), &log));
        }
    });
    (port, log)
}

fn session(stream: TcpStream, topics: &[Topic], log: &Log) {
    let protocol = |_: &Request, mut r: Response| {
        r.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            "v4.1.networktables.first.wpi.edu".parse().unwrap(),
        );
        Ok(r)
    };
    let mut ws = accept_hdr(stream, protocol).unwrap();
    while let Ok(msg) = ws.read() {
        match msg {
            Message::Text(t) => {
                for m in serde_json::from_str::<Vec<Value>>(&t).unwrap() {
                    let p = &m["params"];
                    match m["method"].as_str().unwrap() {
                        "subscribe" => {
                            let names: Vec<&str> = p["topics"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|n| n.as_str().unwrap())
                                .collect();
                            let prefix = p["options"]["prefix"] == true;
                            let hits: Vec<(i64, &Topic)> = (1..)
                                .zip(topics)
                                .filter(|(_, t)| {
                                    names.iter().any(|n| {
                                        if prefix {
                                            t.name.starts_with(n)
                                        } else {
                                            t.name == *n
                                        }
                                    })
                                })
                                .collect();
                            let announce = |(id, t): &(i64, &Topic)| json!({"method": "announce", "params": {"name": t.name, "id": id, "type": t.ty, "properties": t.properties}});
                            ws.send(Message::text(
                                Value::Array(hits.iter().map(announce).collect()).to_string(),
                            ))
                            .unwrap();
                            if p["options"]["topicsonly"] != true {
                                let mut buf = Vec::new();
                                for (id, t) in hits.iter().rev() {
                                    for (ts, v) in &t.values {
                                        rmpv::encode::write_value(
                                            &mut buf,
                                            &Pack::Array(vec![
                                                (*id).into(),
                                                (*ts).into(),
                                                0.into(),
                                                v.clone(),
                                            ]),
                                        )
                                        .unwrap();
                                    }
                                }
                                ws.send(Message::binary(buf)).unwrap();
                            }
                        }
                        "publish" => log.lock().unwrap().push((
                            format!(
                                "publish {} {}",
                                p["name"].as_str().unwrap(),
                                p["type"].as_str().unwrap()
                            ),
                            Pack::Boolean(p["properties"]["retained"] == true),
                        )),
                        _ => {}
                    }
                }
            }
            Message::Binary(b) => {
                let mut rest = &b[..];
                while let Ok(Pack::Array(a)) = rmpv::decode::read_value(&mut rest) {
                    if a[0].as_i64() == Some(-1) {
                        let mut pong = Vec::new();
                        rmpv::encode::write_value(
                            &mut pong,
                            &Pack::Array(vec![
                                (-1).into(),
                                SERVER_TIME.into(),
                                2.into(),
                                a[3].clone(),
                            ]),
                        )
                        .unwrap();
                        ws.send(Message::binary(pong)).unwrap();
                    } else {
                        log.lock()
                            .unwrap()
                            .push(("value".to_string(), Pack::Array(a)));
                    }
                }
            }
            _ => {}
        }
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nt2json"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(args: &[&str]) -> String {
    let out = run(args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    String::from_utf8(out.stdout).unwrap()
}

fn lines(args: &[&str]) -> Vec<Value> {
    stdout(args)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn names(records: &[Value]) -> Vec<&str> {
    records
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect()
}

fn snapshot(port: &str, args: &[&str]) -> Vec<Value> {
    lines(&[&["snapshot", "--port", port], args].concat())
}

fn value_of(records: &[Value], name: &str) -> Value {
    records
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))["value"]
        .clone()
}

#[test]
fn info_lists_sorted_topics_without_schemas() {
    let (port, _) = serve();
    let info: Value = serde_json::from_str(&stdout(&["info", "--port", &port])).unwrap();
    assert_eq!(info["server"], format!("localhost:{port}"));
    let topics = info["topics"].as_array().unwrap();
    assert_eq!(names(topics).len(), 17);
    assert!(names(topics).is_sorted());
    assert!(!names(topics).iter().any(|n| n.contains(".schema")));
    assert_eq!(
        topics.iter().find(|t| t["name"] == "/props").unwrap(),
        &json!({"name": "/props", "type": "double", "properties": {"unit": "m"}})
    );
}

#[test]
fn info_filters_with_globs() {
    let (port, _) = serve();
    let info: Value = serde_json::from_str(&stdout(&[
        "info", "--port", &port, "-e", "/*s", "-x", "/[bi]*",
    ]))
    .unwrap();
    assert_eq!(
        names(info["topics"].as_array().unwrap()),
        ["/doubles", "/props", "/strings"]
    );
}

#[test]
fn snapshot_decodes_every_type() {
    let (port, _) = serve();
    let records = snapshot(&port, &[]);
    assert!(names(&records).is_sorted());
    assert!(!names(&records).contains(&"/props"));
    let expect = [
        ("/bool", json!(true)),
        ("/int", json!(-42)),
        ("/float", json!(0.5)),
        ("/double", json!(3.0)),
        ("/string", json!("hi")),
        ("/bools", json!([true, false])),
        ("/ints", json!([1, -2])),
        ("/doubles", json!([0.25, null])),
        ("/strings", json!(["a", "b"])),
        ("/json", json!({"k": [1, 2]})),
        ("/msgpack", json!({"a": 1})),
        ("/raw", json!("dead")),
        (
            "/outer",
            json!({"pos": {"x": 1.5, "y": -2.0}, "mode": "ON", "a": 5, "b": 17, "c": true, "s": -3, "tag": "ab", "vals": [0.5, 2.5]}),
        ),
        (
            "/inners",
            json!([{"x": 1.0, "y": 2.0}, {"x": 3.0, "y": 4.0}]),
        ),
        ("/missing", json!("0102")),
        ("/Robot/Arm/scoped", json!({"v": 7})),
    ];
    for (name, value) in expect {
        assert_eq!(value_of(&records, name), value, "{name}");
    }
    assert_eq!(
        records.iter().find(|r| r["name"] == "/double").unwrap()["t"],
        json!(1.2)
    );
}

#[test]
fn snapshot_finds_schemas_in_parent_scopes() {
    let (port, _) = serve();
    let records = snapshot(&port, &["-e", "/Robot/Arm/*"]);
    assert_eq!(
        records,
        [json!({"t": 1.0, "name": "/Robot/Arm/scoped", "value": {"v": 7}})]
    );
}

#[test]
fn read_prints_every_value() {
    let (port, _) = serve();
    let records = lines(&[
        "read",
        "--port",
        &port,
        "-e",
        "/double",
        "--duration",
        "0.5",
    ]);
    assert_eq!(
        records,
        [
            json!({"t": 1.0, "name": "/double", "value": 1.0}),
            json!({"t": 1.05, "name": "/double", "value": 2.0}),
            json!({"t": 1.2, "name": "/double", "value": 3.0})
        ]
    );
}

#[test]
fn read_thins_and_limits() {
    let (port, _) = serve();
    let thinned = lines(&[
        "read",
        "--port",
        &port,
        "-e",
        "/double",
        "--every",
        "0.1",
        "--duration",
        "0.5",
    ]);
    assert_eq!(
        thinned
            .iter()
            .map(|r| r["value"].clone())
            .collect::<Vec<_>>(),
        [json!(1.0), json!(3.0)]
    );
    assert_eq!(lines(&["read", "--port", &port, "--limit", "2"]).len(), 2);
}

fn published(log: &Log) -> Vec<(String, Pack)> {
    std::mem::take(&mut *log.lock().unwrap())
}

fn assert_set(log: &Log, publish: &str, value: Pack) {
    let events = published(log);
    assert_eq!(
        events[0],
        (format!("publish {publish}"), Pack::Boolean(true))
    );
    let Pack::Array(a) = &events[1].1 else {
        panic!()
    };
    assert_eq!(a[0], Pack::from(1));
    assert!((SERVER_TIME..SERVER_TIME + S).contains(&a[1].as_i64().unwrap()));
    assert_eq!(a[3], value);
}

#[test]
fn set_uses_the_existing_type() {
    let (port, log) = serve();
    let record: Value =
        serde_json::from_str(&stdout(&["set", "/double", "-1.5", "--port", &port])).unwrap();
    assert_eq!(record["name"], "/double");
    assert_eq!(record["value"], -1.5);
    assert_set(&log, "/double double", Pack::F64(-1.5));
    stdout(&["set", "/float", "2", "--type", "string", "--port", &port]);
    assert_set(&log, "/float float", Pack::F32(2.0));
}

#[test]
fn set_infers_new_topic_types() {
    let (port, log) = serve();
    let record: Value =
        serde_json::from_str(&stdout(&["set", "/new", "left", "--port", &port])).unwrap();
    assert_eq!(record["value"], "left");
    assert_set(&log, "/new string", "left".into());
    stdout(&["set", "/new", "[true, false]", "--port", &port]);
    assert_set(
        &log,
        "/new boolean[]",
        Pack::Array(vec![true.into(), false.into()]),
    );
    stdout(&["set", "/new", r#"{"a": 1}"#, "--port", &port]);
    assert_set(&log, "/new json", r#"{"a":1}"#.into());
    stdout(&["set", "/new", "[1, 2]", "--type", "int[]", "--port", &port]);
    assert_set(&log, "/new int[]", Pack::Array(vec![1.into(), 2.into()]));
}

#[test]
fn set_rejects_values_that_do_not_fit() {
    let (port, log) = serve();
    let out = run(&["set", "/double", "true", "--port", &port]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "error: cannot set /double (double) to true\n"
    );
    let out = run(&["set", "/new", "null", "--port", &port]);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "error: cannot infer a type for null; pass --type\n"
    );
    assert!(published(&log).is_empty());
}

#[test]
fn refused_connection_is_an_error() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let out = run(&["info", "--port", &port]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .starts_with(&format!("error: cannot connect to localhost:{port}: "))
    );
}

#[test]
fn usage_errors_exit_2() {
    for args in [&["read", "--at", "1"][..], &["set", "/x"], &["bogus"], &[]] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("error: "));
    }
    assert!(stdout(&["--help"]).contains("snapshot"));
    assert!(stdout(&["set", "--help"]).starts_with("Publish a value"));
    assert_eq!(
        stdout(&["--version"]),
        format!("nt2json {}\n", env!("CARGO_PKG_VERSION"))
    );
}
