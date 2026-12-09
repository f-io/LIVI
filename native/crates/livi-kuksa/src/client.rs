// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::time::Duration;

use livi_core_proto::state::State;
use serde_json::{Map, Number, Value};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::watch;
use tonic::metadata::AsciiMetadataValue;
use tonic::service::Interceptor;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Request, Status, Streaming};

use crate::Signals;
use crate::proto::val_client::ValClient;
use crate::proto::value::TypedValue;
use crate::proto::{
    ActuateRequest, EntryType, GetServerInfoRequest, GetValueRequest, ListMetadataRequest,
    SignalId, SubscribeRequest, SubscribeResponse, signal_id,
};
use crate::provider::{Provided, provide, typed};
use crate::signals::converted;

const CONNECT: Duration = Duration::from_secs(5);
const KEEPALIVE: Duration = Duration::from_secs(20);
const BUFFER: u32 = 100;

pub struct Setup {
    pub uri: String,
    pub token: Option<String>,
    pub ca: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault(pub(crate) String);

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone)]
pub(crate) struct Bearer(Option<AsciiMetadataValue>);

impl Interceptor for Bearer {
    fn call(&mut self, mut req: Request<()>) -> Result<Request<()>, Status> {
        if let Some(token) = &self.0 {
            req.metadata_mut().insert("authorization", token.clone());
        }
        Ok(req)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wish {
    pub values: Map<String, Value>,
    pub before: Map<String, Value>,
}

pub(crate) type Client = ValClient<InterceptedService<Channel, Bearer>>;

pub async fn session(
    setup: &Setup,
    signals: &mut Signals,
    state: watch::Receiver<State>,
    wishes: broadcast::Receiver<Wish>,
    out: impl Fn(Map<String, Value>),
) -> Fault {
    match serve(setup, signals, state, wishes, out).await {
        Err(fault) => fault,
        Ok(never) => match never {},
    }
}

async fn serve(
    setup: &Setup,
    signals: &mut Signals,
    state: watch::Receiver<State>,
    wishes: broadcast::Receiver<Wish>,
    out: impl Fn(Map<String, Value>),
) -> Result<Infallible, Fault> {
    let bearer = match setup.token.as_deref().map(str::trim) {
        Some(token) if !token.is_empty() => Some(
            format!("Bearer {token}")
                .parse()
                .map_err(|_| Fault("the token holds characters a header cannot carry".into()))?,
        ),
        _ => None,
    };
    let mut val = ValClient::with_interceptor(connect(setup).await?, Bearer(bearer));
    if let Ok(info) = val.get_server_info(GetServerInfoRequest {}).await {
        let info = info.into_inner();
        println!(
            "[kuksa] connected to {} {} at {}",
            info.name, info.version, setup.uri
        );
    }
    let meta = known(&mut val, signals).await?;
    let provided = Provided::new(signals, &meta);
    let (reported, writable) = provided.counts();
    println!("[kuksa] LIVI provides {reported} signals and takes writes for {writable}");
    let paths: Vec<String> = (signals.consumed().into_iter())
        .filter(|p| meta.contains_key(p))
        .collect();
    let only = paths.is_empty();
    let out = &out;
    let providing = {
        let val = val.clone();
        async move {
            if provided.is_empty() {
                return std::future::pending().await;
            }
            let fault = provide(val, provided, state, out).await;
            if only {
                return fault;
            }
            println!("[kuksa] {fault}, LIVI only reads");
            std::future::pending().await
        }
    };
    let reading = read(&mut val, signals, &paths, &meta, wishes, out);
    tokio::select! {
        fault = providing => Err(fault),
        fault = reading => Err(fault),
    }
}

async fn read(
    val: &mut Client,
    signals: &mut Signals,
    paths: &[String],
    meta: &HashMap<String, Meta>,
    wishes: broadcast::Receiver<Wish>,
    out: &impl Fn(Map<String, Value>),
) -> Fault {
    if paths.is_empty() {
        return std::future::pending().await;
    }
    match reading(val, signals, paths, meta, wishes, out).await {
        Err(fault) => fault,
        Ok(never) => match never {},
    }
}

async fn reading(
    val: &mut Client,
    signals: &mut Signals,
    paths: &[String],
    meta: &HashMap<String, Meta>,
    mut wishes: broadcast::Receiver<Wish>,
    out: &impl Fn(Map<String, Value>),
) -> Result<Infallible, Fault> {
    let mut stream = match subscribe(val, paths).await {
        Err(s) if s.code() == Code::PermissionDenied => {
            let readable = readable(val, paths).await?;
            println!(
                "[kuksa] the token may read {} of {} signals",
                readable.len(),
                paths.len()
            );
            if readable.is_empty() {
                return Err(refused(s));
            }
            subscribe(val, &readable).await.map_err(refused)?
        }
        other => other.map_err(refused)?,
    };
    signals.forget();
    let mut failed = HashSet::new();
    loop {
        tokio::select! {
            message = stream.message() => {
                let Some(message) = message.map_err(refused)? else {
                    return Err(Fault("the broker ended the subscription".into()));
                };
                let patch = signals.update(
                    message
                        .entries
                        .into_iter()
                        .map(|(path, point)| (path, point.value.and_then(json))),
                );
                if !patch.is_empty() {
                    out(patch);
                }
            }
            wished = wishes.recv() => match wished {
                Ok(wished) => actuate(val, signals, meta, wished, out, &mut failed).await,
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return Err(Fault("LIVI stopped".into())),
            },
        }
    }
}

async fn actuate(
    val: &mut Client,
    signals: &Signals,
    meta: &HashMap<String, Meta>,
    wished: Wish,
    out: &impl Fn(Map<String, Value>),
    failed: &mut HashSet<String>,
) {
    let Wish { values, before } = wished;
    for (path, value) in values {
        let (Some(signal), Some(from)) =
            (livi_core_proto::vss::signal(&path), signals.route_of(&path))
        else {
            continue;
        };
        let Some(m) = meta
            .get(from)
            .filter(|m| m.entry_type == i32::from(EntryType::Actuator))
        else {
            continue;
        };
        if signals.last(&path) == Some(&value) {
            continue;
        }
        let Some(typed) = converted(signal, &value, signal.unit.unwrap_or(""), &m.unit)
            .and_then(|v| typed(m.data_type, &v))
        else {
            continue;
        };
        let request = ActuateRequest {
            signal_id: Some(SignalId {
                signal: Some(signal_id::Signal::Path(from.into())),
            }),
            value: Some(crate::proto::Value {
                typed_value: Some(typed),
            }),
        };
        match val.actuate(request).await {
            Ok(_) => {
                failed.remove(&path);
            }
            Err(s) => {
                if failed.insert(path.clone()) {
                    println!(
                        "[kuksa] the car did not take {path}: {:?} {}",
                        s.code(),
                        s.message()
                    );
                }
                if let Some(last) = signals.last(&path).or(before.get(&path)) {
                    out(Map::from_iter([(path, last.clone())]));
                }
            }
        }
    }
}

async fn connect(setup: &Setup) -> Result<Channel, Fault> {
    let uri = if setup.uri.contains("://") {
        setup.uri.clone()
    } else {
        format!("http://{}", setup.uri)
    };
    let mut endpoint = Endpoint::from_shared(uri.clone())
        .map_err(|e| Fault(format!("{uri} is no address: {e}")))?
        .connect_timeout(CONNECT)
        .http2_keep_alive_interval(KEEPALIVE)
        .keep_alive_timeout(CONNECT)
        .keep_alive_while_idle(true);
    if uri.starts_with("https://") {
        let Some(ca) = &setup.ca else {
            return Err(Fault(format!("{uri} needs the broker's CA certificate")));
        };
        endpoint = endpoint
            .tls_config(ClientTlsConfig::new().ca_certificate(Certificate::from_pem(ca)))
            .map_err(|e| Fault(format!("TLS for {uri}: {e}")))?;
    }
    endpoint
        .connect()
        .await
        .map_err(|e| Fault(format!("{uri} unreachable: {}", causes(&e))))
}

fn causes(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut next = e.source();
    while let Some(cause) = next {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        next = cause.source();
    }
    text
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Meta {
    pub id: i32,
    pub unit: String,
    pub data_type: i32,
    pub entry_type: i32,
}

async fn known(val: &mut Client, signals: &mut Signals) -> Result<HashMap<String, Meta>, Fault> {
    let wanted: HashSet<String> = signals.paths().into_iter().collect();
    let mut roots: Vec<&str> = wanted.iter().filter_map(|p| p.split('.').next()).collect();
    roots.sort();
    roots.dedup();
    let mut meta = HashMap::new();
    for root in roots {
        let request = ListMetadataRequest {
            root: root.into(),
            filter: String::new(),
        };
        match val.list_metadata(request).await {
            Ok(listed) => meta.extend(listed.into_inner().metadata.into_iter().map(|m| {
                let known = Meta {
                    id: m.id,
                    unit: m.unit,
                    data_type: m.data_type,
                    entry_type: m.entry_type,
                };
                (m.path, known)
            })),
            Err(s) if s.code() == Code::NotFound => {}
            Err(s) => return Err(refused(s)),
        }
    }
    meta.retain(|path, _| wanted.contains(path));
    println!(
        "[kuksa] the broker knows {} of {} signals",
        meta.len(),
        wanted.len()
    );
    signals.set_units(
        meta.iter()
            .map(|(p, m)| (p.clone(), m.unit.clone()))
            .collect(),
    );
    for odd in signals.odd_units() {
        println!("[kuksa] cannot convert {odd}");
    }
    if meta.is_empty() {
        return Err(Fault("the broker knows none of LIVI's signals".into()));
    }
    Ok(meta)
}

async fn subscribe(
    val: &mut Client,
    paths: &[String],
) -> Result<Streaming<SubscribeResponse>, Status> {
    let request = SubscribeRequest {
        signal_paths: paths.to_vec(),
        buffer_size: BUFFER,
        filter: None,
    };
    Ok(val.subscribe(request).await?.into_inner())
}

async fn readable(val: &mut Client, paths: &[String]) -> Result<Vec<String>, Fault> {
    let mut readable = Vec::new();
    for path in paths {
        let request = GetValueRequest {
            signal_id: Some(SignalId {
                signal: Some(signal_id::Signal::Path(path.clone())),
            }),
        };
        match val.get_value(request).await {
            Ok(_) => readable.push(path.clone()),
            Err(s) if s.code() == Code::PermissionDenied => {}
            Err(s) => return Err(refused(s)),
        }
    }
    Ok(readable)
}

fn refused(s: Status) -> Fault {
    let why = match s.code() {
        Code::Unauthenticated => "no valid token: missing, expired or not signed for this broker",
        Code::PermissionDenied => "the token's scope does not allow reading these signals",
        Code::Unavailable => "the broker is unavailable",
        _ => return Fault(format!("{:?}: {}", s.code(), s.message())),
    };
    Fault(format!("{why} ({})", s.message()))
}

fn short(f: f32) -> Option<Value> {
    let f: f64 = f.to_string().parse().ok()?;
    Number::from_f64(f).map(Value::Number)
}

pub(crate) fn json(v: crate::proto::Value) -> Option<Value> {
    Some(match v.typed_value? {
        TypedValue::String(s) => s.into(),
        TypedValue::Bool(b) => b.into(),
        TypedValue::Int32(n) => n.into(),
        TypedValue::Int64(n) => n.into(),
        TypedValue::Uint32(n) => n.into(),
        TypedValue::Uint64(n) => n.into(),
        TypedValue::Float(f) => short(f)?,
        TypedValue::Double(d) => Value::Number(Number::from_f64(d)?),
        TypedValue::StringArray(a) => a.values.into(),
        TypedValue::BoolArray(a) => a.values.into(),
        TypedValue::Int32Array(a) => a.values.into(),
        TypedValue::Int64Array(a) => a.values.into(),
        TypedValue::Uint32Array(a) => a.values.into(),
        TypedValue::Uint64Array(a) => a.values.into(),
        TypedValue::FloatArray(a) => Value::Array(a.values.into_iter().filter_map(short).collect()),
        TypedValue::DoubleArray(a) => a.values.into(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::proto::{FloatArray, StringArray};

    fn typed(v: TypedValue) -> Option<Value> {
        json(crate::proto::Value {
            typed_value: Some(v),
        })
    }

    #[test]
    fn broker_values_become_plain_json() {
        assert_eq!(typed(TypedValue::Float(73.2)), Some(json!(73.2)));
        assert_eq!(typed(TypedValue::Float(f32::NAN)), None);
        assert_eq!(typed(TypedValue::Int32(-1)), Some(json!(-1)));
        assert_eq!(
            typed(TypedValue::StringArray(StringArray {
                values: vec!["DIESEL".into()]
            })),
            Some(json!(["DIESEL"]))
        );
        assert_eq!(
            typed(TypedValue::FloatArray(FloatArray {
                values: vec![0.1, f32::INFINITY]
            })),
            Some(json!([0.1]))
        );
        assert_eq!(json(crate::proto::Value { typed_value: None }), None);
    }

    #[tokio::test]
    async fn https_without_a_ca_is_refused_before_dialling() {
        let setup = Setup {
            uri: "https://127.0.0.1:55555".into(),
            token: None,
            ca: None,
        };
        let fault = session(
            &setup,
            &mut Signals::new(&Default::default(), &[], &[]),
            watch::channel(State::default()).1,
            broadcast::channel(1).1,
            |_| {},
        )
        .await;
        assert!(fault.0.contains("CA certificate"), "{fault}");
    }

    #[tokio::test]
    async fn a_closed_port_is_reported_unreachable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let setup = Setup {
            uri: addr.to_string(),
            token: Some("a.b.c".into()),
            ca: None,
        };
        let fault = session(
            &setup,
            &mut Signals::new(&Default::default(), &[], &[]),
            watch::channel(State::default()).1,
            broadcast::channel(1).1,
            |_| {},
        )
        .await;
        assert!(fault.0.contains("unreachable"), "{fault}");
    }
}
