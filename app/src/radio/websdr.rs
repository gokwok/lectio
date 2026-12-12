use std::io::ErrorKind;
use std::net::{Shutdown, TcpStream};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use lectio_core::radio::{self, Broadcast, Source, Station};
use lectio_core::websdr::{Decoder, connect_twente, tune_command};
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_avf_audio::{AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayerNode};
use tungstenite::{Error, Message};

use super::Status;

pub(super) enum Update {
    Broadcast(Broadcast),
    Status(Status),
}

pub(super) struct Playback {
    connection: Arc<Connection>,
    thread: JoinHandle<()>,
    pub updates: Receiver<Update>,
}

impl Playback {
    pub fn start(
        station: &'static Station,
        previous: Option<Self>,
        sound: Arc<super::tuner::Sound>,
    ) -> Self {
        let (send, updates) = mpsc::channel();
        let connection = Arc::new(Connection {
            stopped: AtomicBool::new(false),
            socket: Mutex::new(None),
            sound,
        });
        let worker = Arc::clone(&connection);
        let thread = thread::spawn(move || {
            // A cancelled dial may still be returning from DNS or TCP connect.
            if let Some(previous) = previous {
                let _ = previous.thread.join();
            }
            if worker.stopped() {
                return;
            }
            if let Err(error) = worker.run(station, &send)
                && !worker.stopped()
            {
                #[cfg(debug_assertions)]
                eprintln!("[FM] websdr station={} interrupted: {error:#}", station.id);
                let _ = error;
                let _ = send.send(Update::Status(Status::Interrupted));
            }
        });
        Self {
            connection,
            thread,
            updates,
        }
    }

    pub fn stop(&self) {
        self.connection.stopped.store(true, Ordering::Relaxed);
        if let Some(socket) = self.connection.socket.lock().unwrap().as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.thread.thread().unpark();
    }
}

struct Connection {
    stopped: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
    sound: Arc<super::tuner::Sound>,
}

impl Connection {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn run(&self, station: &Station, send: &Sender<Update>) -> Result<()> {
        let (khz, mode) = match station.source {
            Source::WebSdr { khz, mode } => (f64::from(khz), mode),
            Source::NumbersSchedule => {
                #[cfg(debug_assertions)]
                let lookup = Instant::now();
                let broadcast = radio::next_broadcast(SystemTime::now())?;
                #[cfg(debug_assertions)]
                eprintln!(
                    "[FM] websdr scheduled station={} broadcast={} lookup={:.3}s",
                    station.id,
                    broadcast.station,
                    lookup.elapsed().as_secs_f64()
                );
                let tuning = (broadcast.khz, broadcast.mode);
                let _ = send.send(Update::Broadcast(broadcast));
                tuning
            }
            _ => bail!("Expected a WebSDR station"),
        };
        let tune = tune_command(khz, 0, mode)?;
        let mut retries = [2, 4, 8].into_iter();
        let mut seconds = 0.0;
        while !self.stopped() {
            #[cfg(debug_assertions)]
            eprintln!(
                "[FM] websdr connecting station={} khz={khz} mode={mode} attempt={}",
                station.id,
                4 - retries.len()
            );
            let result = autoreleasepool(|_| self.stream(&tune, send, &mut seconds, station.id));
            if self.socket.lock().unwrap().take().is_some() {
                #[cfg(debug_assertions)]
                eprintln!("[FM] websdr closed station={}", station.id);
            }
            if self.stopped() {
                return Ok(());
            }
            let Some(delay) = retries.next() else {
                return result;
            };
            #[cfg(debug_assertions)]
            if let Err(error) = result {
                eprintln!(
                    "[FM] websdr station={} retry_in={delay}s: {error:#}",
                    station.id
                );
            }
            let _ = send.send(Update::Status(Status::Connecting));
            let retry_at = Instant::now() + Duration::from_secs(delay);
            while !self.stopped() && Instant::now() < retry_at {
                thread::park_timeout(retry_at.saturating_duration_since(Instant::now()));
            }
        }
        Ok(())
    }

