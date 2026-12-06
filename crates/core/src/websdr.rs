use std::fmt;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tungstenite::WebSocket;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::header::{ORIGIN, USER_AGENT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Usb,
    Lsb,
    Am,
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Usb => "USB",
            Self::Lsb => "LSB",
            Self::Am => "AM",
        })
    }
}

pub fn tune_command(frequency_khz: f64, band: u8, mode: Mode) -> Result<String> {
    ensure!(
        (0.001..=29_000.0).contains(&frequency_khz),
        "Invalid WebSDR frequency in kHz"
    );
    let (lo, hi, mode) = match mode {
        Mode::Usb => (0.3, 2.7, 0),
        Mode::Lsb => (-2.7, -0.3, 0),
        Mode::Am => (-4.5, 4.5, 1),
    };
    Ok(format!(
        "GET /~~param?f={frequency_khz:.3}&band={band}&lo={lo}&hi={hi}&mode={mode}"
    ))
}

pub fn connect_twente(
    on_connected: impl FnOnce(&TcpStream) -> Result<()>,
) -> Result<WebSocket<TcpStream>> {
    let host = "websdr.ewi.utwente.nl:8901";
    let mut request = format!("ws://{host}/~~stream").into_client_request()?;
    let headers = request.headers_mut();
    headers.insert(ORIGIN, format!("http://{host}").parse()?);
    headers.insert(USER_AGENT, "Lectio".parse()?);
    let address = host
        .to_socket_addrs()?
        .next()
        .context("Twente WebSDR has no socket address")?;
    let timeout = Duration::from_secs(5);
    let stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    on_connected(&stream)?;
    let (socket, _) = tungstenite::client(request, stream).context("WebSDR handshake failed")?;
    Ok(socket)
}

