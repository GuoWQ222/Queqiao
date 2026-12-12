import AVFoundation
import CoreMedia
import VideoToolbox

/// Retains only the newest decoded pixel buffer while AVFoundation is busy.
private final class VideoPresentation {
    private struct Picture {
        let image: CVPixelBuffer
        let time: CMTime
    }

    private let layer: AVSampleBufferDisplayLayer
    private let queue = DispatchQueue(label: "queqiao-present", qos: .userInteractive)
    private let lock = NSLock()
    private var generation = 0
    // Only the presentation queue updates this, after flushing the old samples.
    private var flushedGeneration = 0
    private var lastSequence = 0
    private var latest: Picture?
    private var blockedSince: TimeInterval?
    private var scheduled = false
    private var stopped = false

    init(_ layer: AVSampleBufferDisplayLayer) {
        self.layer = layer
    }

    func reset(_ generation: Int) {
        lock.withLock {
            self.generation = generation
            latest = nil
            blockedSince = nil
        }
        queue.async {
            if #available(iOS 17.0, *) {
                self.layer.sampleBufferRenderer.flush()
            } else {
                self.layer.flush()
            }
            self.flushedGeneration = generation
        }
    }

    func stop() {
        lock.withLock {
            stopped = true
            latest = nil
            blockedSince = nil
        }
    }

    func submit(_ image: CVPixelBuffer, time: CMTime, sequence: Int, generation: Int,
                decodeMicros: UInt32?, delayed: Bool) {
        let start = lock.withLock {
            guard !stopped, self.generation == generation, sequence > lastSequence else { return false }
            if let decodeMicros {
                qq_video_decoded(Engine.shared.core, decodeMicros, delayed ? 1 : 0)
            }
            lastSequence = sequence
            latest = Picture(image: image, time: time)
            guard !scheduled else { return false }
            scheduled = true
            return true
        }
        if start { queue.async { self.present() } }
    }

    private func present() {
        let ready: Bool
        if #available(iOS 17.0, *) {
            let renderer = layer.sampleBufferRenderer
            if renderer.status == .failed { renderer.flush() }
            ready = renderer.isReadyForMoreMediaData
        } else {
            if layer.status == .failed { layer.flush() }
            ready = layer.isReadyForMoreMediaData
        }
        let (picture, retry) = lock.withLock { () -> (Picture?, Bool) in
            guard !stopped, let next = latest else {
                scheduled = false
                return (nil, false)
            }
            guard generation == flushedGeneration else { return (nil, true) }
            if !ready {
                let now = ProcessInfo.processInfo.systemUptime
                let since = blockedSince ?? now
                blockedSince = since
                if now - since < 0.15 { return (nil, true) }
            }
            blockedSince = nil
            latest = nil
            scheduled = false
            return (next, false)
        }
        if retry {
            queue.asyncAfter(deadline: .now() + .milliseconds(4)) { self.present() }
            return
        }
        guard let picture else { return }
        guard ready else {
            Engine.shared.command(["video_overload": [String: Any]()])
            return
        }
        var format: CMVideoFormatDescription?
        guard CMVideoFormatDescriptionCreateForImageBuffer(
            allocator: kCFAllocatorDefault, imageBuffer: picture.image, formatDescriptionOut: &format
        ) == noErr, let format else { return }
        var timing = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: picture.time, decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        guard CMSampleBufferCreateReadyWithImageBuffer(
            allocator: kCFAllocatorDefault, imageBuffer: picture.image, formatDescription: format,
            sampleTiming: &timing, sampleBufferOut: &sample
        ) == noErr, let sample else { return }
        VideoDecoder.showImmediately(sample)
        if #available(iOS 17.0, *) {
            layer.sampleBufferRenderer.enqueue(sample)
        } else {
            layer.enqueue(sample)
        }
        VideoDecoder.didShow()
    }
}

private final class VideoOutput {
    let presentation: VideoPresentation
    let generation: Int
    private let lock = NSLock()
    private var jobs: [Int: (start: TimeInterval, keyframe: Bool)] = [:]
    private var failed = false

