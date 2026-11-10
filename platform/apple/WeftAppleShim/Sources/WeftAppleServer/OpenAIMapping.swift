import Foundation
import WeftAppleCore

/// Pure request/response mapping for the OpenAI-compatible subset. No I/O.
public enum OpenAIMapping {
    public static let modelID = "apple-system-language-model"

    public struct ChatParams {
        public var request: TextRequest
        public var stream: Bool
        public var model: String
        public var ignored: [String]
    }

    static let knownIgnored: Set<String> = ["stop", "top_p", "seed", "presence_penalty", "frequency_penalty", "logit_bias",
                                            "user", "stream_options", "logprobs", "top_logprobs", "parallel_tool_calls", "store", "metadata"]

    public static func chatParams(_ body: JSONValue) throws -> ChatParams {
        guard case .object(let o) = body else { throw ShimError.invalidRequest("body must be a JSON object") }
        guard let msgs = o["messages"]?.arrayValue, !msgs.isEmpty else { throw ShimError.invalidRequest("'messages' is required") }
        if let n = o["n"]?.intValue, n != 1 { throw ShimError.invalidRequest("only n=1 is supported") }
        var turns: [ChatTurn] = []
        for (i, m) in msgs.enumerated() {
            guard let roleS = m["role"]?.stringValue else { throw ShimError.invalidRequest("messages[\(i)].role missing") }
            let role: ChatTurn.Role
            switch roleS {
            case "system", "developer": role = .system
            case "user": role = .user
            case "assistant": role = .assistant
            case "tool": role = .tool
            default: throw ShimError.invalidRequest("messages[\(i)].role '\(roleS)' is not supported")
            }
            var text = ""
            var images: [Data] = []
            switch m["content"] {
            case .some(.string(let s)): text = s
            case .some(.array(let parts)):
                for p in parts {
                    switch p["type"]?.stringValue {
                    case "text": text += (text.isEmpty ? "" : "\n") + (p["text"]?.stringValue ?? "")
                    case "image_url":
                        let url = p["image_url"]?.stringValue ?? p["image_url"]?["url"]?.stringValue
                        guard let url else { throw ShimError.invalidRequest("image_url.url missing") }
                        images.append(try decodeDataURL(url))
                    default: throw ShimError.invalidRequest("content part type '\(p["type"]?.stringValue ?? "?")' is not supported")
                    }
                }
            case .some(.null), .none: break
            default: throw ShimError.invalidRequest("messages[\(i)].content has an unsupported shape")
            }
            if role == .assistant, let calls = m["tool_calls"]?.arrayValue, !calls.isEmpty {
                let desc = calls.compactMap { c -> String? in
                    guard let f = c["function"], let n = f["name"]?.stringValue else { return nil }
                    return "called tool \(n)(\(f["arguments"]?.stringValue ?? ""))"
                }.joined(separator: "; ")
                text += (text.isEmpty ? "" : " ") + "[\(desc)]"
            }
            turns.append(ChatTurn(role: role, text: text, images: images))
        }
        var schema: JSONValue?
        var schemaName: String?
        if let rf = o["response_format"], let t = rf["type"]?.stringValue {
            switch t {
            case "json_schema":
                guard let js = rf["json_schema"], let s = js["schema"] else { throw ShimError.invalidRequest("response_format.json_schema.schema missing") }
                schema = s; schemaName = js["name"]?.stringValue
            case "json_object":
                turns.insert(ChatTurn(role: .system, text: "Respond with a single valid JSON object and nothing else."), at: 0)
            case "text": break
            default: throw ShimError.invalidRequest("response_format.type '\(t)' is not supported")
            }
        }
        var tools: [ToolSpec] = []
        for (i, t) in (o["tools"]?.arrayValue ?? []).enumerated() {
            guard t["type"]?.stringValue == "function", let f = t["function"], let n = f["name"]?.stringValue else {
                throw ShimError.invalidRequest("tools[\(i)] must be a function tool")
            }
            tools.append(ToolSpec(name: n, description: f["description"]?.stringValue ?? "",
                                  parameters: f["parameters"] ?? .object(["type": .string("object")])))
        }
        if tools.count > 5 { throw ShimError.invalidRequest("at most 5 tools are supported on-device (context window)") }
        if schema != nil, !tools.isEmpty { throw ShimError.invalidRequest("response_format json_schema and tools cannot be combined") }
        let req = TextRequest(turns: turns, schema: schema, schemaName: schemaName, tools: tools,
                              maxTokens: o["max_completion_tokens"]?.intValue ?? o["max_tokens"]?.intValue,
                              temperature: o["temperature"]?.doubleValue)
        let ignored = o.keys.filter { knownIgnored.contains($0) }.sorted()
        return ChatParams(request: req, stream: o["stream"] == .bool(true), model: o["model"]?.stringValue ?? modelID, ignored: ignored)
    }