pub struct Decoder {
    sample_rate: u16,
    residual_scale: u16,
    rice_width: Option<u32>,
    predictor_without_dc: bool,
    coefficients: [i32; 20],
    history: [f64; 20],
    dc_accumulator: i32,
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            sample_rate: 8_000,
            residual_scale: 0,
            rice_width: None,
            predictor_without_dc: false,
            coefficients: [0; 20],
            history: [0.0; 20],
            dc_accumulator: 0,
        }
    }

    pub fn decode_frame(
        &mut self,
        mut frame: &[u8],
        mut audio: impl FnMut(u16, &[i16]),
    ) -> Result<()> {
        let mut pcm = [0; 128];
        while let Some((&tag, payload)) = frame.split_first() {
            let control_bytes = match tag {
                0x00..=0x7f | 0x90..=0xdf => {
                    let (width, header_bits) = if tag < 0x80 {
                        (self.rice_width.context("Missing WebSDR Rice width")?, 1)
                    } else {
                        let width = 14 - u32::from(tag >> 4);
                        self.rice_width = Some(width);
                        (width, 4)
                    };
                    let bytes = self.decode_compressed(frame, header_bits, width, &mut pcm)?;
                    audio(self.sample_rate, &pcm);
                    frame = &frame[bytes..];
                    continue;
                }
                0x80 => {
                    let codes = payload.get(..128).context("Truncated WebSDR A-law block")?;
                    for (sample, &code) in pcm.iter_mut().zip(codes) {
                        let code = code ^ 0x55;
                        let segment = (code >> 4) & 7;
                        let mantissa = i16::from(code & 15) << 4;
                        let magnitude = if segment == 0 {
                            mantissa + 8
                        } else {
                            (mantissa + 264) << (segment - 1)
                        };
                        *sample = if code & 0x80 == 0 {
                            -magnitude
                        } else {
                            magnitude
                        };
                    }
                    self.reset_predictor();
                    audio(self.sample_rate, &pcm);
                    128
                }
                0x81 | 0x82 => {
                    let &[high, low, ..] = payload else {
                        bail!("Truncated WebSDR control {tag:#04x}");
                    };
                    let value = u16::from_be_bytes([high, low]);
                    if tag == 0x81 {
                        ensure!(value != 0, "WebSDR ended the audio stream");
                        self.sample_rate = value;
                    } else {
                        self.residual_scale = value;
                    }
                    2
                }
                0x83 => {
                    let flags = payload.first().context("Missing WebSDR codec flags")?;
                    self.predictor_without_dc = flags & 0x10 != 0;
                    1
                }
                0x84 => {
                    self.reset_predictor();
                    pcm.fill(0);
                    audio(self.sample_rate, &pcm);
                    0
                }
                // Frequency lock, playout resync, timestamp and signal meter.
                0x85 | 0x87 => 6,
                0x86 => 0,
                0xf0..=0xff => 1,
                _ => bail!("Unknown WebSDR record {tag:#04x}"),
            };
            frame = payload
                .get(control_bytes..)
                .with_context(|| format!("Truncated WebSDR record {tag:#04x}"))?;
        }
        Ok(())
    }

    fn reset_predictor(&mut self) {
        self.coefficients.fill(0);
        self.history.fill(0.0);
        self.dc_accumulator = 0;
    }

    fn decode_compressed(
        &mut self,
        frame: &[u8],
        header_bits: usize,
        width: u32,
        pcm: &mut [i16; 128],
    ) -> Result<usize> {
        let escape = 15 - width;
        let scale = f64::from(self.residual_scale);
        let adaptation_shift = if self.predictor_without_dc { 12 } else { 14 };
        let mut position = header_bits;
        for sample in pcm {
            let bytes = &frame[position / 8..];
            let mut word = [0; 4];
            let available = bytes.len().min(word.len());
            word[..available].copy_from_slice(&bytes[..available]);
            let bits = u32::from_be_bytes(word) << (position % 8);
            let zeros = bits.leading_zeros().min(escape);
            let (quotient, prefix_bits) = if zeros < escape {
                (zeros, zeros + 1)
            } else {
                ((bits >> (24 - escape)) & 0xff, escape + 8)
            };

            // Larger quotients omit up to two low bits of the Rice remainder.
            let omitted = match width {
                1 => 0,
                2 => u32::from(quotient >= 8),
                _ => {
                    let threshold = 1 << (5 - width);
                    u32::from(quotient >= threshold) + u32::from(quotient >= 2 * threshold)
                }
            };
            let tail_bits = width - omitted;
            let tail = (bits << prefix_bits) >> (32 - tail_bits);
            let magnitude = (quotient << (width - 1)) | ((tail >> 1) << omitted);
            let residual = if tail & 1 == 0 {
                magnitude as i32
            } else {
                -(magnitude as i32) - (1 << omitted)
            };
            position += (prefix_bits + tail_bits) as usize;
            ensure!(
                position.div_ceil(8) <= frame.len(),
                "Truncated WebSDR compressed block"
            );

            let prediction: f64 = self
                .coefficients
                .iter()
                .zip(self.history)
                .map(|(&coefficient, history)| f64::from(coefficient) * history)
                .sum();
            let scaled = f64::from(residual) * scale + scale / 2.0;
            let step = wrap_i32(scaled) >> 4;
            for (coefficient, history) in self.coefficients.iter_mut().zip(self.history) {
                let correction = wrap_i32(history * f64::from(step)) >> adaptation_shift;
                *coefficient = coefficient
                    .wrapping_sub(*coefficient >> 7)
                    .wrapping_add(correction);
            }
            let restored = f64::from(wrap_i32(prediction) / 4096) + scaled;
            self.history.copy_within(..19, 1);
            self.history[0] = restored;
            *sample = wrap_i32(restored + f64::from(self.dc_accumulator >> 4)) as i16;
            self.dc_accumulator = if self.predictor_without_dc {
                0
            } else {
                self.dc_accumulator
                    .wrapping_add((wrap_i32(restored) << 4) >> 3)
            };
        }
        Ok(position.div_ceil(8))
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

// The wire codec uses signed 32-bit shifts and truncates fractional values before wrapping.
fn wrap_i32(value: f64) -> i32 {
    (value as i64) as i32
}
