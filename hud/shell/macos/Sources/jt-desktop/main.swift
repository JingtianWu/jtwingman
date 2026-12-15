import Foundation
import JTDesktop

switch CommandLine.arguments.dropFirst().first {
case "tools":
    print(try DesktopServer.toolsJSON(), terminator: "")
case "serve":
    // JT.app runs the helper for as long as it holds the other end of standard input.
    guard let path = CommandLine.arguments.dropFirst(2).first else {
        fatalError("usage: jt-desktop serve <socket>")
    }
    signal(SIGPIPE, SIG_IGN)
    let server = try DesktopSocketServer(path: path)
    server.start()
    await withCheckedContinuation { (ended: CheckedContinuation<Void, Never>) in
        Thread.detachNewThread {
            _ = try? FileHandle.standardInput.readToEnd()
            ended.resume()
        }
    }
    exit(0)
default:
    await DesktopServer().serve()
}
