import Foundation
import AVFoundation
import Speech
import SoundAnalysis

/// `audio.*` capabilities. Transcription uses SpeechAnalyzer/SpeechTranscriber
/// (on-device, OS 26+); it never starts an asset download itself, so a missing
/// locale surfaces as `assets_not_installed`. Classification uses SoundAnalysis'
/// built-in classifier (303 labels on this OS).
public final class AppleAudioProvider: AudioAnalyzing, @unchecked Sendable {
    private let gate: Gate
    public init(maxConcurrency: Int = 2) { gate = Gate(limit: maxConcurrency) }

    public var capabilities: [Capability] { [.audioTranscribe, .audioClassify] }

    public func health(deep: Bool) async -> [CapabilityHealth] {
        var tr = CapabilityHealth(capability: .audioTranscribe, ready: false, state: "not_probed")
        if SpeechTranscriber.isAvailable {
            let installed = await SpeechTranscriber.installedLocales.map { $0.identifier }.sorted()
            tr.info["installed_locales"] = installed.joined(separator: ",")
            tr.ready = !installed.isEmpty
            tr.state = installed.isEmpty ? "assets_not_installed" : "not_probed"
            tr.ready = false
            if deep, !installed.isEmpty {   // real probe: decode half a second of silence
                let t0 = Date()
                do {
                    _ = try await transcribe(audio: Self.silentWAV(seconds: 0.5), fileExtension: "wav", locale: nil)
                    tr.ready = true; tr.state = "ready"; tr.probeMillis = Date().timeIntervalSince(t0) * 1000
                } catch { tr.state = "probe_failed"; tr.detail = "\(error)" }
            }
        } else { tr.state = "device_not_eligible"; tr.detail = "SpeechTranscriber unavailable" }
        var cl = CapabilityHealth(capability: .audioClassify, ready: false, state: "not_probed")
        let t0 = Date()
        do {
            let r = try SNClassifySoundRequest(classifierIdentifier: .version1)
            cl.info["labels"] = String(r.knownClassifications.count)
            cl.info["classifier"] = "version1"
            if deep { cl.ready = true; cl.state = "ready"; cl.probeMillis = Date().timeIntervalSince(t0) * 1000 }
        } catch { cl.state = "probe_failed"; cl.detail = "\(error)" }
        return [tr, cl]
    }

    /// 16 kHz mono 16-bit PCM silence, for the health probe.
    static func silentWAV(seconds: Double) -> Data {
        let n = Int(16000 * seconds), bytes = n * 2
        var d = Data("RIFF".utf8)
        func u32(_ v: Int) -> Data { withUnsafeBytes(of: UInt32(v).littleEndian) { Data($0) } }
        func u16(_ v: Int) -> Data { withUnsafeBytes(of: UInt16(v).littleEndian) { Data($0) } }
        d += u32(36 + bytes) + Data("WAVEfmt ".utf8) + u32(16) + u16(1) + u16(1) + u32(16000) + u32(32000) + u16(2) + u16(16)
        d += Data("data".utf8) + u32(bytes) + Data(count: bytes)
        return d
    }

    // MARK: Temp files

    static func withTempFile<T>(_ data: Data, ext: String?, _ body: (URL) async throws -> T) async throws -> T {
        let safeExt = (ext ?? "wav").filter { $0.isLetter || $0.isNumber }.prefix(5)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("weft-apple-shim", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        let url = dir.appendingPathComponent(UUID().uuidString + "." + (safeExt.isEmpty ? "wav" : String(safeExt)))
        try data.write(to: url, options: .atomic)
        defer { try? FileManager.default.removeItem(at: url) }
        return try await body(url)
    }

    // MARK: Transcribe

    public func transcribe(audio: Data, fileExtension: String?, locale: String?) async throws -> TranscriptionResult {
        guard SpeechTranscriber.isAvailable else { throw ShimError.deviceNotEligible("SpeechTranscriber is unavailable") }
        let want = Locale(identifier: (locale ?? "en-US").replacingOccurrences(of: "-", with: "_"))
        let installed = await SpeechTranscriber.installedLocales
        guard let loc = installed.first(where: { $0.identifier == want.identifier })
                ?? installed.first(where: { $0.language.languageCode == want.language.languageCode }) else {
            throw ShimError.assetsNotInstalled("no installed speech locale matches '\(locale ?? "en-US")'")
        }
        return try await gate.run { [self] in
            try await Self.withTempFile(audio, ext: fileExtension) { url in
                try await self.runTranscription(url: url, locale: loc)
            }
        }
    }

    private func runTranscription(url: URL, locale: Locale) async throws -> TranscriptionResult {
        let file: AVAudioFile
        do { file = try AVAudioFile(forReading: url) }
        catch { throw ShimError.invalidRequest("audio could not be read: \(error.localizedDescription)") }
        let duration = Double(file.length) / file.processingFormat.sampleRate
        let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
        // AssetInventory.status reads `.supported` on this OS even for locales that are in
        // `installedLocales` and transcribe fine, so installedLocales (checked by the caller) is the gate.
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let collector = Task { () -> String in
            var parts: [String] = []
            for try await r in transcriber.results { parts.append(String(r.text.characters)) }
            return parts.joined()
        }
        do {
            if let last = try await analyzer.analyzeSequence(from: file) {
                try await analyzer.finalizeAndFinish(through: last)
            } else { await analyzer.cancelAndFinishNow() }
            let text = try await collector.value
            return TranscriptionResult(text: text.trimmingCharacters(in: .whitespacesAndNewlines),
                                       locale: locale.identifier, durationSeconds: duration)
        } catch {
            collector.cancel()
            throw ShimError.generationFailed("transcription failed: \(error.localizedDescription)")
        }
    }

    // MARK: Classify

    final class Collector: NSObject, SNResultsObserving, @unchecked Sendable {
        var best: [String: Double] = [:]
        var failure: Error?
        func request(_ request: SNRequest, didProduce result: SNResult) {
            guard let r = result as? SNClassificationResult else { return }
            for c in r.classifications { best[c.identifier] = max(best[c.identifier] ?? 0, c.confidence) }
        }
        func request(_ request: SNRequest, didFailWithError error: Error) { failure = error }
        func requestDidComplete(_ request: SNRequest) {}
    }

    public func classify(audio: Data, fileExtension: String?, topK: Int, minConfidence: Double) async throws -> [ImageLabel] {
        try await gate.run { [self] in
            try await Self.withTempFile(audio, ext: fileExtension) { url in
                try await self.runClassify(url: url, topK: topK, minConfidence: minConfidence)
            }
        }
    }

    private func runClassify(url: URL, topK: Int, minConfidence: Double) async throws -> [ImageLabel] {
        let analyzer: SNAudioFileAnalyzer
        let request: SNClassifySoundRequest
        do {
            analyzer = try SNAudioFileAnalyzer(url: url)
            request = try SNClassifySoundRequest(classifierIdentifier: .version1)
        } catch { throw ShimError.invalidRequest("audio could not be read: \(error.localizedDescription)") }
        let col = Collector()
        do { try analyzer.add(request, withObserver: col) }
        catch { throw ShimError.generationFailed("classifier setup failed: \(error.localizedDescription)") }
        await analyzer.analyze()
        if let f = col.failure { throw ShimError.generationFailed("classification failed: \(f.localizedDescription)") }
        return col.best.filter { $0.value >= minConfidence }.sorted { $0.value > $1.value }.prefix(max(1, topK))
            .map { ImageLabel(label: $0.key, confidence: $0.value) }
    }
}
