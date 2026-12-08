use std::{borrow::Cow, io::Read, path::Path, str::FromStr, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use ureq::{
    Agent,
    http::{Method, Request, StatusCode, header},
};
use url::{Url, form_urlencoded};

#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub user_id: String,
    pub user_key: String,
}

// Serialize 只为书店把书单缓存到磁盘；字段名和接口一致，读回时走同一套反序列化。
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct BookSummary {
    #[serde(deserialize_with = "book_id")]
    pub id: u64,
    pub hash: String,
    #[serde(deserialize_with = "display_text")]
    pub title: String,
    #[serde(default, deserialize_with = "optional_display_text")]
    pub author: Option<String>,
    #[serde(rename = "cover", default, deserialize_with = "optional_text")]
    pub cover_url: Option<String>,
    #[serde(default, deserialize_with = "optional_number")]
    pub year: Option<u16>,
    #[serde(default, deserialize_with = "optional_text")]
    pub language: Option<String>,
    #[serde(default, deserialize_with = "optional_text")]
    pub extension: Option<String>,
    #[serde(rename = "filesize", default, deserialize_with = "optional_number")]
    pub file_size: Option<u64>,
    #[serde(default, deserialize_with = "optional_display_text")]
    pub publisher: Option<String>,
    #[serde(default, deserialize_with = "optional_display_text")]
    pub series: Option<String>,
    #[serde(rename = "interestScore", default, deserialize_with = "rating")]
    pub rating: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BookDetail {
    #[serde(flatten)]
    pub summary: BookSummary,
    #[serde(default, deserialize_with = "optional_text")]
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchOrder {
    Popular,
    BestMatch,
    Date,
    TitleAscending,
    TitleDescending,
    Year,
    FileSizeDescending,
    FileSizeAscending,
}

pub struct SearchRequest<'a> {
    pub query: &'a str,
    pub exact: bool,
    pub languages: &'a [&'a str],
    pub extensions: &'a [&'a str],
    pub year_from: Option<u16>,
    pub year_to: Option<u16>,
    pub order: SearchOrder,
    pub page: u32,
    pub limit: u32,
}

