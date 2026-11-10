import Foundation
import WeftAppleCore

/// Routes parsed requests to the core. No sockets here, so it is unit-testable.
public final class Router: @unchecked Sendable {
    public let shim: Shim
    public let port: Int
    public init(shim: Shim, port: Int) { self.shim = shim; self.port = port }

    /// DNS-rebinding and browser-CSRF guard: Host must be loopback, no Origin.
    public func hostAllowed(_ req: HTTPRequest) -> Bool {
        if req.headers["origin"] != nil { return false }
        guard let h = req.headers["host"]?.lowercased() else { return false }
        let ok = ["127.0.0.1", "localhost", "[::1]"]
        return ok.contains { h == $0 || (port > 0 && h == "\($0):\(port)") || h.hasPrefix($0 + ":") }
    }

    static func err(_ e: ShimError) -> HTTPResponse {
        .json(e.httpStatus, OpenAIMapping.errorJSON(e).serialized())
    }

    public func handle(_ req: HTTPRequest) async -> HTTPResponse {
        guard hostAllowed(req) else { return Self.err(.permissionDenied("loopback Host required, Origin not allowed")) }
        let path = req.path.split(separator: "?").first.map(String.init) ?? req.path
        do {
            switch (req.method, path) {
            case ("GET", "/health"):
                let r = await shim.report(deep: req.path.contains("deep=1"))
                return .json(200, String(decoding: try JSONEncoder().encode(r), as: UTF8.self))
            case ("GET", "/v1/capabilities"):
                let r = await shim.report(deep: true)
                return .json(200, String(decoding: try JSONEncoder().encode(r), as: UTF8.self))
            case ("GET", "/v1/models"):
                return .json(200, JSONValue.object(["object": .string("list"), "data": .array([
                    .object(["id": .string(OpenAIMapping.modelID), "object": .string("model"), "owned_by": .string("apple")])])]).serialized())
            case ("POST", "/v1/chat/completions"): return try await chat(req)
            case ("POST", "/v1/audio/transcriptions"): return try await transcribe(req)
            case ("POST", "/v1/weft/image/ocr"):
                let b = try json(req)
                let lines = try await shim.image.ocr(image: try imageField(b), languages: b["languages"]?.arrayValue?.compactMap { $0.stringValue })
                return .json(200, JSONValue.object(["text": .string(lines.map(\.text).joined(separator: "\n")),
                    "lines": .array(lines.map { .object(["text": .string($0.text), "confidence": .double($0.confidence)]) })]).serialized())
            case ("POST", "/v1/weft/image/classify"):
                let b = try json(req)
                let labels = b["labels"]?.arrayValue?.compactMap { $0.stringValue }
                let r = try await shim.image.classify(image: try imageField(b), labels: labels, topK: b["top_k"]?.intValue ?? 5)
                return .json(200, JSONValue.object(["labels": .array(r.map { .object(["label": .string($0.label),
                    "confidence": $0.confidence.map { .double($0) } ?? .null]) })]).serialized())
            case ("POST", "/v1/weft/image/describe"):
                let b = try json(req)
                let t = try await shim.image.describe(image: try imageField(b), prompt: b["prompt"]?.stringValue)
                return .json(200, JSONValue.object(["text": .string(t)]).serialized())
            case ("POST", "/v1/weft/audio/classify"):
                let (file, fields) = try multipart(req)
                let r = try await shim.audio.classify(audio: file.data, fileExtension: ext(file), topK: Int(fields["top_k"] ?? "") ?? 5,
                                                      minConfidence: Double(fields["min_confidence"] ?? "") ?? 0.0)
                return .json(200, JSONValue.object(["labels": .array(r.map { .object(["label": .string($0.label),
                    "confidence": $0.confidence.map { .double($0) } ?? .null]) })]).serialized())
            default:
                return .json(404, JSONValue.object(["error": .object(["message": .string("no route \(req.method) \(path)"), "code": .string("not_found")])]).serialized())
            }
        } catch { return Self.err(ErrorMapping.map(error)) }
    }

    func json(_ req: HTTPRequest) throws -> JSONValue {
        do { return try JSONDecoder().decode(JSONValue.self, from: req.body) }
        catch { throw ShimError.invalidRequest("body is not valid JSON") }
    }

    func imageField(_ b: JSONValue) throws -> Data {
        guard let s = b["image"]?.stringValue else { throw ShimError.invalidRequest("'image' (base64 or data: URL) is required") }
        if s.hasPrefix("data:") { return try OpenAIMapping.decodeDataURL(s) }
        guard let d = Data(base64Encoded: s, options: .ignoreUnknownCharacters), !d.isEmpty else { throw ShimError.invalidRequest("'image' is not valid base64") }
        return d
    }

