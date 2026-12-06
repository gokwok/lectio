use chrono::DateTime;
use lectio_core::radio::{parse_archive, parse_pls, pick_broadcast};
use lectio_core::websdr::Mode;

#[test]
fn resolve_playlists_into_playable_addresses() -> anyhow::Result<()> {
    let pls = parse_pls(include_str!("../../../fixtures/radio/station.pls"));
    assert_eq!(
        pls.iter().map(url::Url::as_str).collect::<Vec<_>>(),
        [
            "https://first.example.test/live?mount=radio",
            "http://second.example.test/listen",
        ],
    );
    let archive = parse_archive(
        "example-radio",
        include_str!("../../../fixtures/radio/archive.json"),
    )?;
    assert_eq!(
        archive.iter().map(url::Url::as_str).collect::<Vec<_>>(),
        [
            "https://archive.org/download/example-radio/01%20First%20signal.mp3",
            "https://archive.org/download/example-radio/disc%202/02%20%232%20&%20a%20question%3F.MP3",
        ],
    );
    Ok(())
}

#[test]
fn tune_to_a_recent_or_upcoming_analog_broadcast() -> anyhow::Result<()> {
    let contents = include_str!("../../../fixtures/radio/priyom.json");
    for (now, station, frequency, mode) in [
        ("2026-10-02T09:55:00Z", "E10", 8620.0, Mode::Lsb),
        ("2026-10-02T10:06:00Z", "P07", 6986.0, Mode::Usb),
        ("2026-10-02T10:11:00Z", "V02", 5883.5, Mode::Am),
        ("2026-10-02T10:42:00Z", "V13", 9276.0, Mode::Usb),
    ] {
        let now = DateTime::parse_from_rfc3339(now)?.into();
        let broadcast = pick_broadcast(contents, now)?.expect("Expected a tunable station");
        assert_eq!(
            (broadcast.station.as_str(), broadcast.khz, broadcast.mode),
            (station, frequency, mode)
        );
    }
    let now = DateTime::parse_from_rfc3339("2026-10-02T11:00:00Z")?.into();
    assert!(pick_broadcast(contents, now)?.is_none());
    Ok(())
}

#[test]
fn draw_cover_backdrops_in_each_station_palette() {
    use lectio_core::radio::{STATIONS, cover_backdrop};
    // 自己画一张横向的明暗渐变当原生封面，裁切、模糊、配色都要走一遍。
    let art = image::GrayImage::from_fn(300, 200, |x, _| image::Luma([(x * 255 / 299) as u8]));
    let mut png = Vec::new();
    art.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    for (station, art) in [(&STATIONS[0], Some(png.as_slice())), (&STATIONS[3], None)] {
        let size = 64;
        let pixels = cover_backdrop(art, &station.cover, station.id, size);
        assert_eq!(pixels.len(), (size * size * 4) as usize);
        assert_eq!(
            pixels,
            cover_backdrop(art, &station.cover, station.id, size)
        );
        // 最底下一行压成墨色，托住白色标题。
        let ink = station.cover.ink.to_be_bytes();
        let bottom = &pixels[((size - 1) * size * 4) as usize..][..4];
        for channel in 0..3 {
            assert!(
                bottom[channel].abs_diff(ink[channel + 1]) <= 4,
                "{}",
                station.id
            );
        }
        // 中间有光：不是一片死黑。
        let brightest = pixels
            .chunks(4)
            .map(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]))
            .max();
        assert!(brightest.unwrap() > 300, "{}", station.id);
    }
}

#[test]
fn bundled_station_sleeves_open_from_the_catalog() {
    use lectio_core::radio::{CoverArt, STATIONS};
    use std::{collections::HashSet, path::Path};

    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/ios/RadioCovers");
    let mut ids = HashSet::new();
    let mut numbers = HashSet::new();
    for station in STATIONS {
        assert!(ids.insert(station.id), "Duplicate station {}", station.id);
        assert!(
            numbers.insert(station.cover.number),
            "Duplicate sleeve number for {}",
            station.id
        );
        if matches!(station.cover.art, CoverArt::Bundled | CoverArt::Painted) {
            let path = folder.join(format!("{}.jpg", station.id));
            let cover =
                image::open(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert_eq!(cover.width(), cover.height(), "{}", station.id);
        }
    }
}