#[derive(Debug, PartialEq, Deserialize)]
pub struct SearchPage {
    pub books: Vec<BookSummary>,
    pub pagination: SearchPagination,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct SearchPagination {
    #[serde(rename = "current")]
    pub page: u32,
    pub limit: u32,
    pub total_items: u32,
    pub total_pages: u32,
    #[serde(rename = "next", deserialize_with = "next_page")]
    pub next_page: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadQuota {
    pub daily_used: Option<u32>,
    pub daily_limit: Option<u32>,
}

impl DownloadQuota {
    pub fn daily_remaining(&self) -> Option<u32> {
        Some(self.daily_limit?.saturating_sub(self.daily_used?))
    }
}

pub struct Download {
    pub bytes: Vec<u8>,
    pub filename: Option<String>,
    pub extension: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    pub received: u64,
    pub total: Option<u64>,
}

impl DownloadProgress {
    pub fn percent(self) -> Option<u8> {
        let total = self.total.filter(|&total| total > 0)?;
        Some((u128::from(self.received.min(total)) * 100 / u128::from(total)) as u8)
    }
}

impl SearchPage {
    pub fn from_json(body: &[u8]) -> Result<Self> {
        decode_response(body, StatusCode::OK)
    }
}

pub fn login(domain: &str, email: &str, password: &str) -> Result<Session> {
    #[derive(Deserialize)]
    struct Login {
        user: User,
    }

    #[derive(Deserialize)]
    struct User {
        id: Number<u64>,
        remix_userkey: Option<String>,
        remix_user_key: Option<String>,
    }

    let login: Login = eapi(
        domain,
        None,
        "/eapi/user/login",
        Some(&[("email", email.into()), ("password", password.into())]),
    )?;
    let user_id = login
        .user
        .id
        .value()
        .filter(|id| *id != 0)
        .context("Z-Library login returned no user ID")?;
    let user_key = login
        .user
        .remix_userkey
        .filter(|key| !key.is_empty())
        .or(login.user.remix_user_key.filter(|key| !key.is_empty()))
        .context("Z-Library login returned no user key")?;
    Ok(Session {
        user_id: user_id.to_string(),
        user_key,
    })
}

pub fn search(
    domain: &str,
    session: Option<&Session>,
    request: &SearchRequest<'_>,
) -> Result<SearchPage> {
    ensure!(
        request.page > 0 && request.limit > 0,
        "search page and limit must be positive"
    );
    if let (Some(from), Some(to)) = (request.year_from, request.year_to) {
        ensure!(from <= to, "search year range is reversed");
    }
    let order = match request.order {
        SearchOrder::Popular => "popular",
        SearchOrder::BestMatch => "bestmatch",
        SearchOrder::Date => "date",
        SearchOrder::TitleAscending => "titleA",
        SearchOrder::TitleDescending => "title",
        SearchOrder::Year => "year",
        SearchOrder::FileSizeDescending => "filesize",
        SearchOrder::FileSizeAscending => "filesizeA",
    };
    let mut form = vec![
        ("message", request.query.into()),
        ("order", order.into()),
        ("page", request.page.to_string().into()),
        ("limit", request.limit.to_string().into()),
    ];
    if request.exact {
        form.push(("e", "1".into()));
    }
    for (field, year) in [("yearFrom", request.year_from), ("yearTo", request.year_to)] {
        if let Some(year) = year {
            form.push((field, year.to_string().into()));
        }
    }
    for language in request.languages {
        form.push(("languages[]", language.to_lowercase().into()));
    }
    for extension in request.extensions {
        form.push(("extensions[]", extension.to_ascii_lowercase().into()));
    }
    eapi(domain, session, "/eapi/book/search", Some(&form))
}

pub fn recommended(domain: &str, session: &Session) -> Result<Vec<BookSummary>> {
    eapi_books(domain, Some(session), "/eapi/user/book/recommended")
}

pub fn most_popular(domain: &str, session: Option<&Session>) -> Result<Vec<BookSummary>> {
    eapi_books(domain, session, "/eapi/book/most-popular")
}

pub fn book_detail(
    domain: &str,
    session: Option<&Session>,
    id: u64,
    hash: &str,
) -> Result<BookDetail> {
    #[derive(Deserialize)]
    struct Detail {
        book: BookDetail,
    }

    let path = book_path(id, hash)?;
    let response: Detail = eapi(domain, session, &path, None)?;
    Ok(response.book)
}

pub fn similar_books(
    domain: &str,
    session: Option<&Session>,
    id: u64,
    hash: &str,
) -> Result<Vec<BookSummary>> {
    let path = book_path(id, hash)?;
    eapi_books(domain, session, &format!("{path}/similar"))
}

pub fn download(
    domain: &str,
    session: &Session,
    id: u64,
    hash: &str,
    progress: impl FnMut(DownloadProgress),
) -> Result<Download> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FileLink {
        download_link: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FileInfo {
        file: Option<FileLink>,
        download_link: Option<String>,
        url: Option<String>,
        link: Option<String>,
    }

    let path = book_path(id, hash)?;
    let info: FileInfo = eapi(domain, Some(session), &format!("{path}/file"), None)?;
    let link = [
        info.file.and_then(|file| file.download_link),
        info.download_link,
        info.url,
        info.link,
    ]
    .into_iter()
    .flatten()
    .find(|link| !link.trim().is_empty())
    .context("Z-Library returned no download link")?;

    let origin = store_origin(domain)?;
    let mut url = origin
        .join(&link)
        .map_err(|_| anyhow::anyhow!("Z-Library returned an invalid download link"))?;
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into();

    for _ in 0..=5 {
        ensure!(
            url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
            "Z-Library download requires an HTTPS URL without credentials"
        );
        let mut request = agent
            .get(url.as_str())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::REFERER, origin.as_str());
        // Same-origin links can require the session cookie. A signed CDN URL carries its own access.
        if url.origin() == origin.origin() {
            request = request.header(header::COOKIE, session_cookie(session));
        }
        let mut response = request.call().context("request Z-Library download")?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .context("Z-Library download redirect has no location")?;
            url = url
                .join(location)
                .map_err(|_| anyhow::anyhow!("Z-Library returned an invalid download redirect"))?;
            continue;
        }
        ensure!(
            status == StatusCode::OK,
            "Z-Library download returned HTTP {status}"
        );
        ensure!(
            !matches!(
                response.body().mime_type(),
                Some("text/html" | "application/xhtml+xml" | "application/json")
            ),
            "Z-Library returned a web page or API response in place of a file"
        );

        let filename = download_filename(response.headers(), &url);
        let extension = filename
            .as_deref()
            .and_then(|name| Path::new(name).extension())
            .and_then(|extension| extension.to_str())
            .filter(|extension| !extension.is_empty())
            .map(str::to_ascii_lowercase);
        let total = response.body().content_length();
        let bytes = read_download(response.body_mut().as_reader(), total, progress)
            .context("read Z-Library download")?;
        ensure!(!bytes.is_empty(), "Z-Library returned an empty file");
        return Ok(Download {
            bytes,
            filename,
            extension,
        });
    }
    bail!("too many Z-Library download redirects")
}

