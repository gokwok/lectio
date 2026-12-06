use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use lectio_core::websdr::{Decoder, Mode, connect_twente, tune_command};
use tungstenite::Message;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [frequency, mode, seconds, wav_path, extra @ ..] = args.as_slice() else {
        bail!("Usage: websdr_record <kHz> <usb|lsb|am> <seconds> <out.wav> [--raw-out path]");
    };
    let frequency = frequency
        .to_str()
        .context("Expected frequency in kHz")?
        .parse()?;
    let mode = match mode.to_string_lossy().to_ascii_lowercase().as_str() {
        "usb" => Mode::Usb,
        "lsb" => Mode::Lsb,
        "am" => Mode::Am,
        _ => bail!("Expected usb, lsb or am"),
    };
    let seconds: usize = seconds
        .to_str()
        .context("Expected recording length in seconds")?
        .parse()?;
    ensure!((1..=60).contains(&seconds), "Record for 1 to 60 seconds");
    let raw_path = match extra {
        [] => None,
        [flag, path] if flag == "--raw-out" => Some(Path::new(path)),
        _ => bail!("Expected --raw-out <path>"),
    };
    let wav_path = Path::new(wav_path);
    ensure!(
        raw_path != Some(wav_path),
        "Choose distinct WAV and raw paths"
    );

    let tune = tune_command(frequency, 0, mode)?;
    let mut socket = connect_twente(|_| Ok(()))?;
    socket.send(Message::Text(tune.into()))?;
    let started = Instant::now();
    let deadline = started + Duration::from_secs(seconds as u64 + 5);
    let mut decoder = Decoder::new();
    let mut samples = Vec::new();
    let mut raw = Vec::new();
    let mut rate = None;
    let mut frames = 0;
    while rate.is_none_or(|rate| samples.len() < usize::from(rate) * seconds) {
        ensure!(Instant::now() < deadline, "WebSDR recording timed out");
        let frame = match socket.read().context("Reading WebSDR audio")? {
            Message::Binary(frame) => frame,
            Message::Close(_) => bail!("WebSDR closed before recording finished"),
            _ => continue,
        };
        if raw_path.is_some() && started.elapsed() <= Duration::from_secs(4) {
            // Prefix each payload with its big-endian length to preserve the message boundary.
            raw.extend_from_slice(&u32::try_from(frame.len())?.to_be_bytes());
            raw.extend_from_slice(&frame);
        }
        frames += 1;
        decoder
            .decode_frame(&frame, |sample_rate, pcm| {
                if let Some(previous) = rate.replace(sample_rate)
                    && previous != sample_rate
                {
                    // The receiver can send audio at the old rate before applying the tune.
                    eprintln!("WebSDR changed rate from {previous} to {sample_rate} Hz");
                    samples.clear();
                }
                samples.extend_from_slice(pcm);
            })
            .with_context(|| format!("Decoding WebSDR message {frames}"))?;
    }
    let _ = socket.close(None);
    let rate = rate.context("WebSDR returned no audio")?;
    samples.truncate(usize::from(rate) * seconds);
    write_wav(wav_path, u32::from(rate), &samples)?;
    if let Some(path) = raw_path {
        fs::write(path, raw).with_context(|| format!("Writing {}", path.display()))?;
    }
    eprintln!(
        "Wrote {} samples at {} Hz from {} WebSocket messages in {:.2} s to {}",
        samples.len(),
        rate,
        frames,
        started.elapsed().as_secs_f64(),
        wav_path.display()
    );
    Ok(())
}

fn write_wav(path: &Path, rate: u32, samples: &[i16]) -> Result<()> {
    let mut wav =
        BufWriter::new(File::create(path).with_context(|| format!("Creating {}", path.display()))?);
    let data_bytes = u32::try_from(samples.len())? * 2;
    wav.write_all(b"RIFF")?;
    wav.write_all(&(36 + data_bytes).to_le_bytes())?;
    wav.write_all(b"WAVEfmt ")?;
    wav.write_all(&16_u32.to_le_bytes())?;
    wav.write_all(&1_u16.to_le_bytes())?;
    wav.write_all(&1_u16.to_le_bytes())?;
    wav.write_all(&rate.to_le_bytes())?;
    wav.write_all(&(rate * 2).to_le_bytes())?;
    wav.write_all(&2_u16.to_le_bytes())?;
    wav.write_all(&16_u16.to_le_bytes())?;
    wav.write_all(b"data")?;
    wav.write_all(&data_bytes.to_le_bytes())?;
    for sample in samples {
        wav.write_all(&sample.to_le_bytes())?;
    }
    wav.flush()?;
    Ok(())
}
