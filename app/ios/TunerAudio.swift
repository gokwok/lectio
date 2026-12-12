import AVFoundation
import Accelerate
import MediaToolbox
import QuartzCore
import Synchronization

// The player tap and the WebSDR decoder have different render threads. Only the knob
// positions cross threads, never filter history, UIKit objects or the player's state.
final class ReceiverMix: @unchecked Sendable {
    weak var player: AVPlayer?
    let enabled: Atomic<Bool>
    private let bass = Atomic<Float>(0)
    private let treble = Atomic<Float>(0)
    private let clarity = Atomic<Float>(1)
    private let gain = Atomic<Float>(1)
    private let measuring = Atomic<Bool>(false)
    private let blockLevel = Atomic<Int32>(-1)

    func measure(_ enabled: Bool) {
        measuring.store(enabled, ordering: .relaxed)
        blockLevel.store(-1, ordering: .relaxed)
    }

    func takeLevel() -> Double? {
        let reading = blockLevel.exchange(-1, ordering: .relaxed)
        return reading < 0 ? nil : Double(reading) / 65536
    }

    func reset() {
        gain.store(1, ordering: .relaxed)
        player?.volume = 1
    }

    init(player: AVPlayer, enabled: Bool) {
        self.player = player
        self.enabled = Atomic(enabled)
    }

    func adjust(volume: Double, low: Double, high: Double, signal: Double) {
        guard enabled.load(ordering: .relaxed) else { return }
        let level = Float(volume * signal)
        bass.store(Float(pow(10, (low - 0.5) * 0.94) - 1), ordering: .relaxed)
        treble.store(Float(pow(10, (high - 0.5) * 0.94) - 1), ordering: .relaxed)
        clarity.store(Float(signal), ordering: .relaxed)
        if gain.exchange(level, ordering: .relaxed) != level {
            if let output { output.volume = level } else { player?.volume = level }
        }
    }

    func filter(
        _ samples: UnsafeMutablePointer<Float>, count: Int, step: Int, rate: Double,
        memory: UnsafeMutablePointer<Float>, web: Bool
    ) {
        guard enabled.load(ordering: .relaxed) else { return }
        let b = bass.load(ordering: .relaxed)
        let h = treble.load(ordering: .relaxed)
        let q = clarity.load(ordering: .relaxed)
        let v = web ? gain.load(ordering: .relaxed) : 1
        let lo = Float(1 - exp(-2 * .pi * 220 / rate))
        let hi = Float(1 - exp(-2 * .pi * 3500 / rate))
        let cutoff = Float(1 - exp(-2 * .pi * (950 + 9400 * Double(q * q)) / rate))
        var low = memory[0]
        var mid = memory[1]
        var band = memory[2]
        var level = memory[3]
        let rise = Float(1 - exp(-320 / rate))
        for frame in 0..<count {
            let x = samples[frame * step]
            low += lo * (x - low)
            mid += hi * (x - mid)
            let toned = x + b * low + h * (x - mid)
            band += cutoff * (toned - band)
            level += (v - level) * rise
            let output = level * (q * toned + (1 - q) * band)
            samples[frame * step] = max(-1, min(1, output))
        }
        memory[0] = low
        memory[1] = mid
        memory[2] = band
        memory[3] = level
        // 各声道分别进来。表头取一次刷新内较强的均方根电平，不让音频线程等待主线程。
        if count > 0 && measuring.load(ordering: .relaxed) {
            var rms: Float = 0
            vDSP_rmsqv(samples, vDSP_Stride(step), &rms, vDSP_Length(count))
            if !web { rms *= gain.load(ordering: .relaxed) }
            if rms.isFinite { _ = blockLevel.max(Int32(min(1, rms) * 65536), ordering: .relaxed) }
        }
    }

    private var decoding: Task<Void, Never>?
    private weak var output: AVAudioPlayerNode?

