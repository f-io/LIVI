// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::vss::paths as p;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{Map, Value, json};

use crate::vehicle::api::{full, list_of};
use crate::vehicle::viss::auth::Keys;
use crate::vehicle::viss::{FEED, PORT, tls, to_viss};

const HELP: &str = "\
livi-core api speaks VISS with a running LIVI.

  livi-core api get <path> ...
  livi-core api set <path>=<value> ...
  livi-core api publish <path>=<value> ...
  livi-core api demo
  livi-core api token <scope> ... [--days <days>]
  livi-core api pin

  get      reads signals, a branch reads everything below it
  set      sets actuators as an app does, the token needs actuate
  publish  feeds values as the car does, the token needs provide
  demo     one publish that fills the common signals with plausible values
  token    a token signed with LIVI's own key, scopes as in KUKSA, such as
           read, actuate:Vehicle.Cabin.HVAC or provide
  pin      the pin of this LIVI's certificate

  Numbers, true, false and null are typed, a,b,c is a list, the leading
  Vehicle. may be left out.

  --to        another LIVI, 127.0.0.1:6443 when absent
  --token     the token, without it one is signed here when LIVI's own key is at hand
  --pin       trusts the certificate with this pin, sha256//...
  --ca        trusts certificates signed by this CA file
  --days      how long a token holds, 365 when absent

Every signal is listed in API.md in the LIVI repository.

Examples:
  livi-core api get Speed
  livi-core api get Cabin.HVAC
  livi-core api set Cabin.Infotainment.HMI.CurrentPage=/media
  livi-core api set Cabin.HVAC.Station.Row1.Passenger.Temperature=17
  livi-core api publish Speed=50 Powertrain.CombustionEngine.Speed=1500
  livi-core api publish CurrentLocation.Latitude=53.5912 CurrentLocation.Longitude=10.015
  livi-core api token actuate:Vehicle.Cabin.HVAC --days 30
";
const OWN_TOKEN: Duration = Duration::from_secs(600);
const DAY: u64 = 86_400;

#[derive(Debug, PartialEq)]
enum Command {
    Get(Vec<String>),
    Set(Map<String, Value>),
    Publish(Value),
    Token(String),
    Pin,
}

#[derive(Debug, PartialEq)]
enum Trust {
    Pin(String),
    Ca(PathBuf),
}

#[derive(Debug, PartialEq)]
struct Order {
    command: Command,
    to: String,
    token: Option<String>,
    trust: Option<Trust>,
    days: u64,
}

fn local_dir() -> PathBuf {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    crate::Paths::from_env(uid)
        .ok()
        .and_then(|paths| paths.config.parent().map(|d| d.join("api")))
        .unwrap_or_default()
}

pub fn run(args: &[String]) -> ExitCode {
    run_in(args, &local_dir())
}

fn run_in(args: &[String], dir: &Path) -> ExitCode {
    let order = match order(args) {
        Ok(Some(order)) => order,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("livi-core api: {e}\n\n{HELP}");
            return ExitCode::FAILURE;
        }
    };
    match carry_out(&order, dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("livi-core api: {e}");
            ExitCode::FAILURE
        }
    }
}

fn carry_out(order: &Order, dir: &Path) -> Result<(), String> {
    match &order.command {
        Command::Pin => {
            println!("{}", tls::local_pin(&dir.join("tls"))?);
            Ok(())
        }
        Command::Token(scopes) => {
            let keys = Keys::load(&dir.join("jwt"), false);
            println!(
                "{}",
                keys.create(scopes, Duration::from_secs(order.days * DAY))?
            );
            Ok(())
        }
        Command::Get(paths) => {
            let answer = match paths.as_slice() {
                [one] => call(
                    order,
                    dir,
                    "GET",
                    &format!("/{}", one.replace('.', "/")),
                    None,
                    None,
                )?,
                _ => call(
                    order,
                    dir,
                    "POST",
                    "/",
                    None,
                    Some(&json!({ "data": paths })),
                )?,
            };
            println!("{answer}");
            Ok(())
        }
        Command::Set(fields) => {
            let token = token(order, dir, "actuate")?;
            let data: Vec<Value> = fields
                .iter()
                .map(|(path, v)| json!({ "path": path, "value": to_viss(v) }))
                .collect();
            call(
                order,
                dir,
                "POST",
                "/",
                Some(&token),
                Some(&json!({ "data": data })),
            )?;
            println!("set {} on {}", Value::Object(fields.clone()), order.to);
            Ok(())
        }
        Command::Publish(publish) => {
            let token = token(order, dir, "provide")?;
            call(order, dir, "POST", FEED, Some(&token), Some(publish))?;
            println!("published {publish} to {}", order.to);
            Ok(())
        }
    }
}

