// dock-dictation：GUI 语音输入的听写助手。macOS 26+ 的 SpeechAnalyzer，录音和识别全在本机。
// 由 Tauri 端（src/dictation.rs）拉起；build.rs 用 swiftc 编出来，打包时随 App 放进 Contents/MacOS。
//
// stdout 一行一个 JSON 事件：
//   {"event":"ready","locale":"zh-CN"}                   录音和识别都起来了
//   {"event":"status","text":"正在下载语音模型…"}
//   {"event":"levels","hop":0.033,"frames":[[0.1,…],…]}  各频段音量（0–1，低频在前），每帧 hop 秒
//   {"event":"text","final":"…","partial":"…"}           到目前为止定下来的 + 还在变的那段
//   {"event":"done"}                                      stop 之后收尾完毕，随后退出
//   {"event":"error","message":"…"}                       中文说明，随后退出
// stdin 一行一个命令：stop = 停止录音、把剩下的识别完；cancel 或关掉 stdin = 立刻退出。
// 参数：--locale zh-CN（默认）；--file <音频>（测试用：按实际时长喂文件、不开麦克风，喂完自动 stop）。

import AVFoundation
import Accelerate
import Foundation
import Speech

// MARK: - 输出

final class Output: @unchecked Sendable {
    private let lock = NSLock()

    func send(_ object: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: object) else { return }
        lock.lock()
        defer { lock.unlock() }
        FileHandle.standardOutput.write(data + Data([0x0A]))
    }

    func fail(_ message: String) -> Never {
        send(["event": "error", "message": message])
        exit(1)
    }
}

let out = Output()

struct Failure: Error {
    let message: String
    init(_ message: String) { self.message = message }
}

// MARK: - 频段音量

/// 每 1/30 秒算一帧：2048 点 FFT，80 Hz–8 kHz 按对数分 24 段，dB 按自适应的底噪 / 峰值归一到 0–1。
final class Spectrum: @unchecked Sendable {
    static let bands = 24
    private let size = 2048
    private let hop: Int
    let hopSeconds: Double
    private let fft: vDSP.FFT<DSPSplitComplex>
    private let window: [Float]
    private let edges: [Int]
    private var history: [Float]
    private var pending: [Float] = []
    private var floorDb: Float = -70
    private var peakDb: Float = -30

    init(sampleRate: Double) {
        hop = max(256, Int(sampleRate / 30))
        hopSeconds = Double(hop) / sampleRate
        fft = vDSP.FFT(log2n: 11, radix: .radix2, ofType: DSPSplitComplex.self)!
        window = vDSP.window(ofType: Float.self, usingSequence: .hanningDenormalized, count: 2048, isHalfWindow: false)
        history = [Float](repeating: 0, count: 2048)
        let binHz = sampleRate / 2048
        let (low, high) = (80.0, min(8000.0, sampleRate / 2 - binHz))
        var edges: [Int] = []
        for i in 0...Spectrum.bands {
            let hz = low * pow(high / low, Double(i) / Double(Spectrum.bands))
            edges.append(max(1, Int((hz / binHz).rounded())))
        }
        // 低频段可能挤在同一个 bin 上：每段至少一个 bin。
        for i in 1..<edges.count where edges[i] <= edges[i - 1] {
            edges[i] = edges[i - 1] + 1
        }
        self.edges = edges
    }

    /// 喂一段单声道样本，回这段凑出来的帧（可能是 0 帧）。
    func push(_ samples: UnsafeBufferPointer<Float>) -> [[Double]] {
        pending.append(contentsOf: samples)
        var frames: [[Double]] = []
        while pending.count >= hop {
            history.removeFirst(hop)
            history.append(contentsOf: pending.prefix(hop))
            pending.removeFirst(hop)
            frames.append(frame())
        }
        return frames
    }

