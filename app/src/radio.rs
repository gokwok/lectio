use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, Thread};
use std::time::{Duration, Instant, SystemTime};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use gpui::{Context, Task};
use lectio_core::radio::{self, Broadcast, Source, Station};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_av_foundation::{
    AVMetadataIdentifierIcyMetadataStreamTitle, AVPlayer, AVPlayerItem,
    AVPlayerItemDidPlayToEndTimeNotification, AVPlayerItemFailedToPlayToEndTimeNotification,
    AVPlayerItemMetadataOutput, AVPlayerItemMetadataOutputPushDelegate,
    AVPlayerItemOutputPushDelegate, AVPlayerItemStatus, AVPlayerItemTrack,
    AVPlayerTimeControlStatus, AVTimedMetadataGroup,
};
use objc2_avf_audio::{AVAudioSession, AVAudioSessionCategoryPlayback};
use objc2_foundation::{
    NSArray, NSNotification, NSNotificationCenter, NSOperationQueue, NSString, NSURL,
};
use rand::seq::SliceRandom;
use url::Url;

use crate::appearance::RadioStyle;
use crate::localization::{tr, tr_numbers};
use crate::shell::{Shell, ShellEvent};
use crate::tabs;

mod tuner;
mod websdr;

#[derive(Clone, Debug)]
pub enum Event {
    Select(&'static Station),
    /// CD 机和收音机直接开播，不弹播放页。
    Play(&'static Station),
    ShowPlayer,
    Toggle,
    SetPlaying(bool),
    Close,
    MotionChanged,
    StyleChanged,
    Approach(Option<&'static Station>),
    Prepared(&'static Station, Vec<Url>),
    ItemEnded {
        item: u64,
        finished: bool,
    },
    Metadata {
        item: u64,
        title: Option<String>,
    },
}

fn emit(event: Event) {
    tabs::emit(ShellEvent::Radio(event));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Playing,
    Paused,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub station: &'static Station,
    pub status: Status,
    pub wants_play: bool,
    pub title: Option<String>,
}

fn is_playlist(url: &Url) -> bool {
    url.path().ends_with(".m3u8") || url.path().ends_with("/hls")
}

struct Standby {
    station: &'static Station,
    urls: Vec<Url>,
    stream: Option<tuner::Stream>,
    _expiry: Task<()>,
}

pub struct Radio {
    standby: Option<Standby>,
    stream: Option<tuner::Stream>,
    stream_frames: isize,
    player: Retained<AVPlayer>,
    sound: Arc<tuner::Sound>,
    snapshot: Option<Snapshot>,
    selection: u64,
    item: u64,
    urls: Vec<Url>,
    pending: VecDeque<Url>,
    last_url: Option<Url>,
    loading: bool,
    dubbing: bool,
    last_progress: Instant,
    seconds: f64,
    observer_tokens: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    metadata: Option<Retained<MetadataDelegate>>,
    relay: Option<LiveRelay>,
    websdr: Option<websdr::Playback>,
    broadcast: Option<Broadcast>,
    clock: Option<Task<()>>,
    #[cfg(debug_assertions)]
    last_log: Option<(Instant, String)>,
}

impl Radio {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let player = unsafe { AVPlayer::new(mtm) };
        Self {
            standby: None,
            stream: None,
            stream_frames: 0,
            sound: Arc::new(tuner::Sound::new(&player)),
            player,
            snapshot: None,
            selection: 0,
            item: 0,
            urls: Vec::new(),
            pending: VecDeque::new(),
            last_url: None,
            loading: false,
            dubbing: false,
            last_progress: Instant::now(),
            seconds: 0.0,
            observer_tokens: Vec::new(),
            metadata: None,
            relay: None,
            websdr: None,
            broadcast: None,
            clock: None,
            #[cfg(debug_assertions)]
            last_log: None,
        }
    }

    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    pub fn handle(&mut self, event: Event, cx: &mut Context<Shell>) {
        match event {
            Event::Select(station) | Event::Play(station) => match &self.snapshot {
                Some(snapshot) if snapshot.station == station => self.set_playing(true, cx),
                _ => self.select(station, cx),
            },
            Event::Approach(station) => self.approach(station, cx),
            Event::Prepared(station, urls) => {
                let Some(standby) = self.standby.as_mut().filter(|s| s.station == station) else {
                    return;
                };
                let Some(url) = urls.first() else { return };
                if url.scheme() != "https" || is_playlist(url) {
                    return;
                }
                let Some(address) = NSURL::URLWithString(&NSString::from_str(url.as_str())) else {
                    return;
                };
                standby.stream = Some(tuner::Stream::new(&self.sound, &address));
                standby.urls = urls;
            }
            Event::Toggle => {
                if let Some(snapshot) = &self.snapshot {
                    self.set_playing(!snapshot.wants_play, cx);
                }
            }
            Event::SetPlaying(playing) => self.set_playing(playing, cx),
            Event::Close => self.close(),
            Event::ItemEnded { item, finished } if item == self.item => {
                self.finish_item(finished);
            }
            Event::Metadata { item, title } if item == self.item => {
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.title = title;
                }
            }
            _ => {}
        }
    }

    fn approach(&mut self, station: Option<&'static Station>, cx: &mut Context<Shell>) {
        let Some(station) = station else {
            self.standby = None;
            return;
        };
        if self.dubbing
            || !matches!(station.source, Source::Stream(_))
            || self
                .snapshot
                .as_ref()
                .is_none_or(|s| !s.wants_play || s.station == station)
            || self.standby.as_ref().is_some_and(|s| s.station == station)
        {
            return;
        }
        let expiry = cx.spawn(async move |_, cx| {
            let urls = cx
                .background_executor()
                .spawn(async move { radio::resolve(station.source) })
                .await;
            if let Ok(urls) = urls {
                emit(Event::Prepared(station, urls));
            }
            cx.background_executor().timer(Duration::from_secs(5)).await;
            emit(Event::Approach(None));
        });
        self.standby = Some(Standby {
            station,
            urls: Vec::new(),
            stream: None,
            _expiry: expiry,
        });
    }

    fn select(&mut self, station: &'static Station, cx: &mut Context<Shell>) {
        self.clear_item();
        self.selection += 1;
        self.snapshot = Some(Snapshot {
            station,
            status: if self.dubbing {
                Status::Paused
            } else {
                Status::Connecting
            },
            wants_play: true,
            title: None,
        });
        self.urls.clear();
        self.pending.clear();
        self.last_url = None;
        self.seconds = 0.0;
        self.broadcast = None;
        self.loading = matches!(station.source, Source::Stream(_) | Source::Archive(_));
        if let Some(slot) = self
            .standby
            .as_ref()
            .filter(|s| s.station == station && s.stream.is_some())
        {
            let urls = slot.urls.clone();
            self.resolved(self.selection, Ok(urls));
        } else if self.loading {
            self.standby = None;
            let selection = self.selection;
            let work = cx
                .background_executor()
                .spawn(async move { radio::resolve(station.source) });
            cx.spawn(async move |shell, cx| {
                let result = work.await;
                let _ = shell.update(cx, |shell, _| shell.radio_resolved(selection, result));
            })
            .detach();
        } else {
            self.standby = None;
            self.apply_playback();
        }
        self.start_clock(cx);
    }

    pub fn resolved(&mut self, selection: u64, urls: anyhow::Result<Vec<Url>>) {
        if self.selection != selection {
            return;
        }
        self.loading = false;
        match urls {
            Ok(urls) => {
                self.urls = urls;
                self.refill();
                self.next_item();
            }
            Err(error) => {
                #[cfg(debug_assertions)]
                eprintln!("[FM] resolve failed: {error:#}");
                #[cfg(not(debug_assertions))]
                let _ = error;
                self.interrupt();
            }
        }
    }

    fn refill(&mut self) {
        let mut urls = self.urls.clone();
        if self.is_archive() {
            urls.shuffle(&mut rand::rng());
            if urls.len() > 1 && urls.first() == self.last_url.as_ref() {
                urls.rotate_left(1);
            }
        }
        self.pending = urls.into();
    }

    fn is_archive(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| matches!(snapshot.station.source, Source::Archive(_)))
    }

    /// 长按迷你条选「关闭音频播放器」：停播、忘掉这个台，锁屏卡片和迷你条一起收掉。
    fn close(&mut self) {
        self.standby = None;
        self.clear_item();
        self.selection += 1;
        self.snapshot = None;
        self.loading = false;
        self.urls.clear();
        self.pending.clear();
        self.last_url = None;
        self.broadcast = None;
        self.clock = None;
    }

    fn clear_item(&mut self) {
        self.stream = None;
        self.stream_frames = 0;
        self.item += 1;
        if let Some(websdr) = &self.websdr {
            websdr.stop();
        }
        unsafe {
            self.player.pause();
            let notifications = NSNotificationCenter::defaultCenter();
            for token in self.observer_tokens.drain(..) {
                notifications.removeObserver(token.as_ref());
            }
            self.player.replaceCurrentItemWithPlayerItem(None);
        }
        self.metadata = None;
        self.relay = None;
    }

    fn next_item(&mut self) {
        self.open_item(true);
    }

    fn open_item(&mut self, allow_stream: bool) {
        self.clear_item();
        let Some(url) = self.pending.pop_front() else {
            self.interrupt();
            return;
        };
        let ready = self
            .standby
            .take()
            .filter(|slot| {
                self.snapshot
                    .as_ref()
                    .is_some_and(|s| slot.station == s.station)
                    && slot.urls.first() == Some(&url)
            })
            .and_then(|slot| slot.stream);
        let live = allow_stream
            && !is_playlist(&url)
            && !self.is_archive()
            && RadioStyle::stored() == RadioStyle::Tuner;
        let mut playback_url = url.as_str().to_owned();
        // URLSession 不享受播放器的媒体 ATS 例外，AVPlayer 本身也不能直连 HTTP 裸 IP。
        if url.scheme() == "http"
            && (live || matches!(url.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_))))
        {
            let Ok((relay, local_url)) = LiveRelay::new(url.clone()) else {
                self.interrupt();
                return;
            };
            self.relay = Some(relay);
            playback_url = local_url;
        }
        let Some(address) = NSURL::URLWithString(&NSString::from_str(&playback_url)) else {
            self.interrupt();
            return;
        };
        self.last_url = Some(url);
        self.seconds = 0.0;
        #[cfg(debug_assertions)]
        {
            self.last_log = None;
            if let Some(snapshot) = &self.snapshot {
                eprintln!(
                    "[FM] station={} item={} opened",
                    snapshot.station.id, self.item
                );
            }
        }
        if live {
            #[cfg(debug_assertions)]
            if ready.is_some() {
                eprintln!("[FM] using pre-tuned stream");
            }
            self.stream = Some(ready.unwrap_or_else(|| tuner::Stream::new(&self.sound, &address)));
            self.apply_playback();
            return;
        }
        let item = unsafe { AVPlayerItem::playerItemWithURL(&address, self.player.mtm()) };
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.title = None;
            if !matches!(snapshot.station.source, Source::Archive(_)) {
                self.metadata = attach_metadata(&item, self.item);
            }
        }
        for (name, finished) in unsafe {
            [
                (AVPlayerItemDidPlayToEndTimeNotification, true),
                (AVPlayerItemFailedToPlayToEndTimeNotification, false),
            ]
        } {
            let id = self.item;
            let callback = RcBlock::new(move |_: NonNull<NSNotification>| {
                emit(Event::ItemEnded { item: id, finished });
            });
            self.observer_tokens.push(unsafe {
                NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                    Some(name),
                    Some(&item),
                    Some(&NSOperationQueue::mainQueue()),
                    &callback,
                )
            });
        }
        self.sound.attach(&item);
        unsafe { self.player.replaceCurrentItemWithPlayerItem(Some(&item)) };
        self.apply_playback();
    }

    pub fn style_changed(&mut self) {
        self.standby = None;
        self.sound.style_changed();
        if self.snapshot.as_ref().is_some_and(|s| {
            matches!(s.station.source, Source::Stream(_)) && s.status != Status::Interrupted
        }) && !self.loading
            && let Some(url) = self.last_url.clone()
            && !is_playlist(&url)
            && self.stream.is_some() != (RadioStyle::stored() == RadioStyle::Tuner)
        {
            self.pending.push_front(url);
            self.next_item();
        }
    }

    fn finish_item(&mut self, finished: bool) {
        #[cfg(debug_assertions)]
        if let Some(snapshot) = &self.snapshot {
            let error = unsafe { self.player.currentItem().and_then(|item| item.error()) };
            eprintln!(
                "[FM] station={} item={} finished={finished} currentTime={:.2} error={error:?}",
                snapshot.station.id, self.item, self.seconds
            );
        }
        if finished && self.is_archive() && self.pending.is_empty() {
            self.refill();
        }
        self.next_item();
    }

    fn interrupt(&mut self) {
        self.standby = None;
        self.clock = None;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.status = Status::Interrupted;
            snapshot.wants_play = false;
        }
    }

    fn set_playing(&mut self, playing: bool, cx: &mut Context<Shell>) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if playing && snapshot.status == Status::Interrupted {
            let station = snapshot.station;
            self.select(station, cx);
            return;
        }
        if snapshot.wants_play == playing {
            return;
        }
        snapshot.wants_play = playing;
        #[cfg(debug_assertions)]
        eprintln!(
            "[FM] station={} item={} requested_playing={playing} currentTime={:.2}",
            snapshot.station.id, self.item, self.seconds
        );
        self.apply_playback();
        if playing {
            self.start_clock(cx);
        } else {
            self.clock = None;
        }
    }

    pub fn set_dubbing(&mut self, dubbing: bool) {
        if self.dubbing == dubbing {
            return;
        }
        self.dubbing = dubbing;
        #[cfg(debug_assertions)]
        if let Some(snapshot) = &self.snapshot {
            eprintln!(
                "[FM] station={} item={} dubbing={dubbing} currentTime={:.2}",
                snapshot.station.id, self.item, self.seconds
            );
        }
        self.apply_playback();
    }

    fn apply_playback(&mut self) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if snapshot.status == Status::Interrupted {
            return;
        }
        self.last_progress = Instant::now();
        if self.dubbing || !snapshot.wants_play {
            self.standby = None;
            if let Some(websdr) = &self.websdr {
                websdr.stop();
            }
            if self.stream.take().is_some() {
                self.relay = None;
            }
            unsafe { self.player.pause() };
            snapshot.status = Status::Paused;
            return;
        }
        snapshot.status = Status::Connecting;
        if self.loading {
            return;
        }
        unsafe {
            let session = AVAudioSession::sharedInstance();
            if let Some(category) = AVAudioSessionCategoryPlayback {
                let _ = session.setCategory_error(category);
            }
            let _ = session.setActive_error(true);
        }
        if let Some(stream) = &self.stream {
            stream.play();
            return;
        }
        if matches!(snapshot.station.source, Source::Stream(_))
            && unsafe { self.player.currentItem().is_none() }
            && let Some(url) = self.last_url.clone()
        {
            self.pending.push_front(url);
            self.next_item();
            return;
        }
        match snapshot.station.source {
            Source::Archive(_) | Source::Stream(_) => unsafe { self.player.play() },
            Source::WebSdr { .. } | Source::NumbersSchedule => {
                self.broadcast = None;
                snapshot.title = None;
                self.websdr = Some(websdr::Playback::start(
                    snapshot.station,
                    self.websdr.take(),
                    self.sound.clone(),
                ));
            }
        }
    }

    fn start_clock(&mut self, cx: &mut Context<Shell>) {
        if self.clock.is_some() {
            return;
        }
        self.clock = Some(cx.spawn(async move |shell, cx| {
            let mut delay = 100;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let Ok(connecting) = shell.update(cx, |shell, _| shell.radio_tick()) else {
                    break;
                };
                delay = if connecting { 100 } else { 500 };
            }
        }));
    }

    pub fn tick(&mut self, #[cfg(debug_assertions)] location: &str) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if !snapshot.wants_play || self.loading || self.dubbing {
            return;
        }
        if matches!(
            snapshot.station.source,
            Source::WebSdr { .. } | Source::NumbersSchedule
        ) {
            if let Some(websdr) = &self.websdr {
                for update in websdr.updates.try_iter() {
                    match update {
                        websdr::Update::Broadcast(broadcast) => self.broadcast = Some(broadcast),
                        websdr::Update::Status(status) => snapshot.status = status,
                    }
                }
            }
            if let Some(broadcast) = &self.broadcast {
                let timing = match broadcast.starts.duration_since(SystemTime::now()) {
                    Ok(remaining) if !remaining.is_zero() => {
                        let minutes = remaining.as_nanos().div_ceil(60_000_000_000) as usize;
                        tr_numbers("Starts in {0} min", &[minutes])
                    }
                    _ => tr("On air"),
                };
                snapshot.title = Some(format!(
                    "{} · {} kHz {} · {timing}",
                    broadcast.station, broadcast.khz, broadcast.mode
                ));
            }
            if snapshot.status == Status::Interrupted {
                self.interrupt();
            }
            return;
        }
        if let Some(stream) = &self.stream {
            let (frames, title) = stream.progress();
            let now = Instant::now();
            if frames < 0
                || (frames == self.stream_frames
                    && now.duration_since(self.last_progress) > Duration::from_secs(7))
            {
                #[cfg(debug_assertions)]
                eprintln!(
                    "[FM] native stream fallback station={} frames={frames}",
                    snapshot.station.id
                );
                if let Some(url) = self.last_url.clone() {
                    self.pending.push_front(url);
                }
                self.open_item(false);
                return;
            }
            if frames > self.stream_frames {
                self.stream_frames = frames;
                self.last_progress = now;
                snapshot.status = Status::Playing;
            } else if now.duration_since(self.last_progress) > Duration::from_secs(1) {
                snapshot.status = Status::Connecting;
            }
            snapshot.title = title;
            return;
        }
        let Some(item) = (unsafe { self.player.currentItem() }) else {
            return;
        };
        let (failed, playing, seconds) = unsafe {
            (
                item.status() == AVPlayerItemStatus::Failed,
                self.player.timeControlStatus() == AVPlayerTimeControlStatus::Playing,
                self.player.currentTime().seconds(),
            )
        };
        let now = Instant::now();
        if seconds.is_finite() && seconds > self.seconds {
            self.last_progress = now;
            self.seconds = seconds;
        }
        if failed || now.duration_since(self.last_progress) >= Duration::from_secs(12) {
            self.finish_item(false);
            return;
        }
        snapshot.status = if playing {
            Status::Playing
        } else {
            Status::Connecting
        };
        #[cfg(debug_assertions)]
        if playing
            && seconds.is_finite()
            && self.last_log.as_ref().is_none_or(|(last, previous)| {
                now.duration_since(*last) >= Duration::from_secs(5) || previous != location
            })
        {
            eprintln!(
                "[FM] station={} item={} currentTime={seconds:.2} location={location}",
                snapshot.station.id, self.item
            );
            self.last_log = Some((now, location.to_owned()));
        }
    }

    pub fn update_now_playing(&self, now_playing: &mut crate::now_playing::NowPlaying) {
        let Some(snapshot) = &self.snapshot else {
            now_playing.clear();
            return;
        };
        now_playing.show(
            crate::now_playing::Source::Radio(snapshot.station.id),
            &tr(snapshot.station.name),
            snapshot.title.as_deref(),
            (snapshot.status != Status::Interrupted).then_some(snapshot.status == Status::Playing),
            !self.is_archive(),
            || cover::cover_still(snapshot.station),
        );
    }
}