    func ext(_ p: Multipart.Part) -> String? { p.filename?.split(separator: ".").last.map(String.init) }

    func multipart(_ req: HTTPRequest) throws -> (Multipart.Part, [String: String]) {
        guard let ct = req.headers["content-type"], let b = Multipart.boundary(from: ct) else { throw ShimError.invalidRequest("multipart/form-data required") }
        let parts: [Multipart.Part]
        do { parts = try Multipart.parse(req.body, boundary: b) } catch { throw ShimError.invalidRequest("malformed multipart body") }
        guard let file = parts.first(where: { $0.name == "file" }) else { throw ShimError.invalidRequest("form field 'file' is required") }
        var fields: [String: String] = [:]
        for p in parts where p.filename == nil { fields[p.name] = String(decoding: p.data, as: UTF8.self) }
        return (file, fields)
    }

    func transcribe(_ req: HTTPRequest) async throws -> HTTPResponse {
        let (file, f) = try multipart(req)
        let r = try await shim.audio.transcribe(audio: file.data, fileExtension: ext(file), locale: f["language"])
        switch f["response_format"] ?? "json" {
        case "text": return HTTPResponse(status: 200, contentType: "text/plain; charset=utf-8", body: .data(Data(r.text.utf8)))
        case "verbose_json":
            return .json(200, JSONValue.object(["task": .string("transcribe"), "language": .string(r.locale),
                "duration": r.durationSeconds.map { .double($0) } ?? .null, "text": .string(r.text)]).serialized())
        default: return .json(200, JSONValue.object(["text": .string(r.text)]).serialized())
        }
    }

    func chat(_ req: HTTPRequest) async throws -> HTTPResponse {
        let p = try OpenAIMapping.chatParams(try json(req))
        if !p.stream {
            let r = try await shim.text.generate(p.request)
            return .json(200, OpenAIMapping.completionJSON(r, model: p.model, ignored: p.ignored).serialized())
        }
        // Guided output and tools are buffered: Apple streams whole-JSON snapshots, which OpenAI clients cannot apply as deltas.
        let id = "chatcmpl-" + UUID().uuidString.prefix(12).lowercased()
        let model = p.model
        let buffered = p.request.schema != nil || !p.request.tools.isEmpty
        let text = shim.text
        let stream = AsyncThrowingStream<Data, Error> { cont in
            let t = Task {
                func sse(_ v: JSONValue) -> Data { Data(("data: " + v.serialized() + "\n\n").utf8) }
                do {
                    cont.yield(sse(OpenAIMapping.chunkJSON(id: id, model: model, delta: ["role": .string("assistant")], finish: nil)))
                    if buffered {
                        let r = try await text.generate(p.request)
                        let whole = OpenAIMapping.completionJSON(r, model: model, ignored: p.ignored, id: id)
                        var delta = whole["choices"]?.arrayValue?.first?["message"]?.objectValue ?? [:]
                        delta["role"] = nil
                        let fin = whole["choices"]?.arrayValue?.first?["finish_reason"]?.stringValue ?? "stop"
                        cont.yield(sse(OpenAIMapping.chunkJSON(id: id, model: model, delta: delta, finish: nil)))
                        cont.yield(sse(OpenAIMapping.chunkJSON(id: id, model: model, delta: [:], finish: fin)))
                    } else {
                        var acc = ""
                        for try await c in text.stream(p.request) {
                            let d = c.isSnapshot ? String(c.text.dropFirst(acc.count)) : c.text
                            acc = c.isSnapshot ? c.text : acc + c.text
                            if !d.isEmpty { cont.yield(sse(OpenAIMapping.chunkJSON(id: id, model: model, delta: ["content": .string(d)], finish: nil))) }
                        }
                        cont.yield(sse(OpenAIMapping.chunkJSON(id: id, model: model, delta: [:], finish: "stop")))
                    }
                    cont.yield(Data("data: [DONE]\n\n".utf8))
                    cont.finish()
                } catch {
                    cont.yield(Data(("data: " + OpenAIMapping.errorJSON(ErrorMapping.map(error)).serialized() + "\n\n").utf8))
                    cont.finish()
                }
            }
            cont.onTermination = { _ in t.cancel() }
        }
        return HTTPResponse(status: 200, contentType: "text/event-stream", body: .stream(stream))
    }
}