fn token(order: &Order, dir: &Path, scope: &str) -> Result<String, String> {
    if let Some(token) = &order.token {
        return Ok(token.clone());
    }
    Keys::load(&dir.join("jwt"), false)
        .create(scope, OWN_TOKEN)
        .map_err(|e| format!("needs --token, {e}"))
}

fn order(args: &[String]) -> Result<Option<Order>, String> {
    let mut words = args.iter().map(String::as_str);
    let command = words.next();
    let mut to = format!("127.0.0.1:{PORT}");
    let mut token = None;
    let mut trust = None;
    let mut days = 365;
    let mut fields = Map::new();
    let mut plain = Vec::new();
    while let Some(word) = words.next() {
        match word {
            "--to" => {
                let host = words.next().ok_or("--to needs host:port")?;
                to = host
                    .trim_start_matches("https://")
                    .trim_end_matches('/')
                    .to_string();
            }
            "--days" => {
                days = words
                    .next()
                    .and_then(|d| d.parse::<u64>().ok())
                    .filter(|d| *d > 0)
                    .ok_or("--days needs a number of days")?;
            }
            "--token" => token = Some(words.next().ok_or("--token needs a token")?.to_string()),
            "--pin" => {
                let pin = words.next().filter(|p| p.starts_with("sha256//"));
                trust = Some(Trust::Pin(
                    pin.ok_or("--pin needs sha256//...")?.to_string(),
                ));
            }
            "--ca" => trust = Some(Trust::Ca(words.next().ok_or("--ca needs a file")?.into())),
            field if matches!(command, Some("set" | "publish")) => {
                let (path, raw) = field
                    .split_once('=')
                    .filter(|(path, _)| !path.is_empty())
                    .ok_or_else(|| format!("{field} is no <path>=<value>"))?;
                fields.insert(full(path), list_of(raw));
            }
            word => plain.push(word.to_string()),
        }
    }
    let command = match command {
        Some("set" | "publish") if fields.is_empty() => {
            return Err("needs at least one <path>=<value>".into());
        }
        Some("set") => Command::Set(fields),
        Some("publish") => Command::Publish(Value::Object(fields)),
        Some("demo") => Command::Publish(demo()),
        Some("get") if plain.is_empty() => return Err("get needs a path".into()),
        Some("get") => Command::Get(plain.iter().map(|p| full(p)).collect()),
        Some("token") if plain.is_empty() => return Err("token needs a scope".into()),
        Some("token") => Command::Token(plain.join(" ")),
        Some("pin") => Command::Pin,
        None | Some("help" | "--help" | "-h") => return Ok(None),
        Some(other) => return Err(format!("{other} is no command")),
    };
    Ok(Some(Order {
        command,
        to,
        token,
        trust,
        days,
    }))
}

