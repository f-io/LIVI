// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use livi_core_proto::state::State;
use livi_core_proto::vss::Signal;
use serde_json::{Map, Value};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::{Code, Status, Streaming};

use crate::client::{Client, Fault, Meta, json};
use crate::proto::open_provider_stream_request::Action as Ask;
use crate::proto::open_provider_stream_response::Action as Told;
use crate::proto::value::TypedValue;
use crate::proto::{
    BatchActuateStreamResponse, DataType, Datapoint, Error, ErrorCode, GetProviderValueResponse,
    OpenProviderStreamRequest, OpenProviderStreamResponse, ProvideActuationRequest,
    ProvideSignalRequest, PublishValuesRequest, SampleInterval, SignalId, StringArray, signal_id,
};
use crate::signals::{Signals, converted};

#[derive(Clone)]
struct Entry {
    path: String,
    signal: &'static Signal,
    meta: Meta,
}

#[derive(Clone)]
pub(crate) struct Provided {
    reported: Vec<Entry>,
    actuated: Vec<Entry>,
}

impl Provided {
    pub(crate) fn new(signals: &Signals, meta: &HashMap<String, Meta>) -> Self {
        let entries = |owned: &std::collections::BTreeMap<String, &'static Signal>| {
            owned
                .iter()
                .filter_map(|(path, signal)| {
                    Some(Entry {
                        path: path.clone(),
                        signal,
                        meta: meta.get(path)?.clone(),
                    })
                })
                .collect()
        };
        Self {
            reported: entries(signals.provided()),
            actuated: entries(signals.actuated()),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.reported.is_empty() && self.actuated.is_empty()
    }

    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.reported.len(), self.actuated.len())
    }

    fn without(&self, taken: &HashSet<i32>) -> Self {
        let keep = |e: &[Entry]| {
            e.iter()
                .filter(|e| !taken.contains(&e.meta.id))
                .cloned()
                .collect()
        };
        Self {
            reported: keep(&self.reported),
            actuated: keep(&self.actuated),
        }
    }

    fn actuated(&self, id: &SignalId) -> Option<&Entry> {
        self.actuated.iter().find(|e| match &id.signal {
            Some(signal_id::Signal::Id(n)) => e.meta.id == *n,
            Some(signal_id::Signal::Path(p)) => e.path == *p,
            None => false,
        })
    }
}

type Asks = mpsc::UnboundedSender<OpenProviderStreamRequest>;

fn ask(action: Ask) -> OpenProviderStreamRequest {
    OpenProviderStreamRequest {
        action: Some(action),
    }
}

async fn claim(
    val: &mut Client,
    p: &Provided,
) -> Result<(Asks, Streaming<OpenProviderStreamResponse>), Status> {
    let (asks, queue) = mpsc::unbounded_channel();
    let mut awaited = 0;
    if !p.reported.is_empty() {
        let intervals = p
            .reported
            .iter()
            .map(|e| (e.meta.id, SampleInterval { interval_ms: 0 }))
            .collect();
        let _ = asks.send(ask(Ask::ProvideSignalRequest(ProvideSignalRequest {
            signals_sample_intervals: intervals,
        })));
        awaited += 1;
    }
    if !p.actuated.is_empty() {
        let ids = p
            .actuated
            .iter()
            .map(|e| SignalId {
                signal: Some(signal_id::Signal::Id(e.meta.id)),
            })
            .collect();
        let _ = asks.send(ask(Ask::ProvideActuationRequest(ProvideActuationRequest {
            actuator_identifiers: ids,
        })));
        awaited += 1;
    }
    let mut told = val
        .open_provider_stream(UnboundedReceiverStream::new(queue))
        .await?
        .into_inner();
    while awaited > 0 {
        match told.message().await?.and_then(|m| m.action) {
            Some(Told::ProvideSignalResponse(_) | Told::ProvideActuationResponse(_)) => {
                awaited -= 1
            }
            Some(_) => {}
            None => return Err(Status::unavailable("the broker closed the provider stream")),
        }
    }
    Ok((asks, told))
}