    /// Only `data:` URLs. Remote URLs are never fetched: the shim does no networking.
    public static func decodeDataURL(_ url: String) throws -> Data {
        guard url.hasPrefix("data:") else {
            throw ShimError.invalidRequest("only data: image URLs are accepted; the shim does not fetch remote or file URLs")
        }
        guard let comma = url.firstIndex(of: ","), url[..<comma].contains(";base64") else {
            throw ShimError.invalidRequest("image data URL must be base64")
        }
        guard let d = Data(base64Encoded: String(url[url.index(after: comma)...]), options: .ignoreUnknownCharacters), !d.isEmpty else {
            throw ShimError.invalidRequest("image data URL is not valid base64")
        }
        return d
    }

    // MARK: Responses

    public static func completionJSON(_ r: TextResult, model: String, ignored: [String], id: String = "chatcmpl-" + UUID().uuidString.prefix(12).lowercased()) -> JSONValue {
        var msg: [String: JSONValue] = ["role": .string("assistant")]
        let finish: String
        if r.toolCalls.isEmpty { msg["content"] = .string(r.text); finish = "stop" }
        else {
            msg["content"] = .null
            msg["tool_calls"] = .array(r.toolCalls.map { c in
                .object(["id": .string(c.id), "type": .string("function"),
                         "function": .object(["name": .string(c.name), "arguments": .string(c.argumentsJSON)])])
            })
            finish = "tool_calls"
        }
        var usage: [String: JSONValue] = [:]
        if let p = r.promptTokens, let c = r.completionTokens {
            usage = ["prompt_tokens": .int(p), "completion_tokens": .int(c), "total_tokens": .int(p + c)]
        }
        return .object([
            "id": .string(id), "object": .string("chat.completion"), "created": .int(Int(Date().timeIntervalSince1970)),
            "model": .string(model),
            "choices": .array([.object(["index": .int(0), "message": .object(msg), "finish_reason": .string(finish)])]),
            "usage": .object(usage),
            "x_weft": .object(["os_version": .string(r.provenance.osVersion), "os_build": .string(r.provenance.osBuild),
                               "model_variant": r.provenance.modelVariant.map { .string($0) } ?? .null,
                               "warnings": .array(r.warnings.map { .string($0) }),
                               "ignored_params": .array(ignored.map { .string($0) })]),
        ])
    }

    public static func chunkJSON(id: String, model: String, delta: [String: JSONValue], finish: String?) -> JSONValue {
        .object(["id": .string(id), "object": .string("chat.completion.chunk"), "created": .int(Int(Date().timeIntervalSince1970)),
                 "model": .string(model),
                 "choices": .array([.object(["index": .int(0), "delta": .object(delta),
                                             "finish_reason": finish.map { .string($0) } ?? .null])])])
    }

    public static func errorJSON(_ e: ShimError) -> JSONValue {
        .object(["error": .object(["message": .string(e.message), "type": .string("weft_apple_shim_error"), "code": .string(e.code)])])
    }
}