impl Drop for Radio {
    fn drop(&mut self) {
        self.clear_item();
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = u64]
    struct MetadataDelegate;

    unsafe impl NSObjectProtocol for MetadataDelegate {}
    unsafe impl AVPlayerItemOutputPushDelegate for MetadataDelegate {}

    unsafe impl AVPlayerItemMetadataOutputPushDelegate for MetadataDelegate {
        #[unsafe(method(metadataOutput:didOutputTimedMetadataGroups:fromPlayerItemTrack:))]
        fn output(
            &self,
            _: &AVPlayerItemMetadataOutput,
            groups: &NSArray<AVTimedMetadataGroup>,
            _: Option<&AVPlayerItemTrack>,
        ) {
            let Some(group) = groups.lastObject() else {
                return;
            };
            let title = unsafe { group.items() }
                .firstObject()
                .and_then(|item| unsafe { item.stringValue() })
                .map(|title| title.to_string().trim().to_owned())
                .filter(|title| !title.is_empty());
            emit(Event::Metadata {
                item: *self.ivars(),
                title,
            });
        }
    }
);

fn attach_metadata(item: &AVPlayerItem, id: u64) -> Option<Retained<MetadataDelegate>> {
    let identifier = unsafe { AVMetadataIdentifierIcyMetadataStreamTitle }?;
    let allocated = MetadataDelegate::alloc().set_ivars(id);
    let delegate: Retained<MetadataDelegate> = unsafe { msg_send![super(allocated), init] };
    unsafe {
        let output = AVPlayerItemMetadataOutput::initWithIdentifiers(
            AVPlayerItemMetadataOutput::alloc(),
            Some(&NSArray::from_slice(&[identifier])),
        );
        output.setDelegate_queue(
            Some(ProtocolObject::from_ref(&*delegate)),
            Some(DispatchQueue::main()),
        );
        item.addOutput(&output);
    }
    Some(delegate)
}

