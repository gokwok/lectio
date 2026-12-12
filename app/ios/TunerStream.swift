import AVFoundation
import AudioToolbox
import Foundation
import Synchronization
import os

// An Icecast stream can play through AVPlayer without ever invoking an AVAudioMix tap.
// Feed the compressed packets directly to an output queue so tone controls remain live.
private final class ReceiverStream: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    let mix: ReceiverMix
    let selected = Atomic<Bool>(false)
    let stopped = Atomic<Bool>(false)
    let failed = Atomic<Bool>(false)
    let frames = Atomic<Int>(0)
    let title = OSAllocatedUnfairLock<String?>(initialState: nil)
    private let space = DispatchSemaphore(value: 16)
    private var parser: AudioFileStreamID?
    private var queue: AudioQueueRef?
    private var rate = 0.0
    private var queued = 0, packetCount = 0
    private let memory = UnsafeMutablePointer<Float>.allocate(capacity: 8)
    private var session: URLSession!
    private var interval = 0, audioRemaining = 0, metadataRemaining = 0
    private var metadata = Data()

    init(_ mix: ReceiverMix, _ url: URL) {
        self.mix = mix
        super.init()
        memory.initialize(repeating: 0, count: 8)
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 9
        config.urlCache = nil
        let work = OperationQueue()
        work.maxConcurrentOperationCount = 1
        work.qualityOfService = .userInitiated
        session = URLSession(configuration: config, delegate: self, delegateQueue: work)
        var request = URLRequest(url: url)
        request.setValue("1", forHTTPHeaderField: "Icy-MetaData")
        session.dataTask(with: request).resume()
    }

    deinit { memory.deallocate() }

    func stop() {
        selected.store(false, ordering: .releasing)
        stopped.store(true, ordering: .releasing)
        session.invalidateAndCancel()
    }

    func urlSession(_ session: URLSession, didBecomeInvalidWithError error: Error?) {
        if let parser { AudioFileStreamClose(parser) }
        if let queue { AudioQueueDispose(queue, true) }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        failed.store(true, ordering: .relaxed)
        session.finishTasksAndInvalidate()
    }

    func urlSession(
        _ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
        completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void
    ) {
        guard let http = response as? HTTPURLResponse, (200...299).contains(http.statusCode),
            !(http.mimeType ?? "").lowercased().contains("mpegurl")
        else {
            completionHandler(.cancel)
            return
        }
        interval = max(0, Int(http.value(forHTTPHeaderField: "icy-metaint") ?? "") ?? 0)
        audioRemaining = interval
        let hint = (http.mimeType ?? "").contains("aac") ? kAudioFileAAC_ADTSType : kAudioFileMP3Type
        let result = AudioFileStreamOpen(
            Unmanaged.passUnretained(self).toOpaque(),
            { info, stream, key, _ in
                if key == kAudioFileStreamProperty_ReadyToProducePackets {
                    ReceiverStream.get(info).open(stream)
                }
            },
            { info, size, count, bytes, packets in
                ReceiverStream.get(info).enqueue(size, count, bytes, packets)
            }, hint, &parser)
        completionHandler(result == noErr ? .allow : .cancel)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard let parser, !stopped.load(ordering: .acquiring) else { return }
        data.withUnsafeBytes { raw in
            guard var p = raw.baseAddress else { return }
            var left = raw.count
            while left > 0 {
                if failed.load(ordering: .relaxed) {
                    dataTask.cancel()
                    return
                }
                if interval == 0 || audioRemaining > 0 {
                    let n = interval == 0 ? left : min(left, audioRemaining)
                    if AudioFileStreamParseBytes(parser, UInt32(n), p, []) != noErr {
                        dataTask.cancel()
                        return
                    }
                    if interval > 0 { audioRemaining -= n }
                    p += n
                    left -= n
                } else if metadataRemaining == 0 {
                    metadataRemaining = Int(p.load(as: UInt8.self)) * 16
                    p += 1
                    left -= 1
                    if metadataRemaining == 0 { audioRemaining = interval }
                } else {
                    let n = min(metadataRemaining, left)
                    metadata.append(p.assumingMemoryBound(to: UInt8.self), count: n)
                    metadataRemaining -= n
                    p += n
                    left -= n
                    if metadataRemaining == 0 {
                        let text = String(decoding: metadata, as: UTF8.self)
                        if let start = text.range(of: "StreamTitle='"),
                            let end = text[start.upperBound...].range(of: "';")
                        {
                            let name = String(text[start.upperBound..<end.lowerBound])
                            title.withLock { $0 = name.isEmpty ? nil : name }
                        }
                        metadata.removeAll(keepingCapacity: true)
                        audioRemaining = interval
                    }
                }
            }
        }
    }

    private static func get(_ pointer: UnsafeMutableRawPointer?) -> ReceiverStream {
        Unmanaged<ReceiverStream>.fromOpaque(pointer!).takeUnretainedValue()
    }

    private func open(_ parser: AudioFileStreamID) {
        guard queue == nil else { return }
        var format = AudioStreamBasicDescription()
        var size = UInt32(MemoryLayout.size(ofValue: format))
        let info = Unmanaged.passUnretained(self).toOpaque()
        guard AudioFileStreamGetProperty(parser, kAudioFileStreamProperty_DataFormat, &size, &format) == noErr,
            format.mChannelsPerFrame <= 2, format.mSampleRate > 0,
            AudioQueueNewOutput(
                &format,
                { info, output, buffer in
                    AudioQueueFreeBuffer(output, buffer)
                    ReceiverStream.get(info).space.signal()
                }, info, nil, nil, 0, &queue) == noErr, let queue
        else {
            failed.store(true, ordering: .relaxed)
            return
        }
        var cookieSize: UInt32 = 0
        if AudioFileStreamGetPropertyInfo(parser, kAudioFileStreamProperty_MagicCookieData, &cookieSize, nil)
            == noErr,
            cookieSize > 0 && cookieSize < 65536
        {
            var cookie = Data(count: Int(cookieSize))
            cookie.withUnsafeMutableBytes { raw in
                if AudioFileStreamGetProperty(
                    parser, kAudioFileStreamProperty_MagicCookieData, &cookieSize, raw.baseAddress!) == noErr
                {
                    AudioQueueSetProperty(queue, kAudioQueueProperty_MagicCookie, raw.baseAddress!, cookieSize)
                }
            }
        }
        var maxFrames: UInt32 = 0
        var tapFormat = AudioStreamBasicDescription()
        var tap: AudioQueueProcessingTapRef?
        let result = AudioQueueProcessingTapNew(
            queue,
            { info, tap, requested, stamp, flags, count, buffers in
                guard AudioQueueProcessingTapGetSourceAudio(tap, requested, stamp, flags, count, buffers) == noErr
                else {
                    count.pointee = 0
                    return
                }
                let stream = ReceiverStream.get(info)
                let length = Int(count.pointee)
                let audible = stream.selected.load(ordering: .acquiring)
                var offset = 0
                for buffer in UnsafeMutableAudioBufferListPointer(buffers) {
                    let stride = Int(buffer.mNumberChannels)
                    guard let samples = buffer.mData?.assumingMemoryBound(to: Float.self), offset + stride <= 2,
                        length * stride * 4 <= Int(buffer.mDataByteSize)
                    else { return }
                    if audible {
                        for i in 0..<stride {
                            stream.mix.filter(
                                samples + i, count: length, step: stride, rate: stream.rate,
                                memory: stream.memory + offset * 4, web: true)
                            offset += 1
                        }
                    } else {
                        samples.update(repeating: 0, count: length * stride)
                    }
                }
                stream.frames.wrappingAdd(length, ordering: .relaxed)
            }, info, .preEffects, &maxFrames, &tapFormat, &tap)
        guard result == noErr, tapFormat.mSampleRate > 0, tapFormat.mFormatFlags & kAudioFormatFlagIsFloat != 0,
            tapFormat.mBitsPerChannel == 32
        else {
            failed.store(true, ordering: .relaxed)
            return
        }
        rate = tapFormat.mSampleRate
    }

    private func enqueue(
        _ size: UInt32, _ count: UInt32, _ bytes: UnsafeRawPointer,
        _ packets: UnsafeMutablePointer<AudioStreamPacketDescription>?
    ) {
        guard let queue, let packets, !failed.load(ordering: .relaxed) else {
            failed.store(true, ordering: .relaxed)
            return
        }
        for first in stride(from: 0, to: Int(count), by: 8) {
            guard !stopped.load(ordering: .acquiring) else { return }
            let end = min(first + 8, Int(count))
            let start = packets[first].mStartOffset
            let length = packets[end - 1].mStartOffset + Int64(packets[end - 1].mDataByteSize) - start
            guard start >= 0, length > 0, length + start <= size, space.wait(timeout: .now() + 1) == .success else {
                failed.store(true, ordering: .relaxed)
                return
            }
            var buffer: AudioQueueBufferRef?
            guard
                AudioQueueAllocateBufferWithPacketDescriptions(queue, UInt32(length), UInt32(end - first), &buffer)
                    == noErr,
                let buffer, let desc = buffer.pointee.mPacketDescriptions
            else {
                failed.store(true, ordering: .relaxed)
                return
            }
            buffer.pointee.mAudioData.copyMemory(from: bytes + Int(start), byteCount: Int(length))
            buffer.pointee.mAudioDataByteSize = UInt32(length)
            for i in first..<end {
                desc[i - first] = packets[i]
                desc[i - first].mStartOffset -= start
            }
            buffer.pointee.mPacketDescriptionCount = UInt32(end - first)
            guard AudioQueueEnqueueBuffer(queue, buffer, 0, nil) == noErr else {
                failed.store(true, ordering: .relaxed)
                return
            }
            queued += 1
            if packetCount < 16 {
                packetCount += end - first
                if queued >= 10 { packetCount = 16 }
            } else {
                continue
            }
            if packetCount >= 16 && AudioQueueStart(queue, nil) != noErr {
                failed.store(true, ordering: .relaxed)
                return
            }
        }
    }
}

