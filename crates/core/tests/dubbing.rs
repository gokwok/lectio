use std::path::PathBuf;

use lectio_core::dubbing::{self, Clip, DubbingSettings, Failure, Voice};
use lectio_core::epub::Epub;
use lectio_core::flow::load_chapter;
use lectio_core::library::Library;
use lectio_core::selection::Selection;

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
    assert_eq!(fresh.voice_model, "eleven_v4");
    assert!(fresh.scene);
    assert!(!fresh.scene_listening);
    assert_eq!((fresh.text_base, fresh.voice_id), (None, None));
    assert!(dubbing::performs_tags("eleven_v4") && dubbing::performs_tags("eleven_v4_turbo"));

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
        scene: false,
        scene_listening: true,
    };
    library.save_dubbing_settings(&chosen).unwrap();
    drop(library);
    assert_eq!(
        Library::open(&db).unwrap().dubbing_settings().unwrap(),
        chosen
    );
    assert!(!dubbing::performs_tags(&chosen.voice_model));

    // 最早一版的设置表没有 `scene`，那时默认存的是 v3：打开后换成 v4、默认情景配音。
    let early = library_dir.path().join("early.sqlite");
    rusqlite::Connection::open(&early)
        .unwrap()
        .execute_batch(
            "CREATE TABLE dubbing_settings (
                 id INTEGER PRIMARY KEY CHECK (id = 0),
                 text_base TEXT, text_model TEXT, voice_model TEXT NOT NULL,
                 voice_id TEXT, voice_name TEXT
             );
             INSERT INTO dubbing_settings VALUES (0, NULL, NULL, 'eleven_v3', 'v', 'Lantern');",
        )
        .unwrap();
    let upgraded = Library::open(&early).unwrap().dubbing_settings().unwrap();
    assert_eq!(
        (upgraded.voice_model.as_str(), upgraded.scene),
        ("eleven_v4", true)
    );
    assert!(!upgraded.scene_listening);
}

#[test]
fn dub_a_passage_and_follow_it_sentence_by_sentence() {
    let book_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/anonymous-blocks.epub");
    let library_dir = tempfile::tempdir().unwrap();
    let library = Library::open(&library_dir.path().join("library.sqlite")).unwrap();
    let book_id = library.import(&book_path, 1_796_389_200).unwrap();
    let mut book = Epub::open(&book_path).unwrap();
    let blocks = load_chapter(&mut book, 0).unwrap();

    // 从「Watch the tide.」中间选到下一段的换行之后：跨了三段，最后一段里还有一个占偏移的换行。
    let selection = Selection::new(0, 137..180).unwrap();
    let passage = dubbing::passage(selection, &blocks);
    assert_eq!(passage.text, selection.text(&blocks));
    let sentences: Vec<&str> = passage
        .sentences
        .iter()
        .map(|range| &passage.text[range.clone()])
        .collect();
    assert_eq!(
        sentences,
        ["the tide.", "Until dawn.", "Pack a lantern.", "Carry a"]
    );
    for (sentence, anchor) in sentences.iter().zip(&passage.anchors) {
        assert_eq!(
            Selection::new(0, anchor.clone()).unwrap().text(&blocks),
            *sentence
        );
    }
    let (before, after) = dubbing::surroundings(selection, &blocks);
    assert!(before.ends_with("Keep the light.\nWatch "));
    assert!(after.starts_with(" match.\nHome by morning."));
    let request = dubbing::script_request(&passage, &book.title, "Lantern", &before, &after);
    assert!(request.contains(r#"{"n":3,"text":"Pack a lantern."}"#));

    let reply = dubbing::parse_chat(200, &fixture("chat.json")).unwrap();
    let script = dubbing::script_lines(&reply, &passage).unwrap();
    assert_eq!(
        script,
        [
            "[low, steady] the tide.",
            "[softly] Until dawn.",
            "Pack a lantern.",
            "[whispering] Carry a",
        ]
    );
    let spoken = dubbing::join(&passage, &script);
    assert_eq!(
        spoken,
        "[low, steady] the tide.\n[softly] Until dawn.\nPack a lantern.\n[whispering] Carry a"
    );

    let speech = dubbing::parse_speech(200, &fixture("speech.json")).unwrap();
    assert!(speech.audio.starts_with(b"ID3"));
    assert_eq!(speech.starts.len(), 48);
    assert!((speech.length - 4.8).abs() < 1e-4);
    assert_eq!(
        dubbing::parse_speech(429, &fixture("invalid-key.json")),
        Err(Failure::Busy)
    );

    let id = Library::new_clip_id();
    dubbing::save_audio(&library.clip_audio(&id), &speech.audio).unwrap();
    let clip = Clip {
        id: id.clone(),
        selection,
        voice_id: "voice-narrator-01".to_owned(),
        voice_name: "Lantern".to_owned(),
        model: "eleven_v3".to_owned(),
        text: passage.text.clone(),
        script,
        spoken,
        starts: speech.starts,
        length: speech.length,
        anchors: passage.anchors.clone(),
        scene: true,
        created_at: 1_796_389_260,
    };
    library.save_clip(&book_id, &clip).unwrap();

    // 之后选中这段里的几个字，拿到的还是整段，放到哪一秒就亮哪一句。
    let inside = Selection::new(0, 150..160).unwrap();
    let cached = library.clip_covering(&book_id, inside).unwrap().unwrap();
    assert_eq!(cached, clip);
    assert_eq!(library.clip_selections(&book_id).unwrap(), [selection]);
    assert_eq!(
        std::fs::read(library.clip_audio(&id)).unwrap(),
        speech.audio
    );
    assert_eq!(cached.sentence_at(0.05), Some(137..146));
    assert_eq!(cached.sentence_at(1.25), Some(146..157));
    assert_eq!(cached.sentence_at(3.0), Some(157..172));
    assert_eq!(cached.sentence_at(9.0), Some(173..180));
    assert_eq!(
        library
            .clip_covering(&book_id, Selection::new(0, 120..140).unwrap())
            .unwrap(),
        None
    );

    library.remove_clip(&book_id, selection).unwrap();
    assert_eq!(library.clip_covering(&book_id, inside).unwrap(), None);
    assert!(library.clip_selections(&book_id).unwrap().is_empty());
    assert!(!library.clip_audio(&id).exists());
}
