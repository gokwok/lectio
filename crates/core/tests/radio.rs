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
