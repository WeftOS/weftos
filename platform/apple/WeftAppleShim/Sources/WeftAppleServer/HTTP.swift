import Foundation

public struct HTTPRequest: Sendable {
    public var method: String
    public var path: String
    public var headers: [String: String]   // lower-cased names
    public var body: Data
}

public enum HTTPBody: Sendable {
    case data(Data)
    case stream(AsyncThrowingStream<Data, Error>)
}

public struct HTTPResponse: Sendable {
    public var status: Int
    public var contentType: String
    public var body: HTTPBody
    public init(status: Int, contentType: String = "application/json", body: HTTPBody) {
        self.status = status; self.contentType = contentType; self.body = body
    }
    public static func json(_ status: Int = 200, _ text: String) -> HTTPResponse {
        HTTPResponse(status: status, body: .data(Data(text.utf8)))
    }
}

public enum HTTPParseError: Error, Equatable {
    case malformed(String)
    case tooLarge
    case unsupported(String)
}

/// Incremental HTTP/1.1 request parser. One request per connection (the server
/// answers `Connection: close`), so no pipelining state is kept.
public struct HTTPRequestParser {
    public static let maxHeaderBytes = 64 * 1024
    public let maxBodyBytes: Int
    private var buffer = Data()
    private var head: (method: String, path: String, headers: [String: String], bodyStart: Int, length: Int)?
    public private(set) var needsContinue = false

    public init(maxBodyBytes: Int = 64 * 1024 * 1024) { self.maxBodyBytes = maxBodyBytes }

    public enum State: Equatable { case needMore, complete }

    public mutating func append(_ data: Data) throws -> State {
        buffer.append(data)
        if head == nil {
            guard let r = buffer.range(of: Data("\r\n\r\n".utf8)) else {
                if buffer.count > Self.maxHeaderBytes { throw HTTPParseError.tooLarge }
                return .needMore
            }
            let headText = String(decoding: buffer[buffer.startIndex..<r.lowerBound], as: UTF8.self)
            var lines = headText.components(separatedBy: "\r\n")
            let first = lines.removeFirst().split(separator: " ", omittingEmptySubsequences: true)
            guard first.count == 3, first[2].hasPrefix("HTTP/1.") else { throw HTTPParseError.malformed("request line") }
            var headers: [String: String] = [:]
            for l in lines {
                guard let c = l.firstIndex(of: ":") else { throw HTTPParseError.malformed("header") }
                let k = l[..<c].trimmingCharacters(in: .whitespaces).lowercased()
                let v = l[l.index(after: c)...].trimmingCharacters(in: .whitespaces)
                if headers[k] != nil, k == "content-length" || k == "host" { throw HTTPParseError.malformed("duplicate \(k)") }
                headers[k] = v
            }
            if let te = headers["transfer-encoding"], te.lowercased() != "identity" {
                throw HTTPParseError.unsupported("Transfer-Encoding request bodies are not supported; send Content-Length")
            }
            var len = 0
            if let cl = headers["content-length"] {
                guard let n = Int(cl), n >= 0 else { throw HTTPParseError.malformed("content-length") }
                len = n
            }
            if len > maxBodyBytes { throw HTTPParseError.tooLarge }
            needsContinue = headers["expect"]?.lowercased() == "100-continue"
            let offset = buffer.distance(from: buffer.startIndex, to: r.upperBound)
            head = (String(first[0]).uppercased(), String(first[1]), headers, offset, len)
        }
        if let h = head, buffer.count - h.bodyStart >= h.length { return .complete }
        return .needMore
    }

    public func request() -> HTTPRequest? {
        guard let h = head, buffer.count - h.bodyStart >= h.length else { return nil }
        let start = buffer.index(buffer.startIndex, offsetBy: h.bodyStart)
        let end = buffer.index(start, offsetBy: h.length)
        return HTTPRequest(method: h.method, path: h.path, headers: h.headers, body: Data(buffer[start..<end]))
    }
}

