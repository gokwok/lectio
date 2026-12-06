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
    pub cover: Cover,
}

/// 双色杂志风格的封面：原生封面裁一块、模糊成光影，映射到每台自己的三色（墨、中间色、纸），
/// 顶上一行来源和编号，底下风格标签和衬线大标题。文字由 App 用系统字体画。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cover {
    /// 原生封面的地址。没有就用按 id 生成的柔光。
    pub art: Option<&'static str>,
    /// 裁哪一块，都按千分比：左、上（占原图宽、高）和边长（占短边）。
    pub crop: (u16, u16, u16),
    /// 模糊半径，占封面边长的千分比。原图上有字时要糊到看不出字。
    pub blur: u16,
    pub ink: u32,
    pub mid: u32,
    pub paper: u32,
    pub eyebrow: &'static str,
    pub number: u8,
    pub tag: &'static str,
    pub title: &'static str,
}

pub const STATIONS: &[Station] = &[
    Station {
        id: "doomed",
        name: "SomaFM Doomed",
        description: "Dark ambient and industrial",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/doomed256.pls"),
        cover: Cover {
            art: Some("https://api.somafm.com/logos/512/doomed512.png"),
            crop: (120, 0, 780),
            blur: 22,
            ink: 0x0B0A1A,
            mid: 0x4B3A8C,
            paper: 0xB9A7FF,
            eyebrow: "SOMAFM",
            number: 1,
            tag: "DARK AMBIENT · INDUSTRIAL",
            title: "Doomed",
        },
    },
    Station {
        id: "sf1033",
        name: "SomaFM SF 10-33",
        description: "Ambient with San Francisco radio traffic",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/sf1033.pls"),
        cover: Cover {
            art: Some("https://api.somafm.com/logos/512/sf1033512.png"),
            crop: (0, 100, 800),
            blur: 40,
            ink: 0x03120D,
            mid: 0x1D6A4C,
            paper: 0xA6F5CB,
            eyebrow: "SOMAFM",
            number: 2,
            tag: "SCANNER · AMBIENT",
            title: "SF 10-33",
        },
    },
    Station {
        id: "missioncontrol",
        name: "SomaFM Mission Control",
        description: "Ambient with NASA mission audio",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/missioncontrol.pls"),
        cover: Cover {
            art: Some("https://api.somafm.com/logos/512/missioncontrol512.jpg"),
            crop: (0, 300, 700),
            blur: 8,
            ink: 0x060A19,
            mid: 0x2A3C78,
            paper: 0xFFCF8A,
            eyebrow: "SOMAFM",
            number: 3,
            tag: "NASA ARCHIVE · AMBIENT",
            title: "Mission Control",
        },
    },
    Station {
        id: "sanctuary",
        name: "Sanctuary Radio · Dark Electro",
        description: "Dark electro and industrial",
        group: Group::Night,
        source: Source::Stream("https://patmos.cdnstream.com/proxy/sanctua1?mp=/stream"),
        cover: Cover {
            art: None,
            crop: (0, 0, 1000),
            blur: 0,
            ink: 0x12040F,
            mid: 0x6E1552,
            paper: 0xFF86CF,
            eyebrow: "SANCTUARY RADIO",
            number: 4,
            tag: "DARK ELECTRO · GOTHIC",
            title: "Dark Electro",
        },
    },
    Station {
        id: "horror",
        name: "Horror Radio",
        description: "Horror film scores and dark soundscapes",
        group: Group::Night,
        source: Source::Stream("https://eu1.fastcast4u.com/proxy/stevende1?mp=/1"),
        cover: Cover {
            art: Some(
                "https://darkentertainments.com/wp-content/uploads/DE-Horror-Radio-Featured-Image.jpg",
            ),
            crop: (360, 0, 560),
            blur: 20,
            ink: 0x120406,
            mid: 0x6B0F17,
            paper: 0xFF9A7A,
            eyebrow: "DARK ENTERTAINMENTS",
            number: 5,
            tag: "RADIO DRAMA · GHOST STORIES",
            title: "Horror Radio",
        },
    },
    Station {
        id: "radcap",
        name: "RADCAP Industrial / Dark / Ritual Ambient",
        description: "Industrial, dark and ritual ambient",
        group: Group::Night,
        source: Source::Stream("http://79.120.39.202:8000/darkambient"),
        cover: Cover {
            art: Some("http://radcap.ru/stylegraf/ritamb-c.jpg"),
            crop: (0, 0, 1000),
            blur: 10,
            ink: 0x0D0B07,
            mid: 0x5C502B,
            paper: 0xECDCA2,
            eyebrow: "RADCAP",
            number: 6,
            tag: "INDUSTRIAL · RITUAL",
            title: "Ritual Ambient",
        },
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
        cover: Cover {
            art: None,
            crop: (0, 0, 1000),
            blur: 0,
            ink: 0x140806,
            mid: 0x6B2A1C,
            paper: 0xFFB08A,
            eyebrow: "TWENTE WEBSDR",
            number: 7,
            tag: "UVB-76 · 4625 KHZ USB",
            title: "The Buzzer",
        },
    },
    Station {
        id: "numbers",
        name: "Number Stations Live",
        description: "Tunes automatically using the Priyom schedule",
        group: Group::Signal,
        source: Source::NumbersSchedule,
        cover: Cover {
            art: None,
            crop: (0, 0, 1000),
            blur: 0,
            ink: 0x05110F,
            mid: 0x1E5A52,
            paper: 0x9FF0DF,
            eyebrow: "PRIYOM · LIVE",
            number: 8,
            tag: "SHORTWAVE · ON SCHEDULE",
            title: "Number Stations",
        },
    },
    Station {
        id: "conet",
        name: "The Conet Project",
        description: "Shortwave numbers station recordings",
        group: Group::Signal,
        source: Source::Archive("ird059"),
        cover: Cover {
            art: Some("https://irdial.com/dorchester_antenna_closeup.jpeg"),
            crop: (50, 20, 900),
            blur: 2,
            ink: 0x0A0D10,
            mid: 0x3E4D5B,
            paper: 0xE8EFF3,
            eyebrow: "IRDIAL-DISCS",
            number: 9,
            tag: "NUMBERS STATIONS · 1997",
            title: "Conet Project",
        },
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

/// 拿原生封面的原始字节，取不到就是 `None`，封面会改用柔光底。
pub fn fetch_art(cover: &Cover) -> Option<Vec<u8>> {
    let address = cover.art?;
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .new_agent();
    let mut response = agent.get(address).call().ok()?;
    response
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_vec()
        .ok()
}

/// 封面的底图：`size`×`size` 的 RGBA，还没有文字。`seed` 决定颗粒和柔光的位置，同一个台每次一样。
pub fn cover_backdrop(art: Option<&[u8]>, cover: &Cover, seed: &str, size: u32) -> Vec<u8> {
    use image::imageops::{self, FilterType};
    let side = size as f32;
    let decoded = art.and_then(|bytes| image::load_from_memory(bytes).ok());
    let gray = match decoded {
        Some(art) => {
            let (width, height) = (art.width() as f32, art.height() as f32);
            let (x, y, fraction) = cover.crop;
            let (x, y, fraction) = (
                f32::from(x) / 1000.0,
                f32::from(y) / 1000.0,
                f32::from(fraction) / 1000.0,
            );
            let edge = (fraction * width.min(height))
                .min(width - x * width)
                .min(height - y * height)
                .max(1.0);
            let cropped = art.crop_imm(
                (x * width) as u32,
                (y * height) as u32,
                edge as u32,
                edge as u32,
            );
            let mut gray = imageops::resize(&cropped.to_luma8(), size, size, FilterType::Triangle);
            if cover.blur > 0 {
                gray = imageops::fast_blur(&gray, f32::from(cover.blur) / 1000.0 * side);
            }
            gray
        }
        None => glow(seed, size),
    };

    // 拉满对比度：去掉最暗和最亮各 1% 的像素再拉伸。
    let mut histogram = [0_usize; 256];
    for value in gray.iter() {
        histogram[usize::from(*value)] += 1;
    }
    let cut = gray.len() / 100;
    let mut seen = 0;
    let low = (0..256).find(|&value| {
        seen += histogram[value];
        seen > cut
    });
    seen = 0;
    let high = (0..256).rev().find(|&value| {
        seen += histogram[value];
        seen > cut
    });
    let (low, high) = (low.unwrap_or(0) as f32, high.unwrap_or(255) as f32);
    let span = (high - low).max(1.0);

    let channels = |color: u32| {
        [
            ((color >> 16) & 0xFF) as f32,
            ((color >> 8) & 0xFF) as f32,
            (color & 0xFF) as f32,
        ]
    };
    let (ink, mid, paper) = (
        channels(cover.ink),
        channels(cover.mid),
        channels(cover.paper),
    );
    let mut random = seed_from(seed);
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for (index, value) in gray.iter().enumerate() {
        let y = (index as u32 / size) as f32 / side;
        let mut level = ((f32::from(*value) - low) / span * 255.0).clamp(0.0, 255.0);
        // 底部压暗托住白色大标题，顶部压暗托住来源和编号那一行。
        level -= ((y * 255.0 - 110.0).max(0.0) * 1.6).min(255.0);
        level -= (1.0 - y / 0.18).max(0.0) * 120.0;
        // 胶片颗粒：每个像素一点随机的明暗。
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        level += ((random >> 56) as f32 - 128.0) * 0.1;
        let t = level.clamp(0.0, 255.0) / 255.0;
        let (from, to, t) = if t < 0.5 {
            (ink, mid, t * 2.0)
        } else {
            (mid, paper, t * 2.0 - 1.0)
        };
        for channel in 0..3 {
            pixels.push((from[channel] + (to[channel] - from[channel]) * t).round() as u8);
        }
        pixels.push(255);
    }
    pixels
}

/// 没有原生封面的台：几团柔光，位置按 `seed` 固定。
fn glow(seed: &str, size: u32) -> image::GrayImage {
    let side = size as f32;
    let mut random = seed_from(seed);
    let mut next = move || {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 40) as f32 / (1u64 << 24) as f32
    };
    let blobs: Vec<(f32, f32, f32, f32)> = (0..5)
        .map(|_| {
            (
                next() * side,
                next() * side * 0.7,
                (0.15 + next() * 0.25) * side,
                0.45 + next() * 0.55,
            )
        })
        .collect();
    image::GrayImage::from_fn(size, size, |x, y| {
        let light: f32 = blobs
            .iter()
            .map(|&(cx, cy, radius, strength)| {
                let distance = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                strength * (-(distance / radius).powi(2)).exp()
            })
            .sum();
        image::Luma([(light.min(1.0) * 255.0) as u8])
    })
}

fn seed_from(text: &str) -> u64 {
    text.bytes().fold(0xCBF2_9CE4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
    })
}