async fn taken(val: &mut Client, p: &Provided) -> HashSet<i32> {
    let mut taken = HashSet::new();
    for e in p.reported.iter().chain(&p.actuated) {
        let alone = Provided {
            reported: p
                .reported
                .iter()
                .filter(|r| r.meta.id == e.meta.id)
                .cloned()
                .collect(),
            actuated: p
                .actuated
                .iter()
                .filter(|a| a.meta.id == e.meta.id)
                .cloned()
                .collect(),
        };
        if let Err(s) = claim(val, &alone).await
            && s.code() == Code::AlreadyExists
            && taken.insert(e.meta.id)
        {
            println!("[kuksa] {} has another provider, LIVI leaves it", e.path);
        }
    }
    taken
}

fn refused(s: Status) -> Fault {
    let why = match s.code() {
        Code::PermissionDenied => "the token's scope does not allow providing LIVI's signals",
        Code::Unauthenticated => "no valid token to provide LIVI's signals",
        _ => return Fault(format!("providing: {:?}: {}", s.code(), s.message())),
    };
    Fault(format!("{why} ({})", s.message()))
}

fn whole(v: &Value) -> Option<i64> {
    let n = v.as_f64()?;
    (n.fract() == 0.0 && n.abs() < 9.0e15).then_some(n as i64)
}

pub(crate) fn typed(datatype: i32, v: &Value) -> Option<TypedValue> {
    Some(match DataType::try_from(datatype).ok()? {
        DataType::String => TypedValue::String(v.as_str()?.into()),
        DataType::Boolean => TypedValue::Bool(v.as_bool()?),
        DataType::Int8 | DataType::Int16 | DataType::Int32 => {
            TypedValue::Int32(i32::try_from(whole(v)?).ok()?)
        }
        DataType::Int64 => TypedValue::Int64(whole(v)?),
        DataType::Uint8 | DataType::Uint16 | DataType::Uint32 => {
            TypedValue::Uint32(u32::try_from(whole(v)?).ok()?)
        }
        DataType::Uint64 => TypedValue::Uint64(u64::try_from(whole(v)?).ok()?),
        DataType::Float => TypedValue::Float(v.as_f64()? as f32),
        DataType::Double => TypedValue::Double(v.as_f64()?),
        DataType::StringArray => TypedValue::StringArray(StringArray {
            values: v
                .as_array()?
                .iter()
                .map(|s| s.as_str().map(String::from))
                .collect::<Option<_>>()?,
        }),
        _ => return None,
    })
}

struct Publisher {
    sent: HashMap<i32, Option<Value>>,
    odd: HashSet<i32>,
    request: u32,
}

impl Publisher {
    fn point(e: &Entry, value: Option<&Value>) -> Option<Datapoint> {
        let value = match value {
            None => None,
            Some(v) => {
                let v = converted(e.signal, v, e.signal.unit.unwrap_or(""), &e.meta.unit)?;
                Some(crate::proto::Value {
                    typed_value: Some(typed(e.meta.data_type, &v)?),
                })
            }
        };
        Some(Datapoint {
            timestamp: Some(SystemTime::now().into()),
            value,
        })
    }

    fn changes(
        &mut self,
        p: &Provided,
        signals: &Map<String, Value>,
    ) -> Option<OpenProviderStreamRequest> {
        let mut points = HashMap::new();
        for e in &p.reported {
            let now = signals.get(e.signal.path).filter(|v| !v.is_null()).cloned();
            if self.sent.get(&e.meta.id) == Some(&now) {
                continue;
            }
            let listed = !e.signal.allowed.is_empty() || !e.signal.enums.is_empty();
            if now.is_none() && listed {
                self.sent.insert(e.meta.id, now);
                continue;
            }
            match Self::point(e, now.as_ref()) {
                Some(point) => {
                    points.insert(e.meta.id, point);
                }
                None => {
                    if self.odd.insert(e.meta.id) {
                        println!("[kuksa] {} cannot carry {now:?}", e.path);
                    }
                }
            }
            self.sent.insert(e.meta.id, now);
        }
        if points.is_empty() {
            return None;
        }
        self.request = self.request.wrapping_add(1);
        Some(ask(Ask::PublishValuesRequest(PublishValuesRequest {
            request_id: self.request,
            data_points: points,
        })))
    }
}

