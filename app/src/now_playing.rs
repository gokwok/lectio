use std::ptr::NonNull;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_media_player::{
    MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyTitle,
    MPNowPlayingInfoCenter, MPNowPlayingInfoMediaType, MPNowPlayingInfoPropertyIsLiveStream,
    MPNowPlayingInfoPropertyMediaType, MPNowPlayingInfoPropertyPlaybackRate, MPRemoteCommand,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};
use objc2_ui_kit::UIImage;

use crate::shell::ShellEvent;
use crate::tabs;

#[derive(PartialEq, Eq)]
pub(crate) enum Source {
    Book(gpui::EntityId),
    Radio(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Command {
    Play,
    Pause,
    Stop,
    Toggle,
}

pub(crate) struct NowPlaying {
    source: Option<Source>,
    generation: u64,
    commands: Vec<(Retained<MPRemoteCommand>, Retained<AnyObject>)>,
    artwork: Option<Retained<AnyObject>>,
}

impl NowPlaying {
    pub(crate) fn new() -> Self {
        Self {
            source: None,
            generation: 0,
            commands: Vec::new(),
            artwork: None,
        }
    }

    pub(crate) fn command_source(&self, generation: u64) -> Option<&Source> {
        (generation == self.generation)
            .then_some(self.source.as_ref())
            .flatten()
    }

    pub(crate) fn is_book(&self) -> bool {
        matches!(self.source, Some(Source::Book(_)))
    }

    pub(crate) fn show(
        &mut self,
        source: Source,
        title: &str,
        artist: Option<&str>,
        playing: Option<bool>,
        live: bool,
        cover: impl FnOnce() -> Option<Retained<UIImage>>,
    ) {
        if self.source.as_ref() != Some(&source) {
            self.clear();
            self.source = Some(source);
            self.generation += 1;
            self.artwork = cover().and_then(artwork);
            let generation = self.generation;
            unsafe {
                let center = MPRemoteCommandCenter::sharedCommandCenter();
                for (command, action) in [
                    (center.playCommand(), Command::Play),
                    (center.pauseCommand(), Command::Pause),
                    (center.stopCommand(), Command::Stop),
                    (center.togglePlayPauseCommand(), Command::Toggle),
                ] {
                    let handler = RcBlock::new(move |_: NonNull<MPRemoteCommandEvent>| {
                        DispatchQueue::main().exec_async(move || {
                            tabs::emit(ShellEvent::MediaCommand(generation, action))
                        });
                        MPRemoteCommandHandlerStatus::Success
                    });
                    command.setEnabled(true);
                    let token = command.addTargetWithHandler(&handler);
                    self.commands.push((command, token));
                }
            }
        }
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            let Some(playing) = playing else {
                center.setNowPlayingInfo(None);
                return;
            };
            let mut keys = vec![
                MPMediaItemPropertyTitle,
                MPNowPlayingInfoPropertyPlaybackRate,
                MPNowPlayingInfoPropertyIsLiveStream,
                MPNowPlayingInfoPropertyMediaType,
            ];
            let mut values: Vec<Retained<AnyObject>> = vec![
                NSString::from_str(title).into(),
                NSNumber::new_f64(if playing { 1.0 } else { 0.0 }).into(),
                NSNumber::new_bool(live).into(),
                NSNumber::new_usize(MPNowPlayingInfoMediaType::Audio.0).into(),
            ];
            if let Some(artist) = artist {
                keys.push(MPMediaItemPropertyArtist);
                values.push(NSString::from_str(artist).into());
            }
            if let Some(artwork) = &self.artwork {
                keys.push(MPMediaItemPropertyArtwork);
                values.push(artwork.clone());
            }
            let values: Vec<&AnyObject> = values.iter().map(|value| &**value).collect();
            center.setNowPlayingInfo(Some(&NSDictionary::from_slices(&keys, &values)));
        }
    }

    pub(crate) fn clear(&mut self) {
        if self.source.take().is_none() {
            return;
        }
        self.artwork = None;
        unsafe {
            for (command, token) in self.commands.drain(..) {
                command.removeTarget(Some(&token));
                command.setEnabled(false);
            }
            MPNowPlayingInfoCenter::defaultCenter().setNowPlayingInfo(None);
        }
    }
}

impl Drop for NowPlaying {
    fn drop(&mut self) {
        self.clear();
    }
}

fn artwork(image: Retained<UIImage>) -> Option<Retained<AnyObject>> {
    // objc2 只给 macOS 暴露了这个构造器。系统要图时闭包仍持有原始封面。
    let class = AnyClass::get(c"MPMediaItemArtwork")?;
    unsafe {
        let size = image.size();
        let request =
            RcBlock::new(move |_: CGSize| -> *mut UIImage { Retained::as_ptr(&image).cast_mut() });
        msg_send![msg_send![class, alloc], initWithBoundsSize: size, requestHandler: &*request]
    }
}
