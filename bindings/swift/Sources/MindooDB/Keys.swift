import Foundation

/// Documents that are created with it can only be read by these people.
public struct NamedKey: Decodable, Sendable, Identifiable {
    public let id: String
    public let title: String
    public let comment: String?
    /// Who has it.
    public let people: [String]
    /// Whether this device has it.
    public let isHere: Bool
    /// Whether administrators give it to people. Otherwise it was made or imported on this device, and `people` is
    /// empty.
    public let isShared: Bool
    /// Those on this device, newest first. New documents are written with the first one, and each opens what was written
    /// with it.
    public let versions: [KeyVersion]
}

/// A key can have several versions under its name: from `renew`, or because somebody else's with the same name was
/// imported.
public struct KeyVersion: Decodable, Sendable, Identifiable {
    /// The same on all devices. It says nothing about the key itself.
    public let id: String
    private let made: Double?, came: Double?
    /// When it was made. Nil if nobody noted it.
    public var created: Date? { made.map { Date(timeIntervalSince1970: $0 / 1000) } }
    /// When it came to this device.
    public var added: Date? { came.map { Date(timeIntervalSince1970: $0 / 1000) } }
    enum CodingKeys: String, CodingKey { case id, made = "created", came = "added" }
}

/// Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a whole
/// database, or for single documents. Administrators give them to people; `createLocal` and a file need none.
///
/// ```swift
/// try await team.keys.create("board", title: "The board", people: ["Ben Miller/Acme"])
/// try await team["decisions"].create(["title": "New office"], key: "board")
/// try await team.sync("decisions")
/// ```
public struct Keys: Sendable {
    let core: Mindoo

    /// Also those that this device does not have, and those that only this device knows of.
    public func all() async throws -> [NamedKey] { try await core.ask("keys") }
    /// Makes a key for these people and the one at this device. The others get it with the next `sync` on both sides.
    public func create(_ id: String, title: String? = nil, comment: String? = nil, people: [String] = []) async throws {
        try await core.tell("createKey", ["id": id, "title": title, "comment": comment, "members": people])
    }
    /// Makes a key that only this device has. Nobody has to be an administrator for it. Others get it in a file of
    /// `exportKeys`, or with `share` from an administrator who has it.
    public func createLocal(_ id: String) async throws { try await core.tell("createLocalKey", ["id": id]) }
    /// What is written from now on has a new key, and the old one still opens what is there. If administrators give the
    /// key to people, only administrators can do it, and the people get it with the next `sync`. Otherwise they need a
    /// new file of `exportKeys`.
    public func renew(_ id: String) async throws { try await core.tell("renewKey", ["id": id]) }
    /// Takes a key from this device that no administrator gives to people. Here, what was written with it can only be
    /// read again after `importKeys`, and if nobody else has the key and there is no file, by nobody ever.
    public func removeLocal(_ id: String) async throws { try await core.tell("removeLocalKey", ["id": id]) }
    /// The text of a file with these keys in all versions, encrypted with a password: for `importKeys` on another device,
    /// for a backup, and for Haven. Whoever has the file and the password can read what was written with the keys.
    public func exportKeys(_ ids: [String], password: String) async throws -> String {
        try await core.ask("exportKeys", ["ids": ids, "password": password])
    }
    /// Takes a single one of `NamedKey.versions` from this device, as `removeLocal` does with all. Not one that
    /// administrators give to people.
    public func removeVersion(_ version: String, of id: String) async throws {
        try await core.tell("removeKeyVersion", ["id": id, "version": version])
    }
    /// The text of a file with a single one of `NamedKey.versions`, otherwise like `exportKeys`.
    public func exportVersion(_ version: String, of id: String, password: String) async throws -> String {
        try await core.ask("exportKeyVersion", ["id": id, "version": version, "password": password])
    }
    /// Takes over the keys from a file of `exportKeys` or of Haven and returns their ids. Keys that are here already
    /// stay, so an app can bring its keys along and do this at every start. All or none: a wrong password changes
    /// nothing.
    @discardableResult
    public func importKeys(_ file: String, password: String) async throws -> [String] {
        try await core.ask("importKeys", ["file": file, "password": password])
    }
    /// They can read all that was written with it, also before. Also for a key that was made or imported on this
    /// device.
    public func share(_ id: String, with people: [String]) async throws { try await core.tell("shareKey", ["id": id, "members": people]) }
    /// Their devices delete the key, and the others get a new one: what is written from then on stays closed even to somebody
    /// who kept a copy of the old one.
    public func unshare(_ id: String, with people: [String]) async throws { try await core.tell("unshareKey", ["id": id, "members": people]) }
    /// Administrators do not give it to anybody any more. Whoever has it keeps it, and with it the documents.
    public func delete(_ id: String) async throws { try await core.tell("deleteKey", ["id": id]) }
    /// The key of new documents in a database. Nil: everybody in the tenant can read them.
    public func ofDatabase(_ database: String) async throws -> String? { try await core.ask("databaseKey", ["database": database]) }
    /// From the next `sync` on, all devices create documents in this database with the key, unless they name another one or
    /// readers. Those that are there stay as they are. It needs limits, see `Administration.setAccess`.
    public func setForDatabase(_ database: String, _ id: String?) async throws {
        try await core.tell("setDatabaseKey", ["database": database, "id": id])
    }
}