    // iOS 27 的直播流不一定会回调处理抽头。跟随原播放器的状态取样，
    // 只有确实取得 PCM 时才接管输出，供样中断时交还给播放器。
    @available(iOS 27.0, *)
    private func readHLS(_ item: AVPlayerItem) {
        let config = AVPlayerItemSampleBufferOutputAudioConfiguration()
        let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!
        config.requestedAudioFormat = format.formatDescription
        let source = AVPlayerItemSampleBufferOutput(configuration: config)
        item.add(source)
        decoding = Task { @MainActor [weak item, weak self] in
            guard let self, let player = self.player else { return }
            let filters = StreamFilter(self)
            let engine = AVAudioEngine()
            let node = AVAudioPlayerNode()
            engine.attach(node)
            engine.connect(node, to: engine.mainMixerNode, format: format)
            var ahead = 0.0
            var resume = false
            var last = CACurrentMediaTime()
            defer {
                node.stop()
                engine.stop()
                if let item { item.remove(source) }
                if self.output === node {
                    self.output = nil
                    player.volume = self.gain.load(ordering: .relaxed)
                }
            }
            while !Task.isCancelled, let item, player.currentItem === item {
                let now = CACurrentMediaTime()
                let dt = now - last
                last = now
                if player.timeControlStatus != .playing {
                    if node.isPlaying {
                        node.pause()
                        resume = true
                    }
                } else {
                    if resume && engine.isRunning {
                        node.play()
                        resume = false
                    }
                    ahead -= dt
                    if ahead < -0.28 && self.output === node {
                        player.volume = self.gain.load(ordering: .relaxed)
                        self.output = nil
                    }
                    for _ in 0..<8 {
                        guard ahead < 0.18, let next = source.nextAvailableSampleBuffer() else { break }
                        if next.sequenceWasRestarted {
                            node.stop()
                            ahead = 0
                        }
                        let pcm = next.sampleBuffer.withUnsafeSampleBuffer { b -> AVAudioPCMBuffer? in
                            let n = CMSampleBufferGetNumSamples(b)
                            guard n > 0, n <= 48000,
                                let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(n))
                            else { return nil }
                            buffer.frameLength = AVAudioFrameCount(n)
                            let status = CMSampleBufferCopyPCMDataIntoAudioBufferList(
                                b, at: 0, frameCount: Int32(n), into: buffer.mutableAudioBufferList)
                            return status == noErr ? buffer : nil
                        }
                        guard let pcm, let samples = pcm.floatChannelData else { continue }
                        for c in 0..<2 {
                            self.filter(
                                samples[c], count: Int(pcm.frameLength), step: 1, rate: 48000,
                                memory: filters.memory + c * 4, web: false)
                        }
                        if !engine.isRunning {
                            do { try engine.start() } catch { return }
                        }
                        if self.output !== node {
                            player.volume = 0
                            self.output = node
                            node.volume = self.gain.load(ordering: .relaxed)
                        }
                        node.scheduleBuffer(pcm, completionCallbackType: .dataConsumed, completionHandler: { _ in })
                        if !node.isPlaying { node.play() }
                        ahead = max(0, ahead) + Double(pcm.frameLength) / 48000
                    }
                }
                try? await Task.sleep(nanoseconds: player.timeControlStatus == .paused ? 180_000_000 : 25_000_000)
            }
        }
    }

    func attach(_ item: AVPlayerItem) {
        decoding?.cancel()
        decoding = nil
        if output != nil {
            output?.stop()
            output = nil
            player?.volume = gain.load(ordering: .relaxed)
        }
        guard enabled.load(ordering: .relaxed) else {
            item.audioMix = nil
            return
        }
        if #available(iOS 27.0, *), let path = (item.asset as? AVURLAsset)?.url.path,
            path.hasSuffix(".m3u8") || path.hasSuffix("/hls")
        {
            readHLS(item)
            return
        }
        decoding = Task { @MainActor [weak self, weak item] in
            guard let asset = item?.asset,
                let track = try? await asset.loadTracks(withMediaType: .audio).first,
                let self, !Task.isCancelled, self.enabled.load(ordering: .relaxed), let item
            else { return }
            self.install(item, track)
        }
    }

    private func install(_ item: AVPlayerItem, _ track: AVAssetTrack) {
        let filter = Unmanaged.passRetained(StreamFilter(self)).toOpaque()
        var callbacks = MTAudioProcessingTapCallbacks(
            version: kMTAudioProcessingTapCallbacksVersion_0, clientInfo: filter,
            init: { _, info, storage in storage.pointee = info },
            finalize: { tap in
                Unmanaged<StreamFilter>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).release()
            },
            prepare: { tap, _, format in
                let state = StreamFilter.get(tap)
                let f = format.pointee
                state.rate =
                    f.mFormatFlags & kAudioFormatFlagIsFloat != 0 && f.mBitsPerChannel == 32 ? f.mSampleRate : 0
                state.memory.update(repeating: 0, count: 8)
            }, unprepare: nil,
            process: { tap, requested, _, buffers, frames, flags in
                guard MTAudioProcessingTapGetSourceAudio(tap, requested, buffers, flags, nil, frames) == noErr else {
                    frames.pointee = 0
                    return
                }
                let state = StreamFilter.get(tap)
                guard state.rate > 0 else { return }
                var channel = 0
                for buffer in UnsafeMutableAudioBufferListPointer(buffers) {
                    let step = Int(buffer.mNumberChannels)
                    guard let pcm = buffer.mData?.assumingMemoryBound(to: Float.self),
                        step > 0, channel + step <= 2,
                        Int(buffer.mDataByteSize) >= 4 * step * frames.pointee
                    else { return }
                    for n in 0..<step {
                        state.mix.filter(
                            pcm + n, count: frames.pointee, step: step, rate: state.rate,
                            memory: state.memory + channel * 4, web: false)
                        channel += 1
                    }
                }
            })
        var tap: MTAudioProcessingTap?
        let status = MTAudioProcessingTapCreate(nil, &callbacks, kMTAudioProcessingTapCreationFlag_PostEffects, &tap)
        guard status == noErr, let tap else {
            Unmanaged<StreamFilter>.fromOpaque(filter).release()
            return
        }
        let params = AVMutableAudioMixInputParameters(track: track)

        params.audioTapProcessor = tap
        let audioMix = AVMutableAudioMix()
        audioMix.inputParameters = [params]
        item.audioMix = audioMix
    }
}

