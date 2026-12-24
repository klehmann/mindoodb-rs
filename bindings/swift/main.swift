import Foundation

// swift-probe <fixture.json> <store.db>
let args = CommandLine.arguments
let config = try String(contentsOfFile: args[1], encoding: .utf8)
let session = try MindooSession.open(configJson: config, storePath: args[2])
let first = try session.sync()
let id = try session.createDoc(title: "Aus Swift 🦅")
try session.setTitle(id: id, title: "Aus Swift 🦅, geändert")
let second = try session.sync()
let ids = try session.docIds(after: "", limit: 100_000)
print("swift: received \(first.received), sent \(second.sent), docs \(ids.count)")
print("swift: \(id) = \(try session.docJson(id: id))")
do { _ = try session.docJson(id: "missing") } catch { print("swift: error arrives as \(error)") }
