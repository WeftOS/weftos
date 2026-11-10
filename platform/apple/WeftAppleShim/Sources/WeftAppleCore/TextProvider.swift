import Foundation
import FoundationModels
import ImageIO

/// `text.generate` over `SystemLanguageModel`. Stateless per request: a fresh
/// `LanguageModelSession` each call (history is folded into the prompt), which
/// keeps the shim restartable and the context window predictable.
public final class AppleTextProvider: TextGenerating, @unchecked Sendable {
    private let gate: Gate
    private let lock = NSLock()
    private var cachedHealth: (at: Date, value: CapabilityHealth)?

    public init(maxConcurrency: Int = 2) { gate = Gate(limit: maxConcurrency) }

    public var capabilities: [Capability] { [.textGenerate] }

    // MARK: Health

    public func health(deep: Bool) async -> [CapabilityHealth] {
        [await textHealth(deep: deep)]
    }

    func textHealth(deep: Bool, maxAge: TimeInterval = 60) async -> CapabilityHealth {
        let model = SystemLanguageModel.default
        var info: [String: String] = [:]
        switch model.availability {
        case .available: break
        case .unavailable(let reason):
            let state: String
            switch reason {
            case .deviceNotEligible: state = "device_not_eligible"
            case .appleIntelligenceNotEnabled: state = "apple_intelligence_not_enabled"
            case .modelNotReady: state = "model_not_ready"
            @unknown default: state = "unavailable"
            }
            return CapabilityHealth(capability: .textGenerate, ready: false, state: state, detail: "\(reason)")
        }
        info.merge(Self.modelInfo(model)) { $1 }
        if !deep {
            let c = lock.withLock { cachedHealth }
            if let c, Date().timeIntervalSince(c.at) < maxAge { return c.value }
            return CapabilityHealth(capability: .textGenerate, ready: false, state: "not_probed",
                                    detail: "availability reads available; run a deep probe", info: info)
        }
        let t0 = Date()
        var h: CapabilityHealth
        do {
            let s = LanguageModelSession(model: model, instructions: "You answer with one word.")
            _ = try await s.respond(to: "Say ok.", options: GenerationOptions(maximumResponseTokens: 4))
            h = CapabilityHealth(capability: .textGenerate, ready: true, state: "ready", info: info)
        } catch {
            let e = ErrorMapping.map(error)
            h = CapabilityHealth(capability: .textGenerate, ready: false,
                                 state: e.code == "model_not_ready" ? "model_not_ready" : "probe_failed",
                                 detail: e.message, info: info)
        }
        h.probeMillis = Date().timeIntervalSince(t0) * 1000
        lock.withLock { cachedHealth = (Date(), h) }
        return h
    }

    static func modelInfo(_ model: SystemLanguageModel) -> [String: String] {
        var info: [String: String] = [:]
        if #available(macOS 26.4, iOS 26.4, *) { info["context_size"] = String(model.contextSize) }
        if #available(macOS 27.0, iOS 27.0, *) { info["variant"] = String(describing: model.variant) }
        info["languages"] = model.supportedLanguages.compactMap { $0.languageCode?.identifier }.sorted().joined(separator: ",")
        return info
    }

    func variantString() -> String? {
        if #available(macOS 27.0, iOS 27.0, *) { return String(describing: SystemLanguageModel.default.variant) }
        return nil
    }

    // MARK: Generation

    public func generate(_ request: TextRequest) async throws -> TextResult {
        try await gate.run { [self] in try await self.generateUngated(request) }
    }

    func generateUngated(_ request: TextRequest) async throws -> TextResult {
        let (session, prompt, options, schema, mapper, sink) = try prepare(request)
        var warnings = mapper?.warnings ?? []
        do {
            let text: String
            var pt: Int?, ct: Int?
            if let schema {
                let r = try await session.respond(to: prompt, schema: schema, options: options)
                text = r.content.jsonString
                if #available(macOS 27.0, iOS 27.0, *) { pt = r.usage.input.totalTokenCount; ct = r.usage.output.totalTokenCount }
            } else {
                let r = try await session.respond(to: prompt, options: options)
                text = r.content
                if #available(macOS 27.0, iOS 27.0, *) { pt = r.usage.input.totalTokenCount; ct = r.usage.output.totalTokenCount }
            }
            if request.tools.isEmpty == false, sink.calls.isEmpty { warnings.append("tools offered, model answered without calling one") }
            return TextResult(text: text, toolCalls: sink.calls, warnings: warnings,
                              provenance: .current(modelVariant: variantString()), promptTokens: pt, completionTokens: ct)
        } catch {
            if !sink.calls.isEmpty {   // our proxy tool aborted the turn on purpose
                return TextResult(text: "", toolCalls: sink.calls, warnings: warnings,
                                  provenance: .current(modelVariant: variantString()))
            }
            throw ErrorMapping.map(error)
        }
    }