@_cdecl("lectio_stream_new")
public func streamNew(_ sound: UnsafeRawPointer, _ url: UnsafeRawPointer) -> UnsafeMutableRawPointer {
    let mix = Unmanaged<ReceiverMix>.fromOpaque(sound).takeUnretainedValue()
    let address = Unmanaged<NSURL>.fromOpaque(url).takeUnretainedValue() as URL
    return Unmanaged.passRetained(ReceiverStream(mix, address)).toOpaque()
}

@_cdecl("lectio_stream_free")
public func streamFree(_ pointer: UnsafeRawPointer) {
    Unmanaged<ReceiverStream>.fromOpaque(pointer).takeRetainedValue().stop()
}

@_cdecl("lectio_stream_play")
public func streamPlay(_ pointer: UnsafeRawPointer) {
    Unmanaged<ReceiverStream>.fromOpaque(pointer).takeUnretainedValue().selected.store(true, ordering: .releasing)
}

@_cdecl("lectio_stream_progress")
public func streamProgress(_ pointer: UnsafeRawPointer, _ title: UnsafeMutablePointer<UnsafeMutableRawPointer?>)
    -> Int
{
    let stream = Unmanaged<ReceiverStream>.fromOpaque(pointer).takeUnretainedValue()
    if stream.failed.load(ordering: .relaxed) { return -1 }
    if let name = stream.title.withLock({ $0 }) {
        title.pointee = Unmanaged.passRetained(name as NSString).toOpaque()
    }
    return stream.frames.load(ordering: .relaxed)
}
