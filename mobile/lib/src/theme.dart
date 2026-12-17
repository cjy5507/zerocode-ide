import 'package:flutter/material.dart';

/// The native screens wear the phone page's colours: the values below are the
/// warm surface the paired page's work view sets in ui/phone/phone.css
/// (`.work-mode`), dark and light, so the app bar runs into the page.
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
    abyss: Color(0xFF141413),
    deck: Color(0xFF1F1E1C),
    well: Color(0xFF2A2926),
    chalk: Color(0xFFECEAE4),
    mist: Color(0xFF9E9B93),
    edge: Color(0x1FFFFFFF),
    halt: Color(0xFFFF6166),
    wait: Color(0xFFF2A20D),
  );

  static const light = Palette(
    abyss: Color(0xFFF7F5F0),
    deck: Color(0xFFFFFFFF),
    well: Color(0xFFEAE8E0),
    chalk: Color(0xFF1C1917),
    mist: Color(0xFF6B6860),
    edge: Color(0x171C1917),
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