    fn stream(
        &self,
        tune: &str,
        send: &Sender<Update>,
        seconds: &mut f64,
        #[cfg_attr(not(debug_assertions), allow(unused_variables))] station: &str,
    ) -> Result<()> {
        #[cfg(debug_assertions)]
        let dialing = Instant::now();
        let mut socket = connect_twente(|stream| {
            let mut connection = self.socket.lock().unwrap();
            ensure!(!self.stopped(), "WebSDR playback stopped");
            *connection = Some(stream.try_clone()?);
            Ok(())
        })?;
        socket
            .get_mut()
            .set_read_timeout(Some(Duration::from_millis(150)))?;
        socket.send(Message::Text(tune.into()))?;

        let mut decoder = Decoder::new();
        let mut output: Option<AudioOutput> = None;
        let mut samples = Vec::new();
        let mut rate = 0;
        let mut last_audio = Instant::now();
        let prebuffer = 0.3;
        #[cfg(debug_assertions)]
        let mut last_log = dialing;

        let result = (|| -> Result<()> {
            while !self.stopped() {
                if let Some(audio) = &mut output {
                    autoreleasepool(|_| audio.update_render_time());
                    let buffered = audio.buffered();
                    if audio.playing && buffered == 0.0 {
                        *seconds += audio.played();
                        audio.reset();
                        let _ = send.send(Update::Status(Status::Connecting));
                    } else if !audio.playing && buffered >= prebuffer {
                        unsafe { audio.node.play() };
                        audio.playing = true;
                        let _ = send.send(Update::Status(Status::Playing));
                        #[cfg(debug_assertions)]
                        {
                            last_log = Instant::now();
                            eprintln!(
                                "[FM] websdr playing station={station} rate={rate}Hz buffer={buffered:.3}s startup={:.3}s",
                                dialing.elapsed().as_secs_f64()
                            );
                        }
                    }
                    #[cfg(debug_assertions)]
                    if audio.playing && last_log.elapsed() >= Duration::from_secs(5) {
                        eprintln!(
                            "[FM] websdr station={station} played={:.3}s rate={rate}Hz buffer={buffered:.3}s",
                            *seconds + audio.played()
                        );
                        last_log = Instant::now();
                    }
                    if buffered >= 0.65 && last_audio.elapsed() < Duration::from_secs(5) {
                        thread::park_timeout(Duration::from_millis(20));
                        continue;
                    }
                }
                ensure!(
                    last_audio.elapsed() < Duration::from_secs(5),
                    "WebSDR audio stalled"
                );
                let frame = match socket.read() {
                    Ok(Message::Binary(frame)) => frame,
                    Ok(Message::Close(_)) => bail!("WebSDR ended the connection"),
                    Ok(Message::Ping(_)) => {
                        socket.flush()?;
                        continue;
                    }
                    Ok(_) => continue,
                    Err(Error::Io(error))
                        if matches!(
                            error.kind(),
                            ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                samples.clear();
                decoder.decode_frame(&frame, |sample_rate, pcm| {
                    if rate != sample_rate {
                        rate = sample_rate;
                        samples.clear();
                    }
                    samples.extend_from_slice(pcm);
                })?;
                if samples.is_empty() {
                    continue;
                }
                last_audio = Instant::now();
                autoreleasepool(|_| -> Result<()> {
                    if output.as_ref().is_some_and(|audio| audio.rate != rate) {
                        let mut old = output.take().unwrap();
                        old.update_render_time();
                        *seconds += old.played();
                        #[cfg(debug_assertions)]
                        eprintln!(
                            "[FM] websdr rate changed station={station} from={}Hz to={rate}Hz",
                            old.rate
                        );
                        let _ = send.send(Update::Status(Status::Connecting));
                    }
                    if output.is_none() {
                        output = Some(AudioOutput::new(rate, self.sound.clone())?);
                    }
                    output.as_mut().unwrap().schedule(&samples)
                })?;
            }
            Ok(())
        })();
        if let Some(mut audio) = output {
            audio.update_render_time();
            *seconds += audio.played();
        }
        let _ = socket.close(None);
        result
    }
}

struct AudioOutput {
    engine: Retained<AVAudioEngine>,
    node: Retained<AVAudioPlayerNode>,
    format: Retained<AVAudioFormat>,
    rate: u16,
    tone: [f32; 4],
    sound: Arc<super::tuner::Sound>,
    scheduled: u64,
    rendered: u64,
    playing: bool,
}

impl AudioOutput {
    fn new(rate: u16, sound: Arc<super::tuner::Sound>) -> Result<Self> {
        unsafe {
            let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                f64::from(rate),
                1,
            )
            .context("Invalid WebSDR audio format")?;
            let engine = AVAudioEngine::new();
            let node = AVAudioPlayerNode::new();
            engine.attachNode(&node);
            engine.connect_to_format(&node, &engine.mainMixerNode(), Some(&format));
            engine
                .startAndReturnError()
                .map_err(|error| anyhow::anyhow!("Starting WebSDR audio engine: {error}"))?;
            Ok(Self {
                engine,
                node,
                format,
                rate,
                scheduled: 0,
                tone: [0.0; 4],
                sound,
                rendered: 0,
                playing: false,
            })
        }
    }

    fn schedule(&mut self, pcm: &[i16]) -> Result<()> {
        let frames = u32::try_from(pcm.len())?;
        unsafe {
            let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &self.format,
                frames,
            )
            .context("Allocating WebSDR audio buffer")?;
            buffer.setFrameLength(frames);
            // The node's standard format is mono Float32, with one contiguous channel.
            let channel =
                std::slice::from_raw_parts_mut((*buffer.floatChannelData()).as_ptr(), pcm.len());
            for (output, &sample) in channel.iter_mut().zip(pcm) {
                *output = f32::from(sample) / 32768.0;
            }
            self.sound.filter(channel, self.rate, &mut self.tone);
            self.node
                .scheduleBuffer_completionHandler(&buffer, ptr::null_mut());
        }
        self.scheduled += u64::from(frames);
        Ok(())
    }

    fn update_render_time(&mut self) {
        if !self.playing {
            return;
        }
        if let Some(time) = unsafe {
            self.node
                .lastRenderTime()
                .and_then(|time| self.node.playerTimeForNodeTime(&time))
        } && let Ok(samples) = u64::try_from(unsafe { time.sampleTime() })
        {
            self.rendered = self.rendered.max(samples.min(self.scheduled));
        }
    }

    fn buffered(&self) -> f64 {
        (self.scheduled - self.rendered) as f64 / f64::from(self.rate)
    }

    fn played(&self) -> f64 {
        self.rendered as f64 / f64::from(self.rate)
    }

    fn reset(&mut self) {
        unsafe { self.node.stop() };
        self.scheduled = 0;
        self.rendered = 0;
        self.playing = false;
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        unsafe {
            self.node.stop();
            self.engine.stop();
        }
    }
}
