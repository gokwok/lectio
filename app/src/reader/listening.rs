use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use gpui::{Context, Task};
use lectio_core::dubbing::Failure;
use lectio_core::flow::{Locator, load_chapter};
use lectio_core::listening::{self, Passage, SpokenPassage, Timeline};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class};
use objc2_avf_audio::{AVAudioPlayer, AVAudioPlayerDelegate};
use objc2_foundation::{NSData, NSError, NSString};
use objc2_ui_kit::{UIApplication, UIBackgroundTaskIdentifier, UIBackgroundTaskInvalid};

use super::Reader;
use crate::native::listening::{Command, Status};
use crate::shell::ShellEvent;
use crate::tabs;

pub(super) struct Listening {
    state: Option<State>,
    clock: Option<Task<()>>,
    requests: ListeningRequests,
    generation: u64,
    foreground: bool,
    background_position: Option<Locator>,
    background_task: Option<BackgroundTask>,
    media: bool,
}

#[derive(Clone)]
pub(crate) struct ListeningRequests {
    prepare: Arc<AtomicBool>,
    speech: Arc<AtomicBool>,
}

impl ListeningRequests {
    pub(crate) fn new() -> Self {
        Self {
            prepare: Arc::new(AtomicBool::new(false)),
            speech: Arc::new(AtomicBool::new(false)),
        }
    }
}

enum State {
    At(Option<Locator>),
    Setup(Option<Locator>),
    Active(Box<Session>),
}

struct Voice {
    key: String,
    id: String,
    model: String,
    director: Option<crate::dubbing::ListeningDirector>,
}

struct Session {
    voice: Arc<Voice>,
    current: Option<Segment>,
    ready: VecDeque<Segment>,
    next: NextPassage,
    speaking: Option<Request>,
    paused: bool,
    heard: Option<Locator>,
}

impl Session {
    fn needs_audio(&self) -> bool {
        const BUFFER_SECONDS: f64 = 30.0;
        const MAX_READY: usize = 6;
        let remaining = self.current.as_ref().map_or(0.0, |segment| {
            (segment.duration - unsafe { segment.audio.currentTime() }).max(0.0)
        });
        self.ready.len() < MAX_READY
            && remaining
                + self
                    .ready
                    .iter()
                    .map(|segment| segment.duration)
                    .sum::<f64>()
                < BUFFER_SECONDS
    }

    fn drained(&self) -> bool {
        self.current.is_none() && self.ready.is_empty() && self.speaking.is_none()
    }

    fn playback_failed(&mut self, request: Request) {
        self.current = None;
        self.ready.clear();
        self.speaking = None;
        self.next = NextPassage::Failed(request, Status::PlaybackError);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    at: Locator,
    first: bool,
}

enum NextPassage {
    Needed(Request),
    Loading(Request),
    Ready(Prepared),
    Failed(Request, Status),
    End,
}

struct Prepared {
    request: Request,
    passage: Passage,
    performed: Option<String>,
}

#[derive(PartialEq, Eq)]
enum Playback {
    Ready,
    Starting,
    Playing,
    Paused,
}

struct Segment {
    request: Request,
    audio: Retained<AVAudioPlayer>,
    duration: f64,
    delegate: Retained<ListeningCompletion>,
    timeline: Timeline,
    playback: Playback,
    stopped_at: Option<Instant>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AtomicU8]
    struct ListeningCompletion;

    unsafe impl NSObjectProtocol for ListeningCompletion {}

    unsafe impl AVAudioPlayerDelegate for ListeningCompletion {
        #[unsafe(method(audioPlayerDidFinishPlaying:successfully:))]
        fn finished(&self, _: &AVAudioPlayer, finished: bool) {
            self.ivars()
                .store(if finished { 1 } else { 2 }, Ordering::Release);
            DispatchQueue::main().exec_async(|| tabs::emit(ShellEvent::AdvanceListening));
        }

