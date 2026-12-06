use lectio_core::websdr::Decoder;

#[test]
fn decode_captured_twente_audio() -> anyhow::Result<()> {
    // Six consecutive binary messages from a live 4625 kHz USB session.
    let mut capture = include_bytes!("../../../fixtures/websdr/twente-4625-usb.frames").as_slice();
    let mut decoder = Decoder::new();
    let mut pcm = Vec::new();
    while !capture.is_empty() {
        let (length, remaining) = capture.split_first_chunk::<4>().expect("frame length");
        let (frame, remaining) = remaining
            .split_at_checked(u32::from_be_bytes(*length) as usize)
            .expect("frame payload");
        decoder.decode_frame(frame, |rate, block| {
            assert_eq!(rate, 7_119);
            pcm.extend_from_slice(block);
        })?;
        capture = remaining;
    }
    assert_eq!(pcm.len(), 5_376);
    assert!(pcm.iter().any(|&sample| sample != 0));
    Ok(())
}
