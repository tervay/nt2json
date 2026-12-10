use std::collections::HashMap;
use std::io::{self, ErrorKind, Write};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rmpv::Value as Pack;
use serde_json::{Value, json};

use glob::Filter;
use json::{put_hex, put_json, put_list, put_msgpack, put_seconds, put_str};
use nt::{Client, Msg};
use structs::{Node, Schemas};

mod glob;
mod json;
mod nt;
mod structs;
mod update;

const SCHEMA_PREFIX: &str = "/.schema/struct:";
const SETTLE: Duration = Duration::from_millis(500);
const SNAPSHOT_CAP: Duration = Duration::from_secs(3);

type Tree = Vec<Option<Node>>;

fn put_value(out: &mut Vec<u8>, ty: &str, tree: &mut Option<Tree>, schemas: &Schemas, v: &Pack) {
    match v {
        Pack::String(s) if ty == "json" => match serde_json::from_slice::<Value>(s.as_bytes()) {
            Ok(j) => put_json(out, &j),
            Err(_) => put_msgpack(out, v),
        },
        Pack::Binary(b) => match (ty.strip_prefix("struct:"), ty) {
            (Some(s), _) => {
                let tree = tree.get_or_insert_with(|| {
                    structs::tree(schemas, s.strip_suffix("[]").unwrap_or(s))
                });
                let mark = out.len();
                if structs::put_struct_value(out, tree, s.ends_with("[]"), b).is_none() {
                    out.truncate(mark);
                    put_hex(out, b);
                }
            }
            (None, "msgpack") => match rmpv::decode::read_value(&mut &b[..]) {
                Ok(m) => put_msgpack(out, &m),
                Err(_) => put_hex(out, b),
            },
            _ => put_hex(out, b),
        },
        _ => put_msgpack(out, v),
    }
}

fn put_record(out: &mut Vec<u8>, t: i64, name: &str, value: impl FnOnce(&mut Vec<u8>)) {
    out.extend_from_slice(b"{\"t\":");
    put_seconds(out, t);
    out.extend_from_slice(b",\"name\":");
    put_str(out, name);
    out.extend_from_slice(b",\"value\":");
    value(out);
    out.extend_from_slice(b"}\n");
}

struct Topic {
    name: String,
    ty: String,
    properties: Value,
    tree: Option<Tree>,
}

struct Session {
    client: Client,
    topics: HashMap<i64, Topic>,
    schemas: Schemas,
    announced: Instant,
}

impl Session {
    fn open(args: &Args, mut prefixes: Vec<String>, options: Value) -> io::Result<Session> {
        let mut client = Client::connect(&args.host, args.port)?;
        if options["topicsonly"] != true {
            let scopes = prefixes
                .iter()
                .flat_map(|p| {
                    p.match_indices('/')
                        .map(|(i, _)| format!("{}/.schema/", &p[..i]))
                })
                .collect::<Vec<_>>();
            prefixes.extend(scopes);
            prefixes.sort();
            prefixes.dedup();
        }
        client.subscribe(&prefixes, options)?;
        Ok(Session {
            client,
            topics: HashMap::new(),
            schemas: Schemas::new(),
            announced: Instant::now(),
        })
    }

    fn frame(&mut self, deadline: Option<Instant>) -> io::Result<Option<Vec<(i64, i64, Pack)>>> {
        let Some(msgs) = self.client.recv(deadline)? else {
            return Ok(None);
        };
        let mut values = Vec::new();
        for m in msgs {
            match m {
                Msg::Announce {
                    id,
                    name,
                    ty,
                    properties,
                } => {
                    self.announced = Instant::now();
                    self.topics.insert(
                        id,
                        Topic {
                            name,
                            ty,
                            properties,
                            tree: None,
                        },
                    );
                }
                Msg::Unannounce { id } => {
                    self.topics.remove(&id);
                }
                Msg::Properties { name, update } => {
                    for t in self.topics.values_mut().filter(|t| t.name == name) {
                        if let Value::Object(p) = &mut t.properties {
                            for (k, v) in &update {
                                match v {
                                    Value::Null => p.remove(k),
                                    _ => p.insert(k.clone(), v.clone()),
                                };
                            }
                        }
                    }
                }
                Msg::Value { id, t, value } => match self.topics.get(&id).map(|t| {
                    t.name
                        .find(SCHEMA_PREFIX)
                        .map(|i| &t.name[i + SCHEMA_PREFIX.len()..])
                }) {
                    Some(Some(name)) => {
                        if let Some(fields) = value
                            .as_slice()
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .and_then(structs::parse_schema)
                        {
                            self.schemas.insert(name.to_string(), Rc::new(fields));
                            self.topics.values_mut().for_each(|t| t.tree = None);
                        }
                    }
                    Some(None) => values.push((id, t, value)),
                    None => {}
                },
                Msg::Pong { .. } => {}
            }
        }
        Ok(Some(values))
    }