struct LiveRelay {
    stopped: Arc<AtomicBool>,
    thread: Thread,
}

impl LiveRelay {
    fn new(upstream: Url) -> io::Result<(Self, String)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = format!("http://localhost:{}/live", listener.local_addr()?.port());
        let stopped = Arc::new(AtomicBool::new(false));
        let close = stopped.clone();
        let relay = thread::Builder::new()
            .name("FM stream".into())
            .spawn(move || {
                let agent = ureq::Agent::config_builder()
                    .max_redirects(0)
                    .timeout_connect(Some(Duration::from_secs(6)))
                    .timeout_per_read(Some(Duration::from_secs(8)))
                    .build()
                    .new_agent();
                while !close.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            let result = relay_audio(socket, &agent, &upstream, &close);
                            #[cfg(debug_assertions)]
                            if let Err(error) = &result {
                                eprintln!("[FM] live relay: {error:#}");
                            }
                            let _ = result;
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::park_timeout(Duration::from_millis(50));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok((
            Self {
                stopped,
                thread: relay.thread().clone(),
            },
            address,
        ))
    }
}

impl Drop for LiveRelay {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.thread.unpark();
    }
}

fn relay_audio(
    mut socket: TcpStream,
    agent: &ureq::Agent,
    upstream: &Url,
    stopped: &AtomicBool,
) -> anyhow::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut lines = BufReader::new(&socket).take(8192).lines();
    let Some(request) = lines.next().transpose()? else {
        return Ok(());
    };
    let mut words = request.split_whitespace();
    let method = words.next();
    if !matches!(method, Some("GET" | "HEAD")) || words.next() != Some("/live") {
        socket.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    }
    let mut metadata = false;
    for line in lines {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("icy-metadata")
            && value.trim() == "1"
        {
            metadata = true;
        }
    }
    let mut get = agent
        .get(upstream.as_str())
        .header("User-Agent", "AppleCoreMedia/1.0");
    if metadata {
        get = get.header("Icy-MetaData", "1");
    }
    let response = match get.call() {
        Ok(response) if response.status().is_success() => response,
        _ => {
            socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")?;
            return Ok(());
        }
    };
    socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n")?;
    for name in ["content-type", "icy-metaint"] {
        if let Some(value) = response.headers().get(name) {
            write!(socket, "{name}: {}\r\n", value.to_str()?)?;
        }
    }
    socket.write_all(b"\r\n")?;
    if method == Some("HEAD") {
        return Ok(());
    }

    let mut stream = response.into_body().into_reader();
    let mut buffer = [0; 8192];
    while !stopped.load(Ordering::Relaxed) {
        let length = stream.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        socket.write_all(&buffer[..length])?;
    }
    Ok(())
}

#[path = "radio/cover.rs"]
mod cover;
#[path = "radio/disc.rs"]
mod disc;
#[path = "radio/views.rs"]
pub mod views;