fn actuations(
    p: &Provided,
    requests: Vec<crate::proto::ActuateRequest>,
) -> (Map<String, Value>, Vec<OpenProviderStreamRequest>) {
    let mut patch = Map::new();
    let mut answers = Vec::new();
    for request in requests {
        let id = request.signal_id.unwrap_or_default();
        let taken = p.actuated(&id).and_then(|e| {
            let v = request.value.and_then(json)?;
            let v = converted(e.signal, &v, &e.meta.unit, e.signal.unit.unwrap_or(""))?;
            e.signal.check(&v).ok()?;
            Some((e.signal.path, v))
        });
        let code = if taken.is_some() {
            ErrorCode::Ok
        } else {
            ErrorCode::InvalidArgument
        };
        if let Some((path, v)) = taken {
            patch.insert(path.into(), v);
        }
        answers.push(ask(Ask::BatchActuateStreamResponse(
            BatchActuateStreamResponse {
                signal_id: Some(id),
                error: Some(Error {
                    code: code.into(),
                    message: String::new(),
                }),
            },
        )));
    }
    (patch, answers)
}

pub(crate) async fn provide(
    mut val: Client,
    mut p: Provided,
    mut state: watch::Receiver<State>,
    out: &impl Fn(Map<String, Value>),
) -> Fault {
    let claimed = match claim(&mut val, &p).await {
        Err(s) if s.code() == Code::AlreadyExists => {
            let taken = taken(&mut val, &p).await;
            p = p.without(&taken);
            if p.is_empty() {
                return Fault("every signal LIVI owns has another provider".into());
            }
            claim(&mut val, &p).await
        }
        other => other,
    };
    let (asks, mut told) = match claimed {
        Ok(claimed) => claimed,
        Err(s) => return refused(s),
    };
    let mut publisher = Publisher {
        sent: HashMap::new(),
        odd: HashSet::new(),
        request: 0,
    };
    let mut reported = HashSet::new();
    loop {
        let changes = publisher.changes(&p, &state.borrow_and_update().signals);
        if let Some(publish) = changes {
            let _ = asks.send(publish);
        }
        tokio::select! {
            message = told.message() => {
                let action = match message {
                    Ok(Some(m)) => m.action,
                    Ok(None) => return Fault("the broker closed the provider stream".into()),
                    Err(s) => return refused(s),
                };
                match action {
                    Some(Told::BatchActuateStreamRequest(batch)) => {
                        let (patch, answers) = actuations(&p, batch.actuate_requests);
                        for answer in answers {
                            let _ = asks.send(answer);
                        }
                        if !patch.is_empty() {
                            out(patch);
                        }
                    }
                    Some(Told::GetProviderValueRequest(request)) => {
                        let latest = state.borrow();
                        let entries = p
                            .reported
                            .iter()
                            .filter(|e| request.signal_ids.contains(&e.meta.id))
                            .filter_map(|e| {
                                let now = latest.signals.get(e.signal.path).filter(|v| !v.is_null());
                                Some((e.meta.id, Publisher::point(e, now)?))
                            })
                            .collect();
                        let _ = asks.send(ask(Ask::GetProviderValueResponse(GetProviderValueResponse {
                            request_id: request.request_id,
                            entries,
                        })));
                        drop(latest);
                    }
                    Some(Told::PublishValuesResponse(response)) => {
                        for (id, error) in response.status {
                            if reported.insert(id) {
                                let path = p.reported.iter().find(|e| e.meta.id == id).map_or("?", |e| e.path.as_str());
                                println!("[kuksa] the broker refused {path}: {}", error.message);
                            }
                        }
                    }
                    _ => {}
                }
            }
            changed = state.changed() => {
                if changed.is_err() {
                    return Fault("LIVI stopped".into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use livi_core_proto::vss::{self, paths as p};
    use serde_json::json;

    use super::*;
    use crate::proto::EntryType;

    fn entry(path: &'static str, data_type: DataType, unit: &str) -> Entry {
        Entry {
            path: path.into(),
            signal: vss::signal(path).unwrap(),
            meta: Meta {
                id: 7,
                unit: unit.into(),
                data_type: data_type.into(),
                entry_type: EntryType::Actuator.into(),
            },
        }
    }

    fn sent(e: &Entry, v: Value) -> Option<TypedValue> {
        Publisher::point(e, Some(&v))?.value?.typed_value
    }

    #[test]
    fn values_take_the_brokers_type_and_unit() {
        let brightness = entry(
            p::Cabin::Infotainment::HMI::Brightness,
            DataType::Float,
            "percent",
        );
        assert_eq!(sent(&brightness, json!(40)), Some(TypedValue::Float(40.0)));
        let modes = entry(
            p::Cabin::Infotainment::SmartphoneProjection::SupportedMode,
            DataType::StringArray,
            "",
        );
        assert_eq!(
            sent(&modes, json!(["APPLE_CARPLAY"])),
            Some(TypedValue::StringArray(StringArray {
                values: vec!["APPLE_CARPLAY".into()]
            }))
        );
        let speed = entry(p::CurrentLocation::Speed, DataType::Float, "km/h");
        assert_eq!(sent(&speed, json!(10)), Some(TypedValue::Float(36.0)));
        let count = entry(
            p::CurrentLocation::GNSSReceiver::SatelliteCount,
            DataType::Uint8,
            "",
        );
        assert_eq!(sent(&count, json!(9)), Some(TypedValue::Uint32(9)));
        assert_eq!(sent(&count, json!(9.5)), None);
        assert!(Publisher::point(&count, None).unwrap().value.is_none());
    }

    #[test]
    fn only_a_change_is_published() {
        let track = entry(
            p::Cabin::Infotainment::Media::Played::Track,
            DataType::String,
            "",
        );
        let provided = Provided {
            reported: vec![track],
            actuated: Vec::new(),
        };
        let mut publisher = Publisher {
            sent: HashMap::new(),
            odd: HashSet::new(),
            request: 0,
        };
        let signals = json!({ p::Cabin::Infotainment::Media::Played::Track: "Song" });
        let signals = signals.as_object().unwrap();
        assert!(publisher.changes(&provided, signals).is_some());
        assert!(publisher.changes(&provided, signals).is_none());
        assert!(publisher.changes(&provided, &Map::new()).is_some());
        let mut source = entry(
            p::Cabin::Infotainment::Media::Played::Source,
            DataType::String,
            "",
        );
        source.meta.id = 8;
        let listed = Provided {
            reported: vec![source],
            actuated: Vec::new(),
        };
        assert!(
            publisher.changes(&listed, &Map::new()).is_none(),
            "a listed signal has no empty value"
        );
    }

    #[test]
    fn a_write_becomes_a_publish_and_a_bad_one_is_answered() {
        let provided = Provided {
            reported: Vec::new(),
            actuated: vec![entry(
                p::Cabin::Infotainment::HMI::Brightness,
                DataType::Float,
                "percent",
            )],
        };
        let write = |id: i32, v: TypedValue| crate::proto::ActuateRequest {
            signal_id: Some(SignalId {
                signal: Some(signal_id::Signal::Id(id)),
            }),
            value: Some(crate::proto::Value {
                typed_value: Some(v),
            }),
        };
        let (patch, answers) = actuations(
            &provided,
            vec![
                write(7, TypedValue::Float(55.0)),
                write(7, TypedValue::Float(140.0)),
                write(8, TypedValue::Float(1.0)),
            ],
        );
        assert_eq!(
            Value::Object(patch),
            json!({ p::Cabin::Infotainment::HMI::Brightness: 55.0 })
        );
        let codes: Vec<i32> = answers
            .into_iter()
            .filter_map(|a| match a.action {
                Some(Ask::BatchActuateStreamResponse(r)) => r.error.map(|e| e.code),
                _ => None,
            })
            .collect();
        assert_eq!(
            codes,
            [
                ErrorCode::Ok,
                ErrorCode::InvalidArgument,
                ErrorCode::InvalidArgument
            ]
            .map(i32::from)
        );
    }
}
