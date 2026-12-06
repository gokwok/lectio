use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::Deserialize;
use url::Url;

use crate::websdr::Mode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Ambient,
    Night,
    Signal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Stream(&'static str),
    Archive(&'static str),
    WebSdr { khz: u32, mode: Mode },
    NumbersSchedule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Station {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub group: Group,
    pub source: Source,
}

pub const STATIONS: &[Station] = &[
    Station {
        id: "doomed",
        name: "SomaFM Doomed",
        description: "Dark ambient and industrial",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/doomed256.pls"),
    },
    Station {
        id: "sf1033",
        name: "SomaFM SF 10-33",
        description: "Ambient with San Francisco radio traffic",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/sf1033.pls"),
    },
    Station {
        id: "missioncontrol",
        name: "SomaFM Mission Control",
        description: "Ambient with NASA mission audio",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/missioncontrol.pls"),
    },
    Station {
        id: "sanctuary",
        name: "Sanctuary Radio · Dark Electro",
        description: "Dark electro and industrial",
        group: Group::Night,
        source: Source::Stream("https://patmos.cdnstream.com/proxy/sanctua1?mp=/stream"),
    },
    Station {
        id: "horror",
        name: "Horror Radio",
        description: "Horror film scores and dark soundscapes",
        group: Group::Night,
        source: Source::Stream("https://eu1.fastcast4u.com/proxy/stevende1?mp=/1"),
    },
    Station {
        id: "radcap",
        name: "RADCAP Industrial / Dark / Ritual Ambient",
        description: "Industrial, dark and ritual ambient",
        group: Group::Night,
        source: Source::Stream("http://79.120.39.202:8000/darkambient"),
    },
    Station {
        id: "buzzer",
        name: "The Buzzer",
        description: "UVB-76 · 4625 kHz upper sideband",
        group: Group::Signal,
        source: Source::WebSdr {
            khz: 4625,
            mode: Mode::Usb,
        },
    },
    Station {
        id: "numbers",
        name: "Number Stations Live",
        description: "Tunes automatically using the Priyom schedule",
        group: Group::Signal,
        source: Source::NumbersSchedule,
    },
    Station {
        id: "conet",
        name: "The Conet Project",
        description: "Shortwave numbers station recordings",
        group: Group::Signal,
        source: Source::Archive("ird059"),
    },
];

#[derive(Debug)]
pub struct Broadcast {
    pub station: String,
    pub khz: f64,
    pub mode: Mode,
    pub starts: SystemTime,
}

pub fn pick_broadcast(contents: &str, now: SystemTime) -> Result<Option<Broadcast>> {
    #[derive(Deserialize)]
    struct Start {
        #[serde(rename = "dateTime")]
        date_time: Option<String>,
    }

    #[derive(Deserialize)]
    struct Event {
        summary: Option<String>,
        start: Option<Start>,
    }

    #[derive(Deserialize)]
    struct Calendar {
        items: Vec<Event>,
    }

    let now = DateTime::<Utc>::from(now);
    let calendar = serde_json::from_str::<Calendar>(contents)?;
    let broadcast = calendar
        .items
        .into_iter()
        .filter_map(|event| {
            let starts = DateTime::parse_from_rfc3339(&event.start?.date_time?).ok()?;
            let offset = starts.signed_duration_since(now);
            if !(-TimeDelta::minutes(10)..=TimeDelta::hours(24)).contains(&offset) {
                return None;
            }
            let summary = event.summary?;
            let mut words = summary.split_whitespace();
            let station = words.next()?;
            let frequency = words.next()?;
            let mut mode = words.next()?;
            let khz = if let Some(frequency) = frequency.strip_suffix("kHz") {
                frequency.parse::<f64>().ok()?
            } else {
                if mode != "kHz" {
                    return None;
                }
                mode = words.next()?;
                frequency.parse::<f64>().ok()?
            };
            if !(0.001..=29_000.0).contains(&khz) {
                return None;
            }
            let mode = match mode {
                "USB" | "USB/AM" => Mode::Usb,
                "LSB" => Mode::Lsb,
                "AM" => Mode::Am,
                _ => return None,
            };
            Some((
                (offset > TimeDelta::zero(), offset.abs()),
                Broadcast {
                    station: station.to_owned(),
                    khz,
                    mode,
                    starts: starts.into(),
                },
            ))
        })
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, broadcast)| broadcast);
    Ok(broadcast)
}

pub fn next_broadcast(now: SystemTime) -> Result<Broadcast> {
    let utc = DateTime::<Utc>::from(now);
    let mut url = Url::parse("https://calendar2.priyom.org/events")?;
    url.query_pairs_mut()
        .append_pair(
            "timeMin",
            &(utc - TimeDelta::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true),
        )
        .append_pair(
            "timeMax",
            &(utc + TimeDelta::hours(24)).to_rfc3339_opts(SecondsFormat::Secs, true),
        );
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .new_agent();
    let contents = agent
        .get(url.as_str())
        .call()?
        .body_mut()
        .read_to_string()?;
    pick_broadcast(&contents, now)?.context("Priyom has no tunable broadcasts")
}

pub fn parse_pls(contents: &str) -> Vec<Url> {
    let mut entries: Vec<(u32, Url)> = contents
        .lines()
        .filter_map(|line| {
            let (key, value) = line.trim().trim_start_matches('\u{feff}').split_once('=')?;
            let index = key
                .trim()
                .to_ascii_lowercase()
                .strip_prefix("file")?
                .parse()
                .ok()?;
            let url = Url::parse(value.trim()).ok()?;
            matches!(url.scheme(), "https" | "http").then_some((index, url))
        })
        .collect();
    entries.sort_by_key(|(index, _)| *index);
    entries.into_iter().map(|(_, url)| url).collect()
}

pub fn parse_archive(identifier: &str, contents: &str) -> Result<Vec<Url>> {
    #[derive(Deserialize)]
    struct File {
        name: String,
    }

    #[derive(Deserialize)]
    struct Metadata {
        files: Vec<File>,
    }

    let metadata = serde_json::from_str::<Metadata>(contents)?;
    let mut urls = Vec::new();
    for file in metadata.files {
        let Some((_, extension)) = file.name.rsplit_once('.') else {
            continue;
        };
        if !extension.eq_ignore_ascii_case("mp3") {
            continue;
        }
        let mut url = Url::parse("https://archive.org/download/")?;
        url.path_segments_mut()
            .expect("Archive download URL has a path")
            .pop_if_empty()
            .push(identifier)
            .extend(file.name.split('/'));
        urls.push(url);
    }
    Ok(urls)
}

pub fn resolve(source: Source) -> Result<Vec<Url>> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .new_agent();
    let urls = match source {
        Source::Stream(address) => {
            let url = Url::parse(address)?;
            if !url.path().ends_with(".pls") {
                return Ok(vec![url]);
            }
            let contents = agent.get(address).call()?.body_mut().read_to_string()?;
            parse_pls(&contents)
        }
        Source::Archive(identifier) => {
            let contents = agent
                .get(format!("https://archive.org/metadata/{identifier}"))
                .call()?
                .body_mut()
                .read_to_string()?;
            parse_archive(identifier, &contents)?
        }
        Source::WebSdr { .. } | Source::NumbersSchedule => bail!("Expected an audio URL source"),
    };
    ensure!(!urls.is_empty(), "The station has no playable addresses");
    Ok(urls)
}
