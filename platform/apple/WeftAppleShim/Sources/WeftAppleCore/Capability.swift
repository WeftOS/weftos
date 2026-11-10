import Foundation

/// One named thing the shim can do. Strings are the wire names WeftOS uses.
public enum Capability: String, Codable, Sendable, CaseIterable {
    case textGenerate = "text.generate"
    case imageDescribe = "image.describe"
    case imageClassify = "image.classify"
    case imageOCR = "image.ocr"
    case audioTranscribe = "audio.transcribe"
    case audioClassify = "audio.classify"
}

/// Honest health of one capability. `ready` is only true after a real tiny
/// operation succeeded (a one-token generation, a one-word decode), because
/// framework availability flags can read "available" while work still fails.
public struct CapabilityHealth: Codable, Sendable, Equatable {
    public var capability: Capability
    public var ready: Bool
    /// Stable state token: ready, device_not_eligible, apple_intelligence_not_enabled,
    /// model_not_ready, assets_not_installed, os_too_old, probe_failed, not_probed.
    public var state: String
    public var detail: String?
    public var probeMillis: Double?
    /// Free-form facts: model variant, context size, locales, classifier version.
    public var info: [String: String]

    public init(capability: Capability, ready: Bool, state: String, detail: String? = nil,
                probeMillis: Double? = nil, info: [String: String] = [:]) {
        self.capability = capability; self.ready = ready; self.state = state
        self.detail = detail; self.probeMillis = probeMillis; self.info = info
    }
}

/// Provenance recorded with every result: Apple pins no model, so the OS build
/// and variant are the only identity there is.
public struct Provenance: Codable, Sendable, Equatable {
    public var osVersion: String
    public var osBuild: String
    public var modelVariant: String?
    public init(osVersion: String, osBuild: String, modelVariant: String? = nil) {
        self.osVersion = osVersion; self.osBuild = osBuild; self.modelVariant = modelVariant
    }
    public static func current(modelVariant: String? = nil) -> Provenance {
        Provenance(osVersion: SystemInfo.osVersion, osBuild: SystemInfo.osBuild, modelVariant: modelVariant)
    }
}

public enum SystemInfo {
    public static var osVersion: String {
        let v = ProcessInfo.processInfo.operatingSystemVersion
        return "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)"
    }
    /// Kernel OS build via sysctl (kern.osversion), e.g. "26A434".
    public static var osBuild: String {
        var size = 0
        sysctlbyname("kern.osversion", nil, &size, nil, 0)
        guard size > 0 else { return "unknown" }
        var buf = [CChar](repeating: 0, count: size)
        sysctlbyname("kern.osversion", &buf, &size, nil, 0)
        return String(cString: buf)
    }
}

/// Common surface of every provider: what it offers and how it really is.
public protocol CapabilityProvider: Sendable {
    var capabilities: [Capability] { get }
    /// `deep: true` runs a real tiny operation; `false` returns cached/cheap state.
    func health(deep: Bool) async -> [CapabilityHealth]
}

// MARK: - Text

public struct ChatTurn: Sendable, Equatable {
    public enum Role: String, Sendable { case system, user, assistant, tool }
    public var role: Role
    public var text: String
    /// Encoded image bytes (PNG/JPEG/HEIC...) attached to this turn, in order.
    public var images: [Data]
    public init(role: Role, text: String, images: [Data] = []) {
        self.role = role; self.text = text; self.images = images
    }
}

public struct ToolSpec: Sendable, Equatable {
    public var name: String
    public var description: String
    public var parameters: JSONValue
    public init(name: String, description: String, parameters: JSONValue) {
        self.name = name; self.description = description; self.parameters = parameters
    }
}

public struct ToolCallResult: Sendable, Equatable {
    public var id: String
    public var name: String
    public var argumentsJSON: String
    public init(id: String, name: String, argumentsJSON: String) {
        self.id = id; self.name = name; self.argumentsJSON = argumentsJSON
    }
}

public struct TextRequest: Sendable {
    public var turns: [ChatTurn]
    /// JSON Schema (guided generation). Unsupported keywords throw `unsupportedSchema`.
    public var schema: JSONValue?
    public var schemaName: String?
    public var tools: [ToolSpec]
    public var maxTokens: Int?
    public var temperature: Double?
    public init(turns: [ChatTurn], schema: JSONValue? = nil, schemaName: String? = nil,
                tools: [ToolSpec] = [], maxTokens: Int? = nil, temperature: Double? = nil) {
        self.turns = turns; self.schema = schema; self.schemaName = schemaName
        self.tools = tools; self.maxTokens = maxTokens; self.temperature = temperature
    }
}

public struct TextResult: Sendable {
    public var text: String
    public var toolCalls: [ToolCallResult]
    public var warnings: [String]
    public var provenance: Provenance
    public var promptTokens: Int?
    public var completionTokens: Int?
    public init(text: String, toolCalls: [ToolCallResult] = [], warnings: [String] = [],
                provenance: Provenance, promptTokens: Int? = nil, completionTokens: Int? = nil) {
        self.text = text; self.toolCalls = toolCalls; self.warnings = warnings
        self.provenance = provenance; self.promptTokens = promptTokens; self.completionTokens = completionTokens
    }
}

/// A streamed piece. For plain text `isSnapshot == false` and `text` is a delta;
/// for guided output Apple streams whole partial JSON, so `isSnapshot == true`
/// and `text` replaces everything so far.
public struct TextChunk: Sendable { public var text: String; public var isSnapshot: Bool
    public init(text: String, isSnapshot: Bool) { self.text = text; self.isSnapshot = isSnapshot } }

public protocol TextGenerating: CapabilityProvider {
    func generate(_ request: TextRequest) async throws -> TextResult
    func stream(_ request: TextRequest) -> AsyncThrowingStream<TextChunk, Error>
}

// MARK: - Image

public struct ImageLabel: Codable, Sendable, Equatable {
    public var label: String
    public var confidence: Double?
    public init(label: String, confidence: Double? = nil) { self.label = label; self.confidence = confidence }
}

public struct OCRLine: Codable, Sendable, Equatable {
    public var text: String
    public var confidence: Double
    public init(text: String, confidence: Double) { self.text = text; self.confidence = confidence }
}

public protocol ImageAnalyzing: CapabilityProvider {
    func describe(image: Data, prompt: String?) async throws -> String
    /// With `labels`: pick one via guided generation. Without: Vision's built-in taxonomy, top-k.
    func classify(image: Data, labels: [String]?, topK: Int) async throws -> [ImageLabel]
    func ocr(image: Data, languages: [String]?) async throws -> [OCRLine]
}

// MARK: - Audio

public struct TranscriptionResult: Codable, Sendable, Equatable {
    public var text: String
    public var locale: String
    public var durationSeconds: Double?
    public init(text: String, locale: String, durationSeconds: Double? = nil) {
        self.text = text; self.locale = locale; self.durationSeconds = durationSeconds
    }
}

public protocol AudioAnalyzing: CapabilityProvider {
    /// `audio` is an encoded file (WAV, M4A, MP3, FLAC, AIFF, CAF...). Written to a
    /// private temp file because the system readers want a file URL.
    func transcribe(audio: Data, fileExtension: String?, locale: String?) async throws -> TranscriptionResult
    func classify(audio: Data, fileExtension: String?, topK: Int, minConfidence: Double) async throws -> [ImageLabel]
}