    fn put(&mut self, out: &mut Vec<u8>, id: i64, t: i64, value: &Pack) {
        let Some(topic) = self.topics.get_mut(&id) else {
            return;
        };
        put_record(out, t, &topic.name, |out| {
            put_value(out, &topic.ty, &mut topic.tree, &self.schemas, value)
        });
    }
}

fn info(args: &Args, out: &mut impl Write) -> io::Result<()> {
    let mut s = Session::open(
        args,
        args.filter.prefixes(),
        json!({"topicsonly": true, "prefix": true}),
    )?;
    while s.frame(Some(s.announced + SETTLE))?.is_some() {}
    let mut topics: Vec<&Topic> = s
        .topics
        .values()
        .filter(|t| args.filter.wants(&t.name))
        .collect();
    topics.sort_by(|a, b| a.name.cmp(&b.name));
    let mut buf = b"{\"server\":".to_vec();
    put_str(&mut buf, &format!("{}:{}", args.host, args.port));
    buf.extend_from_slice(b",\"topics\":");
    put_list(&mut buf, topics.iter(), |out, t| {
        out.extend_from_slice(b"{\"name\":");
        put_str(out, &t.name);
        out.extend_from_slice(b",\"type\":");
        put_str(out, &t.ty);
        out.extend_from_slice(b",\"properties\":");
        put_json(out, &t.properties);
        out.push(b'}');
    });
    buf.extend_from_slice(b"}\n");
    out.write_all(&buf)
}

fn snapshot(args: &Args, out: &mut impl Write) -> io::Result<()> {
    let mut s = Session::open(args, args.filter.prefixes(), json!({"prefix": true}))?;
    let cap = Instant::now() + SNAPSHOT_CAP;
    let (mut latest, mut fresh) = (HashMap::<i64, (i64, Pack)>::new(), Instant::now());
    while let Some(values) = s.frame(Some((fresh.max(s.announced) + SETTLE).min(cap)))? {
        for (id, t, value) in values {
            match latest.get(&id) {
                None => fresh = Instant::now(),
                Some((last, _)) if t < *last => continue,
                Some(_) => {}
            }
            latest.insert(id, (t, value));
        }
    }
    let mut ids: Vec<i64> = latest
        .keys()
        .copied()
        .filter(|id| s.topics.get(id).is_some_and(|t| args.filter.wants(&t.name)))
        .collect();
    ids.sort_by(|a, b| s.topics[a].name.cmp(&s.topics[b].name));
    let mut buf = Vec::new();
    for id in ids {
        let (t, value) = &latest[&id];
        s.put(&mut buf, id, *t, value);
    }
    out.write_all(&buf)
}

fn read(args: &Args, out: &mut impl Write) -> io::Result<()> {
    let mut s = Session::open(
        args,
        args.filter.prefixes(),
        json!({"prefix": true, "all": true}),
    )?;
    let end = Duration::try_from_secs_f64(args.duration)
        .ok()
        .and_then(|d| Instant::now().checked_add(d));
    let every = (args.every * 1e6) as i64;
    let (mut last, mut count, mut buf) = (HashMap::<i64, i64>::new(), 0, Vec::new());
    while let Some(values) = s.frame(end)? {
        for (id, t, value) in values {
            if !s
                .topics
                .get(&id)
                .is_some_and(|topic| args.filter.wants(&topic.name))
            {
                continue;
            }
            if every > 0 && last.get(&id).is_some_and(|&l| t.saturating_sub(l) < every) {
                continue;
            }
            last.insert(id, t);
            s.put(&mut buf, id, t, &value);
            count += 1;
            if count == args.limit {
                break;
            }
        }
        out.write_all(&buf)?;
        out.flush()?;
        buf.clear();
        if count > 0 && count == args.limit {
            break;
        }
    }
    Ok(())
}

