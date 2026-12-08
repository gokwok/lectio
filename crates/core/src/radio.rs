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
            art: CoverArt::Painted,
            ink: 0x0B0A1A,
            mid: 0x4B3A8C,
            paper: 0xC4B5FF,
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
        source: Source::Stream("https://api.somafm.com/sf1033130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x04140F,
            mid: 0x1E7253,
            paper: 0xAEF7D0,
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
        source: Source::Stream("https://api.somafm.com/missioncontrol130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x060B1C,
            mid: 0x2C4388,
            paper: 0xFFD494,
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
            number: 4,
            tag: "SPACE AMBIENT",
            title: "Bluemars",
        },
    },
    Station {
        id: "am-ambient",
        name: "a.m. ambient",
        description: "Bright minimal ambient for quiet mornings",
        group: Group::Ambient,
        source: Source::Stream("https://radio.stereoscenic.com/ama-h"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0A1926,
            mid: 0x3D7A9E,
            paper: 0xFFE9C2,
            eyebrow: "STEREOSCENIC",
            number: 5,
            tag: "MORNING · MINIMAL",
            title: "a.m. ambient",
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
            number: 6,
            tag: "VOCAL AMBIENT",
            title: "Voices from Within",
        },
    },
    Station {
        id: "synphaera",
        name: "SomaFM Synphaera",
        description: "Modern electronic ambient and space music",
        group: Group::Ambient,
        source: Source::Stream("https://api.somafm.com/synphaera256.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x120A24,
            mid: 0x6A3FA8,
            paper: 0xFFB98A,
            eyebrow: "SOMAFM",
            number: 7,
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
            number: 8,
            tag: "ENTER THE VOID",
            title: "Labyrinth",
        },
    },
    Station {
        id: "fourth-world",
        name: "4th World",
        description: "Ambient, fourth world and cosmic minimalism",
        group: Group::Ambient,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape22"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A110B,
            mid: 0x9C5D34,
            paper: 0xF7DFB9,
            eyebrow: "NTS",
            number: 9,
            tag: "FOURTH WORLD · AMBIENT",
            title: "4th World",
        },
    },
    Station {
        id: "plaza",
        name: "Nightwave Plaza",
        description: "Late-night vaporwave and mallsoft",
        group: Group::Night,
        source: Source::Stream("https://radio.plaza.one/hls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x110822,
            mid: 0x7E389E,
            paper: 0xFF9ED8,
            eyebrow: "PLAZA ONE",
            number: 10,
            tag: "VAPORWAVE · LATE NIGHT",
            title: "Nightwave Plaza",
        },
    },
    Station {
        id: "chillsynth",
        name: "Nightride Chillsynth",
        description: "Nocturnal analog synthwave and dreamwave",
        group: Group::Night,
        source: Source::Stream("https://stream.nightride.fm/chillsynth.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0D0A24,
            mid: 0x4A3F9E,
            paper: 0x99F3FF,
            eyebrow: "NIGHTRIDE FM",
            number: 11,
            tag: "CHILLSYNTH · 320K",
            title: "Chillsynth",
        },
    },
    Station {
        id: "datawave",
        name: "Nightride Datawave",
        description: "IDM, glitch and nocturnal cybernetics",
        group: Group::Night,
        source: Source::Stream("https://stream.nightride.fm/datawave.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x06151A,
            mid: 0x1F6B7A,
            paper: 0xA8FFEB,
            eyebrow: "NIGHTRIDE FM",
            number: 12,
            tag: "IDM · CYBERNETICS",
            title: "Datawave",
        },
    },
    Station {
        id: "spacestation",
        name: "Space Station Soma",
        description: "Space music and midtempo electronics",
        group: Group::Night,
        source: Source::Stream("https://api.somafm.com/spacestation320.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0E1928,
            mid: 0x3D6E82,
            paper: 0xFFE0B2,
            eyebrow: "SOMAFM",
            number: 13,
            tag: "ORBITAL ELECTRONICA",
            title: "Space Station",
        },
    },
    Station {
        id: "deepspaceone",
        name: "Deep Space One",
        description: "Deep ambient and experimental space music",
        group: Group::Night,
        source: Source::Stream("https://api.somafm.com/deepspaceone130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0D1326,
            mid: 0x43538C,
            paper: 0xD6E0FF,
            eyebrow: "SOMAFM",
            number: 14,
            tag: "DEEP SPACE",
            title: "Deep Space One",
        },
    },
    Station {
        id: "darkzone",
        name: "The Dark Zone",
        description: "Nocturnal drones and shadow soundscapes",
        group: Group::Night,
        source: Source::Stream("https://api.somafm.com/darkzone256.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x160E22,
            mid: 0x5E3E66,
            paper: 0xE8D0F2,
            eyebrow: "SOMAFM",
            number: 15,
            tag: "NOCTURNAL DRONE",
            title: "The Dark Zone",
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
            art: CoverArt::Painted,
            ink: 0x160906,
            mid: 0x7A3020,
            paper: 0xFFB894,
            eyebrow: "TWENTE WEBSDR",
            number: 16,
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
            art: CoverArt::Painted,
            ink: 0x051311,
            mid: 0x1F665D,
            paper: 0xA3F5E5,
            eyebrow: "PRIYOM · LIVE",
            number: 17,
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
            art: CoverArt::Painted,
            ink: 0x0A0E12,
            mid: 0x435566,
            paper: 0xEAF1F6,
            eyebrow: "IRDIAL-DISCS",
            number: 18,
            tag: "NUMBERS STATIONS · 1997",
            title: "Conet Project",
        },
    },
    Station {
        id: "apollo11",
        name: "Apollo 11 Archive",
        description: "Original air-to-ground mission recordings",
        group: Group::Signal,
        source: Source::Archive("Apollo11Audio"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0B0F1A,
            mid: 0x3D527A,
            paper: 0xF5E1B5,
            eyebrow: "NASA ARCHIVE",
            number: 19,
            tag: "LUNAR MISSION · 1969",
            title: "Apollo 11",
        },
    },
    Station {
        id: "kyoto-forest",
        name: "Kyoto Forest Stream",
        description: "Live open microphone in a Kyoto mountain stream",
        group: Group::Signal,
        source: Source::Stream("https://locus.creacast.com:9443/kyoto_cyberforesthydro.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x071A17,
            mid: 0x2B7363,
            paper: 0xC9F5DC,
            eyebrow: "CYBERFOREST · LIVE",
            number: 20,
            tag: "KYOTO · HYDROPHONE",
            title: "Kyoto Stream",
        },
    },
    Station {
        id: "wicken-fen",
        name: "Wicken Fen Marsh",
        description: "Live open microphone in an English nature reserve",
        group: Group::Signal,
        source: Source::Stream("https://locus.creacast.com:9443/wicken_wicken_fen.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x111C13,
            mid: 0x4E7548,
            paper: 0xE6F0C2,
            eyebrow: "LOCUS SONUS · LIVE",
            number: 21,
            tag: "CAMBRIDGESHIRE · MARSH",
            title: "Wicken Fen",
        },
    },
    Station {
        id: "field-recordings",
        name: "Field Recordings",
        description: "Natural field recordings",
        group: Group::Focus,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape23"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0A211E,
            mid: 0x38725A,
            paper: 0xDCEBC1,
            eyebrow: "NTS",
            number: 22,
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
            art: CoverArt::Painted,
            ink: 0x20162E,
            mid: 0x805D93,
            paper: 0xEED7EE,
            eyebrow: "NTS",
            number: 23,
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
            art: CoverArt::Painted,
            ink: 0x101E32,
            mid: 0x426E92,
            paper: 0xC6E8F7,
            eyebrow: "SOMAFM",
            number: 24,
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
            art: CoverArt::Painted,
            ink: 0x1D211E,
            mid: 0x738270,
            paper: 0xF5EEDB,
            eyebrow: "YOURCLASSICAL",
            number: 25,
            tag: "SOLO PIANO",
            title: "Peaceful Piano",
        },
    },
    Station {
        id: "piano-zen",
        name: "Piano Zen",
        description: "Contemplative solo piano with no interruptions",
        group: Group::Focus,
        source: Source::Stream("https://icecast.radiofrance.fr/francemusiquepianozen-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x171821,
            mid: 0x626A88,
            paper: 0xF7EAD4,
            eyebrow: "FRANCE MUSIQUE",
            number: 26,
            tag: "CONTEMPLATIVE PIANO",
            title: "Piano Zen",
        },
    },
    Station {
        id: "relax",
        name: "Relax",
        description: "Gentle classical selections",
        group: Group::Focus,
        source: Source::Stream("https://relax.stream.publicradio.org/relax.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x14281E,
            mid: 0x698964,
            paper: 0xE8ECC3,
            eyebrow: "YOURCLASSICAL",
            number: 27,
            tag: "QUIET CLASSICS",
            title: "Relax",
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
            number: 28,
            tag: "BEATLESS · NO TALK",
            title: "Sleeping Pill",
        },
    },
    Station {
        id: "klara-continuo",
        name: "Klara Continuo",
        description: "Uninterrupted classical music from Flanders",
        group: Group::Focus,
        source: Source::Stream("https://icecast.vrtcdn.be/klaracontinuo.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1E1519,
            mid: 0x8A5564,
            paper: 0xF7E4D4,
            eyebrow: "VRT KLARA",
            number: 29,
            tag: "CONTINUO · NO TALK",
            title: "Klara Continuo",
        },
    },
    Station {
        id: "la-contemporaine",
        name: "La Contemporaine",
        description: "Minimalism and contemporary classical works",
        group: Group::Classical,
        source: Source::Stream(
            "https://icecast.radiofrance.fr/francemusiquelacontemporaine-hifi.aac",
        ),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x131624,
            mid: 0x4E5E94,
            paper: 0xE8ECFF,
            eyebrow: "FRANCE MUSIQUE",
            number: 30,
            tag: "CONTEMPORARY · MINIMAL",
            title: "La Contemporaine",
        },
    },
    Station {
        id: "oudemuziek",
        name: "Early Music",
        description: "Medieval and Renaissance music",
        group: Group::Classical,
        source: Source::Stream("https://streams.greenhost.nl:8006/oudemuziek"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x291B0F,
            mid: 0x8A643D,
            paper: 0xF5E4B9,
            eyebrow: "CONCERTZENDER",
            number: 31,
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
            art: CoverArt::Painted,
            ink: 0x241525,
            mid: 0x855D72,
            paper: 0xF7DEC8,
            eyebrow: "YOURCLASSICAL",
            number: 32,
            tag: "CHAMBER ENSEMBLE",
            title: "Chamber Music",
        },
    },
    Station {
        id: "barok",
        name: "Baroque",
        description: "Music of the Baroque era",
        group: Group::Classical,
        source: Source::Stream("https://icecast.radiofrance.fr/francemusiquebaroque-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1C2419,
            mid: 0x677C52,
            paper: 0xF6E5AC,
            eyebrow: "FRANCE MUSIQUE",
            number: 33,
            tag: "BAROQUE · HI-FI",
            title: "Baroque",
        },
    },
    Station {
        id: "rsc",
        name: "Radio Swiss Classic",
        description: "Classical music from Switzerland",
        group: Group::Classical,
        source: Source::Stream("https://stream.srg-ssr.ch/srgssr/rsc_de/aac/96"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x251515,
            mid: 0xA94340,
            paper: 0xF6E1CB,
            eyebrow: "SRG SSR",
            number: 34,
            tag: "SWISS CLASSICAL",
            title: "Swiss Classic",
        },
    },
    Station {
        id: "br-klassik",
        name: "BR-Klassik",
        description: "Orchestral and chamber repertoire from Munich",
        group: Group::Classical,
        source: Source::Stream("https://dispatcher.rndfnk.com/br/brklassik/live/mp3/high"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A130D,
            mid: 0x996436,
            paper: 0xFFE6BA,
            eyebrow: "BAYERISCHER RUNDFUNK",
            number: 35,
            tag: "MUNICH · 256K",
            title: "BR-Klassik",
        },
    },
    Station {
        id: "klassikaraadio",
        name: "Klassikaraadio",
        description: "Baltic choral, classical and Nordic minimalism",
        group: Group::Classical,
        source: Source::Stream("https://icecast.err.ee/klassikaraadio.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0E1A24,
            mid: 0x45738F,
            paper: 0xE3F4FF,
            eyebrow: "ERR TALLINN",
            number: 36,
            tag: "BALTIC · NORDIC",
            title: "Klassikaraadio",
        },
    },
    Station {
        id: "gregoriaans",
        name: "Gregorian Chant",
        description: "Gregorian plainchant",
        group: Group::Classical,
        source: Source::Stream("https://streams.greenhost.nl:8006/gregoriaans"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x201E22,
            mid: 0x656379,
            paper: 0xEFE4CF,
            eyebrow: "CONCERTZENDER",
            number: 37,
            tag: "PLAINCHANT",
            title: "Gregorian Chant",
        },
    },
    Station {
        id: "sheet-music",
        name: "Sheet Music",
        description: "Classical and contemporary composition",
        group: Group::Classical,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape35"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x191C32,
            mid: 0x5F6F9E,
            paper: 0xE8E2F7,
            eyebrow: "NTS",
            number: 38,
            tag: "MODERN COMPOSITION",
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
            number: 39,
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
            number: 40,
            tag: "CHOIRS · SACRED",
            title: "Choral",
        },
    },
    Station {
        id: "fipjazz",
        name: "FIP Jazz",
        description: "Classic and contemporary jazz",
        group: Group::Jazz,
        source: Source::Stream("https://icecast.radiofrance.fr/fipjazz-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x27152C,
            mid: 0xAC4575,
            paper: 0xFFE0EB,
            eyebrow: "FIP · HI-FI",
            number: 41,
            tag: "JAZZ · PARIS",
            title: "FIP Jazz",
        },
    },
    Station {
        id: "tsf-jazz",
        name: "TSF Jazz",
        description: "All jazz, twenty-four hours a day from Paris",
        group: Group::Jazz,
        source: Source::Stream("https://tsfjazz.ice.infomaniak.ch/tsfjazz-high.mp3"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x121829,
            mid: 0x3D5E9E,
            paper: 0xFFD98E,
            eyebrow: "PARIS",
            number: 42,
            tag: "TOUT JAZZ",
            title: "TSF Jazz",
        },
    },
    Station {
        id: "rsj",
        name: "Radio Swiss Jazz",
        description: "Jazz standards and melodic improvisation",
        group: Group::Jazz,
        source: Source::Stream("https://stream.srg-ssr.ch/srgssr/rsj/aac/96"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x212027,
            mid: 0x86623E,
            paper: 0xFFE3A4,
            eyebrow: "SRG SSR",
            number: 43,
            tag: "SWISS JAZZ",
            title: "Swiss Jazz",
        },
    },
    Station {
        id: "hardbop",
        name: "Hard Bop",
        description: "Swinging drums and horn-led jazz",
        group: Group::Jazz,
        source: Source::Stream("https://streams.greenhost.nl:8006/hardbop"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x241516,
            mid: 0xAC503B,
            paper: 0xFFDC99,
            eyebrow: "CONCERTZENDER",
            number: 44,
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
            art: CoverArt::Painted,
            ink: 0x0D2923,
            mid: 0x489077,
            paper: 0xFAE7A0,
            eyebrow: "SOMAFM",
            number: 45,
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
            number: 46,
            tag: "SPIRITUAL · FREE",
            title: "Expansions",
        },
    },
    Station {
        id: "worldwide-fm",
        name: "Worldwide FM",
        description: "Global jazz, soul and rare grooves from London",
        group: Group::Jazz,
        source: Source::Stream("https://worldwide-fm.radiocult.fm/stream"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x17120D,
            mid: 0xB86228,
            paper: 0xFFE5B4,
            eyebrow: "LONDON · 320K",
            number: 47,
            tag: "GLOBAL JAZZ · GROOVE",
            title: "Worldwide FM",
        },
    },
    Station {
        id: "groovesalad",
        name: "Groove Salad",
        description: "Downtempo beats and ambient grooves",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/groovesalad256.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x19250F,
            mid: 0x658438,
            paper: 0xE8F4B0,
            eyebrow: "SOMAFM",
            number: 48,
            tag: "DOWNTEMPO",
            title: "Groove Salad",
        },
    },
    Station {
        id: "fipelectro",
        name: "FIP Electro",
        description: "French touch, house and downtempo electronics",
        group: Group::Beats,
        source: Source::Stream("https://icecast.radiofrance.fr/fipelectro-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0C172B,
            mid: 0x2E6BB8,
            paper: 0xA8EEFF,
            eyebrow: "FIP · HI-FI",
            number: 49,
            tag: "ELECTRO · DOWNTEMPO",
            title: "FIP Electro",
        },
    },
    Station {
        id: "fluid",
        name: "Fluid",
        description: "Instrumental hip-hop and future soul",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/fluid130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0D2531,
            mid: 0x337E98,
            paper: 0xC9EFF0,
            eyebrow: "SOMAFM",
            number: 50,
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
            art: CoverArt::Painted,
            ink: 0x25191D,
            mid: 0x985E66,
            paper: 0xFFDFC9,
            eyebrow: "NTS",
            number: 51,
            tag: "LO-FI · R&B",
            title: "Low Key",
        },
    },
    Station {
        id: "n5md",
        name: "SomaFM n5MD",
        description: "Emotional ambient and post-rock electronics",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/n5md130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0A1517,
            mid: 0x2D7A73,
            paper: 0xC8FFEA,
            eyebrow: "SOMAFM",
            number: 52,
            tag: "AMBIENT · POST-ROCK",
            title: "n5MD",
        },
    },
    Station {
        id: "beatblender",
        name: "Beat Blender",
        description: "Late-night deep house and chill-out grooves",
        group: Group::Beats,
        source: Source::Stream("https://api.somafm.com/beatblender.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A1026,
            mid: 0x7A429E,
            paper: 0xF0C9FF,
            eyebrow: "SOMAFM",
            number: 53,
            tag: "DEEP HOUSE · DUB",
            title: "Beat Blender",
        },
    },
    Station {
        id: "ocora",
        name: "Ocora Monde",
        description: "Ethnomusicological field recordings from around the world",
        group: Group::Roots,
        source: Source::Stream("https://icecast.radiofrance.fr/francemusiqueocoramonde-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x21130A,
            mid: 0xA85828,
            paper: 0xFFE3B3,
            eyebrow: "FRANCE MUSIQUE",
            number: 54,
            tag: "OCORA · ARCHIVE",
            title: "Ocora Monde",
        },
    },
    Station {
        id: "fipmonde",
        name: "FIP Monde",
        description: "Music from every corner of the world",
        group: Group::Roots,
        source: Source::Stream("https://icecast.radiofrance.fr/fipworld-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0F1A20,
            mid: 0xC0533D,
            paper: 0xFFE3B5,
            eyebrow: "FIP · HI-FI",
            number: 55,
            tag: "WORLD",
            title: "FIP Monde",
        },
    },
    Station {
        id: "rp-world",
        name: "Radio Paradise World",
        description: "Global sounds with no ads",
        group: Group::Roots,
        source: Source::Stream("https://stream.radioparadise.com/world-etc-320"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x2A1308,
            mid: 0xD06B1E,
            paper: 0xFFE7A0,
            eyebrow: "RADIO PARADISE",
            number: 56,
            tag: "WORLD · 320K AAC",
            title: "World/Etc",
        },
    },
    Station {
        id: "thistle",
        name: "ThistleRadio",
        description: "Celtic folk traditions",
        group: Group::Roots,
        source: Source::Stream("https://api.somafm.com/thistle130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x142623,
            mid: 0x5B7E58,
            paper: 0xE6F2D5,
            eyebrow: "SOMAFM",
            number: 57,
            tag: "CELTIC ROOTS",
            title: "ThistleRadio",
        },
    },
    Station {
        id: "island-time",
        name: "Island Time",
        description: "Reggae, dub and island rhythms",
        group: Group::Roots,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape21"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x142823,
            mid: 0x537D60,
            paper: 0xF4E4A8,
            eyebrow: "NTS",
            number: 58,
            tag: "REGGAE · DUB",
            title: "Island Time",
        },
    },
    Station {
        id: "cinema-scores",
        name: "Musique de Films",
        description: "Orchestral film scores curated by Radio France",
        group: Group::Scores,
        source: Source::Stream("https://icecast.radiofrance.fr/francemusiquelabo-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1C1216,
            mid: 0x993D52,
            paper: 0xFFE0C8,
            eyebrow: "FRANCE MUSIQUE",
            number: 59,
            tag: "CINEMA · HI-FI",
            title: "Cinéma",
        },
    },
    Station {
        id: "film",
        name: "Sound of Movies",
        description: "Cinema scores and themes",
        group: Group::Scores,
        source: Source::Stream("https://streams.greenhost.nl:8006/film"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x23211F,
            mid: 0x927050,
            paper: 0xF7E0B9,
            eyebrow: "CONCERTZENDER",
            number: 60,
            tag: "FILM SCORES",
            title: "Sound of Movies",
        },
    },
    Station {
        id: "otaku",
        name: "Otaku",
        description: "Video game and anime soundtracks",
        group: Group::Scores,
        source: Source::Stream("https://stream-mixtape-geo.ntslive.net/mixtape36"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x191639,
            mid: 0x745AA2,
            paper: 0xBAF5ED,
            eyebrow: "NTS",
            number: 61,
            tag: "GAME · ANIME",
            title: "Otaku",
        },
    },
    Station {
        id: "secretagent",
        name: "Secret Agent",
        description: "Spy grooves and cinematic lounge",
        group: Group::Scores,
        source: Source::Stream("https://api.somafm.com/secretagent130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x24191B,
            mid: 0x97503E,
            paper: 0xF9D79E,
            eyebrow: "SOMAFM",
            number: 62,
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
            number: 63,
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
            number: 64,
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
            number: 65,
            tag: "CITY POP",
            title: "Yumi Co.",
        },
    },
    Station {
        id: "illstreet",
        name: "SomaFM Illinois Street Lounge",
        description: "Exotica and vintage lounge",
        group: Group::Vintage,
        source: Source::Stream("https://api.somafm.com/illstreet130.pls"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x0F201C,
            mid: 0x3F8068,
            paper: 0xFCE3B0,
            eyebrow: "SOMAFM",
            number: 66,
            tag: "EXOTICA · LOUNGE",
            title: "Illinois Street",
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
            number: 67,
            tag: "SOUL · GOSPEL",
            title: "Feelings",
        },
    },
    Station {
        id: "fipgroove",
        name: "FIP Groove",
        description: "Funk, soul and groove",
        group: Group::Vintage,
        source: Source::Stream("https://icecast.radiofrance.fr/fipgroove-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x160F26,
            mid: 0x7A3FB0,
            paper: 0xFFC86E,
            eyebrow: "FIP · HI-FI",
            number: 68,
            tag: "FUNK · SOUL",
            title: "FIP Groove",
        },
    },
    Station {
        id: "fipsacre",
        name: "FIP Sacré Français",
        description: "Classic and modern French chanson",
        group: Group::Vintage,
        source: Source::Stream("https://icecast.radiofrance.fr/fipsacrefrancais-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1C111E,
            mid: 0x9E4266,
            paper: 0xFFE2C6,
            eyebrow: "FIP · HI-FI",
            number: 69,
            tag: "CHANSON · PARIS",
            title: "Sacré Français",
        },
    },
    Station {
        id: "rp-mellow",
        name: "Radio Paradise Mellow",
        description: "Gentle eclectic selections with no ads",
        group: Group::Vintage,
        source: Source::Stream("https://stream.radioparadise.com/mellow-320"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1D1A24,
            mid: 0x8C6E8F,
            paper: 0xFFE0C2,
            eyebrow: "RADIO PARADISE",
            number: 70,
            tag: "MELLOW · 320K AAC",
            title: "Mellow Mix",
        },
    },
    Station {
        id: "rp-main",
        name: "Radio Paradise Main",
        description: "Hand-picked eclectic rock, folk and electronica",
        group: Group::Vintage,
        source: Source::Stream("https://stream.radioparadise.com/aac-320"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A1812,
            mid: 0x997336,
            paper: 0xFFF0BE,
            eyebrow: "RADIO PARADISE",
            number: 71,
            tag: "ECLECTIC · 320K AAC",
            title: "Paradise",
        },
    },
    Station {
        id: "fip",
        name: "FIP",
        description: "Eclectic ad-free curation from Paris since 1971",
        group: Group::Independent,
        source: Source::Stream("https://icecast.radiofrance.fr/fip-hifi.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x260E1C,
            mid: 0xC73878,
            paper: 0xFFE6F0,
            eyebrow: "PARIS · HI-FI",
            number: 72,
            tag: "ECLECTIC · SINCE 1971",
            title: "FIP",
        },
    },
    Station {
        id: "nts-1",
        name: "NTS 1",
        description: "Live underground music from London and beyond",
        group: Group::Independent,
        source: Source::Stream("https://stream-relay-geo.ntslive.net/stream"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x121214,
            mid: 0x575964,
            paper: 0xF2F2F5,
            eyebrow: "LONDON · LIVE",
            number: 73,
            tag: "CHANNEL 1 · 256K",
            title: "NTS 1",
        },
    },
    Station {
        id: "nts-2",
        name: "NTS 2",
        description: "Experimental, leftfield and global club sounds",
        group: Group::Independent,
        source: Source::Stream("https://stream-relay-geo.ntslive.net/stream2"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x14171C,
            mid: 0x4A647A,
            paper: 0xDCEEFF,
            eyebrow: "LONDON · LIVE",
            number: 74,
            tag: "CHANNEL 2 · 256K",
            title: "NTS 2",
        },
    },
    Station {
        id: "the-lot",
        name: "The Lot Radio",
        description: "Independent radio from a Brooklyn shipping container",
        group: Group::Independent,
        source: Source::Stream("https://live-test.thelotradio.com/live/vaudio/index.m3u8"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x171411,
            mid: 0x8C6D4E,
            paper: 0xF7EAD9,
            eyebrow: "BROOKLYN",
            number: 75,
            tag: "CONTAINER LIVE",
            title: "The Lot Radio",
        },
    },
    Station {
        id: "refuge",
        name: "Refuge Worldwide",
        description: "Community radio broadcasting from Berlin Neukölln",
        group: Group::Independent,
        source: Source::Stream("https://streaming.radio.co/s3699c5e49/listen"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1F120E,
            mid: 0xB85233,
            paper: 0xFFE2C4,
            eyebrow: "BERLIN",
            number: 76,
            tag: "NEUKÖLLN · 192K",
            title: "Refuge",
        },
    },
    Station {
        id: "alhara",
        name: "Radio Alhara",
        description: "Borderless community radio from Bethlehem",
        group: Group::Independent,
        source: Source::Stream("https://stream.radioalhara.net/ra"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x1A130D,
            mid: 0xA3682E,
            paper: 0xFCE8BE,
            eyebrow: "BETHLEHEM",
            number: 77,
            tag: "BORDERLESS · LIVE",
            title: "Radio Alhara",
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
            number: 78,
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
            number: 79,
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
            number: 80,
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
            number: 81,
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
            number: 82,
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
            number: 83,
            tag: "ALPINE ECLECTIC",
            title: "Radio Meuh",
        },
    },
    Station {
        id: "wfmu",
        name: "WFMU",
        description: "Freeform radio from New Jersey",
        group: Group::Independent,
        source: Source::Stream("https://stream0.wfmu.org/freeform-high.aac"),
        cover: Cover {
            art: CoverArt::Painted,
            ink: 0x14121A,
            mid: 0xC0473A,
            paper: 0xF9E7C0,
            eyebrow: "JERSEY CITY",
            number: 84,
            tag: "FREEFORM · AAC",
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
            number: 85,
            tag: "BEATS · BREAKS",
            title: "Give the Drummer",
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