    init(presentation: VideoPresentation, generation: Int) {
        self.presentation = presentation
        self.generation = generation
    }

    var full: Bool { lock.withLock { jobs.count >= 3 } }

    func takeFault() -> Bool {
        lock.withLock {
            let now = ProcessInfo.processInfo.systemUptime
            let result = failed || jobs.values.contains { now - $0.start > 1 }
            failed = false
            return result
        }
    }

    func begin(_ sequence: Int, keyframe: Bool) {
        lock.withLock { jobs[sequence] = (ProcessInfo.processInfo.systemUptime, keyframe) }
    }

    func finish(_ sequence: Int, status: OSStatus, image: CVPixelBuffer?, time: CMTime) {
        let timing = lock.withLock { () -> (UInt32?, Bool)? in
            guard let job = jobs.removeValue(forKey: sequence) else { return nil }
            if status != noErr { failed = true; return nil }
            let now = ProcessInfo.processInfo.systemUptime
            let micros = UInt32(clamping: Int((now - job.start) * 1_000_000))
            return (job.keyframe ? nil : micros, jobs.values.contains { now - $0.start >= 0.025 })
        }
        if let timing, let image {
            presentation.submit(image, time: time, sequence: sequence, generation: generation,
                                decodeMicros: timing.0, delayed: timing.1)
        }
    }
}

/// The feeder owns VideoToolbox. Its output callback transfers pixel buffers
/// to a coalescing presentation queue, independently of UIKit.
final class VideoDecoder {
    private static let counterLock = NSLock()
    private static var count = 0
    static var shownTotal: Int { counterLock.withLock { count } }
    fileprivate static func didShow() { counterLock.withLock { count += 1 } }

    private let presentation: VideoPresentation
    private let onSize: (CGSize) -> Void
    private let state = NSLock()
    private var running = true
    private var format: CMVideoFormatDescription?
    private var parameterSets: [Data] = []
    private var codec: UInt32 = 99
    private var waitingForKeyframe = true
    private var size = CGSize.zero
    private var lastAsk = Date.distantPast
    private var decoder: VTDecompressionSession?
    private var output: VideoOutput?
    private var generation = 0
    private var sequence = 0

    /// Asks the core for a keyframe, at most every half second (the transport spaces them 600 ms apart too).
    private func askKeyframe() {
        guard Date().timeIntervalSince(lastAsk) > 0.5 else { return }
        lastAsk = Date()
        Engine.shared.command(["keyframe": [String: Any]()])
    }

    init(layer: AVSampleBufferDisplayLayer, onSize: @escaping (CGSize) -> Void) {
        presentation = VideoPresentation(layer)
        self.onSize = onSize
        let thread = Thread { [weak self] in self?.run() }
        thread.name = "queqiao-decode"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    func stop() {
        state.withLock { running = false }
        presentation.stop()
    }

    private func run() {
        var capacity = 8 << 20
        var buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: capacity)
        defer {
            buffer.deallocate()
            retireDecoder()
        }
        var info = QqFrameInfo()
        askKeyframe()
        while state.withLock({ running }) {
            if output?.takeFault() == true {
                retireDecoder()
                waitingForKeyframe = true
                Engine.shared.command(["video_overload": [String: Any]()])
                askKeyframe()
            }
            if output?.full == true {
                Thread.sleep(forTimeInterval: 0.004)
                continue
            }
            let length = qq_next_frame(Engine.shared.core, 20, buffer, capacity, &info)
            guard state.withLock({ running }) else { break }
            if length > 0 {
                autoreleasepool {
                    feed(UnsafeBufferPointer(start: buffer, count: length), codec: info.codec,
                         afterLoss: info.after_loss != 0, time: CMTime(value: Int64(bitPattern: info.time_90khz), timescale: 90_000))
                }
            } else if length < 0 {
                if -length <= 16 << 20 {
                    buffer.deallocate()
                    capacity = -length
                    buffer = .allocate(capacity: capacity)
                }
                waitingForKeyframe = true
                askKeyframe()
            }
        }
    }