fn infer(v: &Value) -> Option<&'static str> {
    Some(match v {
        Value::Bool(_) => "boolean",
        Value::Number(_) => "double",
        Value::String(_) => "string",
        Value::Object(_) => "json",
        Value::Array(a) if a.iter().all(Value::is_number) => "double[]",
        Value::Array(a) if a.iter().all(Value::is_boolean) => "boolean[]",
        Value::Array(a) if a.iter().all(Value::is_string) => "string[]",
        _ => return None,
    })
}

fn type_id(ty: &str) -> u8 {
    match ty {
        "boolean" => 0,
        "double" => 1,
        "int" => 2,
        "float" => 3,
        "string" | "json" => 4,
        "boolean[]" => 16,
        "double[]" => 17,
        "int[]" => 18,
        "float[]" => 19,
        "string[]" => 20,
        _ => 5,
    }
}

fn encode_scalar(ty: &str, v: &Value) -> Option<Pack> {
    Some(match ty {
        "boolean" => Pack::Boolean(v.as_bool()?),
        "double" => Pack::F64(v.as_f64()?),
        "float" => Pack::F32(v.as_f64()? as f32),
        "int" => Pack::from(v.as_i64()?),
        "string" => Pack::from(v.as_str()?),
        _ => return None,
    })
}

fn encode(ty: &str, v: &Value, raw: &str) -> Option<Pack> {
    match ty {
        "string" => Some(Pack::from(v.as_str().unwrap_or(raw))),
        "json" => Some(Pack::from(v.to_string())),
        _ => match ty.strip_suffix("[]") {
            Some(item) => v
                .as_array()?
                .iter()
                .map(|v| encode_scalar(item, v))
                .collect::<Option<_>>()
                .map(Pack::Array),
            None => encode_scalar(ty, v),
        },
    }
}

