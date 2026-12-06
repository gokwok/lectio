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
    Focus,
    Classical,
    Jazz,
    Beats,
    Roots,
    Scores,
    Vintage,
    Independent,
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
    pub art: CoverArt,
    pub ink: u32,
    pub mid: u32,
    pub paper: u32,
    pub eyebrow: &'static str,
    pub number: u8,
    pub tag: &'static str,
    pub title: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverArt {
    Remote {
        address: &'static str,
        /// 裁切位置、边长及模糊半径均按千分比。
        crop: (u16, u16, u16),
        blur: u16,
    },
    Glow,
    Bundled,
    /// 自带的插图不带字，字由 App 排在上面，CD 机的书脊只露图。
    Painted,
}

pub const STATIONS: &[Station] = &[
    Station {
        id: "doomed",
        name: "SomaFM Doomed",
        description: "Dark ambient and industrial",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/doomed256.pls"),
        cover: Cover {
            art: CoverArt::Remote {
                address: "https://api.somafm.com/logos/512/doomed512.png",
                crop: (120, 0, 780),
                blur: 22,
            },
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
            art: CoverArt::Remote {
                address: "https://api.somafm.com/logos/512/sf1033512.png",
                crop: (0, 100, 800),
                blur: 40,
            },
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
            art: CoverArt::Remote {
                address: "https://api.somafm.com/logos/512/missioncontrol512.jpg",
                crop: (0, 300, 700),
                blur: 8,
            },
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
        id: "bluemars",
        name: "Echoes of Bluemars",
        description: "Ambient space music",
        group: Group::Ambient,
        source: Source::Stream("http://streams.echoesofbluemars.org:8000/bluemars"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0B1026,
            mid: 0xB2533A,
            paper: 0xFFD3A8,
            eyebrow: "BLUEMARS",
            number: 40,
            tag: "SPACE AMBIENT",
            title: "Bluemars",
        },
    },
    Station {
        id: "cryosleep",
        name: "Cryosleep",
        description: "Beatless ambient for deep sleep",
        group: Group::Ambient,
        source: Source::Stream("http://streams.echoesofbluemars.org:8000/cryosleep"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x07141C,
            mid: 0x2F6F86,
            paper: 0xCDF3FF,
            eyebrow: "BLUEMARS",
            number: 41,
            tag: "BEATLESS · DEEP SLEEP",
            title: "Cryosleep",
        },
    },
    Station {
        id: "voicesfromwithin",
        name: "Voices from Within",
        description: "Ambient built from human voices",
        group: Group::Ambient,
        source: Source::Stream("http://streams.echoesofbluemars.org:8000/voicesfromwithin"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A0E1F,
            mid: 0x8A4C7E,
            paper: 0xFFD6EC,
            eyebrow: "BLUEMARS",
            number: 42,
            tag: "VOCAL AMBIENT",
            title: "Voices from Within",
        },
    },
    Station {
        id: "synphaera",
        name: "SomaFM Synphaera",
        description: "Modern electronic ambient and space music",
        group: Group::Ambient,
        source: Source::Stream("https://ice2.somafm.com/synphaera-128-mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x120A24,
            mid: 0x6A3FA8,
            paper: 0xFFB98A,
            eyebrow: "SOMAFM",
            number: 43,
            tag: "SYNTH · SPACE",
            title: "Synphaera",
        },
    },
    Station {
        id: "labyrinth",
        name: "Labyrinth",
        description: "Experimental and dark ambient",
        group: Group::Ambient,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape31"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0E0F0D,
            mid: 0x55604A,
            paper: 0xDCE6C3,
            eyebrow: "NTS",
            number: 44,
            tag: "ENTER THE VOID",
            title: "Labyrinth",
        },
    },
    Station {
        id: "sanctuary",
        name: "Sanctuary Radio · Dark Electro",
        description: "Dark electro and industrial",
        group: Group::Night,
        source: Source::Stream("https://patmos.cdnstream.com/proxy/sanctua1?mp=/stream"),
        cover: Cover {
            art: CoverArt::Glow,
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
            art: CoverArt::Remote {
                address: "https://darkentertainments.com/wp-content/uploads/DE-Horror-Radio-Featured-Image.jpg",
                crop: (360, 0, 560),
                blur: 20,
            },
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
            art: CoverArt::Remote {
                address: "http://radcap.ru/stylegraf/ritamb-c.jpg",
                crop: (0, 0, 1000),
                blur: 10,
            },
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
            art: CoverArt::Glow,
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
            art: CoverArt::Glow,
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
            art: CoverArt::Remote {
                address: "https://irdial.com/dorchester_antenna_closeup.jpeg",
                crop: (50, 20, 900),
                blur: 2,
            },
            ink: 0x0A0D10,
            mid: 0x3E4D5B,
            paper: 0xE8EFF3,
            eyebrow: "IRDIAL-DISCS",
            number: 9,
            tag: "NUMBERS STATIONS · 1997",
            title: "Conet Project",
        },
    },
    Station {
        id: "field-recordings",
        name: "Field Recordings",
        description: "Natural field recordings",
        group: Group::Focus,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape23"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x0A211E,
            mid: 0x38725A,
            paper: 0xDCEBC1,
            eyebrow: "NTS",
            number: 10,
            tag: "FIELD RECORDINGS",
            title: "Field Recordings",
        },
    },
    Station {
        id: "slow-focus",
        name: "Slow Focus",
        description: "Ambient drones and ragas",
        group: Group::Focus,
        source: Source::Stream(
            "https://streams.radiomast.io/66d3acd5-7e07-4354-9c40-41266abfb7a2/hls.m3u8",
        ),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x20162E,
            mid: 0x805D93,
            paper: 0xEED7EE,
            eyebrow: "NTS",
            number: 11,
            tag: "DRONE · RAGA",
            title: "Slow Focus",
        },
    },
    Station {
        id: "dronezone",
        name: "Drone Zone",
        description: "Slowly evolving ambient textures",
        group: Group::Focus,
        source: Source::Stream("https://api.somafm.com/dronezone256.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x101E32,
            mid: 0x426E92,
            paper: 0xC6E8F7,
            eyebrow: "SOMAFM",
            number: 12,
            tag: "BEATLESS AMBIENT",
            title: "Drone Zone",
        },
    },
    Station {
        id: "peacefulpiano",
        name: "Peaceful Piano",
        description: "Quiet piano music",
        group: Group::Focus,
        source: Source::Stream("https://peacefulpiano.stream.publicradio.org/peacefulpiano.aac"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x202421,
            mid: 0x7A8777,
            paper: 0xF3ECD8,
            eyebrow: "YOURCLASSICAL",
            number: 13,
            tag: "SOLO PIANO",
            title: "Peaceful Piano",
        },
    },
    Station {
        id: "relax",
        name: "Relax",
        description: "Gentle classical selections",
        group: Group::Focus,
        source: Source::Stream("https://relax.stream.publicradio.org/relax.aac"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x14281E,
            mid: 0x698964,
            paper: 0xE8ECC3,
            eyebrow: "YOURCLASSICAL",
            number: 14,
            tag: "QUIET CLASSICS",
            title: "Relax",
        },
    },
    Station {
        id: "lullabies",
        name: "Lullabies",
        description: "Lullabies for bedtime",
        group: Group::Focus,
        source: Source::Stream("https://lullabies.stream.publicradio.org/lullabies.aac"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x201832,
            mid: 0x72658B,
            paper: 0xFCE4B5,
            eyebrow: "YOURCLASSICAL",
            number: 15,
            tag: "LULLABIES",
            title: "Lullabies",
        },
    },
    Station {
        id: "sleepingpill",
        name: "Ambient Sleeping Pill",
        description: "Beatless ambient with no talk",
        group: Group::Focus,
        source: Source::Stream("https://radio.stereoscenic.com/asp-h"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x101433,
            mid: 0x5B5FA6,
            paper: 0xF2E6FF,
            eyebrow: "STEREOSCENIC",
            number: 45,
            tag: "BEATLESS · NO TALK",
            title: "Sleeping Pill",
        },
    },
    Station {
        id: "oudemuziek",
        name: "Early Music",
        description: "Medieval and Renaissance music",
        group: Group::Classical,
        source: Source::Stream("https://streams.greenhost.nl:8006/oudemuziek"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x291B0F,
            mid: 0x8A643D,
            paper: 0xF5E4B9,
            eyebrow: "CONCERTZENDER",
            number: 16,
            tag: "EARLY MUSIC",
            title: "Early Music",
        },
    },
    Station {
        id: "chambermusic",
        name: "Chamber Music",
        description: "Small classical ensembles",
        group: Group::Classical,
        source: Source::Stream("https://chambermusic.stream.publicradio.org/chambermusic.aac"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x241525,
            mid: 0x855D72,
            paper: 0xF7DEC8,
            eyebrow: "YOURCLASSICAL",
            number: 17,
            tag: "CHAMBER ENSEMBLE",
            title: "Chamber Music",
        },
    },
    Station {
        id: "barok",
        name: "Baroque",
        description: "Music of the Baroque era",
        group: Group::Classical,
        source: Source::Stream("https://streams.greenhost.nl:8006/barok"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x1C2419,
            mid: 0x677C52,
            paper: 0xF6E5AC,
            eyebrow: "CONCERTZENDER",
            number: 18,
            tag: "BAROQUE",
            title: "Baroque",
        },
    },
    Station {
        id: "rsc",
        name: "Radio Swiss Classic",
        description: "Classical music from Switzerland",
        group: Group::Classical,
        source: Source::Stream("https://stream.srg-ssr.ch/srgssr/rsc_de/mp3/128"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x251515,
            mid: 0xA94340,
            paper: 0xF6E1CB,
            eyebrow: "RADIO SWISS CLASSIC",
            number: 19,
            tag: "SWISS CLASSICAL",
            title: "Radio Swiss Classic",
        },
    },
    Station {
        id: "gregoriaans",
        name: "Gregorian Chant",
        description: "Gregorian plainchant",
        group: Group::Classical,
        source: Source::Stream("https://streams.greenhost.nl:8006/gregoriaans"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x201E22,
            mid: 0x656379,
            paper: 0xEFE4CF,
            eyebrow: "CONCERTZENDER",
            number: 20,
            tag: "PLAINCHANT",
            title: "Gregorian Chant",
        },
    },
    Station {
        id: "fm977",
        name: "古典音樂台",
        description: "Classical music and Mandarin presentation",
        group: Group::Classical,
        source: Source::Stream("https://onair.family977.com.tw:8977/live.mp3"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x102328,
            mid: 0x307C79,
            paper: 0xFEE5BB,
            eyebrow: "CLASSICAL FM 97.7",
            number: 21,
            tag: "TAICHUNG · FM 97.7",
            title: "古典音樂台",
        },
    },
    Station {
        id: "sheet-music",
        name: "Sheet Music",
        description: "Classical and contemporary composition",
        group: Group::Classical,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape35"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x191C32,
            mid: 0x5F6F9E,
            paper: 0xE8E2F7,
            eyebrow: "NTS",
            number: 22,
            tag: "CONTEMPORARY CLASSICAL",
            title: "Sheet Music",
        },
    },
    Station {
        id: "venice-classic",
        name: "Venice Classic Radio",
        description: "Lesser-known classical works from Venice",
        group: Group::Classical,
        source: Source::Stream("https://uk2.streamingpulse.com/ssl/vcr1"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1B1418,
            mid: 0x9C5B48,
            paper: 0xF6DDB8,
            eyebrow: "VENEZIA",
            number: 46,
            tag: "BAROQUE TO ROMANTIC",
            title: "Venice Classic",
        },
    },
    Station {
        id: "choral",
        name: "Choral",
        description: "Choirs and sacred voices",
        group: Group::Classical,
        source: Source::Stream("https://choral.stream.publicradio.org/choral.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x14161D,
            mid: 0x6E7896,
            paper: 0xF5EBD6,
            eyebrow: "YOURCLASSICAL",
            number: 47,
            tag: "CHOIRS · SACRED",
            title: "Choral",
        },
    },
    Station {
        id: "rsj",
        name: "Radio Swiss Jazz",
        description: "Jazz standards and melodic improvisation",
        group: Group::Jazz,
        source: Source::Stream("https://stream.srg-ssr.ch/srgssr/rsj/mp3/128"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x212027,
            mid: 0x86623E,
            paper: 0xFFE3A4,
            eyebrow: "RADIO SWISS JAZZ",
            number: 23,
            tag: "SWISS JAZZ",
            title: "Radio Swiss Jazz",
        },
    },
    Station {
        id: "fipjazz",
        name: "FIP Jazz",
        description: "Classic and contemporary jazz",
        group: Group::Jazz,
        source: Source::Stream("https://icecast.radiofrance.fr/fipjazz-midfi.mp3"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x27152C,
            mid: 0xAC4575,
            paper: 0xFFE0EB,
            eyebrow: "FIP",
            number: 24,
            tag: "JAZZ · PARIS",
            title: "FIP Jazz",
        },
    },
    Station {
        id: "hardbop",
        name: "Hard Bop",
        description: "Swinging drums and horn-led jazz",
        group: Group::Jazz,
        source: Source::Stream("https://streams.greenhost.nl:8006/hardbop"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x241516,
            mid: 0xAC503B,
            paper: 0xFFDC99,
            eyebrow: "CONCERTZENDER",
            number: 25,
            tag: "HARD BOP",
            title: "Hard Bop",
        },
    },
    Station {
        id: "bossa",
        name: "Bossa Beyond",
        description: "Bossa nova and Brazilian rhythms",
        group: Group::Jazz,
        source: Source::Stream("https://api.somafm.com/bossa256.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x0D2923,
            mid: 0x489077,
            paper: 0xFAE7A0,
            eyebrow: "SOMAFM",
            number: 26,
            tag: "BOSSA · SAMBA",
            title: "Bossa Beyond",
        },
    },
    Station {
        id: "expansions",
        name: "Expansions",
        description: "Jazz and its mind-expanding variations",
        group: Group::Jazz,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1C1209,
            mid: 0xA8692A,
            paper: 0xFFDF9E,
            eyebrow: "NTS",
            number: 48,
            tag: "SPIRITUAL · FREE",
            title: "Expansions",
        },
    },
    Station {
        id: "groovesalad",
        name: "Groove Salad",
        description: "Downtempo beats and ambient grooves",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/groovesalad256.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x19250F,
            mid: 0x658438,
            paper: 0xE8F4B0,
            eyebrow: "SOMAFM",
            number: 27,
            tag: "DOWNTEMPO",
            title: "Groove Salad",
        },
    },
    Station {
        id: "fluid",
        name: "Fluid",
        description: "Instrumental hip-hop and future soul",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/fluid.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x0D2531,
            mid: 0x337E98,
            paper: 0xC9EFF0,
            eyebrow: "SOMAFM",
            number: 28,
            tag: "FUTURE SOUL",
            title: "Fluid",
        },
    },
    Station {
        id: "100-percent-hip-hop",
        name: "Low Key",
        description: "Lo-fi beats and mellow R&B",
        group: Group::Beats,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape2"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x25191D,
            mid: 0x985E66,
            paper: 0xFFDFC9,
            eyebrow: "NTS",
            number: 29,
            tag: "LO-FI · R&B",
            title: "Low Key",
        },
    },
    Station {
        id: "deepspaceone",
        name: "Deep Space One",
        description: "Deep ambient and experimental space music",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/deepspaceone.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x101629,
            mid: 0x48578B,
            paper: 0xD4DEF8,
            eyebrow: "SOMAFM",
            number: 30,
            tag: "DEEP SPACE",
            title: "Deep Space One",
        },
    },
    Station {
        id: "spacestation",
        name: "Space Station Soma",
        description: "Space music and midtempo electronics",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/spacestation320.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x101C2A,
            mid: 0x457884,
            paper: 0xFFDEAC,
            eyebrow: "SOMAFM",
            number: 31,
            tag: "ORBITAL ELECTRONICA",
            title: "Space Station Soma",
        },
    },
    Station {
        id: "darkzone",
        name: "The Dark Zone",
        description: "Dark ambient soundscapes",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/darkzone256.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x1A1025,
            mid: 0x644364,
            paper: 0xE5CBEE,
            eyebrow: "SOMAFM",
            number: 32,
            tag: "DARK AMBIENT",
            title: "The Dark Zone",
        },
    },
    Station {
        id: "lush",
        name: "SomaFM Lush",
        description: "Sensuous vocals over mellow electronics",
        group: Group::Beats,
        source: Source::Stream("https://ice2.somafm.com/lush-128-mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x231022,
            mid: 0xB4517A,
            paper: 0xFFD2DE,
            eyebrow: "SOMAFM",
            number: 49,
            tag: "DREAMY VOCALS",
            title: "Lush",
        },
    },
    Station {
        id: "n5md",
        name: "SomaFM n5MD",
        description: "Emotional ambient and post-rock electronics",
        group: Group::Beats,
        source: Source::Stream("https://ice2.somafm.com/n5md-128-mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0A1517,
            mid: 0x2D7A73,
            paper: 0xC8FFEA,
            eyebrow: "SOMAFM",
            number: 50,
            tag: "AMBIENT · POST-ROCK",
            title: "n5MD",
        },
    },
    Station {
        id: "thistle",
        name: "ThistleRadio",
        description: "Celtic folk traditions",
        group: Group::Roots,
        source: Source::Stream("https://api.somafm.com/thistle.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x142623,
            mid: 0x667E60,
            paper: 0xEAD5E9,
            eyebrow: "SOMAFM",
            number: 33,
            tag: "CELTIC ROOTS",
            title: "ThistleRadio",
        },
    },
    Station {
        id: "suburbsofgoa",
        name: "Suburbs of Goa",
        description: "South Asian rhythms and electronics",
        group: Group::Roots,
        source: Source::Stream("https://api.somafm.com/suburbsofgoa.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x2B171E,
            mid: 0xAA5C40,
            paper: 0xFFE29A,
            eyebrow: "SOMAFM",
            number: 34,
            tag: "DESI BEATS",
            title: "Suburbs of Goa",
        },
    },
    Station {
        id: "island-time",
        name: "Island Time",
        description: "Reggae, dub and island rhythms",
        group: Group::Roots,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape21"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x142823,
            mid: 0x537D60,
            paper: 0xF4E4A8,
            eyebrow: "NTS",
            number: 35,
            tag: "REGGAE · DUB",
            title: "Island Time",
        },
    },
    Station {
        id: "folkit",
        name: "Folk it!",
        description: "Traditional folk and acoustic songs",
        group: Group::Roots,
        source: Source::Stream("https://streams.greenhost.nl:8006/folkit"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x261C18,
            mid: 0x8E6E4A,
            paper: 0xF2DFBB,
            eyebrow: "CONCERTZENDER",
            number: 36,
            tag: "ACOUSTIC FOLK",
            title: "Folk it!",
        },
    },
    Station {
        id: "fipmonde",
        name: "FIP Monde",
        description: "Music from every corner of the world",
        group: Group::Roots,
        source: Source::Stream("https://icecast.radiofrance.fr/fipworld-midfi.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0F1A20,
            mid: 0xC0533D,
            paper: 0xFFE3B5,
            eyebrow: "FIP",
            number: 51,
            tag: "WORLD",
            title: "FIP Monde",
        },
    },
    Station {
        id: "rp-world",
        name: "Radio Paradise World",
        description: "Global sounds with no ads",
        group: Group::Roots,
        source: Source::Stream("https://stream.radioparadise.com/world-etc-128"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x2A1308,
            mid: 0xD06B1E,
            paper: 0xFFE7A0,
            eyebrow: "RADIO PARADISE",
            number: 52,
            tag: "WORLD · ECLECTIC",
            title: "World/Etc",
        },
    },
    Station {
        id: "otaku",
        name: "Otaku",
        description: "Video game and anime soundtracks",
        group: Group::Scores,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape36"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x191639,
            mid: 0x745AA2,
            paper: 0xBAF5ED,
            eyebrow: "NTS",
            number: 37,
            tag: "GAME · ANIME",
            title: "Otaku",
        },
    },
    Station {
        id: "film",
        name: "Sound of Movies",
        description: "Cinema scores and themes",
        group: Group::Scores,
        source: Source::Stream("https://streams.greenhost.nl:8006/film"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x23211F,
            mid: 0x927050,
            paper: 0xF7E0B9,
            eyebrow: "CONCERTZENDER",
            number: 38,
            tag: "FILM SCORES",
            title: "Sound of Movies",
        },
    },
    Station {
        id: "secretagent",
        name: "Secret Agent",
        description: "Spy grooves and cinematic lounge",
        group: Group::Scores,
        source: Source::Stream("https://api.somafm.com/secretagent.pls"),
        cover: Cover {
            art: CoverArt::Bundled,
            ink: 0x24191B,
            mid: 0x97503E,
            paper: 0xF9D79E,
            eyebrow: "SOMAFM",
            number: 39,
            tag: "SPY LOUNGE",
            title: "Secret Agent",
        },
    },
    Station {
        id: "poolside",
        name: "Poolside",
        description: "Balearic, boogie and sophisti-pop",
        group: Group::Vintage,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape4"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0A2A3A,
            mid: 0x2F9BB8,
            paper: 0xFFE2A8,
            eyebrow: "NTS",
            number: 53,
            tag: "BALEARIC · BOOGIE",
            title: "Poolside",
        },
    },
    Station {
        id: "memory-lane",
        name: "Memory Lane",
        description: "Psychedelic rock and folk from the past",
        group: Group::Vintage,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape6"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x26101A,
            mid: 0xD15A3C,
            paper: 0xFFDDA1,
            eyebrow: "NTS",
            number: 54,
            tag: "PSYCH · FOLK",
            title: "Memory Lane",
        },
    },
    Station {
        id: "yumico",
        name: "Yumi Co. Radio",
        description: "Japanese city pop and 1980s pop",
        group: Group::Vintage,
        source: Source::Stream("https://yumicoradio.net/stream"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x120F2E,
            mid: 0x5D4BA6,
            paper: 0xFFC4D6,
            eyebrow: "YUMI CO.",
            number: 55,
            tag: "CITY POP",
            title: "Yumi Co.",
        },
    },
    Station {
        id: "illstreet",
        name: "SomaFM Illinois Street Lounge",
        description: "Exotica and vintage lounge",
        group: Group::Vintage,
        source: Source::Stream("https://ice2.somafm.com/illstreet-128-mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0F201C,
            mid: 0x3F8068,
            paper: 0xFCE3B0,
            eyebrow: "SOMAFM",
            number: 56,
            tag: "EXOTICA · LOUNGE",
            title: "Illinois Street",
        },
    },
    Station {
        id: "7soul",
        name: "SomaFM Seven Inch Soul",
        description: "Vintage soul from original 45s",
        group: Group::Vintage,
        source: Source::Stream("https://ice2.somafm.com/7soul-128-mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1E0F0B,
            mid: 0xB0472F,
            paper: 0xFFD27A,
            eyebrow: "SOMAFM",
            number: 57,
            tag: "VINTAGE SOUL 45s",
            title: "Seven Inch Soul",
        },
    },
    Station {
        id: "feelings",
        name: "Feelings",
        description: "Sweet soul, gospel and boogie",
        group: Group::Vintage,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape27"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x2A0F14,
            mid: 0xC4415A,
            paper: 0xFFC48A,
            eyebrow: "NTS",
            number: 58,
            tag: "SOUL · GOSPEL",
            title: "Feelings",
        },
    },
    Station {
        id: "fipgroove",
        name: "FIP Groove",
        description: "Funk, soul and groove",
        group: Group::Vintage,
        source: Source::Stream("https://icecast.radiofrance.fr/fipgroove-midfi.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x160F26,
            mid: 0x7A3FB0,
            paper: 0xFFC86E,
            eyebrow: "FIP",
            number: 59,
            tag: "FUNK · SOUL",
            title: "FIP Groove",
        },
    },
    Station {
        id: "rp-mellow",
        name: "Radio Paradise Mellow",
        description: "Gentle eclectic selections with no ads",
        group: Group::Vintage,
        source: Source::Stream("https://stream.radioparadise.com/mellow-128"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1D1A24,
            mid: 0x8C6E8F,
            paper: 0xFFE0C2,
            eyebrow: "RADIO PARADISE",
            number: 60,
            tag: "MELLOW MIX",
            title: "Mellow",
        },
    },
    Station {
        id: "dublab",
        name: "dublab",
        description: "Listener-supported radio from Los Angeles",
        group: Group::Independent,
        source: Source::Stream("https://dublab.out.airtime.pro/dublab_a"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x101A14,
            mid: 0x4E8A55,
            paper: 0xE6F7B2,
            eyebrow: "LOS ANGELES",
            number: 61,
            tag: "FUTURE ROOTS",
            title: "dublab",
        },
    },
    Station {
        id: "cashmere",
        name: "Cashmere Radio",
        description: "Experimental radio from Berlin",
        group: Group::Independent,
        source: Source::Stream("https://cashmereradio.out.airtime.pro/cashmereradio_b"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1C1612,
            mid: 0x9A7B5E,
            paper: 0xF5E7D3,
            eyebrow: "BERLIN",
            number: 62,
            tag: "EXPERIMENTAL",
            title: "Cashmere",
        },
    },
    Station {
        id: "kiosk",
        name: "Kiosk Radio",
        description: "Broadcast from a kiosk in a Brussels park",
        group: Group::Independent,
        source: Source::Stream("https://kioskradiobxl.out.airtime.pro/kioskradiobxl_b"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0E1F16,
            mid: 0x3E8A5C,
            paper: 0xFFE4A3,
            eyebrow: "BRUXELLES",
            number: 63,
            tag: "PARK KIOSK",
            title: "Kiosk Radio",
        },
    },
    Station {
        id: "radio80k",
        name: "Radio 80000",
        description: "Community radio from Munich",
        group: Group::Independent,
        source: Source::Stream("https://radio80k.out.airtime.pro/radio80k_a"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x120F0C,
            mid: 0xB85E2E,
            paper: 0xF7E9D2,
            eyebrow: "MÜNCHEN",
            number: 64,
            tag: "COMMUNITY",
            title: "Radio 80000",
        },
    },
    Station {
        id: "noods",
        name: "Noods Radio",
        description: "Eclectic community radio from Bristol",
        group: Group::Independent,
        source: Source::Stream("https://noods-radio.radiocult.fm/stream"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x241508,
            mid: 0xD49A2A,
            paper: 0xFFF0C4,
            eyebrow: "BRISTOL",
            number: 65,
            tag: "ECLECTIC",
            title: "Noods",
        },
    },
    Station {
        id: "radiomeuh",
        name: "Radio Meuh",
        description: "Eclectic selections from a French Alpine village",
        group: Group::Independent,
        source: Source::Stream("https://radiomeuh.ice.infomaniak.ch/radiomeuh-128.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0D1828,
            mid: 0x4A6FA0,
            paper: 0xF4F7FF,
            eyebrow: "LA CLUSAZ",
            number: 66,
            tag: "ALPINE ECLECTIC",
            title: "Radio Meuh",
        },
    },
    Station {
        id: "wfmu",
        name: "WFMU",
        description: "Freeform radio from New Jersey",
        group: Group::Independent,
        source: Source::Stream("https://stream0.wfmu.org/freeform-128k"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x14121A,
            mid: 0xC0473A,
            paper: 0xF9E7C0,
            eyebrow: "JERSEY CITY",
            number: 67,
            tag: "FREEFORM",
            title: "WFMU",
        },
    },
    Station {
        id: "wfmu-drummer",
        name: "Give the Drummer Radio",
        description: "Beats, breaks and oddities from WFMU",
        group: Group::Independent,
        source: Source::Stream("https://stream0.wfmu.org/drummer"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A0E0A,
            mid: 0xA8512C,
            paper: 0xFFE0B0,
            eyebrow: "WFMU",
            number: 68,
            tag: "BEATS · BREAKS",
            title: "Give the Drummer",
        },
    },
    Station {
        id: "wfmu-sheena",
        name: "Sheena's Jungle Room",
        description: "Garage rock and exotic oddities from WFMU",
        group: Group::Independent,
        source: Source::Stream("https://stream0.wfmu.org/sheena"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0B1A10,
            mid: 0x3F7A3A,
            paper: 0xF2E27A,
            eyebrow: "WFMU",
            number: 69,
            tag: "GARAGE · EXOTICA",
            title: "Jungle Room",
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
    let CoverArt::Remote { address, .. } = cover.art else {
        return None;
    };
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
    let gray = match (decoded, cover.art) {
        (Some(art), CoverArt::Remote { crop, blur, .. }) => {
            let (width, height) = (art.width() as f32, art.height() as f32);
            let (x, y, fraction) = crop;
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
            if blur > 0 {
                gray = imageops::fast_blur(&gray, f32::from(blur) / 1000.0 * side);
            }
            gray
        }
        _ => glow(seed, size),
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