private final class StreamFilter {
    let mix: ReceiverMix
    var rate = 0.0
    let memory = UnsafeMutablePointer<Float>.allocate(capacity: 8)
    init(_ mix: ReceiverMix) {
        self.mix = mix
        memory.initialize(repeating: 0, count: 8)
    }
    deinit { memory.deallocate() }
    static func get(_ tap: MTAudioProcessingTap) -> StreamFilter {
        Unmanaged<StreamFilter>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).takeUnretainedValue()
    }
}

@_cdecl("lectio_sound_new")
public func soundNew(_ player: UnsafeRawPointer, _ enabled: Bool) -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(
        ReceiverMix(
            player: Unmanaged<AVPlayer>.fromOpaque(player).takeUnretainedValue(),
            enabled: enabled)
    ).toOpaque()
}

@_cdecl("lectio_sound_free")
public func soundFree(_ pointer: UnsafeRawPointer) {
    Unmanaged<ReceiverMix>.fromOpaque(pointer).release()
}

@_cdecl("lectio_sound_enable")
public func soundEnable(_ pointer: UnsafeRawPointer, _ enabled: Bool) {
    let mix = Unmanaged<ReceiverMix>.fromOpaque(pointer).takeUnretainedValue()
    guard mix.enabled.exchange(enabled, ordering: .relaxed) != enabled else { return }
    mix.reset()
    if let item = mix.player?.currentItem { mix.attach(item) }
}

@_cdecl("lectio_sound_attach")
public func soundAttach(_ pointer: UnsafeRawPointer, _ item: UnsafeRawPointer) {
    let mix = Unmanaged<ReceiverMix>.fromOpaque(pointer).takeUnretainedValue()
    if mix.enabled.load(ordering: .relaxed) {
        mix.attach(Unmanaged<AVPlayerItem>.fromOpaque(item).takeUnretainedValue())
    }
}

@_cdecl("lectio_sound_filter")
public func soundFilter(
    _ pointer: UnsafeRawPointer, _ pcm: UnsafeMutablePointer<Float>, _ count: Int, _ rate: UInt16,
    _ state: UnsafeMutablePointer<Float>
) {
    let mix = Unmanaged<ReceiverMix>.fromOpaque(pointer).takeUnretainedValue()
    mix.filter(pcm, count: count, step: 1, rate: Double(rate), memory: state, web: true)
}

