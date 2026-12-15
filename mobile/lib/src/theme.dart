import 'package:flutter/material.dart';

/// The native screens wear the phone page's colours: the values below are the
/// roles ui/phone/phone.css reads from ui/tokens.css, dark and light.
class Palette {
  const Palette({
    required this.abyss,
    required this.deck,
    required this.well,
    required this.chalk,
    required this.mist,
    required this.edge,
    required this.halt,
    required this.wait,
  });

  final Color abyss;
  final Color deck;
  final Color well;
  final Color chalk;
  final Color mist;
  final Color edge;
  final Color halt;
  final Color wait;

  static const dark = Palette(
    abyss: Color(0xFF000000),
    deck: Color(0xFF0A0A0A),
    well: Color(0xFF1A1A1A),
    chalk: Color(0xFFEDEDED),
    mist: Color(0xFFA1A1A1),
    edge: Color(0xFF2E2E2E),
    halt: Color(0xFFFF6166),
    wait: Color(0xFFF2A20D),
  );

  static const light = Palette(
    abyss: Color(0xFFFAFAFA),
    deck: Color(0xFFFFFFFF),
    well: Color(0xFFF2F2F2),
    chalk: Color(0xFF171717),
    mist: Color(0xFF4C4C4C),
    edge: Color(0xFFEBEBEB),
    halt: Color(0xFFCB2A2F),
    wait: Color(0xFFA35200),
  );

  static Palette of(BuildContext context) => Theme.of(context).brightness == Brightness.dark ? dark : light;
}

ThemeData buildTheme(Brightness brightness) {
  final palette = brightness == Brightness.dark ? Palette.dark : Palette.light;
  const radius = BorderRadius.all(Radius.circular(6));
  final scheme = ColorScheme(
    brightness: brightness,
    primary: palette.chalk,
    onPrimary: palette.abyss,
    secondary: palette.mist,
    onSecondary: palette.abyss,
    error: palette.halt,
    onError: palette.abyss,
    surface: palette.abyss,
    onSurface: palette.chalk,
    onSurfaceVariant: palette.mist,
    surfaceContainerHighest: palette.well,
    surfaceContainerHigh: palette.deck,
    surfaceContainer: palette.deck,
    outline: palette.edge,
    outlineVariant: palette.edge,
  );
  return ThemeData(
    colorScheme: scheme,
    scaffoldBackgroundColor: palette.abyss,
    appBarTheme: AppBarTheme(
      backgroundColor: palette.deck,
      foregroundColor: palette.chalk,
      elevation: 0,
      scrolledUnderElevation: 0,
      titleTextStyle: TextStyle(color: palette.chalk, fontSize: 16, fontWeight: FontWeight.w600),
      shape: Border(bottom: BorderSide(color: palette.edge)),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        minimumSize: const Size(48, 48),
        shape: const RoundedRectangleBorder(borderRadius: radius),
        textStyle: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        minimumSize: const Size(48, 48),
        foregroundColor: palette.chalk,
        side: BorderSide(color: palette.edge),
        shape: const RoundedRectangleBorder(borderRadius: radius),
        textStyle: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(minimumSize: const Size(48, 48), foregroundColor: palette.chalk),
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: palette.deck,
      shape: RoundedRectangleBorder(
        borderRadius: const BorderRadius.all(Radius.circular(12)),
        side: BorderSide(color: palette.edge),
      ),
    ),
  );
}
