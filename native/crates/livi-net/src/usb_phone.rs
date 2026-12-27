// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub const LINE_MAX: usize = 1024;

pub const ANDROID: &str = "android";
pub const IPHONE: &str = "iphone";
pub const STARTED: &str = "started";

const LIST: &str = "list";
const START: &str = "start";
const PHONES: &str = "phones";
const REFUSED: &str = "refused";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phone {
    pub kind: String,
    pub serial: String,
}

impl Phone {
    pub fn new(kind: &str, serial: &str) -> Self {
        Self {
            kind: kind.into(),
            serial: serial.into(),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (kind, serial) = text.split_once(' ')?;
        Some(Self::new(kind, serial))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    List,
    Start(Phone),
}

impl Command {
    pub fn to_line(&self) -> String {
        match self {
            Self::List => format!("{LIST}\n"),
            Self::Start(p) => format!("{START} {} {}\n", p.kind, p.serial),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line == LIST {
            return Some(Self::List);
        }
        Phone::parse(line.strip_prefix(START)?.strip_prefix(' ')?).map(Self::Start)
    }
}

pub fn phones_line(phones: &[Phone]) -> String {
    let mut line = PHONES.to_owned();
    for p in phones {
        line += &format!("\t{} {}", p.kind, p.serial);
    }
    line + "\n"
}

pub fn phones(line: &str) -> Option<Vec<Phone>> {
    let mut parts = line.trim_end_matches(['\r', '\n']).split('\t');
    (parts.next() == Some(PHONES)).then_some(())?;
    parts.map(Phone::parse).collect()
}

pub fn started_line() -> String {
    format!("{STARTED}\n")
}

pub fn refused_line(why: &str) -> String {
    format!("{REFUSED} {}\n", why.replace('\n', " "))
}

pub fn refused(line: &str) -> Option<&str> {
    line.strip_prefix(REFUSED)?.strip_prefix(' ')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_reads_back_what_was_said() {
        for command in [
            Command::List,
            Command::Start(Phone::new(ANDROID, "39181F")),
            Command::Start(Phone::new(ANDROID, "")),
        ] {
            assert_eq!(Command::parse(&command.to_line()), Some(command));
        }
        assert_eq!(Command::parse("start android"), None);
        assert_eq!(Command::parse("GET / HTTP/1.1"), None);
    }

    #[test]
    fn the_list_reads_back_every_phone() {
        let two = [Phone::new(ANDROID, "39181F"), Phone::new(IPHONE, "0000 1")];
        assert_eq!(phones(&phones_line(&two)).as_deref(), Some(&two[..]));
        assert_eq!(phones(&phones_line(&[])), Some(vec![]));
        assert_eq!(phones("started"), None);
    }

    #[test]
    fn a_refusal_stays_on_one_line() {
        assert_eq!(refused_line("a\nb"), "refused a b\n");
        assert_eq!(refused("refused a b"), Some("a b"));
    }
}