enum Mechanism: Int, CaseIterable {
    case power, off, lamp, spring, clutch, afc, band, timer, stop, aerial, release, notch, capture
}

// The source runs at a fixed sample rate. The mixer does the route conversion.
private final class DialSource: @unchecked Sendable {
    let hiss = Atomic<Float>(0)
    let fringe = Atomic<Float>(0)
    let speed = Atomic<Float>(0)
    private let pending = Atomic<UInt32>(0)
    private var playing: UInt32 = 0
    private var level: Float = 0, edge: Float = 0, spin: Float = 0
    private var wide: Float = 0, lower: Float = 0, box: Float = 0, last: Float = 0
    private var grit: Float = 0, shaft: Float = 0, phase: Float = 0
    private var seed: UInt32 = 8107
    private var cursors = [Int](repeating: 0, count: Mechanism.allCases.count)
    private let sounds: [[Float]]

    init() {
        sounds = Mechanism.allCases.map { kind in
            let pitch: Double
            let delay: Double
            let force: Double
            switch kind {
            case .power: (pitch, delay, force) = (0.85, 0.011, 0.36)
            case .off: (pitch, delay, force) = (0.76, 0.018, 0.34)
            case .lamp: (pitch, delay, force) = (1.43, 0.006, 0.22)
            case .spring: (pitch, delay, force) = (1.66, 0.009, 0.18)
            case .clutch: (pitch, delay, force) = (1.12, 0.015, 0.29)
            case .afc: (pitch, delay, force) = (1.31, 0.009, 0.24)
            case .band: (pitch, delay, force) = (0.95, 0.008, 0.24)
            case .timer: (pitch, delay, force) = (0.93, 0.008, 0.21)
            case .release: (pitch, delay, force) = (1.58, 0.005, 0.11)
            case .notch: (pitch, delay, force) = (1.24, 0.002, 0.095)
            case .capture: (pitch, delay, force) = (0.82, 0.027, 0.048)
            case .stop: (pitch, delay, force) = (0.57, 0.003, 0.15)
            case .aerial: (pitch, delay, force) = (1.2, 0.063, 0.25)
            }
            var body = [Float](repeating: 0, count: 7200)
            var seed = UInt32(93207 + kind.rawValue)
            for (start, strength, ratio) in [
                (0.0, 0.21, 1.32), (0.003, 1.0, 1.0), (0.006, 0.36, 0.91), (delay + 0.004, 0.56, 1.47),
            ] {
                let offset = Int(start * 48000)
                for n in 0..<min(2500, body.count - offset) {
                    let t = Double(n) * pitch * ratio / 48000
                    seed = seed &* 1_664_525 &+ 1_013_904_223
                    let noise = Double(Int32(bitPattern: seed)) / 2_147_483_648
                    let snap = 0.92 * noise * exp(-590 * t)
                    let shell = (0.45 * sin(2610 * t) + 0.19 * sin(985 * t)) * exp(-148 * t)
                    let spring = (0.33 * sin(4900 * t) + 0.24 * sin(8230 * t) + 0.14 * sin(22920 * t)) * exp(-253 * t)
                    body[n + offset] += Float((snap + shell + spring) * strength * force)
                }
            }
            if kind == .aerial || kind == .clutch || kind == .band || kind == .spring {
                let ring = kind == .aerial ? 2110.0 : kind == .clutch ? 1380.0 : kind == .band ? 772.0 : 3250.0
                let decay = kind == .aerial ? 24.0 : 62.0
                for n in 0..<body.count {
                    let t = Double(n) / 48000
                    let vibration = sin((ring + 22 * exp(-120 * t)) * 2 * Double.pi * t) + 0.42 * sin(ring * 9.41 * t)
                    body[n] += Float(vibration * exp(-decay * t) * force * 0.104)
                    if kind == .aerial && t < delay {
                        seed = seed &* 1_664_525 &+ 1_013_904_223
                        let scrape = Float(Int32(bitPattern: seed)) * 4.656613e-10
                        body[n] += 0.024 * scrape * Float(sin(Double.pi * t / delay))
                    }
                }
            }
            if kind == .power || kind == .off {
                for n in 0..<4800 {
                    let t = Double(n) / 48000
                    body[n + 1050] += Float(0.085 * sin(760 * t) * exp(-83 * t))
                }
            }
            return body
        }
    }

