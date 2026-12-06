use lectio_core::radio::{parse_archive, parse_pls};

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
