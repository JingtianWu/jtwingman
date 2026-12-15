import Foundation

/// JT's fixed AppleScripts for the user's Notes. Each takes the call's values as the arguments
/// of its `run` handler and prints a status, then its records: a record per note (id, title,
/// folder) or folder (name, parent), with the separators of `AppleScriptAnswer`.
///
/// Statuses: `ok`, `missing-note`, `missing-folder`, `ambiguous` (the notes that match follow)
/// and `has-attachments` (the note was left as it was).
enum NotesScripts {
    /// The names Notes gives its Recently Deleted folder, whose notes are left out.
    private static let deletedNames = """
    property deletedNames : {"Recently Deleted", "Nylig slettet", "Senast raderade", "Senest slettet", "Zuletzt gelöscht", "Supprimés récemment", "Eliminados recientemente", "Eliminati di recente", "Recent verwijderd", "Ostatnio usunięte", "Недавно удалённые", "Apagados recentemente", "Apagadas recentemente", "最近删除", "最近刪除", "最近削除した項目", "최근 삭제된 항목", "Son Silinenler", "Äskettäin poistetut", "Nedávno smazané", "Πρόσφατα διαγραμμένα", "Nemrég töröltek", "Șterse recent", "Nedávno vymazané", "เพิ่งลบ", "Đã xóa gần đây", "Нещодавно видалені"}
    """

    /// A note's id, title and folder.
    private static let noteRecord = """
    on noteRecord(n)
    \tset FS to character id 31
    \ttell application "Notes"
    \t\tset folderName to ""
    \t\ttry
    \t\t\tset folderName to name of container of n
    \t\tend try
    \t\treturn (id of n) & FS & (name of n) & FS & folderName
    \tend tell
    end noteRecord
    """

    /// Arguments: a folder's name, or empty for every folder.
    static let list = FixedAppleScript(name: "notes-list", source: """
    \(deletedNames)

    on run argv
    \tset folderName to item 1 of argv
    \tset FS to character id 31
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tif folderName is "" then
    \t\t\tset theFolders to every folder
    \t\telse
    \t\t\tset theFolders to every folder whose name is folderName
    \t\t\tif (count of theFolders) is 0 then return "missing-folder"
    \t\tend if
    \t\tset output to "ok"
    \t\trepeat with eachFolder in theFolders
    \t\t\tset fName to name of eachFolder
    \t\t\tif fName is not in deletedNames then
    \t\t\t\tset noteIDs to id of every note of eachFolder
    \t\t\t\tset noteNames to name of every note of eachFolder
    \t\t\t\trepeat with i from 1 to count of noteIDs
    \t\t\t\t\tset output to output & RS & (item i of noteIDs) & FS & (item i of noteNames) & FS & fName
    \t\t\t\tend repeat
    \t\t\tend if
    \t\tend repeat
    \t\treturn output
    \tend tell
    end run
    """)

    /// No arguments. Each folder with its parent folder's name, or empty at the top.
    static let listFolders = FixedAppleScript(name: "notes-list-folders", source: """
    on run argv
    \tset FS to character id 31
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tset output to "ok"
    \t\trepeat with f in every folder
    \t\t\tset fName to name of f
    \t\t\ttry
    \t\t\t\tset c to container of f
    \t\t\t\tset cClass to class of c as text
    \t\t\t\tif cClass is "folder" then
    \t\t\t\t\tset parentName to name of c
    \t\t\t\telse
    \t\t\t\t\tset parentName to ""
    \t\t\t\tend if
    \t\t\ton error
    \t\t\t\tset parentName to ""
    \t\t\tend try
    \t\t\tset output to output & RS & fName & FS & parentName
    \t\tend repeat
    \t\treturn output
    \tend tell
    end run
    """)

    /// Arguments: the words to find in a note's title or text.
    static let search = FixedAppleScript(name: "notes-search", source: """
    \(deletedNames)

    on run argv
    \tset query to item 1 of argv
    \tset FS to character id 31
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tset output to "ok"
    \t\trepeat with eachFolder in every folder
    \t\t\tset fName to name of eachFolder
    \t\t\tif fName is not in deletedNames then
    \t\t\t\trepeat with n in (every note of eachFolder whose name contains query or plaintext contains query)
    \t\t\t\t\tset output to output & RS & (id of n) & FS & (name of n) & FS & fName
    \t\t\t\tend repeat
    \t\t\tend if
    \t\tend repeat
    \t\treturn output
    \tend tell
    end run
    """)

    /// Arguments: a note's id. Its record, then how many attachments it has and its text.
    static let read = FixedAppleScript(name: "notes-read", source: """
    \(noteRecord)

    on run argv
    \tset noteID to item 1 of argv
    \tset FS to character id 31
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tset matches to every note whose id is noteID
    \t\tif (count of matches) is 0 then return "missing-note"
    \t\tset n to item 1 of matches
    \t\treturn "ok" & RS & (my noteRecord(n)) & FS & ((count of attachments of n) as text) & FS & (plaintext of n)
    \tend tell
    end run
    """)

    /// Arguments: the note's body, and a folder's name or empty for Notes' default folder.
    static let create = FixedAppleScript(name: "notes-create", source: """
    \(noteRecord)

    on run argv
    \tset noteBody to item 1 of argv
    \tset folderName to item 2 of argv
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tif folderName is "" then
    \t\t\tset n to make new note with properties {body:noteBody}
    \t\telse
    \t\t\tset matches to every folder whose name is folderName
    \t\t\tif (count of matches) is 0 then return "missing-folder"
    \t\t\tset n to make new note at (item 1 of matches) with properties {body:noteBody}
    \t\tend if
    \t\treturn "ok" & RS & (my noteRecord(n))
    \tend tell
    end run
    """)