    func strike(_ kind: Mechanism) {
        _ = pending.bitwiseOr(1 << kind.rawValue, ordering: .relaxed)
    }

    func render(_ out: UnsafeMutablePointer<Float>, _ count: Int) {
        let noiseLevel = hiss.load(ordering: .relaxed)
        let tuning = fringe.load(ordering: .relaxed)
        let velocity = speed.load(ordering: .relaxed)
        for i in 0..<count {
            level += (noiseLevel - level) * 0.002
            edge += (tuning - edge) * 0.003
            spin += (velocity - spin) * 0.001
            seed ^= seed << 13
            seed ^= seed >> 17
            seed ^= seed << 5
            let random = Float(Int32(bitPattern: seed)) * 4.656613e-10
            wide += 0.69 * (random - wide)
            lower += 0.21 * (wide - lower)
            box += 0.054 * (lower - box)
            grit += 0.004 * (random - grit)
            phase += 0.001 + spin * 0.009
            if phase >= 1 { phase -= 1 }
            shaft += 0.024 * (phase - 0.5 - shaft)
            let staticAir = (wide - lower) * (0.75 + 0.35 * grit) + (lower - box) * 0.56
            let breakup = (wide - last) * max(0, 0.6 + 10 * grit)
            last = wide
            let friction = spin * ((box - grit) * 0.068 + shaft * 0.012)
            out[i] = level * staticAir + edge * breakup + friction
        }
        // 同一音频帧内可能同时按下和弹起，保留不同部件各自的余响。
        let attacks = pending.exchange(0, ordering: .relaxed)
        playing |= attacks
        var voices = playing
        while voices != 0 {
            let key = voices.trailingZeroBitCount
            let bit = UInt32(1) << key
            voices &= ~bit
            let offset = attacks & bit == 0 ? cursors[key] : 0
            let sound = sounds[key]
            let frames = min(count, sound.count - offset)
            for i in 0..<frames {
                out[i] += sound[offset + i]
            }
            cursors[key] = offset + frames
            if cursors[key] == sound.count { playing &= ~bit }
        }
    }
}

@MainActor
final class DialAudio {
    private let engine = AVAudioEngine()
    private let source = DialSource()
    private var sleep: Timer?

    init() {
        let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!
        let node = AVAudioSourceNode(format: format) { [source] _, _, frames, buffers in
            let audio = UnsafeMutableAudioBufferListPointer(buffers)
            if let out = audio[0].mData?.assumingMemoryBound(to: Float.self) {
                source.render(out, Int(frames))
            }
            return noErr
        }
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        engine.prepare()
    }

    private func wake() {
        sleep?.invalidate()
        sleep = nil
        guard !engine.isRunning else { return }
        do {
            let session = AVAudioSession.sharedInstance()
            if session.category != .playback { try session.setCategory(.playback) }
            try session.setActive(true)
            try engine.start()
        } catch {
            NSLog("FM sound: %@", error.localizedDescription)
        }
    }

    private func rest() {
        guard sleep == nil, engine.isRunning else { return }
        sleep = Timer.scheduledTimer(withTimeInterval: 0.45, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.stop() }
        }
    }

    func strike(_ kind: Mechanism) {
        source.strike(kind)
        wake()
        if source.hiss.load(ordering: .relaxed) == 0 && source.speed.load(ordering: .relaxed) == 0 { rest() }
    }

    func tune(noise: Double, fringe: Double, speed: Double) {
        source.hiss.store(Float(noise), ordering: .relaxed)
        source.fringe.store(Float(fringe), ordering: .relaxed)
        source.speed.store(Float(speed), ordering: .relaxed)
        if noise > 0 || fringe > 0 || speed > 0 { wake() } else { rest() }
    }

    func stop() {
        sleep?.invalidate()
        sleep = nil
        source.hiss.store(0, ordering: .relaxed)
        source.fringe.store(0, ordering: .relaxed)
        source.speed.store(0, ordering: .relaxed)
        engine.pause()
    }
}