        #[unsafe(method(audioPlayerDecodeErrorDidOccur:error:))]
        fn decode_error(&self, _: &AVAudioPlayer, _: Option<&NSError>) {
            self.ivars().store(2, Ordering::Release);
            DispatchQueue::main().exec_async(|| tabs::emit(ShellEvent::AdvanceListening));
        }
    }
);

impl Segment {
    fn new(request: Request, spoken: SpokenPassage) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let data = NSData::with_bytes(&spoken.audio);
        let audio =
            unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }.ok()?;
        let delegate: Retained<ListeningCompletion> = unsafe {
            objc2::msg_send![
                super(ListeningCompletion::alloc(mtm).set_ivars(AtomicU8::new(0))),
                init
            ]
        };
        unsafe {
            audio.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            audio.prepareToPlay()
        }
        .then_some(Self {
            request,
            duration: unsafe { audio.duration() },
            audio,
            delegate,
            timeline: spoken.timeline,
            playback: Playback::Ready,
            stopped_at: None,
        })
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        unsafe { self.audio.stop() };
    }
}

impl Listening {
    pub(super) fn new(requests: ListeningRequests, foreground: bool) -> Self {
        Self {
            state: None,
            clock: None,
            requests,
            generation: 0,
            foreground,
            background_position: None,
            background_task: None,
            media: false,
        }
    }

    pub(super) fn anchor(&self) -> Option<Locator> {
        match &self.state {
            Some(State::Active(session)) => session.heard,
            _ => None,
        }
    }

    pub(super) fn layout_target(&self, needs_layout: impl Fn(usize) -> bool) -> Option<usize> {
        let Some(State::Active(session)) = &self.state else {
            return None;
        };
        session
            .current
            .iter()
            .chain(&session.ready)
            .filter_map(|segment| segment.timeline.first().map(|(at, _)| at.spine_index))
            .find(|&spine| needs_layout(spine))
    }

    pub(super) fn status(&self) -> Option<Status> {
        Some(match self.state.as_ref()? {
            State::At(_) => Status::Paused,
            State::Setup(_) => Status::Setup,
            State::Active(session) => match (&session.current, &session.next) {
                (_, NextPassage::Failed(_, error)) if session.drained() => *error,
                _ if session.paused => Status::Paused,
                (Some(segment), _) if segment.playback == Playback::Playing => Status::Playing,
                _ if session.heard.is_some() => Status::Buffering,
                _ => Status::Preparing,
            },
        })
    }
}

impl Reader {
    fn listening_start_at(&self) -> Locator {
        if self.back.is_some() && self.listening_visible(self.anchor) {
            return self.anchor;
        }
        self.visible_pages()
            .into_iter()
            .find_map(|(at, _, dy)| {
                let line = self.page(at)?.lines.iter().find(|line| {
                    line.start < line.end && (!self.scrolling || self.in_view(dy, line))
                })?;
                Some(Locator {
                    spine_index: at.spine,
                    char_offset: line.start,
                })
            })
            .unwrap_or(self.anchor)
    }

    fn listening_visible(&self, locator: Locator) -> bool {
        self.visible_pages().into_iter().any(|(at, _, dy)| {
            at.spine == locator.spine_index
                && self.page(at).is_some_and(|page| {
                    (page.start..page.end).contains(&locator.char_offset)
                        && (!self.scrolling
                            || page.lines.iter().any(|line| {
                                (line.start..line.end).contains(&locator.char_offset)
                                    && self.in_view(dy, line)
                            }))
                })
        })
    }

