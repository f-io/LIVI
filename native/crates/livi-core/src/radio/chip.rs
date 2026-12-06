// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::{Duration, Instant};

use livi_dab::{Event, Receiver};
use livi_raon::{Error, Msc, Raon};

const IDLE: Duration = Duration::from_millis(20);
const REPORT: Duration = Duration::from_secs(1);

pub(super) struct Chip {
    raon: Raon,
    pub(super) name: String,
    sub: Option<u8>,
    reported: Instant,
}

impl Chip {
    pub(super) fn find() -> Option<Self> {
        let list = livi_raon::devices().ok()?;
        let info = list.first()?;
        let name = info.product_string().unwrap_or("DAB").to_string();
        match Raon::open(info) {
            Ok(raon) => {
                println!("[radio] DAB receiver {name} ready");
                Some(Self {
                    raon,
                    name,
                    sub: None,
                    reported: Instant::now(),
                })
            }
            Err(e) => {
                eprintln!("[radio] cannot open {name}: {e}");
                None
            }
        }
    }

    pub(super) fn check(&mut self) -> Result<(), Error> {
        self.raon.locked().map(drop)
    }

    pub(super) fn tune(&mut self, channel: usize) -> Result<(), Error> {
        self.close()?;
        self.reported = Instant::now();
        self.raon.tune(channel)
    }

    pub(super) fn close(&mut self) -> Result<(), Error> {
        match self.sub.take() {
            Some(id) => self.raon.close_subchannel(id),
            None => Ok(()),
        }
    }

    pub(super) fn poll(&mut self, dab: &mut Receiver, playing: bool) -> Result<Vec<Event>, Error> {
        let locked = self.raon.locked()?;
        let fibs = self.raon.read_fic()?;
        let mut busy = !fibs.is_empty();
        dab.push_fibs(&fibs, locked);
        let mut events = Vec::new();
        if playing {
            let want = dab.audio_subchannel();
            if want != self.sub {
                self.close()?;
                if let Some(id) = want {
                    self.raon.open_subchannel(id)?;
                    self.sub = Some(id);
                }
            }
            if self.sub.is_some() {
                match self.raon.read_msc()? {
                    Msc::Data(data) => {
                        busy = true;
                        events.extend(dab.push_stream(&data));
                    }
                    Msc::Overrun => dab.stream_gap(),
                    Msc::Empty => {}
                }
            }
        }
        if self.reported.elapsed() >= REPORT {
            self.reported = Instant::now();
            events.extend(dab.report());
        }
        if !busy {
            std::thread::sleep(IDLE);
        }
        Ok(events)
    }
}
