import Foundation
import WeftAppleCore
import WeftAppleServer

// weft-apple-shim [--port N] [--host 127.0.0.1] [--max-concurrency N] [--probe]
// Serves Apple's on-device models on loopback. No network beyond 127.0.0.1.
var port = 18190, host = "127.0.0.1", conc = 2, probeOnly = false
var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let a = args.removeFirst()
    switch a {
    case "--port": port = Int(args.isEmpty ? "" : args.removeFirst()) ?? -1
    case "--host": host = args.isEmpty ? "" : args.removeFirst()
    case "--max-concurrency": conc = Int(args.isEmpty ? "" : args.removeFirst()) ?? 2
    case "--probe": probeOnly = true
    case "-h", "--help":
        print("usage: weft-apple-shim [--port N] [--host 127.0.0.1] [--max-concurrency N] [--probe]"); exit(0)
    default: FileHandle.standardError.write(Data("unknown argument \(a)\n".utf8)); exit(2)
    }
}
let shim = Shim(maxConcurrency: conc)
if probeOnly {
    let r = await shim.report(deep: true)
    let e = JSONEncoder(); e.outputFormatting = [.prettyPrinted, .sortedKeys]
    print(String(decoding: try e.encode(r), as: UTF8.self)); exit(r.ready ? 0 : 1)
}
do {
    let server = try LoopbackServer(shim: shim, host: host, port: port)
    let bound = try await server.start()
    print("weft-apple-shim listening on 127.0.0.1:\(bound)")
    fflush(stdout)
    signal(SIGINT) { _ in exit(0) }
    signal(SIGTERM) { _ in exit(0) }
    try await Task.sleep(nanoseconds: UInt64.max)
} catch let e as ShimError {
    FileHandle.standardError.write(Data("error: \(e.message)\n".utf8)); exit(2)
} catch {
    FileHandle.standardError.write(Data("error: \(error)\n".utf8)); exit(1)
}