pub fn read_download(
    mut reader: impl Read,
    total: Option<u64>,
    mut progress: impl FnMut(DownloadProgress),
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 32 * 1024];
    progress(DownloadProgress { received: 0, total });
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        bytes.extend_from_slice(&buffer[..count]);
        progress(DownloadProgress {
            received: bytes.len() as u64,
            total,
        });
    }
    Ok(bytes)
}

pub fn profile(domain: &str, session: &Session) -> Result<Account> {
    let account: Profile = eapi(domain, Some(session), "/eapi/user/profile", None)?;
    Ok(account.into())
}

/// 书店账号的资料。邮箱和名字没在接口上实测过，公开客户端里有，所以都可能没有。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub email: Option<String>,
    pub name: Option<String>,
    pub quota: DownloadQuota,
}

impl Account {
    pub fn from_json(body: &[u8]) -> Result<Self> {
        decode_response::<Profile>(body, StatusCode::OK).map(Into::into)
    }
}

#[derive(Deserialize)]
struct Profile {
    user: ProfileUser,
}

#[derive(Deserialize)]
struct ProfileUser {
    #[serde(default, deserialize_with = "optional_text")]
    email: Option<String>,
    #[serde(default, deserialize_with = "optional_display_text")]
    name: Option<String>,
    downloads_today: Option<Number<u32>>,
    downloads_limit: Option<Number<u32>>,
    #[serde(rename = "dailyDownloadsCount")]
    daily_downloads_count: Option<Number<u32>>,
    #[serde(rename = "dailyDownloadLimit")]
    daily_download_limit: Option<Number<u32>>,
}

impl From<Profile> for Account {
    fn from(profile: Profile) -> Self {
        let user = profile.user;
        Account {
            email: user.email,
            name: user.name,
            quota: DownloadQuota {
                daily_used: user
                    .downloads_today
                    .and_then(Number::value)
                    .or_else(|| user.daily_downloads_count.and_then(Number::value)),
                daily_limit: user
                    .downloads_limit
                    .and_then(Number::value)
                    .or_else(|| user.daily_download_limit.and_then(Number::value)),
            },
        }
    }
}

fn eapi_books(domain: &str, session: Option<&Session>, path: &str) -> Result<Vec<BookSummary>> {
    #[derive(Deserialize)]
    struct Books {
        books: Vec<BookSummary>,
    }

    let response: Books = eapi(domain, session, path, None)?;
    Ok(response.books)
}

fn book_path(id: u64, hash: &str) -> Result<String> {
    ensure!(
        id > 0
            && !hash.is_empty()
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "invalid Z-Library book ID or hash"
    );
    Ok(format!("/eapi/book/{id}/{hash}"))
}

fn store_origin(domain: &str) -> Result<Url> {
    let origin = Url::parse(domain).context("invalid Z-Library origin")?;
    ensure!(
        origin.scheme() == "https"
            && origin.host().is_some()
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.path() == "/"
            && origin.query().is_none()
            && origin.fragment().is_none(),
        "Z-Library domain must be an HTTPS origin"
    );
    Ok(origin)
}

fn session_cookie(session: &Session) -> String {
    format!(
        "remix_userid={}; remix_userkey={}",
        session.user_id, session.user_key
    )
}