fn wait<T>(
    client: &mut Client,
    timeout: Duration,
    mut pick: impl FnMut(Msg) -> Option<T>,
) -> io::Result<Option<T>> {
    let deadline = Instant::now() + timeout;
    while let Some(msgs) = client.recv(Some(deadline))? {
        if let Some(found) = msgs.into_iter().find_map(&mut pick) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn set(args: &Args, out: &mut impl Write) -> io::Result<()> {
    let value =
        serde_json::from_str(&args.value).unwrap_or_else(|_| Value::String(args.value.clone()));
    let mut client = Client::connect(&args.host, args.port)?;
    client.ping()?;
    let pong = wait(&mut client, SNAPSHOT_CAP, |m| match m {
        Msg::Pong { server, client } => Some((server, client)),
        _ => None,
    })?;
    let (server, sent) =
        pong.ok_or_else(|| io::Error::other("the server did not answer the time sync"))?;
    let now = client.now();
    let offset = server + (now - sent) / 2 - now;
    client.subscribe(
        std::slice::from_ref(&args.topic),
        json!({"topicsonly": true}),
    )?;
    let existing = wait(&mut client, SETTLE, |m| match m {
        Msg::Announce { name, ty, .. } if name == args.topic => Some(ty),
        _ => None,
    })?;
    let ty = existing
        .or_else(|| args.ty.clone())
        .or_else(|| infer(&value).map(str::to_string))
        .ok_or_else(|| {
            io::Error::other(format!(
                "cannot infer a type for {}; pass --type",
                args.value
            ))
        })?;
    let pack = encode(&ty, &value, &args.value).ok_or_else(|| {
        io::Error::other(format!(
            "cannot set {} ({ty}) to {}",
            args.topic, args.value
        ))
    })?;
    client.publish(&args.topic, &ty)?;
    let t = client.now() + offset;
    client.send_value(1, t, type_id(&ty), pack.clone())?;
    client.close();
    let mut buf = Vec::new();
    put_record(&mut buf, t, &args.topic, |out| {
        put_value(out, &ty, &mut None, &Schemas::new(), &pack)
    });
    out.write_all(&buf)
}

macro_rules! conn {
    () => {
        "      --host HOST     Server address (default: localhost)
      --team N        Connect to team N's robot at 10.TE.AM.2
      --port PORT     Server port (default: 5810)
"
    };
}

const HELP: &str = concat!(
    "Read and write NetworkTables 4 topics as JSON.

Usage: nt2json <COMMAND> [OPTIONS]

Commands:
  info      List topics with type and properties
  read      Print value changes as JSON Lines: {t, name, value}
  snapshot  Print each topic's current value
  set       Publish a value to a topic
  update    Replace this executable with the latest release

Connection options (every command but update):
",
    conn!(),
    "
Options:
  -h, --help     Show this help
  -V, --version  Show the version

Run 'nt2json <COMMAND> --help' for a command's options.
"
);

const VERSION: &str = concat!("nt2json ", env!("CARGO_PKG_VERSION"), "\n");

const INFO_HELP: &str = concat!(
    "List topics with type and properties.

Usage: nt2json info [-e GLOB ...] [-x GLOB ...] [--host HOST | --team N] [--port PORT]

Options:
  -e, --entry GLOB    Topic name glob (*, ?, [...]); repeatable
  -x, --exclude GLOB  Skip topics matching this glob; repeatable
",
    conn!(),
    "  -h, --help          Show this help
"
);

const READ_HELP: &str = concat!(
    "Print the current values, then every change, as JSON Lines: {t, name, value}.

Usage: nt2json read [-e GLOB ...] [-x GLOB ...] [--duration SEC] [--every SEC] [--limit N] [--host HOST | --team N] [--port PORT]

Options:
  -e, --entry GLOB    Topic name glob (*, ?, [...]); repeatable
  -x, --exclude GLOB  Skip topics matching this glob; repeatable
      --duration SEC  Stop after SEC seconds
      --every SEC     Per topic, skip values less than SEC after the last one printed
      --limit N       Stop after N values
",
    conn!(),
    "  -h, --help          Show this help
"
);

const SNAPSHOT_HELP: &str = concat!(
    "Print each topic's current value, as JSON Lines: {t, name, value}.

Usage: nt2json snapshot [-e GLOB ...] [-x GLOB ...] [--host HOST | --team N] [--port PORT]

Options:
  -e, --entry GLOB    Topic name glob (*, ?, [...]); repeatable
  -x, --exclude GLOB  Skip topics matching this glob; repeatable
",
    conn!(),
    "  -h, --help          Show this help
"
);

const SET_HELP: &str = concat!(
    "Publish a value to a topic and print it as {t, name, value}.

Usage: nt2json set TOPIC VALUE [--type TYPE] [--host HOST | --team N] [--port PORT]

VALUE is JSON (1.5, true, [1, 2], {\"a\": 1}); other text is a string.
An existing topic keeps its type. A new topic gets --type, or a type inferred from VALUE.

Options:
      --type TYPE     boolean, int, float, double, string, json, or an array of one (double[])
",
    conn!(),
    "  -h, --help          Show this help
"
);

const UPDATE_HELP: &str = "Replace this executable with the latest release from GitHub.

Usage: nt2json update

Options:
  -h, --help          Show this help
";

#[derive(Clone, Copy, PartialEq)]
enum Cmd {
    Info,
    Read,
    Snapshot,
    Set,
    Update,
}

struct Args {
    cmd: Cmd,
    host: String,
    port: u16,
    filter: Filter,
    duration: f64,
    every: f64,
    limit: u64,
    topic: String,
    value: String,
    ty: Option<String>,
}

fn negative_number(arg: &std::ffi::OsStr) -> bool {
    arg.to_str()
        .is_some_and(|s| s.starts_with('-') && s.parse::<f64>().is_ok())
}

fn parse(help: &mut &'static str) -> Result<Option<Args>, lexopt::Error> {
    use lexopt::prelude::*;
    let mut p = lexopt::Parser::from_env();
    let cmd = match p.next()? {
        Some(Value(c)) if c == "info" => Cmd::Info,
        Some(Value(c)) if c == "read" => Cmd::Read,
        Some(Value(c)) if c == "snapshot" => Cmd::Snapshot,
        Some(Value(c)) if c == "set" => Cmd::Set,
        Some(Value(c)) if c == "update" => Cmd::Update,
        Some(Value(c)) => return Err(format!("unknown command '{}'", c.display()).into()),
        Some(Short('h') | Long("help")) => return Ok(None),
        Some(Short('V') | Long("version")) => {
            *help = VERSION;
            return Ok(None);
        }
        Some(arg) => return Err(arg.unexpected()),
        None => return Err("missing command".into()),
    };
    *help = match cmd {
        Cmd::Info => INFO_HELP,
        Cmd::Read => READ_HELP,
        Cmd::Snapshot => SNAPSHOT_HELP,
        Cmd::Set => SET_HELP,
        Cmd::Update => UPDATE_HELP,
    };
    let (mut host, mut port, mut filter) = ("localhost".to_string(), 5810, Filter::default());
    let (mut duration, mut every, mut limit) = (f64::INFINITY, 0.0, 0);
    let (mut topic, mut value, mut ty) = (None, None, None);
    loop {
        if cmd == Cmd::Set
            && topic.is_some()
            && value.is_none()
            && let Some(mut raw) = p.try_raw_args()
            && let Some(v) = raw.next_if(negative_number)
        {
            value = Some(v.string()?);
            continue;
        }
        let Some(arg) = p.next()? else { break };
        match arg {
            Short('h') | Long("help") => return Ok(None),
            _ if cmd == Cmd::Update => return Err(arg.unexpected()),
            Long("host") => host = p.value()?.string()?,
            Long("team") => {
                let team: u16 = p.value()?.parse()?;
                host = format!("10.{}.{}.2", team / 100, team % 100);
            }
            Long("port") => port = p.value()?.parse()?,
            Short('e') | Long("entry") if cmd != Cmd::Set => filter.include(&p.value()?.string()?),
            Short('x') | Long("exclude") if cmd != Cmd::Set => {
                filter.exclude(&p.value()?.string()?)
            }
            Long("duration") if cmd == Cmd::Read => duration = p.value()?.parse()?,
            Long("every") if cmd == Cmd::Read => every = p.value()?.parse()?,
            Long("limit") if cmd == Cmd::Read => limit = p.value()?.parse()?,
            Long("type") if cmd == Cmd::Set => ty = Some(p.value()?.string()?),
            Value(v) if cmd == Cmd::Set && topic.is_none() => topic = Some(v.string()?),
            Value(v) if cmd == Cmd::Set && value.is_none() => value = Some(v.string()?),
            _ => return Err(arg.unexpected()),
        }
    }
    if cmd == Cmd::Set && topic.is_none() {
        return Err("missing TOPIC".into());
    }
    if cmd == Cmd::Set && value.is_none() {
        return Err("missing VALUE".into());
    }
    let (topic, value) = (topic.unwrap_or_default(), value.unwrap_or_default());
    Ok(Some(Args {
        cmd,
        host,
        port,
        filter,
        duration,
        every,
        limit,
        topic,
        value,
        ty,
    }))
}

enum Error {
    Usage(&'static str, String),
    Fatal(String),
}

fn run() -> Result<(), Error> {
    let mut help = HELP;
    let Some(args) = parse(&mut help).map_err(|e| Error::Usage(help, e.to_string()))? else {
        let _ = io::stdout().write_all(help.as_bytes());
        return Ok(());
    };
    let mut out = io::stdout();
    let result = match args.cmd {
        Cmd::Update => {
            println!("{}", update::update().map_err(Error::Fatal)?);
            return Ok(());
        }
        Cmd::Info => info(&args, &mut out),
        Cmd::Read => read(&args, &mut out),
        Cmd::Snapshot => snapshot(&args, &mut out),
        Cmd::Set => set(&args, &mut out),
    };
    match result.and_then(|_| out.flush()) {
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
        r => r.map_err(|e| Error::Fatal(e.to_string())),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Usage(help, message)) => {
            let usage = help
                .lines()
                .find(|l| l.starts_with("Usage:"))
                .unwrap_or_default();
            eprintln!("error: {message}\n\n{usage}\n\nFor more information, try '--help'.");
            ExitCode::from(2)
        }
        Err(Error::Fatal(message)) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}
