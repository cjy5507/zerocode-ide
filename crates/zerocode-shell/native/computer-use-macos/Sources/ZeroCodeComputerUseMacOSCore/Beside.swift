import CoreGraphics

/// Whose each control of one name is. A shelf draws one button under every
/// thing on it, and nothing such a button says of itself tells it from the
/// next. Its card does: what stands around it and around no other of its name.
public enum Beside {
    /// One element of a look.
    public struct Read {
        /// What holds it, outermost first, and itself last.
        let path: [Int]
        /// Its role and name, when it is a control.
        public let control: String?
        /// The words it shows.
        public let says: String?
        /// Whether those are only what a picture is called: a file's name, as
        /// often as not.
        let picture: Bool
        let frame: CGRect?

        public init(path: [Int], control: String?, says: String?, picture: Bool = false, frame: CGRect? = nil) {
            self.path = path
            self.control = control
            self.says = says
            self.picture = picture
            self.frame = frame
        }
    }

    /// How many characters of a card are read.
    public static let most = 60

    /// What of a card's words stands still: its letters. A price, a clock or a
    /// count in it changes on its own.
    public static func place(_ words: String) -> String {
        String(words.filter(\.isLetter))
    }

    /// For each control of `look` that shares its name, the elements whose
    /// words say whose it is. `look` is in the order it was read.
    public static func whose(_ look: [Read]) -> [Int: [Int]] {
        var named: [String: [Int]] = [:]
        for (at, one) in look.enumerated() {
            if let control = one.control { named[control, default: []].append(at) }
        }
        var whose: [Int: [Int]] = [:]
        for twins in named.values where twins.count > 1 {
            let cards = held(twins, in: look)
            var told: [Int: [Int]] = [:]
            for (at, card) in cards { told[at] = words(of: at, in: card.range, look) }
            let said = { (at: Int) in place((told[at] ?? []).compactMap { look[$0].says }.joined()) }
            let times = Dictionary(grouping: twins, by: said).mapValues(\.count)
            // A page's tree can leave out the boxes its cards are drawn with.
            for shelf in Dictionary(grouping: twins, by: { look[$0].path.prefix(cards[$0]!.depth) }).values
                where shelf.count > 1 && shelf.contains(where: { said($0).isEmpty || times[said($0)]! > 1 }) {
                let parted = spaced(shelf, depth: cards[shelf[0]]!.depth, in: look).map { ($0, words(of: $0, in: $1, look)) }
                if parted.filter({ $0.1.isEmpty }).count < 2 { told.merge(parted) { $1 } }
            }
            whose.merge(told.filter { !$0.value.isEmpty }) { $1 }
        }
        return whose
    }

    /// The outermost element around each of `twins` that holds no other of
    /// them, or the control itself: how deep it stands, and what it holds.
    private static func held(_ twins: [Int], in look: [Read]) -> [Int: (depth: Int, range: Range<Int>)] {
        var holds: [Int: Int] = [:]
        for at in twins {
            for element in look[at].path { holds[element, default: 0] += 1 }
        }
        return Dictionary(uniqueKeysWithValues: twins.map { at in
            let depth = look[at].path.firstIndex { holds[$0] == 1 } ?? look[at].path.count - 1
            return (at, (depth, around(at, depth, look)))
        })
    }

    /// The run of `look` that stands in the element `depth` above `at`.
    private static func around(_ at: Int, _ depth: Int, _ look: [Read]) -> Range<Int> {
        let inside = { (place: Int) in look[place].path.count > depth && look[place].path[depth] == look[at].path[depth] }
        var first = at, end = at + 1
        while first > 0, inside(first - 1) { first -= 1 }
        while end < look.count, inside(end) { end += 1 }
        return first..<end
    }

    /// The first elements of `range` that say something `at` does not hold:
    /// its pictures only where nothing else does.
    private static func words(of at: Int, in range: Range<Int>, _ look: [Read]) -> [Int] {
        let own = around(at, look[at].path.count - 1, look)
        let said = range.filter { !own.contains($0) && look[$0].says?.isEmpty == false }
        let text = said.filter { !look[$0].picture }
        var told: [Int] = [], length = 0
        for place in text.isEmpty ? said : text where length < most && !told.contains(where: { look[$0].says == look[place].says }) {
            told.append(place)
            length += look[place].says!.count + 1
        }
        return told
    }

    /// Cards that stand side by side in one element with no box of their own:
    /// the next begins wherever the page leaves as much room as the least it
    /// leaves between two of `twins`. (Of one that can be told so, the caller
    /// asks that all the others can.)
    private static func spaced(_ twins: [Int], depth: Int, in look: [Read]) -> [(Int, Range<Int>)] {
        var parts: [(range: Range<Int>, frame: CGRect)] = []
        let row = depth == 0 ? look.indices : around(twins[0], depth - 1, look)
        var at = row.lowerBound
        while at < row.upperBound {
            let part = look[at].path.count > depth ? around(at, depth, look) : at..<at + 1
            // What a page says and does not draw is a speck or far off its left edge.
            let drawn = look[part].compactMap(\.frame).filter { $0.width > 2 && $0.height > 2 && $0.maxX > -2000 }
            if let first = drawn.first { parts.append((part, drawn.reduce(first) { $0.union($1) })) }
            at = part.upperBound
        }
        let stands = twins.compactMap { twin in parts.firstIndex { $0.range.contains(twin) }.map { (twin: twin, at: $0) } }
        let gaps = zip(parts, parts.dropFirst()).map { apart($0.frame, $1.frame) }
        guard let room = zip(stands, stands.dropFirst()).map({ gaps[$0.at..<$1.at].max() ?? 0 }).min() else { return [] }
        let cards = stands.map { (one) -> (before: Int, after: Int) in
            var first = one.at, last = one.at
            while first > 0, gaps[first - 1] < room { first -= 1 }
            while last < gaps.count, gaps[last] < room { last += 1 }
            return (one.at - first, last - one.at)
        }
        // A heading near the first card, or a foot near the last, is not theirs.
        let before = cards.dropFirst().map(\.before).max() ?? 0, after = cards.dropLast().map(\.after).max() ?? 0
        return zip(stands, cards).map { one, card in
            (one.twin, parts[one.at - min(card.before, before)].range.lowerBound..<parts[one.at + min(card.after, after)].range.upperBound)
        }
    }

    /// How far apart a page draws two things that follow each other. Along one
    /// line things of one row may stand far apart.
    private static func apart(_ one: CGRect, _ next: CGRect) -> CGFloat {
        let wide = max(0, next.minX - one.maxX, one.minX - next.maxX), high = max(0, next.minY - one.maxY, one.minY - next.maxY)
        return high == 0 ? wide / 4 : (wide * wide + high * high).squareRoot()
    }
}
