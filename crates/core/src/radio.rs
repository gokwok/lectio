use std::time::Duration;

use anyhow::{Result, ensure};
use serde::Deserialize;
use url::Url;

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
        id: "conet",
        name: "The Conet Project",
        description: "Shortwave numbers station recordings",
        group: Group::Signal,
        source: Source::Archive("ird059"),
    },
];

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
    };
    ensure!(!urls.is_empty(), "The station has no playable addresses");
    Ok(urls)
}