    /// Arguments: a note's id, or empty and its title; a folder's name or empty for every
    /// folder, when found by title; the body to add at the end.
    static let append = FixedAppleScript(name: "notes-append", source: """
    \(deletedNames)

    \(noteRecord)

    on run argv
    \tset noteID to item 1 of argv
    \tset noteTitle to item 2 of argv
    \tset folderName to item 3 of argv
    \tset addedBody to item 4 of argv
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tif noteID is not "" then
    \t\t\tset matches to every note whose id is noteID
    \t\telse
    \t\t\tif folderName is "" then
    \t\t\t\tset theFolders to every folder
    \t\t\telse
    \t\t\t\tset theFolders to every folder whose name is folderName
    \t\t\t\tif (count of theFolders) is 0 then return "missing-folder"
    \t\t\tend if
    \t\t\tset matches to {}
    \t\t\trepeat with eachFolder in theFolders
    \t\t\t\tif (name of eachFolder) is not in deletedNames then
    \t\t\t\t\tset matches to matches & (every note of eachFolder whose name is noteTitle)
    \t\t\t\tend if
    \t\t\tend repeat
    \t\tend if
    \t\tif (count of matches) is 0 then return "missing-note"
    \t\tif (count of matches) > 1 then
    \t\t\tset output to "ambiguous"
    \t\t\trepeat with n in matches
    \t\t\t\tset output to output & RS & (my noteRecord(contents of n))
    \t\t\tend repeat
    \t\t\treturn output
    \t\tend if
    \t\tset n to item 1 of matches
    \t\tif (count of attachments of n) > 0 then return "has-attachments"
    \t\tset body of n to (body of n) & addedBody
    \t\treturn "ok" & RS & (my noteRecord(n))
    \tend tell
    end run
    """)

    /// Arguments: a note's id and its new body.
    static let edit = FixedAppleScript(name: "notes-edit", source: """
    \(noteRecord)

    on run argv
    \tset noteID to item 1 of argv
    \tset newBody to item 2 of argv
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tset matches to every note whose id is noteID
    \t\tif (count of matches) is 0 then return "missing-note"
    \t\tset n to item 1 of matches
    \t\tif (count of attachments of n) > 0 then return "has-attachments"
    \t\tset body of n to newBody
    \t\treturn "ok" & RS & (my noteRecord(n))
    \tend tell
    end run
    """)

    /// Arguments: a note's id and the folder to move it to, in the note's own account; the
    /// folder is made when there is none by that name. The note is made again there and the
    /// old one deleted, so it gets a new id.
    static let move = FixedAppleScript(name: "notes-move", source: """
    \(noteRecord)

    on run argv
    \tset noteID to item 1 of argv
    \tset targetFolder to item 2 of argv
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tset noteToMove to missing value
    \t\tset accToUse to missing value
    \t\trepeat with acc in accounts
    \t\t\trepeat with f in folders of acc
    \t\t\t\ttry
    \t\t\t\t\tset noteToMove to first note of f whose id is noteID
    \t\t\t\t\tset accToUse to acc
    \t\t\t\t\texit repeat
    \t\t\t\tend try
    \t\t\tend repeat
    \t\t\tif noteToMove is not missing value then exit repeat
    \t\tend repeat
    \t\tif noteToMove is missing value then return "missing-note"
    \t\tif (count of attachments of noteToMove) > 0 then return "has-attachments"
    \t\tset noteName to name of noteToMove
    \t\tset noteBody to body of noteToMove
    \t\ttry
    \t\t\tset destinationFolder to folder targetFolder of accToUse
    \t\ton error
    \t\t\tset destinationFolder to make new folder with properties {name:targetFolder} at accToUse
    \t\tend try
    \t\tset movedNote to make new note at destinationFolder with properties {name:noteName, body:noteBody}
    \t\tdelete noteToMove
    \t\treturn "ok" & RS & (my noteRecord(movedNote))
    \tend tell
    end run
    """)

    /// Arguments: a note's id. The deleted note's record.
    static let delete = FixedAppleScript(name: "notes-delete", source: """
    \(noteRecord)

    on run argv
    \tset noteID to item 1 of argv
    \tset RS to character id 30
    \ttell application "Notes"
    \t\tset matches to every note whose id is noteID
    \t\tif (count of matches) is 0 then return "missing-note"
    \t\tset n to item 1 of matches
    \t\tset deletedRecord to my noteRecord(n)
    \t\tdelete n
    \t\treturn "ok" & RS & deletedRecord
    \tend tell
    end run
    """)

    static let all: [FixedAppleScript] = [list, listFolders, search, read, create, append, edit, move, delete]

    /// Plain text as a Notes body: a `div` per line, an empty line as a break, the text escaped.
    /// A note's first line is its title.
    static func body(_ text: String) -> String {
        text.replacingOccurrences(of: "\r\n", with: "\n")
            .split(separator: "\n", omittingEmptySubsequences: false)
            .map { $0.isEmpty ? "<div><br></div>" : "<div>\(escaped($0))</div>" }
            .joined()
    }

    private static func escaped(_ line: Substring) -> String {
        var text = ""
        for character in line {
            switch character {
            case "&": text += "&amp;"
            case "<": text += "&lt;"
            case ">": text += "&gt;"
            case "\"": text += "&quot;"
            default: text.append(character)
            }
        }
        return text
    }
}
