// SPDX-License-Identifier: Apache-2.0

import Foundation

/// A live filter over the catalog already in memory. It does not open the
/// photo folder.
/// A short excerpt from a video's transcript that matched a search query.
struct TranscriptMatchSnippet: Equatable, Sendable {
    let text: String
    let startSeconds: Double
}

enum LibrarySearch {
    struct Query: Equatable, Sendable {
        var text: String
        var favoritesOnly: Bool

        var isActive: Bool {
            favoritesOnly || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    static func photos(
        _ photos: [LibraryPhoto],
        marks: [String: PhotoMark],
        query: Query,
        albums: [NamedAlbum] = [],
        transcripts: [String: VideoTranscriptSummary] = [:]
    ) -> [LibraryPhoto] {
        let parsed = parse(query)
        return photos.filter { photo in
            matches(photo, marks: marks, parsed: parsed, albums: albums, transcripts: transcripts)
        }
    }

    static func events(
        _ events: [LibraryEvent],
        marks: [String: PhotoMark],
        query: Query,
        albums: [NamedAlbum] = [],
        transcripts: [String: VideoTranscriptSummary] = [:]
    ) -> [LibraryEvent] {
        events.compactMap { event in
            let kept = photos(event.photos, marks: marks, query: query, albums: albums, transcripts: transcripts)
            if kept.isEmpty { return nil }
            return LibraryEvent(id: event.id, day: event.day, title: event.title, photos: kept)
        }
    }

    /// Returns a concise matching transcript snippet and timestamp when `query`
    /// matches spoken words in `photoID`'s transcript.
    static func transcriptSnippet(
        for photoID: String,
        query: Query,
        transcripts: [String: VideoTranscriptSummary]
    ) -> TranscriptMatchSnippet? {
        let parsed = parse(query)
        guard !parsed.terms.isEmpty,
              let summary = transcripts[photoID],
              !summary.text.isEmpty
        else { return nil }
        let fullLower = summary.text.lowercased()
        guard parsed.terms.allSatisfy({ fullLower.contains($0) }) else { return nil }
        if let segment = summary.segments.first(where: { seg in
            let lower = seg.text.lowercased()
            return parsed.terms.contains(where: { lower.contains($0) })
        }) {
            return TranscriptMatchSnippet(
                text: trimSnippet(segment.text, around: parsed.terms.first),
                startSeconds: max(0, segment.start)
            )
        }
        return TranscriptMatchSnippet(
            text: trimSnippet(summary.text, around: parsed.terms.first),
            startSeconds: max(0, summary.segments.first?.start ?? 0)
        )
    }

    private static func trimSnippet(_ text: String, around term: String?, maxChars: Int = 56) -> String {
        let cleaned = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard cleaned.count > maxChars else { return cleaned }
        if let term, let range = cleaned.range(of: term, options: .caseInsensitive) {
            let matchStart = cleaned.distance(from: cleaned.startIndex, to: range.lowerBound)
            let windowStart = max(0, matchStart - 16)
            let startIdx = cleaned.index(cleaned.startIndex, offsetBy: windowStart)
            let endIdx = cleaned.index(startIdx, offsetBy: min(maxChars, cleaned.distance(from: startIdx, to: cleaned.endIndex)))
            let prefix = windowStart > 0 ? "…" : ""
            let suffix = endIdx < cleaned.endIndex ? "…" : ""
            return prefix + cleaned[startIdx..<endIdx].trimmingCharacters(in: .whitespaces) + suffix
        }
        let endIdx = cleaned.index(cleaned.startIndex, offsetBy: maxChars)
        return cleaned[..<endIdx].trimmingCharacters(in: .whitespaces) + "…"
    }

    private struct Parsed: Sendable {
        var favorites: Bool
        var rating: Int?
        var terms: [String]
    }

    private static func parse(_ query: Query) -> Parsed {
        var favorites = query.favoritesOnly
        var rating: Int?
        var terms: [String] = []
        let tokens = query.text
            .lowercased()
            .split(whereSeparator: { $0.isWhitespace })
            .map(String.init)
        var index = 0
        while index < tokens.count {
            let token = tokens[index]
            if token == "favorite" || token == "favorites" {
                favorites = true
                index += 1
                continue
            }
            if let exact = ratingToken(token) {
                rating = exact
                index += 1
                continue
            }
            if index + 1 < tokens.count,
               tokens[index + 1] == "star" || tokens[index + 1] == "stars",
               let exact = starNumber(token)
            {
                rating = exact
                index += 2
                continue
            }
            terms.append(token)
            index += 1
        }
        return Parsed(favorites: favorites, rating: rating, terms: terms)
    }

    private static func matches(
        _ photo: LibraryPhoto,
        marks: [String: PhotoMark],
        parsed: Parsed,
        albums: [NamedAlbum],
        transcripts: [String: VideoTranscriptSummary]
    ) -> Bool {
        let mark = marks[photo.id]
        if parsed.favorites && mark?.favorite != true {
            return false
        }
        if let rating = parsed.rating, mark?.rating != rating {
            return false
        }
        if parsed.terms.isEmpty {
            return true
        }
        let haystack = fields(photo, transcripts: transcripts)
        return parsed.terms.allSatisfy { term in
            if haystack.contains(where: { $0.contains(term) }) {
                return true
            }
            return albums.contains { album in
                album.name.lowercased().contains(term) && album.photoIDs.contains(photo.id)
            }
        }
    }

    private static func fields(_ photo: LibraryPhoto, transcripts: [String: VideoTranscriptSummary]) -> [String] {
        var fields = [photo.name.lowercased()]
        let path = photo.fileURL?.path ?? photo.id
        let parts = path.split(separator: "/").map { $0.lowercased() }
        if parts.count > 1 {
            fields.append(contentsOf: parts.dropLast())
        }
        let day = photo.day.lowercased()
        if day.isEmpty {
            fields.append("no date")
        } else {
            fields.append(day)
            let pieces = day.split(separator: "-")
            if let year = pieces.first {
                fields.append(String(year))
            }
            if pieces.count > 1, let month = Int(pieces[1]), (1...12).contains(month) {
                fields.append(String(format: "%02d", month))
                fields.append(monthNames[month - 1])
                fields.append(String(monthNames[month - 1].prefix(3)))
            }
        }
        if let transcript = transcripts[photo.id]?.text, !transcript.isEmpty {
            fields.append(transcript.lowercased())
        }
        return fields
    }

    private static func ratingToken(_ token: String) -> Int? {
        for prefix in ["rating:", "rated:", "stars:"] {
            if let rest = token.dropPrefix(prefix) {
                return starNumber(rest)
            }
        }
        if token.hasSuffix("stars"), let number = starNumber(String(token.dropLast(5))) {
            return number
        }
        if token.hasSuffix("star"), let number = starNumber(String(token.dropLast(4))) {
            return number
        }
        return nil
    }

    private static func starNumber(_ text: String) -> Int? {
        guard !text.isEmpty, text.allSatisfy(\.isNumber), let number = Int(text), (0...5).contains(number) else {
            return nil
        }
        return number
    }

    private static let monthNames = [
        "january", "february", "march", "april", "may", "june",
        "july", "august", "september", "october", "november", "december",
    ]
}

private extension String {
    func dropPrefix(_ prefix: String) -> String? {
        guard hasPrefix(prefix) else { return nil }
        return String(dropFirst(prefix.count))
    }
}