public enum HTTPFormat {
    public static func reason(_ s: Int) -> String {
        switch s {
        case 200: return "OK"; case 400: return "Bad Request"; case 403: return "Forbidden"
        case 404: return "Not Found"; case 405: return "Method Not Allowed"; case 413: return "Payload Too Large"
        case 422: return "Unprocessable Entity"; case 429: return "Too Many Requests"
        case 500: return "Internal Server Error"; case 501: return "Not Implemented"
        case 503: return "Service Unavailable"; default: return "Status"
        }
    }
    public static func head(status: Int, contentType: String, length: Int?, extra: [String: String] = [:]) -> Data {
        var s = "HTTP/1.1 \(status) \(reason(status))\r\nContent-Type: \(contentType)\r\nConnection: close\r\n"
        if let length { s += "Content-Length: \(length)\r\n" } else { s += "Transfer-Encoding: chunked\r\nCache-Control: no-cache\r\n" }
        for (k, v) in extra { s += "\(k): \(v)\r\n" }
        return Data((s + "\r\n").utf8)
    }
    public static func chunk(_ d: Data) -> Data {
        var out = Data(String(d.count, radix: 16).utf8); out.append(Data("\r\n".utf8)); out.append(d); out.append(Data("\r\n".utf8)); return out
    }
    public static let lastChunk = Data("0\r\n\r\n".utf8)
}

/// multipart/form-data, enough for OpenAI-style audio uploads.
public enum Multipart {
    public struct Part: Sendable { public var name: String; public var filename: String?; public var data: Data }

    public static func boundary(from contentType: String) -> String? {
        for piece in contentType.split(separator: ";") {
            let p = piece.trimmingCharacters(in: .whitespaces)
            if p.lowercased().hasPrefix("boundary=") {
                var b = String(p.dropFirst("boundary=".count))
                if b.hasPrefix("\"") && b.hasSuffix("\"") && b.count >= 2 { b = String(b.dropFirst().dropLast()) }
                return b
            }
        }
        return nil
    }

    public static func parse(_ body: Data, boundary: String) throws -> [Part] {
        let delim = Data(("--" + boundary).utf8)
        let crlf = Data("\r\n".utf8), sep = Data("\r\n\r\n".utf8)
        var parts: [Part] = []
        var cursor = body.startIndex
        guard let first = body.range(of: delim, in: cursor..<body.endIndex) else { throw HTTPParseError.malformed("multipart boundary") }
        cursor = first.upperBound
        while cursor < body.endIndex {
            if body[cursor...].starts(with: Data("--".utf8)) { break }
            guard body[cursor...].starts(with: crlf) else { throw HTTPParseError.malformed("multipart framing") }
            cursor = body.index(cursor, offsetBy: 2)
            guard let hdrEnd = body.range(of: sep, in: cursor..<body.endIndex) else { throw HTTPParseError.malformed("multipart headers") }
            let hdr = String(decoding: body[cursor..<hdrEnd.lowerBound], as: UTF8.self)
            let dataStart = hdrEnd.upperBound
            guard let next = body.range(of: Data(("\r\n--" + boundary).utf8), in: dataStart..<body.endIndex) else {
                throw HTTPParseError.malformed("multipart end")
            }
            var name = "", filename: String?
            for line in hdr.components(separatedBy: "\r\n") where line.lowercased().hasPrefix("content-disposition") {
                name = param("name", in: line) ?? ""
                filename = param("filename", in: line)
            }
            parts.append(Part(name: name, filename: filename, data: Data(body[dataStart..<next.lowerBound])))
            cursor = next.upperBound
        }
        return parts
    }

    private static func param(_ key: String, in line: String) -> String? {
        guard let r = line.range(of: "\(key)=\"") else { return nil }
        let rest = line[r.upperBound...]
        guard let e = rest.firstIndex(of: "\"") else { return nil }
        return String(rest[..<e])
    }
}