    private func frame() -> [Double] {
        let windowed = vDSP.multiply(history, window)
        var real = [Float](repeating: 0, count: size / 2)
        var imag = [Float](repeating: 0, count: size / 2)
        var power = [Float](repeating: 0, count: size / 2)
        real.withUnsafeMutableBufferPointer { rp in
            imag.withUnsafeMutableBufferPointer { ip in
                var split = DSPSplitComplex(realp: rp.baseAddress!, imagp: ip.baseAddress!)
                windowed.withUnsafeBufferPointer { wp in
                    wp.baseAddress!.withMemoryRebound(to: DSPComplex.self, capacity: size / 2) {
                        vDSP_ctoz($0, 2, &split, 1, vDSP_Length(size / 2))
                    }
                }
                fft.forward(input: split, output: &split)
                vDSP_zvmags(&split, 1, &power, 1, vDSP_Length(size / 2))
            }
        }
        var db = [Float](repeating: 0, count: Spectrum.bands)
        for b in 0..<Spectrum.bands {
            let lo = min(edges[b], size / 2 - 1)
            let hi = min(max(edges[b + 1], lo + 1), size / 2)
            let mean = power[lo..<hi].reduce(0, +) / Float(hi - lo)
            // 人声高频能量低：每升一个八度补 3 dB，各列高低更匀。
            let octaves = log2(Float(b + 1))
            db[b] = 10 * log10(mean + 1e-12) + 3 * octaves
        }
        let loudest = db.max() ?? -120
        let average = db.reduce(0, +) / Float(db.count)
        // 底噪：安静时跟下去，说话时慢慢往上爬；峰值：一下顶上去，慢慢落（不落进底噪）。
        floorDb = average < floorDb ? average : floorDb + 0.02
        peakDb = max(peakDb - 0.12, loudest, floorDb + 30)
        // 只看峰值往下 42 dB 的窗口：各段高低拉得开，静下来全落到 0。
        let low = max(floorDb + 8, peakDb - 42)
        let range = max(peakDb - low, 20)
        return db.map { Double(min(max(($0 - low) / range, 0), 1) * 100).rounded() / 100 }
    }
}

// MARK: - 听写

@available(macOS 26.0, *)
final class Dictation: @unchecked Sendable {
    private let locale: Locale
    private let file: URL?
    private let stopSignal: AsyncStream<Void>
    private var spectrum: Spectrum?
    private var converter: AVAudioConverter?
    private var analyzerFormat: AVAudioFormat?
    private var input: AsyncStream<AnalyzerInput>.Continuation?
    private var engine: AVAudioEngine?

    init(locale: Locale, file: URL?, stopSignal: AsyncStream<Void>) {
        self.locale = locale
        self.file = file
        self.stopSignal = stopSignal
    }

