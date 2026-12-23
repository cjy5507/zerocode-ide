/// The most places one answer shows on its map.
const maxPlaces = 8;

/// The places the tools found for one question: Apple's identifier of each,
/// and its name. Apple lets an app keep the identifier but not what its map
/// says of a place, so the identifier is all a saved answer holds.
class FoundPlaces {
  final _names = <String, String>{};

  void addAll(Map<String, String> found) => _names.addAll(found);

  /// The identifiers of those [answer] names, in the order it names them.
  List<String> namedIn(String answer) {
    var rest = _plain(' $answer ');
    final at = <String, int>{};
    final names = [for (final MapEntry(:key, :value) in _names.entries) (id: key, name: _plain(value).trim())]
      // The longest first, so a branch is not also taken for its chain.
      ..sort((a, b) => b.name.length.compareTo(a.name.length));
    for (final (:id, :name) in names) {
      for (var found = _find(name, rest); found != null; found = _find(name, rest)) {
        final (start, end) = found;
        at.putIfAbsent(id, () => start);
        rest = rest.replaceRange(start, end, ' ' * (end - start));
      }
    }
    final ids = at.keys.toList()..sort((a, b) => at[a]!.compareTo(at[b]!));
    return ids.take(maxPlaces).toList();
  }

  /// Letters and digits in lower case, a space for anything else.
  static String _plain(String text) => text.toLowerCase().replaceAll(RegExp(r'[^\p{L}\p{N}]', unicode: true), ' ');

  /// Where [text] has [name], with or without the spaces between its words.
  /// Latin words count whole, so "Aura" is not found in "restaurant" nor
  /// "Togo" in "to go"; other scripts may also be spaced inside a word. A name
  /// of up to three letters is a piece of other words too, so it stands alone.
  static (int, int)? _find(String name, String text) {
    if (name.isEmpty) return null;
    final short = name.replaceAll(' ', '').length <= 3;
    for (var start = text.indexOf(name[0]); start >= 0; start = text.indexOf(name[0], start + 1)) {
      var end = start, at = 0;
      while (at < name.length) {
        if (name[at] == ' ') {
          at++;
        } else if (text[end] == name[at]) {
          at++;
          end++;
        } else if (text[end] == ' ' && end + 1 < text.length && !_oneWord(name, at)) {
          end++;
        } else {
          break;
        }
      }
      if (at < name.length || _oneWord(text, start) || _oneWord(text, end)) continue;
      if (!short || text[start - 1] == ' ' && text[end] == ' ') return (start, end);
    }
    return null;
  }

  /// Whether the letters on both sides of [at] belong to one Latin word.
  static bool _oneWord(String text, int at) => _latin.hasMatch(text[at - 1]) && _latin.hasMatch(text[at]);

  static final _latin = RegExp(r'[\p{Script=Latin}0-9]', unicode: true);
}

final _placeId = RegExp(r'^[\x21-\x7e]{1,128}$');

/// The identifiers an answer holds, read back from the phone's record.
List<String> keptPlaces(Object? ids) => ids is! List
    ? const []
    : ids.whereType<String>().where(_placeId.hasMatch).take(maxPlaces).toList();