fn eapi<T: DeserializeOwned>(
    domain: &str,
    session: Option<&Session>,
    path: &str,
    form: Option<&[(&str, Cow<'_, str>)]>,
) -> Result<T> {
    let url = store_origin(domain)?.join(path)?;
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .http_status_as_error(false)
        // Redirects could replay the login form or the custom session headers on another origin.
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    let mut request = Request::builder()
        .uri(url.as_str())
        .header(header::ACCEPT, "application/json")
        .header("source", "ios");
    if let Some(session) = session {
        request = request
            .header("remix-userid", &session.user_id)
            .header("remix-userkey", &session.user_key)
            .header(header::COOKIE, session_cookie(session));
    }
    let body = if let Some(form) = form {
        request = request
            .method(Method::POST)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form.iter().map(|(name, value)| (*name, value.as_ref())))
            .finish()
    } else {
        String::new()
    };
    let mut response = agent
        .run(request.body(body).context("build Z-Library request")?)
        .with_context(|| format!("request Z-Library {path}"))?;
    let status = response.status();
    let body = response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_vec()
        .with_context(|| format!("read Z-Library {path} (HTTP {status})"))?;
    decode_response(&body, status).with_context(|| format!("Z-Library {path}"))
}

fn decode_response<T: DeserializeOwned>(body: &[u8], status: StatusCode) -> Result<T> {
    #[derive(Deserialize)]
    struct Envelope {
        success: u8,
        error: Option<String>,
    }

    let envelope: Envelope = serde_json::from_slice(body)
        .with_context(|| format!("invalid EAPI response (HTTP {status})"))?;
    if envelope.success != 1 || !status.is_success() {
        let message = envelope.error.as_deref().unwrap_or("request rejected");
        bail!("{message} (HTTP {status})");
    }
    serde_json::from_slice(body).context("decode EAPI response data")
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Number<T> {
    Numeric(T),
    Text(String),
}

impl<T: FromStr> Number<T> {
    fn value(self) -> Option<T> {
        match self {
            Self::Numeric(value) => Some(value),
            Self::Text(text) => text.trim().parse().ok(),
        }
    }
}

fn optional_number<'de, D: Deserializer<'de>, T: Deserialize<'de> + FromStr>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Ok(Option::<Number<T>>::deserialize(deserializer)?.and_then(Number::value))
}

fn book_id<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<u64, D::Error> {
    Number::<u64>::deserialize(deserializer)?
        .value()
        .filter(|id| *id > 0)
        .ok_or_else(|| serde::de::Error::custom("invalid Z-Library book ID"))
}

fn rating<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<f32>, D::Error> {
    // 没人评过分的书接口给 0，当作没有评分，不显示成"★ 0.0"。
    Ok(optional_number(deserializer)?.filter(|rating: &f32| rating.is_finite() && *rating > 0.0))
}

fn optional_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.filter(|text| !text.trim().is_empty()))
}

fn display_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    Ok(decode_entities(text))
}

fn optional_display_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    Ok(optional_text(deserializer)?.map(decode_entities))
}

fn decode_entities(text: String) -> String {
    match quick_xml::escape::unescape(&text) {
        Ok(Cow::Owned(decoded)) => decoded,
        _ => text,
    }
}

fn next_page<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u32>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Next {
        Page(u32),
        End(bool),
    }

    match Next::deserialize(deserializer)? {
        Next::Page(page) => Ok(Some(page)),
        Next::End(false) => Ok(None),
        Next::End(true) => Err(serde::de::Error::custom("invalid EAPI next page")),
    }
}

fn download_filename(headers: &header::HeaderMap, url: &Url) -> Option<String> {
    let mut quoted = false;
    let mut escaped = false;
    let mut filename = None;
    let mut encoded_filename = None;
    if let Some(disposition) = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
    {
        let parameters = disposition.split(|character| {
            if escaped {
                escaped = false;
                return false;
            }
            if character == '"' {
                quoted = !quoted;
            }
            escaped = quoted && character == '\\';
            character == ';' && !quoted
        });
        for parameter in parameters.skip(1) {
            let Some((name, value)) = parameter.trim().split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            if name.eq_ignore_ascii_case("filename*")
                && let Some((charset, rest)) = value.split_once('\'')
                && charset.eq_ignore_ascii_case("utf-8")
                && let Some((_, encoded)) = rest.split_once('\'')
                && let Ok(decoded) = percent_decode_str(encoded).decode_utf8()
            {
                encoded_filename = safe_basename(&decoded);
            } else if name.eq_ignore_ascii_case("filename") {
                filename = safe_basename(&value.replace("\\\"", "\""));
            }
        }
    }
    encoded_filename.or(filename).or_else(|| {
        let segment = url.path_segments()?.next_back()?;
        let decoded = percent_decode_str(segment).decode_utf8().ok()?;
        let name = safe_basename(&decoded)?;
        Path::new(&name).extension()?;
        Some(name)
    })
}

fn safe_basename(name: &str) -> Option<String> {
    let mut name: String = name
        .rsplit(['/', '\\'])
        .next()?
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    name = name.trim().to_owned();
    (!matches!(name.as_str(), "" | "." | "..")).then_some(name)
}