    func run() async throws {
        guard SpeechTranscriber.isAvailable else { throw Failure("这台 Mac 用不了本机语音识别") }
        guard let supported = await SpeechTranscriber.supportedLocale(equivalentTo: locale) else {
            throw Failure("本机语音识别不支持「\(locale.identifier)」")
        }
        if file == nil, await !AVAudioApplication.requestRecordPermission() {
            throw Failure("没有麦克风权限：在「系统设置 › 隐私与安全性 › 麦克风」里允许 Dock")
        }
        // 边说边出字要用 progressive（带 fastResults）：只开 volatileResults 时，结果会攒十来秒一批批出来。
        let transcriber = SpeechTranscriber(locale: supported, preset: .progressiveTranscription)
        if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
            out.send(["event": "status", "text": "正在下载语音模型…"])
            try await request.downloadAndInstall()
        }
        guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]) else {
            throw Failure("语音识别没给出可用的音频格式")
        }
        analyzerFormat = format
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let (stream, continuation) = AsyncStream<AnalyzerInput>.makeStream()
        input = continuation

        let results = Task {
            var final = ""
            var partial = ""
            for try await result in transcriber.results {
                let text = String(result.text.characters)
                if result.isFinal {
                    final += text
                    partial = ""
                } else {
                    partial = text
                }
                out.send(["event": "text", "final": final, "partial": partial])
            }
        }

        try await analyzer.start(inputSequence: stream)
        if let file {
            let feeding = Task { try await self.feed(file) }
            out.send(["event": "ready", "locale": supported.identifier(.bcp47)])
            // 喂完或收到 stop，先到先停。
            await withTaskGroup(of: Void.self) { group in
                group.addTask { _ = try? await feeding.value }
                group.addTask { await self.waitForStop() }
                await group.next()
                feeding.cancel()
                group.cancelAll()
            }
        } else {
            try startMicrophone()
            out.send(["event": "ready", "locale": supported.identifier(.bcp47)])
            await waitForStop()
            stopMicrophone()
        }
        continuation.finish()
        try await analyzer.finalizeAndFinishThroughEndOfInput()
        try await results.value
        out.send(["event": "done"])
    }

    private func waitForStop() async {
        for await _ in stopSignal { return }
    }

    private func startMicrophone() throws {
        let engine = AVAudioEngine()
        let node = engine.inputNode
        let format = node.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else { throw Failure("没找到可用的麦克风") }
        prepare(for: format)
        node.installTap(onBus: 0, bufferSize: 1024, format: format) { @Sendable [self] buffer, _ in
            self.consume(buffer)
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            throw Failure("麦克风打不开：\(error.localizedDescription)")
        }
        self.engine = engine
    }

    private func stopMicrophone() {
        engine?.inputNode.removeTap(onBus: 0)
        engine?.stop()
        engine = nil
    }

    /// 测试用：按实际时长一段段喂文件。
    private func feed(_ url: URL) async throws {
        let file = try AVAudioFile(forReading: url)
        let format = file.processingFormat
        prepare(for: format)
        let chunk = AVAudioFrameCount(format.sampleRate / 10)
        while file.framePosition < file.length {
            try Task.checkCancellation()
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: chunk) else { break }
            try file.read(into: buffer, frameCount: chunk)
            if buffer.frameLength == 0 { break }
            consume(buffer)
            try await Task.sleep(for: .seconds(Double(buffer.frameLength) / format.sampleRate))
        }
    }

    private func prepare(for format: AVAudioFormat) {
        spectrum = Spectrum(sampleRate: format.sampleRate)
        if let target = analyzerFormat, target != format {
            converter = AVAudioConverter(from: format, to: target)
        }
    }

    private func consume(_ buffer: AVAudioPCMBuffer) {
        if let samples = buffer.floatChannelData, let spectrum {
            let frames = spectrum.push(UnsafeBufferPointer(start: samples[0], count: Int(buffer.frameLength)))
            if !frames.isEmpty {
                out.send(["event": "levels", "hop": spectrum.hopSeconds, "frames": frames])
            }
        }
        if let converted = convert(buffer) {
            input?.yield(AnalyzerInput(buffer: converted))
        }
    }

    private func convert(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        guard let converter, let target = analyzerFormat else { return buffer }
        let ratio = target.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 64
        guard let converted = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return nil }
        final class Once: @unchecked Sendable { var given = false }
        let once = Once()
        var error: NSError?
        let status = converter.convert(to: converted, error: &error) { _, outStatus in
            if once.given {
                outStatus.pointee = .noDataNow
                return nil
            }
            once.given = true
            outStatus.pointee = .haveData
            return buffer
        }
        return status == .error || error != nil ? nil : converted
    }
}

// MARK: - 入口

/// stdin：stop → 发停止信号；cancel / EOF → 立刻退出。
func readCommands(stop: AsyncStream<Void>.Continuation) {
    Thread.detachNewThread {
        while let line = readLine() {
            switch line.trimmingCharacters(in: .whitespaces) {
            case "stop": stop.yield()
            case "cancel": exit(0)
            default: continue
            }
        }
        exit(0)
    }
}

@main
struct Main {
    static func main() async {
        var localeId = "zh-CN"
        var file: URL?
        var args = CommandLine.arguments.dropFirst().makeIterator()
        while let arg = args.next() {
            switch arg {
            case "--locale": localeId = args.next() ?? localeId
            case "--file": file = args.next().map { URL(fileURLWithPath: $0) }
            default: out.fail("不认识的参数：\(arg)")
            }
        }
        guard #available(macOS 26.0, *) else { out.fail("语音输入要 macOS 26 或更新") }
        let (stopSignal, stop) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        readCommands(stop: stop)
        do {
            try await Dictation(locale: Locale(identifier: localeId), file: file, stopSignal: stopSignal).run()
        } catch let failure as Failure {
            out.fail(failure.message)
        } catch {
            out.fail("语音识别出错：\(error.localizedDescription)")
        }
        exit(0)
    }
}