    private func retireDecoder() {
        generation += 1
        presentation.reset(generation)
        if let decoder, let output {
            // A stuck native decoder can finish independently. Its callback's
            // refcon is retained until invalidation returns.
            DispatchQueue.global(qos: .utility).async {
                withExtendedLifetime(output) { VTDecompressionSessionInvalidate(decoder) }
            }
        }
        decoder = nil
        output = nil
    }

    private func openDecoder(_ format: CMVideoFormatDescription) -> Bool {
        let box = VideoOutput(presentation: presentation, generation: generation)
        var callback = VTDecompressionOutputCallbackRecord(
            decompressionOutputCallback: { ref, frame, status, _, image, time, _ in
                guard let ref, let frame else { return }
                Unmanaged<VideoOutput>.fromOpaque(ref).takeUnretainedValue()
                    .finish(Int(bitPattern: frame), status: status, image: image, time: time)
            },
            decompressionOutputRefCon: Unmanaged.passUnretained(box).toOpaque()
        )
        let attributes = [kCVPixelBufferIOSurfacePropertiesKey as String: [String: Any]()] as CFDictionary
        var session: VTDecompressionSession?
        guard VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault, formatDescription: format, decoderSpecification: nil,
            imageBufferAttributes: attributes, outputCallback: &callback, decompressionSessionOut: &session
        ) == noErr, let session else { return false }
        VTSessionSetProperty(session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        decoder = session
        output = box
        return true
    }

