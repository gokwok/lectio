use anyhow::{Context, Result};
use lectio_core::store::{self, SearchOrder, SearchPage, SearchRequest};

#[test]
fn report_bytes_as_a_book_is_read() -> Result<()> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kindle-combo.mobi");
    let total = std::fs::metadata(&path)?.len();
    let original = std::fs::read(&path)?;
    for expected in [Some(total), None] {
        let mut updates = Vec::new();
        let bytes = store::read_download(std::fs::File::open(&path)?, expected, |update| {
            updates.push(update);
        })?;
        assert_eq!(bytes, original);
        assert_eq!(updates.first().unwrap().received, 0);
        assert_eq!(updates.last().unwrap().received, total);
        assert!(
            updates
                .windows(2)
                .all(|pair| pair[0].received < pair[1].received)
        );
        assert!(updates[1..updates.len() - 1].iter().any(|update| {
            update.received < total
                && match expected {
                    Some(_) => matches!(update.percent(), Some(1..=99)),
                    None => update.percent().is_none(),
                }
        }));
        assert_eq!(updates.last().unwrap().percent(), expected.map(|_| 100));
    }
    Ok(())
}

#[test]
fn parse_search_page() -> Result<()> {
    let response = include_bytes!("../../../fixtures/store/search.json");
    let results = SearchPage::from_json(response)?;

    assert_eq!(results.pagination.page, 1);
    assert_eq!(results.pagination.limit, 2);
    assert_eq!(results.pagination.total_items, 2);
    assert_eq!(results.pagination.total_pages, 1);
    assert_eq!(results.pagination.next_page, None);

    let [book, without_metadata] = results.books.as_slice() else {
        anyhow::bail!("expected two search results");
    };
    assert_eq!(book.id, 4128);
    assert_eq!(book.hash, "4abc91");
    assert_eq!(book.title, "Tides & Turning Points");
    assert_eq!(book.author.as_deref(), Some("Mina Hale"));
    assert_eq!(
        book.cover_url.as_deref(),
        Some("https://example.org/covers299/tides.jpg")
    );
    assert_eq!(book.year, Some(2021));
    assert_eq!(book.language.as_deref(), Some("English"));
    assert_eq!(book.extension.as_deref(), Some("epub"));
    assert_eq!(book.file_size, Some(128512));
    assert_eq!(book.publisher.as_deref(), Some("Lantern Quay Press"));
    assert_eq!(book.series.as_deref(), Some("Harbor Notes"));
    assert_eq!(book.rating, Some(4.5));
    assert!(without_metadata.author.is_none());
    assert!(without_metadata.cover_url.is_none());
    assert!(without_metadata.publisher.is_none());
    assert!(without_metadata.series.is_none());
    assert!(without_metadata.rating.is_none());
    Ok(())
}

#[test]
fn search_live_and_open_book_details() -> Result<()> {
    let domain = "https://z-library.ec";
    let results = store::search(
        domain,
        None,
        &SearchRequest {
            query: "Pride and Prejudice Project Gutenberg",
            exact: false,
            languages: &["English"],
            extensions: &["epub"],
            year_from: None,
            year_to: None,
            order: SearchOrder::BestMatch,
            page: 1,
            limit: 8,
        },
    )?;

    assert_eq!(results.pagination.page, 1);
    assert!(!results.books.is_empty());
    assert!(results.books.len() <= 8);
    if let Some(next) = results.pagination.next_page {
        assert_eq!(next, 2);
    }

    let book = results
        .books
        .iter()
        .find(|book| {
            book.title.starts_with("Pride")
                && book
                    .author
                    .as_deref()
                    .is_some_and(|author| author.contains("Austen"))
        })
        .context("search returned no edition of Pride and Prejudice")?;
    assert_eq!(book.extension.as_deref(), Some("epub"));
    assert_eq!(book.language.as_deref(), Some("English"));

    let detail = store::book_detail(domain, None, book.id, &book.hash)?;
    assert_eq!(detail.summary.id, book.id);
    assert_eq!(detail.summary.hash, book.hash);
    assert_eq!(detail.summary.title, book.title);
    Ok(())
}

#[test]
fn parse_account_profile() -> Result<()> {
    let account =
        store::Account::from_json(include_bytes!("../../../fixtures/store/profile.json"))?;
    assert_eq!(account.email.as_deref(), Some("reader@example.org"));
    assert_eq!(account.name.as_deref(), Some("Mina & Hale"));
    assert_eq!(account.quota.daily_remaining(), Some(7));
    assert_eq!(account.quota.daily_limit, Some(10));

    let older = store::Account::from_json(
        br#"{"success":1,"user":{"email":" ","dailyDownloadsCount":1,"dailyDownloadLimit":"5"}}"#,
    )?;
    assert_eq!(older.email, None);
    assert_eq!(older.name, None);
    assert_eq!(older.quota.daily_remaining(), Some(4));
    Ok(())
}