    public func stream(_ request: TextRequest) -> AsyncThrowingStream<TextChunk, Error> {
        AsyncThrowingStream { cont in
            let task = Task {
                do {
                    try await self.gate.run { [self] in
                        let (session, prompt, options, schema, _, _) = try prepare(request)
                        var sent = ""
                        if let schema {
                            for try await snap in session.streamResponse(to: prompt, schema: schema, options: options) {
                                cont.yield(TextChunk(text: snap.rawContent.jsonString, isSnapshot: true))
                            }
                        } else {
                            for try await snap in session.streamResponse(to: prompt, options: options) {
                                let full = snap.content
                                if full.hasPrefix(sent) { cont.yield(TextChunk(text: String(full.dropFirst(sent.count)), isSnapshot: false)) }
                                else { cont.yield(TextChunk(text: full, isSnapshot: true)) }
                                sent = full
                            }
                        }
                    }
                    cont.finish()
                } catch { cont.finish(throwing: ErrorMapping.map(error)) }
            }
            cont.onTermination = { _ in task.cancel() }
        }
    }

    // MARK: Request building

    final class ToolSink: @unchecked Sendable {
        private let lock = NSLock()
        private var _calls: [ToolCallResult] = []
        var calls: [ToolCallResult] { lock.lock(); defer { lock.unlock() }; return _calls }
        func add(_ c: ToolCallResult) { lock.lock(); _calls.append(c); lock.unlock() }
    }
    struct ToolCaptured: Error {}
    struct ProxyTool: Tool {
        typealias Arguments = GeneratedContent
        typealias Output = String
        let name: String
        let description: String
        let parameters: GenerationSchema
        let sink: ToolSink
        func call(arguments: GeneratedContent) async throws -> String {
            sink.add(ToolCallResult(id: "call_" + UUID().uuidString.prefix(8).lowercased(), name: name,
                                    argumentsJSON: arguments.jsonString))
            throw ToolCaptured()
        }
    }

    typealias Prepared = (LanguageModelSession, Prompt, GenerationOptions, GenerationSchema?, SchemaMapper?, ToolSink)

    func prepare(_ r: TextRequest) throws -> Prepared {
        let model = SystemLanguageModel.default
        if case .unavailable(let reason) = model.availability {
            switch reason {
            case .deviceNotEligible: throw ShimError.deviceNotEligible("this device cannot run the on-device model")
            case .appleIntelligenceNotEnabled: throw ShimError.appleIntelligenceNotEnabled("Apple Intelligence is not enabled")
            case .modelNotReady: throw ShimError.modelNotReady("model assets are not ready")
            @unknown default: throw ShimError.modelNotReady("model unavailable")
            }
        }
        guard !r.turns.isEmpty else { throw ShimError.invalidRequest("no messages") }
        let (instructions, promptText, imageData) = PromptFlattening.flatten(r.turns)
        var mapper: SchemaMapper?
        var schema: GenerationSchema?
        if let js = r.schema {
            var m = SchemaMapper(rootName: r.schemaName ?? "Response")
            schema = try m.build(js)
            mapper = m
        }
        let sink = ToolSink()
        var tools: [any Tool] = []
        for t in r.tools {
            var m = SchemaMapper(rootName: t.name)
            let ps = try m.build(t.parameters)
            tools.append(ProxyTool(name: t.name, description: t.description, parameters: ps, sink: sink))
        }
        let session = LanguageModelSession(model: model, tools: tools, instructions: instructions.isEmpty ? nil : instructions)
        let prompt = try Self.makePrompt(text: promptText, images: imageData)
        let options = GenerationOptions(temperature: r.temperature, maximumResponseTokens: r.maxTokens)
        return (session, prompt, options, schema, mapper, sink)
    }

    static func makePrompt(text: String, images: [Data]) throws -> Prompt {
        if images.isEmpty { return Prompt(text) }
        guard #available(macOS 27.0, iOS 27.0, *) else {
            throw ShimError.unsupportedCapability("image input to the language model needs OS 27 or later")
        }
        let atts = try images.map { try Attachment(ImageDecoding.cgImage(from: $0)) }
        return Prompt { text; atts }
    }
}

public enum ImageDecoding {
    public static func cgImage(from data: Data) throws -> CGImage {
        guard let src = CGImageSourceCreateWithData(data as CFData, nil),
              let img = CGImageSourceCreateImageAtIndex(src, 0, nil) else {
            throw ShimError.invalidRequest("image bytes could not be decoded")
        }
        return img
    }
}

/// Pure, testable: fold chat turns into (instructions, prompt text, images).
public enum PromptFlattening {
    public static func flatten(_ turns: [ChatTurn]) -> (String, String, [Data]) {
        let system = turns.filter { $0.role == .system }.map(\.text).joined(separator: "\n")
        let rest = turns.filter { $0.role != .system }
        var images: [Data] = []
        if rest.count == 1, rest[0].role == .user {
            return (system, rest[0].text, rest[0].images)
        }
        var lines: [String] = []
        for t in rest {
            images += t.images
            switch t.role {
            case .user: lines.append("User: \(t.text)")
            case .assistant: lines.append("Assistant: \(t.text)")
            case .tool: lines.append("Tool result: \(t.text)")
            case .system: break
            }
        }
        if rest.last?.role == .user { /* model answers the final user turn */ } else { lines.append("Assistant:") }
        return (system, lines.joined(separator: "\n"), images)
    }
}