    /// The NAL units of an Annex B frame (without their start codes).
    private static func units(_ data: UnsafeBufferPointer<UInt8>) -> [UnsafeBufferPointer<UInt8>] {
        var starts: [(Int, Int)] = [] // (start code position, payload position)
        var i = 0
        let n = data.count
        while i + 2 < n {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                let at = (i > 0 && data[i - 1] == 0) ? i - 1 : i
                starts.append((at, i + 3))
                i += 3
            } else {
                i += 1
            }
        }
        var result: [UnsafeBufferPointer<UInt8>] = []
        for (k, start) in starts.enumerated() {
            let end = k + 1 < starts.count ? starts[k + 1].0 : n
            if end > start.1 {
                result.append(UnsafeBufferPointer(rebasing: data[start.1..<end]))
            }
        }
        return result
    }

    private func feed(_ data: UnsafeBufferPointer<UInt8>, codec: UInt32, afterLoss: Bool, time: CMTime) {
        let hevc = codec == 2
        guard codec == 0 || hevc else { return } // AV1 is not asked for (the core offers H.264 and H.265).
        if codec != self.codec {
            retireDecoder()
            self.codec = codec
            format = nil
            parameterSets = []
            waitingForKeyframe = true
        }
        if afterLoss { waitingForKeyframe = true }
        var sets: [Data] = []
        var slices: [UnsafeBufferPointer<UInt8>] = []
        var keyframe = false
        for unit in VideoDecoder.units(data) {
            guard let header = unit.first else { continue }
            if hevc {
                let type = (header >> 1) & 0x3F
                switch type {
                case 32, 33, 34: sets.append(Data(unit))
                case 35: break // access unit delimiter
                default:
                    if (16...21).contains(type) { keyframe = true }
                    slices.append(unit)
                }
            } else {
                let type = header & 0x1F
                switch type {
                case 7, 8: sets.append(Data(unit))
                case 9: break
                default:
                    if type == 5 { keyframe = true }
                    slices.append(unit)
                }
            }
        }
        if !sets.isEmpty && sets != parameterSets {
            if let made = VideoDecoder.makeFormat(sets, hevc: hevc) {
                retireDecoder()
                waitingForKeyframe = true
                format = made
                parameterSets = sets
                let dimensions = CMVideoFormatDescriptionGetPresentationDimensions(
                    made, usePixelAspectRatio: false, useCleanAperture: true)
                if dimensions != size {
                    size = dimensions
                    DispatchQueue.main.async { self.onSize(dimensions) }
                }
                // The codec and size for the session's Network page.
                let info = StreamInfo(codec: hevc ? "H.265" : "H.264", width: Int(dimensions.width),
                                      height: Int(dimensions.height))
                DispatchQueue.main.async {
                    if Engine.shared.stream != info { Engine.shared.stream = info }
                }
            }
        }
        if waitingForKeyframe && !keyframe {
            askKeyframe()
            return
        }
        guard let format, !slices.isEmpty, let sample = VideoDecoder.makeSample(slices, format: format, time: time) else {
            askKeyframe()
            return
        }
        if decoder == nil, !openDecoder(format) {
            waitingForKeyframe = true
            askKeyframe()
            return
        }
        guard let decoder, let output else { return }
        waitingForKeyframe = false
        sequence += 1
        output.begin(sequence, keyframe: keyframe)
        var info = VTDecodeInfoFlags()
        let status = VTDecompressionSessionDecodeFrame(
            decoder, sampleBuffer: sample, flags: [._EnableAsynchronousDecompression],
            frameRefcon: UnsafeMutableRawPointer(bitPattern: sequence), infoFlagsOut: &info
        )
        if status != noErr || info.contains(.frameDropped) {
            output.finish(sequence, status: status, image: nil, time: time)
        }
    }

    private static func makeFormat(_ sets: [Data], hevc: Bool) -> CMVideoFormatDescription? {
        let copies = sets.map { data -> UnsafeMutablePointer<UInt8> in
            let copy = UnsafeMutablePointer<UInt8>.allocate(capacity: max(1, data.count))
            data.copyBytes(to: copy, count: data.count)
            return copy
        }
        defer { copies.forEach { $0.deallocate() } }
        let pointers: [UnsafePointer<UInt8>] = copies.map { UnsafePointer($0) }
        let sizes = sets.map { $0.count }
        var description: CMFormatDescription?
        let status = pointers.withUnsafeBufferPointer { p -> OSStatus in
            sizes.withUnsafeBufferPointer { s -> OSStatus in
                if hevc {
                    return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        allocator: kCFAllocatorDefault, parameterSetCount: sets.count,
                        parameterSetPointers: p.baseAddress!, parameterSetSizes: s.baseAddress!,
                        nalUnitHeaderLength: 4, extensions: nil, formatDescriptionOut: &description)
                }
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault, parameterSetCount: sets.count,
                    parameterSetPointers: p.baseAddress!, parameterSetSizes: s.baseAddress!,
                    nalUnitHeaderLength: 4, formatDescriptionOut: &description)
            }
        }
        return status == noErr ? description : nil
    }

    /// The slices as one sample: each NAL unit after its length (4 bytes, big-endian).
    private static func makeSample(_ slices: [UnsafeBufferPointer<UInt8>], format: CMFormatDescription, time: CMTime) -> CMSampleBuffer? {
        var bytes = Data()
        for slice in slices {
            var length = UInt32(slice.count).bigEndian
            withUnsafeBytes(of: &length) { bytes.append(contentsOf: $0) }
            bytes.append(slice)
        }
        var block: CMBlockBuffer?
        guard CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: bytes.count,
            blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
            dataLength: bytes.count, flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block) == noErr,
            let block else { return nil }
        let copied = bytes.withUnsafeBytes { raw -> OSStatus in
            CMBlockBufferReplaceDataBytes(with: raw.baseAddress!, blockBuffer: block,
                                          offsetIntoDestination: 0, dataLength: bytes.count)
        }
        guard copied == noErr else { return nil }
        var sample: CMSampleBuffer?
        var sampleSize = bytes.count
        var timing = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: time, decodeTimeStamp: .invalid)
        guard CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format, sampleCount: 1,
            sampleTimingEntryCount: 1, sampleTimingArray: &timing, sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize, sampleBufferOut: &sample) == noErr else { return nil }
        return sample
    }

    fileprivate static func showImmediately(_ sample: CMSampleBuffer) {
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true),
           CFArrayGetCount(attachments) > 0 {
            let dictionary = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(dictionary,
                                 Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                                 Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
        }
    }
}
