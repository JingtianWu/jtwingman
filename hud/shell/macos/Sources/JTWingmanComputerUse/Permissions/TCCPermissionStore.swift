import Foundation
import SQLite3

public struct PermissionClientRecord: Sendable, Equatable, Hashable {
    public let identifier: String
    public let type: Int32

    public init(identifier: String, type: Int32) {
        self.identifier = identifier
        self.type = type
    }
}

struct TCCPermissionAuthorizations: Sendable, Equatable {
    let accessibility: Bool?
    let screenRecording: Bool?
}

enum TCCPermissionService: String, Sendable {
    case accessibility = "kTCCServiceAccessibility"
    case screenRecording = "kTCCServiceScreenCapture"
}

struct TCCPermissionStore: Sendable {
    static let current = TCCPermissionStore(databasePaths: [
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/com.apple.TCC/TCC.db")
            .path,
        "/Library/Application Support/com.apple.TCC/TCC.db",
    ])

    let databasePaths: [String]

    init(databasePath: String) {
        self.databasePaths = [databasePath]
    }

    init(databasePaths: [String]) {
        self.databasePaths = databasePaths
    }

    func currentAuthorizations(clients: [PermissionClientRecord]) -> TCCPermissionAuthorizations {
        TCCPermissionAuthorizations(
            accessibility: authorization(for: .accessibility, clients: clients),
            screenRecording: authorization(for: .screenRecording, clients: clients)
        )
    }

    func authorization(
        for service: TCCPermissionService,
        clients: [PermissionClientRecord]
    ) -> Bool? {
        guard !clients.isEmpty, !databasePaths.isEmpty else {
            return nil
        }

        var readAnyDatabase = false
        for databasePath in databasePaths {
            switch authorizationValues(
                for: service,
                clients: clients,
                databasePath: databasePath
            ) {
            case .values(let authValues):
                readAnyDatabase = true
                if tccAuthorizationGranted(authValues: authValues) {
                    return true
                }
            case .unreadable:
                continue
            case .failure:
                return nil
            }
        }

        return readAnyDatabase ? false : nil
    }

    private func authorizationValues(
        for service: TCCPermissionService,
        clients: [PermissionClientRecord],
        databasePath: String
    ) -> TCCAuthorizationRead {
        var database: OpaquePointer?
        guard sqlite3_open_v2(databasePath, &database, SQLITE_OPEN_READONLY, nil) == SQLITE_OK else {
            if database != nil {
                sqlite3_close(database)
            }
            return .unreadable
        }
        defer { sqlite3_close(database) }

        let query = """
        SELECT auth_value
        FROM access
        WHERE service = ? AND client = ? AND client_type = ?
        ORDER BY last_modified DESC
        LIMIT 1;
        """

        var authValues: [Int32?] = []

        for client in clients {
            var statement: OpaquePointer?
            guard sqlite3_prepare_v2(database, query, -1, &statement, nil) == SQLITE_OK else {
                if statement != nil {
                    sqlite3_finalize(statement)
                }
                return .failure
            }

            let sqliteTransient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
            sqlite3_bind_text(statement, 1, service.rawValue, -1, sqliteTransient)
            sqlite3_bind_text(statement, 2, client.identifier, -1, sqliteTransient)
            sqlite3_bind_int(statement, 3, client.type)

            if sqlite3_step(statement) == SQLITE_ROW {
                if sqlite3_column_type(statement, 0) == SQLITE_NULL {
                    authValues.append(nil)
                } else {
                    authValues.append(sqlite3_column_int(statement, 0))
                }
            }

            sqlite3_finalize(statement)
        }

        return .values(authValues)
    }
}

private enum TCCAuthorizationRead {
    case values([Int32?])
    case unreadable
    case failure
}

func tccAuthorizationGranted(authValues: [Int32?]) -> Bool {
    authValues.contains(2)
}
