use std::path::PathBuf;

use lectio_core::dubbing::{self, DubbingSettings, Failure, Voice};
use lectio_core::library::Library;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/dubbing")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn configure_text_and_voice_models() {
    let library_dir = tempfile::tempdir().unwrap();
    let db = library_dir.path().join("library.sqlite");
    let library = Library::open(&db).unwrap();
    let fresh = library.dubbing_settings().unwrap();
    assert_eq!(fresh.voice_model, "eleven_v3");
    assert_eq!((fresh.text_base, fresh.voice_id), (None, None));

    assert_eq!(
        dubbing::text_base("https://api.deepseek.com/"),
        Some("https://api.deepseek.com".to_owned())
    );
    assert_eq!(dubbing::text_base("http://api.deepseek.com"), None);
    assert_eq!(dubbing::text_base("https://user:pass@example.com/v1"), None);
    let base = dubbing::text_base(dubbing::TEXT_PROVIDERS[1].1).unwrap();

    let models = dubbing::parse_models(200, &fixture("models.json")).unwrap();
    assert_eq!(models, ["deepseek-chat", "deepseek-reasoner"]);
    let page = dubbing::parse_voices(200, &fixture("voices.json")).unwrap();
    assert_eq!(page.next_page_token.as_deref(), Some("page-2"));
    assert_eq!(
        page.voices,
        [
            Voice {
                id: "voice-narrator-01".to_owned(),
                name: "Lantern".to_owned(),
                description: Some("british · female · middle aged · narrative story".to_owned()),
                preview_url: Some(
                    "https://storage.example.invalid/previews/lantern.mp3".to_owned()
                ),
            },
            Voice {
                id: "voice-plain-02".to_owned(),
                name: "voice-plain-02".to_owned(),
                description: None,
                preview_url: None,
            },
        ]
    );
    assert_eq!(
        dubbing::parse_voices(401, &fixture("invalid-key.json")),
        Err(Failure::InvalidKey)
    );
    assert_eq!(dubbing::parse_models(429, b"{}"), Err(Failure::Busy));
    assert_eq!(
        dubbing::parse_models(400, &fixture("invalid-key.json")),
        Err(Failure::Rejected("Invalid API key".to_owned()))
    );

    let chosen = DubbingSettings {
        text_base: Some(base),
        text_model: Some(models[0].clone()),
        voice_model: "eleven_flash_v2_5".to_owned(),
        voice_id: Some(page.voices[0].id.clone()),
        voice_name: Some(page.voices[0].name.clone()),
    };
    library.save_dubbing_settings(&chosen).unwrap();
    drop(library);
    assert_eq!(
        Library::open(&db).unwrap().dubbing_settings().unwrap(),
        chosen
    );
    assert!(!dubbing::performs_tags(&chosen.voice_model));
}