    pub(super) fn listening_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Open => {
                if self.listening.state.is_none() {
                    self.set_overlay(super::Overlay::None);
                    self.start_listening(self.listening_start_at(), cx);
                }
            }
            Command::Play => match self.listening.state.as_mut() {
                Some(State::At(at)) => {
                    let at = *at;
                    self.start_listening(at.unwrap_or_else(|| self.listening_start_at()), cx);
                }
                Some(State::Active(session)) => {
                    session.paused = false;
                    if let NextPassage::Failed(request, _) = session.next
                        && session.drained()
                    {
                        session.next = NextPassage::Needed(request);
                    }
                    self.drive_listening(cx);
                    self.listening_clock(cx);
                }
                _ => {}
            },
            Command::Pause => self.pause_listening(),
            Command::Stop => self.end_listening(),
            Command::Settings => {
                if let Some(State::Setup(at)) = self.listening.state {
                    self.listening.state = Some(State::At(at));
                    crate::dubbing::open_voice_settings(crate::dubbing::Pages {
                        library: self.library_path.clone(),
                        background: cx.background_executor().clone(),
                        foreground: cx.foreground_executor().clone(),
                        changed: std::rc::Rc::new(|| {}),
                    });
                }
            }
        }
        cx.notify();
    }

    fn start_listening(&mut self, at: Locator, cx: &mut Context<Self>) {
        let settings = crate::dubbing::stored_settings(&self.library_path);
        let director = crate::dubbing::ListeningDirector::configured(&settings);
        let (Some(key), Some(id)) = (crate::dubbing::voice_key(), settings.voice_id) else {
            self.listening.state = Some(State::Setup(Some(at)));
            if std::mem::take(&mut self.listening.media) {
                tabs::emit(ShellEvent::ListeningChanged);
            }
            return;
        };
        self.dubbing = None;
        self.following = None;
        crate::dubbing::close();
        self.scroll.velocity = 0.0;
        self.listening.generation += 1;
        self.listening.state = Some(State::Active(Box::new(Session {
            voice: Arc::new(Voice {
                key,
                id,
                model: settings.voice_model,
                director,
            }),
            current: None,
            ready: VecDeque::new(),
            next: NextPassage::Needed(Request { at, first: true }),
            speaking: None,
            paused: false,
            heard: None,
        })));
        tabs::emit(ShellEvent::ReadingActivity);
        self.drive_listening(cx);
        self.listening_clock(cx);
    }

    fn listening_clock(&mut self, cx: &mut Context<Self>) {
        if self.listening.clock.is_some() {
            return;
        }
        self.listening.clock = Some(cx.spawn(async move |reader, cx| {
            let mut delay = Duration::from_millis(35);
            loop {
                cx.background_executor().timer(delay).await;
                let keep = reader.update(cx, |reader, cx| {
                    reader.drive_listening(cx);
                    let keep = matches!(
                        &reader.listening.state,
                        Some(State::Active(session)) if !session.paused
                            && (!session.drained() || !matches!(session.next, NextPassage::Failed(..)))
                    );
                    if !keep {
                        reader.listening.clock = None;
                    }
                    delay =
                        Duration::from_millis(if reader.listening.foreground { 35 } else { 250 });
                    keep
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        }));
    }

    pub(crate) fn drive_listening(&mut self, cx: &mut Context<Self>) {
        let Some(State::Active(session)) = self.listening.state.as_ref() else {
            return;
        };
        if session.paused {
            return;
        }
        let previous = self.listening.status();
        let Some(State::Active(mut session)) = self.listening.state.take() else {
            return;
        };
        let mut changed = false;
        let foreground = self.listening.foreground;
        let interacting = foreground
            && (self.turn.drag.is_some() || self.scrub_page.is_some() || self.curl_in_flight());
        let changing_layout =
            foreground && (self.shown_generation != self.generation || self.restyle.is_some());

        if let Some(segment) = session.current.as_mut()
            && segment.playback == Playback::Playing
        {
            let completed = match segment.delegate.ivars().swap(0, Ordering::AcqRel) {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            };
            let playing = unsafe { segment.audio.isPlaying() };
            let spoken = match completed {
                Some(true) => segment.timeline.last(),
                None if playing => segment.timeline.at(unsafe { segment.audio.currentTime() }),
                _ => None,
            };
            if let Some((at, sentence)) = spoken {
                session.heard = Some(at);
                if !foreground {
                    self.listening.background_position = Some(at);
                    if completed == Some(true) {
                        self.save_listening_position(Some(at));
                    }
                }
                let span = Some((sentence.spine_index(), sentence.range()));
                if self.following != span {
                    self.following = span;
                    changed = true;
                }
                if foreground
                    && !interacting
                    && !changing_layout
                    && self.pages(at.spine_index).is_some()
                    && !self.listening_visible(at)
                {
                    self.relocate(at);
                    changed = true;
                }
            }
            match completed {
                Some(true) => session.current = None,
                Some(false) => {
                    let request = segment.request;
                    session.playback_failed(request);
                    self.listening.generation += 1;
                }
                None if !playing => {
                    // The player can stop reporting playback before it delivers the finish callback.
                    let stopped_at = segment.stopped_at.get_or_insert_with(Instant::now);
                    if stopped_at.elapsed() >= Duration::from_millis(250) {
                        session.paused = true;
                        segment.playback = Playback::Paused;
                        self.save_listening_position(session.heard);
                    }
                }
                None if changing_layout
                    || foreground
                        && spoken.is_some_and(|(at, _)| self.pages(at.spine_index).is_none()) =>
                {
                    unsafe { segment.audio.pause() };
                    segment.playback = Playback::Paused;
                }
                None => {
                    segment.stopped_at = None;
                }
            }
        }

        if session.current.is_none() {
            session.current = session.ready.pop_front();
        }
        if !session.paused
            && !interacting
            && !changing_layout
            && let Some(segment) = session.current.as_mut()
            && matches!(segment.playback, Playback::Ready | Playback::Paused)
            && let Some((at, _)) = segment
                .timeline
                .at(unsafe { segment.audio.currentTime() })
                .or_else(|| segment.timeline.first())
            && (!foreground || self.pages(at.spine_index).is_some())
        {
            segment.playback = Playback::Starting;
            tabs::emit(ShellEvent::PlayListening(segment.audio.clone()));
        }

        if session.drained() && matches!(session.next, NextPassage::End) {
            self.finish_listening(Some(*session));
            cx.notify();
            return;
        }
        if !foreground
            && session.current.is_none()
            && !matches!(session.next, NextPassage::Failed(..))
            && self
                .listening
                .background_task
                .as_ref()
                .is_some_and(|task| task.active.get().is_none())
        {
            session.paused = true;
            self.save_listening_position(session.heard);
        }
        if !session.paused && session.needs_audio() {
            if session.speaking.is_none()
                && matches!(session.next, NextPassage::Ready(_))
                && let Some(slot) = RequestSlot::take(&self.listening.requests.speech)
                && let NextPassage::Ready(prepared) =
                    std::mem::replace(&mut session.next, NextPassage::End)
            {
                session.speaking = Some(prepared.request);
                session.next = NextPassage::Needed(Request {
                    at: prepared.passage.next,
                    first: false,
                });
                self.synthesize(prepared, session.voice.clone(), slot, cx);
            }
            if let NextPassage::Needed(request) = session.next
                && let Some(slot) = RequestSlot::take(&self.listening.requests.prepare)
            {
                session.next = NextPassage::Loading(request);
                self.prepare_listening(request, session.voice.clone(), slot, cx);
            }
        }

        if session.drained()
            && let NextPassage::Failed(request, Status::InvalidKey) = session.next
        {
            self.save_listening_position(session.heard);
            self.listening.state = Some(State::Setup(Some(request.at)));
            self.following = None;
            self.listening.media = false;
            tabs::emit(ShellEvent::ListeningChanged);
        } else {
            self.listening.state = Some(State::Active(session));
        }
        self.update_listening_background_task();
        let status_changed = self.listening.status() != previous;
        if status_changed && self.listening.media {
            tabs::emit(ShellEvent::ListeningChanged);
        }
        if foreground && (changed || status_changed) {
            cx.notify();
        }
    }

    fn prepare_listening(
        &self,
        request: Request,
        voice: Arc<Voice>,
        slot: RequestSlot,
        cx: &mut Context<Self>,
    ) {
        let epub = self.epub.clone();
        let count = self.chapters.len();
        let generation = self.listening.generation;
        let title = (voice.director.is_some()
            && self
                .library
                .dubbing_settings()
                .is_ok_and(|settings| settings.scene_listening))
        .then(|| self.title.to_string());
        let work = cx.background_executor().spawn(async move {
            let _slot = slot;
            let direction = voice.director.as_ref().zip(title.as_deref());
            let passage = {
                let mut epub = epub.lock().map_err(|_| Failure::Malformed)?;
                let mut passage = None;
                for spine_index in request.at.spine_index..count {
                    let blocks =
                        load_chapter(&mut epub, spine_index).map_err(|_| Failure::Malformed)?;
                    let at = Locator {
                        spine_index,
                        char_offset: if spine_index == request.at.spine_index {
                            request.at.char_offset
                        } else {
                            0
                        },
                    };
                    if let Some(text) = listening::passage(at, &blocks, request.first) {
                        let prompt = direction.and_then(|(director, title)| {
                            text.script_request(&blocks, title, &director.voice)
                        });
                        passage = Some((text, prompt));
                        break;
                    }
                }
                passage
            };
            Ok::<_, Failure>(passage.map(|(passage, prompt)| {
                let performed = direction
                    .zip(prompt.as_deref())
                    .and_then(|((director, _), prompt)| director.write(prompt).ok())
                    .and_then(|reply| passage.render_script(&reply));
                Prepared {
                    request,
                    passage,
                    performed,
                }
            }))
        });
        cx.spawn(async move |reader, cx| {
            let result = work.await;
            let _ = reader.update(cx, |reader, cx| {
                if reader.listening.generation != generation {
                    return;
                }
                let Some(State::Active(session)) = reader.listening.state.as_mut() else {
                    return;
                };
                if !matches!(session.next, NextPassage::Loading(pending) if pending == request) {
                    return;
                }
                session.next = match result {
                    Ok(Some(prepared)) => NextPassage::Ready(prepared),
                    Ok(None) => NextPassage::End,
                    Err(error) => NextPassage::Failed(request, Status::from_failure(&error)),
                };
                reader.drive_listening(cx);
                if reader.listening.foreground {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn synthesize(
        &self,
        prepared: Prepared,
        voice: Arc<Voice>,
        slot: RequestSlot,
        cx: &mut Context<Self>,
    ) {
        let generation = self.listening.generation;
        let request = prepared.request;
        let work = cx.background_executor().spawn(async move {
            let _slot = slot;
            listening::speak(
                &voice.key,
                &voice.id,
                &voice.model,
                prepared.passage,
                prepared.performed.as_deref(),
            )
        });
        cx.spawn(async move |reader, cx| {
            let result = work.await;
            let _ = reader.update(cx, |reader, cx| {
                if reader.listening.generation != generation {
                    return;
                }
                let Some(State::Active(session)) = reader.listening.state.as_mut() else {
                    return;
                };
                if session.speaking != Some(request) {
                    return;
                }
                session.speaking = None;
                match result
                    .map_err(|error| Status::from_failure(&error))
                    .and_then(|spoken| Segment::new(request, spoken).ok_or(Status::PlaybackError))
                {
                    Ok(segment) => session.ready.push_back(segment),
                    Err(status) => {
                        session.next = NextPassage::Failed(request, status);
                        reader.listening.generation += 1;
                    }
                }
                reader.drive_listening(cx);
                if reader.listening.foreground {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn can_start_listening(&self, audio: &AVAudioPlayer) -> bool {
        matches!(&self.listening.state, Some(State::Active(session)) if !session.paused
            && session.current.as_ref().is_some_and(|segment| segment.playback == Playback::Starting
                && std::ptr::eq(&*segment.audio, audio)))
    }

    pub(crate) fn listening_media(&self) -> Option<bool> {
        self.listening
            .media
            .then(|| self.listening.status() == Some(Status::Playing))
    }

    pub(crate) fn remaining_playback(&self) -> Option<Duration> {
        let Some(State::Active(session)) = &self.listening.state else {
            return None;
        };
        let segment = session.current.as_ref()?;
        if session.paused || segment.playback != Playback::Playing || segment.stopped_at.is_some() {
            return None;
        }
        Duration::try_from_secs_f64(segment.duration - unsafe { segment.audio.currentTime() }).ok()
    }

    pub(crate) fn play_listening(&mut self, audio: &AVAudioPlayer, cx: &mut Context<Self>) {
        if !self.can_start_listening(audio) {
            return;
        }
        let Some(State::Active(session)) = self.listening.state.as_mut() else {
            return;
        };
        let Some(segment) = &mut session.current else {
            return;
        };
        crate::dubbing::activate_audio_session();
        if unsafe { audio.play() } {
            segment.playback = Playback::Playing;
            segment.stopped_at = None;
            self.listening.media = true;
        } else {
            let request = segment.request;
            session.playback_failed(request);
            self.listening.generation += 1;
        }
        self.drive_listening(cx);
        cx.notify();
    }

    fn pause_listening(&mut self) {
        let Some(State::Active(session)) = self.listening.state.as_mut() else {
            return;
        };
        if session.paused {
            return;
        }
        session.paused = true;
        if let Some(segment) = &mut session.current {
            if segment.playback == Playback::Playing {
                unsafe { segment.audio.pause() };
                if let Some((at, range)) =
                    segment.timeline.at(unsafe { segment.audio.currentTime() })
                {
                    session.heard = Some(at);
                    self.following = Some((range.spine_index(), range.range()));
                }
                segment.playback = Playback::Paused;
            } else if segment.playback == Playback::Starting {
                segment.playback = Playback::Paused;
            }
        }
        self.listening.background_task = None;
        if self.listening.media {
            tabs::emit(ShellEvent::ListeningChanged);
        }
        self.save_listening_position(self.listening.anchor());
    }

    pub(super) fn listening_moved(&mut self, at: Option<Locator>) {
        if self.listening.state.is_some() {
            let was_setup = matches!(self.listening.state, Some(State::Setup(_)));
            self.discard_listening();
            self.listening.state = Some(if was_setup {
                State::Setup(at)
            } else {
                State::At(at)
            });
            if self.listening.media {
                tabs::emit(ShellEvent::ListeningChanged);
            }
        }
    }

    pub(crate) fn end_listening(&mut self) {
        match self.listening.state.take() {
            Some(State::Active(session)) => self.finish_listening(Some(*session)),
            Some(_) => self.finish_listening(None),
            None => {}
        }
    }

    fn finish_listening(&mut self, session: Option<Session>) {
        if let Some(session) = session {
            let heard = session
                .current
                .as_ref()
                .filter(|segment| segment.playback == Playback::Playing)
                .and_then(|segment| segment.timeline.at(unsafe { segment.audio.currentTime() }))
                .map(|(at, _)| at)
                .or(session.heard);
            self.save_listening_position(heard);
        }
        self.discard_listening();
        if std::mem::take(&mut self.listening.media) {
            tabs::emit(ShellEvent::ListeningChanged);
        }
        crate::native::listening::close();
    }

    fn discard_listening(&mut self) {
        self.listening.state = None;
        self.listening.background_task = None;
        self.listening.generation += 1;
        self.following = None;
    }

    fn save_listening_position(&mut self, at: Option<Locator>) {
        if let Some(at) = at {
            if !self.listening.foreground {
                self.listening.background_position = Some(at);
                self.anchor = at;
                self.save_progress();
            } else if self.listening_visible(at) {
                self.anchor = at;
                self.save_progress();
            } else if self.pages(at.spine_index).is_some() {
                self.relocate(at);
            }
        }
    }

    pub(crate) fn listening_remote(
        &mut self,
        command: crate::now_playing::Command,
        cx: &mut Context<Self>,
    ) {
        use crate::now_playing::Command as Remote;
        if !self.listening.media {
            return;
        }
        let command = match command {
            Remote::Play if self.listening.status() == Some(Status::Playing) => return,
            Remote::Play => Command::Play,
            Remote::Pause => Command::Pause,
            Remote::Stop => Command::Stop,
            Remote::Toggle
                if matches!(
                    self.listening.status(),
                    Some(Status::Playing | Status::Preparing | Status::Buffering)
                ) =>
            {
                Command::Pause
            }
            Remote::Toggle => Command::Play,
        };
        self.listening_command(command, cx);
    }

    pub(crate) fn listening_foreground(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.listening.foreground == active {
            return;
        }
        self.listening.foreground = active;
        if !active {
            if let Some(at) = self.listening.anchor() {
                self.save_listening_position(Some(at));
            } else {
                self.save_progress();
            }
        }
        if active && let Some(at) = self.listening.background_position.take() {
            self.relocate(at);
            cx.notify();
        }
        self.update_listening_background_task();
        self.drive_listening(cx);
    }

    fn update_listening_background_task(&mut self) {
        // 已有音频交给系统的后台音频模式。只为正在等待的合成和片段切换延长执行时间。
        let needs_time = !self.listening.foreground
            && matches!(
                &self.listening.state,
                Some(State::Active(session)) if !session.paused
                    && (!session.drained() || !matches!(session.next, NextPassage::Failed(..) | NextPassage::End))
                    && (!session.current.as_ref().is_some_and(|segment| segment.playback == Playback::Playing)
                        || session.speaking.is_some() || matches!(session.next, NextPassage::Loading(_)))
            );
        if !needs_time {
            self.listening.background_task = None;
        } else if self.listening.background_task.is_none() {
            self.listening.background_task = BackgroundTask::begin();
        }
    }

    pub(crate) fn listening_background_expired(
        &mut self,
        id: UIBackgroundTaskIdentifier,
        cx: &mut Context<Self>,
    ) {
        if self.listening.foreground
            || self
                .listening
                .background_task
                .as_ref()
                .is_none_or(|task| task.id != id)
        {
            return;
        }
        if matches!(&self.listening.state, Some(State::Active(session))
            if session.current.is_none() && session.ready.is_empty()
                && (!session.drained() || !matches!(session.next, NextPassage::Failed(..) | NextPassage::End)))
        {
            self.pause_listening();
            cx.notify();
        }
    }
}

struct BackgroundTask {
    id: UIBackgroundTaskIdentifier,
    active: Rc<Cell<Option<UIBackgroundTaskIdentifier>>>,
}

impl BackgroundTask {
    fn begin() -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let app = UIApplication::sharedApplication(mtm);
        let active = Rc::new(Cell::new(None));
        let expiration = RcBlock::new({
            let active = active.clone();
            let app = app.clone();
            move || {
                if let Some(id) = active.take() {
                    app.endBackgroundTask(id);
                    tabs::emit(ShellEvent::ListeningBackgroundExpired(id));
                }
            }
        });
        let id = app.beginBackgroundTaskWithName_expirationHandler(
            Some(&NSString::from_str("Lectio listening synthesis")),
            Some(&expiration),
        );
        if id != unsafe { UIBackgroundTaskInvalid } {
            active.set(Some(id));
        }
        Some(Self { id, active })
    }
}

impl Drop for BackgroundTask {
    fn drop(&mut self) {
        if let (Some(id), Some(mtm)) = (self.active.take(), MainThreadMarker::new()) {
            UIApplication::sharedApplication(mtm).endBackgroundTask(id);
        }
    }
}

struct RequestSlot(Arc<AtomicBool>);

impl RequestSlot {
    fn take(busy: &Arc<AtomicBool>) -> Option<Self> {
        (!busy.swap(true, Ordering::AcqRel)).then(|| Self(busy.clone()))
    }
}

impl Drop for RequestSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
