use std::ffi::{CString, c_char, c_void};
use std::ptr::NonNull;

use lectio_core::radio::{STATIONS, Source};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_av_foundation::{AVPlayer, AVPlayerItem};
use objc2_foundation::{NSString, NSURL};
use objc2_ui_kit::UIViewController;

use super::{Event, Radio, Snapshot, Status, emit, views::group_name};
use crate::appearance::RadioStyle;
use crate::localization::tr;

unsafe extern "C" {
    fn lectio_sound_new(player: *const AVPlayer, enabled: bool) -> NonNull<c_void>;
    fn lectio_sound_free(sound: NonNull<c_void>);
    fn lectio_stream_new(sound: NonNull<c_void>, url: *const NSURL) -> NonNull<c_void>;
    fn lectio_stream_free(stream: NonNull<c_void>);
    fn lectio_stream_play(stream: NonNull<c_void>);
    fn lectio_stream_progress(stream: NonNull<c_void>, title: *mut *mut NSString) -> isize;
    fn lectio_sound_enable(sound: NonNull<c_void>, enabled: bool);
    fn lectio_sound_attach(sound: NonNull<c_void>, item: *const AVPlayerItem);
    fn lectio_sound_filter(
        sound: NonNull<c_void>,
        data: *mut f32,
        frames: usize,
        rate: u16,
        state: *mut f32,
    );
    fn lectio_tuner_new(
        sound: NonNull<c_void>,
        stations: *const c_char,
        play: extern "C" fn(i32),
        approach: extern "C" fn(i32),
    ) -> *mut UIViewController;
    fn lectio_tuner_update(controller: *const UIViewController, index: i32, state: i32);
}

pub(super) struct Sound(NonNull<c_void>);

// The WebSDR worker only reads the atomic mixer settings. UIKit and AVPlayer stay on the main thread.
unsafe impl Send for Sound {}
unsafe impl Sync for Sound {}

impl Sound {
    pub fn new(player: &AVPlayer) -> Self {
        Self(unsafe { lectio_sound_new(player, RadioStyle::stored() == RadioStyle::Tuner) })
    }

    pub fn style_changed(&self) {
        unsafe { lectio_sound_enable(self.0, RadioStyle::stored() == RadioStyle::Tuner) }
    }

    pub fn attach(&self, item: &AVPlayerItem) {
        unsafe { lectio_sound_attach(self.0, item) }
    }

    pub fn filter(&self, samples: &mut [f32], rate: u16, state: &mut [f32; 4]) {
        unsafe {
            lectio_sound_filter(
                self.0,
                samples.as_mut_ptr(),
                samples.len(),
                rate,
                state.as_mut_ptr(),
            )
        }
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        unsafe { lectio_sound_free(self.0) }
    }
}

pub(super) struct Stream(NonNull<c_void>);

impl Stream {
    pub fn new(sound: &Sound, url: &NSURL) -> Self {
        Self(unsafe { lectio_stream_new(sound.0, url) })
    }

    pub fn play(&self) {
        unsafe { lectio_stream_play(self.0) }
    }

    pub fn progress(&self) -> (isize, Option<String>) {
        let mut title = std::ptr::null_mut();
        let frames = unsafe { lectio_stream_progress(self.0, &mut title) };
        (
            frames,
            unsafe { Retained::from_raw(title) }.map(|s| s.to_string()),
        )
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { lectio_stream_free(self.0) };
    }
}

extern "C" fn approach(index: i32) {
    emit(Event::Approach(STATIONS.get(index as usize)))
}

extern "C" fn tune(index: i32) {
    if index == -1 {
        emit(Event::Close);
    } else if let Some(station) = STATIONS.get(index as usize) {
        emit(Event::Play(station));
    }
}

pub(super) fn page(radio: &Radio, _mtm: MainThreadMarker) -> Retained<UIViewController> {
    #[derive(serde::Serialize)]
    struct DialEntry {
        title: String,
        band: String,
        id: &'static str,
    }
    let stations: Vec<_> = STATIONS
        .iter()
        .map(|station| {
            let label = match station.source {
                Source::WebSdr { khz, .. } => format!("{} · {khz} kHz", station.cover.title),
                _ => tr(station.cover.title),
            };
            DialEntry {
                title: label,
                band: tr(group_name(station.group)),
                id: station.id,
            }
        })
        .collect();
    let data = CString::new(serde_json::to_string(&stations).unwrap()).unwrap();
    let controller = unsafe {
        Retained::from_raw(lectio_tuner_new(
            radio.sound.0,
            data.as_ptr(),
            tune,
            approach,
        ))
    }
    .expect("FM receiver");
    if radio.snapshot().is_some() {
        update(&controller, radio.snapshot());
    }
    controller
}

pub(super) fn update(controller: &UIViewController, snapshot: Option<&Snapshot>) {
    let (index, state) = snapshot.map_or((-1, 0), |snapshot| {
        let index = STATIONS
            .iter()
            .position(|s| s.id == snapshot.station.id)
            .expect("known station");
        let state = match snapshot.status {
            Status::Playing => 2,
            Status::Connecting => 1,
            Status::Interrupted => 3,
            Status::Paused if snapshot.wants_play => 4,
            Status::Paused => 0,
        };
        (index as i32, state)
    });
    unsafe { lectio_tuner_update(controller, index, state) };
}