fn demo() -> Value {
    Value::Object(
        [
            (p::Speed, json!(50)),
            (p::Powertrain::CombustionEngine::Speed, json!(1500)),
            (p::Powertrain::Transmission::CurrentGear, json!(4)),
            (p::Chassis::SteeringWheel::Angle, json!(0)),
            (p::Body::Lights::Beam::Low::IsOn, json!(true)),
            (p::Body::Lights::Beam::High::IsOn, json!(false)),
            (p::Body::Lights::Hazard::IsSignaling, json!(false)),
            (
                p::Body::Lights::DirectionIndicator::Left::IsSignaling,
                json!(false),
            ),
            (
                p::Body::Lights::DirectionIndicator::Right::IsSignaling,
                json!(false),
            ),
            (p::Chassis::ParkingBrake::IsEngaged, json!(false)),
            (
                p::Powertrain::CombustionEngine::EngineCoolant::Temperature,
                json!(90),
            ),
            (
                p::Powertrain::CombustionEngine::EngineOil::Temperature,
                json!(95),
            ),
            (p::Powertrain::Transmission::Temperature, json!(80)),
            (
                p::Powertrain::CombustionEngine::IntakeAirTemperature,
                json!(28),
            ),
            (p::Exterior::AirTemperature, json!(20)),
            (p::LowVoltageBattery::CurrentVoltage, json!(14.1)),
            (p::Powertrain::FuelSystem::RelativeLevel, json!(4)),
            (p::Powertrain::Range, json!(38_000)),
            (p::Powertrain::FuelSystem::ConsumptionRate, json!(6.4)),
            (p::Powertrain::FuelSystem::InstantConsumption, json!(12.8)),
            (p::Powertrain::FuelSystem::AverageConsumption, json!(7.6)),
            (p::Powertrain::CombustionEngine::MAP, json!(55)),
            (p::Exterior::AirPressure, json!(1013.25)),
            (p::Powertrain::CombustionEngine::BoostPressure, json!(0)),
            (p::Powertrain::CombustionEngine::ThrottlePosition, json!(18)),
            (p::Powertrain::CombustionEngine::Lambda, json!(1.0)),
            (p::Powertrain::CombustionEngine::AirFuelRatio, json!(14.7)),
            (
                p::Chassis::Axle::Row1::Wheel::Left::Tire::Pressure,
                json!(230),
            ),
            (
                p::Chassis::Axle::Row1::Wheel::Right::Tire::Pressure,
                json!(230),
            ),
            (
                p::Chassis::Axle::Row2::Wheel::Left::Tire::Pressure,
                json!(220),
            ),
            (
                p::Chassis::Axle::Row2::Wheel::Right::Tire::Pressure,
                json!(220),
            ),
            (p::TraveledDistance, json!(87_432_500)),
            (p::TripMeterReading, json!(142_700)),
            (
                p::Cabin::Infotainment::SmartphoneProjection::DrivingRestrictions,
                json!(0),
            ),
            (p::Exterior::Illuminance, json!(80)),
            (p::Cabin::Infotainment::HMI::DayNightMode, json!("NIGHT")),
            (p::CurrentLocation::Latitude, json!(53.557_732_245_303_99)),
            (p::CurrentLocation::Longitude, json!(9.997_866_754_244_244)),
            (p::CurrentLocation::Altitude, json!(8)),
            (p::CurrentLocation::Heading, json!(90)),
            (p::CurrentLocation::Speed, json!(13.89)),
            (p::CurrentLocation::HorizontalAccuracy, json!(4)),
            (p::CurrentLocation::GNSSReceiver::SatelliteCount, json!(11)),
        ]
        .into_iter()
        .map(|(path, value)| (path.to_string(), value))
        .collect(),
    )
}

#[derive(Debug)]
struct Pinned {
    pin: String,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let pin = tls::pin_of_cert(end_entity).map_err(rustls::Error::General)?;
        if pin == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!(
                "the certificate has the pin {pin}"
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn client(trust: Option<&Trust>, dir: &Path) -> Result<rustls::ClientConfig, String> {
    let provider = tls::provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let local;
    let trust = match trust {
        Some(trust) => trust,
        None => {
            let pin = tls::local_pin(&dir.join("tls"))
                .map_err(|e| format!("needs --pin or --ca, no local LIVI certificate: {e}"))?;
            local = Trust::Pin(pin);
            &local
        }
    };
    Ok(match trust {
        Trust::Pin(pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                pin: pin.clone(),
                algorithms: provider.signature_verification_algorithms,
            }))
            .with_no_client_auth(),
        Trust::Ca(file) => {
            let mut roots = rustls::RootCertStore::empty();
            for cert in CertificateDer::pem_file_iter(file)
                .map_err(|e| format!("{}: {e}", file.display()))?
            {
                roots
                    .add(cert.map_err(|e| format!("{}: {e}", file.display()))?)
                    .map_err(|e| format!("{}: {e}", file.display()))?;
            }
            builder.with_root_certificates(roots).with_no_client_auth()
        }
    })
}

fn host_of(to: &str) -> &str {
    let host = to.rsplit_once(':').map_or(to, |(host, _)| host);
    host.trim_start_matches('[').trim_end_matches(']')
}

fn call(
    order: &Order,
    dir: &Path,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<String, String> {
    let to = &order.to;
    let config = client(order.trust.as_ref(), dir)?;
    let name = ServerName::try_from(host_of(to).to_string()).map_err(|e| format!("{to}: {e}"))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
    let sock = TcpStream::connect(to).map_err(|e| format!("cannot reach LIVI at {to}: {e}"))?;
    let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
    let mut stream = rustls::StreamOwned::new(conn, sock);
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {to}\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("cannot send to {to}: {e}"))?;
    let mut answer = Vec::new();
    match stream.read_to_end(&mut answer) {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof && !answer.is_empty() => {}
        Err(e) => return Err(format!("no answer from {to}: {e}")),
    }
    let answer = String::from_utf8_lossy(&answer);
    let status = answer.lines().next().unwrap_or("no answer");
    let content = answer.split("\r\n\r\n").nth(1).unwrap_or_default().trim();
    match status.split_whitespace().nth(1) {
        Some(code) if code.starts_with('2') => Ok(content.to_string()),
        _ => Err(format!("LIVI at {to} answered {status}\n{content}")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn values_are_typed_and_paths_completed() {
        let typed = order(&words(
            "publish Speed=50 Vehicle.LowVoltageBattery.CurrentVoltage=14.1 \
             Body.Hood.IsOpen=true Cabin.Infotainment.HMI.DayNightMode=NIGHT \
             Powertrain.FuelSystem.SupportedFuelTypes=GASOLINE,DIESEL Safety.RoadIcingState=null \
             --to https://10.0.0.71:6443/ --pin sha256//abc --token t",
        ));
        assert_eq!(
            typed,
            Ok(Some(Order {
                command: Command::Publish(json!({
                    p::Speed: 50, p::LowVoltageBattery::CurrentVoltage: 14.1,
                    p::Body::Hood::IsOpen: true,
                    p::Cabin::Infotainment::HMI::DayNightMode: "NIGHT",
                    p::Powertrain::FuelSystem::SupportedFuelTypes: ["GASOLINE", "DIESEL"],
                    p::Safety::RoadIcingState: null
                })),
                to: "10.0.0.71:6443".into(),
                token: Some("t".into()),
                trust: Some(Trust::Pin("sha256//abc".into())),
                days: 365,
            }))
        );
        assert_eq!(
            order(&words("get Speed Cabin.HVAC"))
                .unwrap()
                .unwrap()
                .command,
            Command::Get(vec![p::Speed.into(), "Vehicle.Cabin.HVAC".into()])
        );
        assert_eq!(
            order(&words("token read actuate:Vehicle.Cabin --days 7"))
                .unwrap()
                .unwrap(),
            Order {
                command: Command::Token("read actuate:Vehicle.Cabin".into()),
                to: "127.0.0.1:6443".into(),
                token: None,
                trust: None,
                days: 7,
            }
        );
    }

    #[test]
    fn help_demo_and_mistakes() {
        assert_eq!(order(&[]), Ok(None));
        assert_eq!(order(&words("help")), Ok(None));
        let Command::Publish(demo) = order(&words("demo")).unwrap().unwrap().command else {
            panic!("the demo publishes");
        };
        assert!(
            crate::vehicle::api::merge(&mut Map::new(), &demo)
                .refused
                .is_empty(),
            "the demo is all VSS"
        );
        for (line, says) in [
            ("publish", "at least one"),
            ("set Speed", "no <path>=<value>"),
            ("publish =R", "no <path>=<value>"),
            ("publish Speed=1 --to", "host:port"),
            ("get Speed --pin abc", "sha256//"),
            ("get", "needs a path"),
            ("token", "needs a scope"),
            ("fly", "no command"),
        ] {
            let error = order(&words(line)).unwrap_err();
            assert!(error.contains(says), "{line}: {error}");
        }
        assert_eq!(run(&words("help")), ExitCode::SUCCESS);
        assert_eq!(run(&words("fly")), ExitCode::FAILURE);
    }

    #[test]
    fn without_a_key_or_certificate_nothing_goes_out() {
        let dir = crate::files::config_file::tests::TempDir::new();
        assert_eq!(run_in(&words("publish Speed=1"), &dir.0), ExitCode::FAILURE);
        let order = order(&words("get Speed --to 127.0.0.1:1"))
            .unwrap()
            .unwrap();
        let error = call(&order, &dir.0, "GET", "/Vehicle/Speed", None, None).unwrap_err();
        assert!(error.contains("needs --pin or --ca"), "{error}");
    }

    pub(crate) fn words_in(line: &str, dir: &Path) -> Result<String, String> {
        let order = order(&words(line))?.ok_or("no order")?;
        match &order.command {
            Command::Get(paths) => call(
                &order,
                dir,
                "GET",
                &format!("/{}", paths[0].replace('.', "/")),
                None,
                None,
            ),
            _ => carry_out(&order, dir).map(|()| String::new()),
        }
    }
}
