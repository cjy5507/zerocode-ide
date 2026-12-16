# ZeroIDE Mobile

ZeroIDE Mobile is the installed iOS and Android app for the ZeroIDE window's
phone link. It pairs with one PC by its QR code and shows the window's phone
page (`ui/phone`) inside the app. The PC's device token stays in the phone's
Keychain or Keystore. The page never sees the token and cannot reach the
network.

## How it fits together

```mermaid
flowchart LR
  QR[PC's app QR code] -->|camera| Native
  Native[Flutter app: lib/] -->|POST /api/pair, then the token| Store[(Keychain / Keystore)]
  Page[Bundled phone page in a WebView] -->|ZeroIDEApp.postMessage| Native
  Native -->|zeroideReply| Page
  Native -->|lib/connection.dart: pinned TLS, direct, tailnet or relay| PC[PC phone listener]
```

- `lib/connection.dart` reads the QR code and talks to the PC. Another
  developer owns that file; this app imports it as it is.
- `lib/src/controller.dart` holds the app's state: start, scanning, pairing,
  paired, and held until the PC approves the phone again. It saves, restores
  and forgets the pairing.
- `lib/src/bridge.dart` is the only way from the page to the PC. It allows
  `GET /api/status`, `GET /api/panes`, `GET /api/bots/approvals`,
  `POST /api/panes/answer`, `POST /api/bots/approvals/resolve`,
  `POST /api/cu/instruct` and `POST /api/cu/stop`, and nothing else. It sends
  each request once.
- `bin/bundle_web.dart` builds the page from `ui/phone` and `ui/tokens.css` of
  this checkout at every build. No copy of the page is committed.

## Page bridge

The page sends one request as a JSON string:

```js
window.ZeroIDEApp.postMessage(JSON.stringify({ id, method, path, body }));
```

`id` is an integer above 0, and `body` is an object, null or absent. The app
answers with `window.zeroideReply(id, status, value)`. The value reaches the
page as `JSON.parse` of a string, never as an object literal. Status 0 with
value null means that no answer came, or that the app did not send the
request (a path off the list, a write before the PC confirmed
`appProtocol: 1`, more than 8 requests waiting, or a body over 8 KiB).

A 401 from the PC erases the pairing and closes the page. A reply that
arrives after the page closed goes nowhere.

One 401 does not erase it. The PC confirms a new pairing at its first
authorized status, and until then it answers 401 to every other request of
that pairing. A 401 to a read that the page sent before any status of this
pairing was answered therefore reaches the page as status 0. The app then
asks the status itself, unless a status is already waiting. A 401 to that
status, or to any request sent after a status was answered, erases the
pairing.

A route that shows a certificate other than the paired PC's, or one outside
its dates, ends the request before anything is sent, and the app tries no
other route. The page gets status 0, as for no answer. The app shows "Not
verified" and says what to check: the phone's date and time, the PC's
network, and a new QR code from that PC. The pairing stays until the person
forgets it. A pairing request that meets such a certificate says the same.

The app reads two fields from an authorized `GET /api/status`:

- `appProtocol`: writes stay closed until it is `1`. Another value shows an
  update hint, and the page can still read.
- `appRoutes`: `{direct, tailnet, relay}`. The app saves new addresses for
  the same certificate and uses them for the next requests. The page gets
  the status without this field.

The page asks for the status once, when it opens. If that request gets no
answer, the app asks for the status itself after the next list read that the
PC answers or refuses with that early 401. It asks one at a time, and the
page never gets that answer. A write refused before then is not sent later:
the person presses again.

### Approval again on the PC

A 403 with the body `{"error":"reapproval-required"}` does not erase the
pairing. The PC still knows this phone and its token, but the person at the
PC must approve the phone again. Only this exact answer counts. Any other
403 reaches the page as before, and a 401 erases the pairing as before.

The answer can come to any request of the pairing: the page's status, list
reads and writes, or the app's own status. The app then closes the page and
its bridge, so nothing of the page stays on screen. Replies that arrive
later for that page go nowhere: a late 200 opens nothing, and a late 401
erases nothing. The token stays saved, so the phone needs no new QR code.

The app shows "Approve this phone again on your PC" and names the place:
the mobile app link in ZeroIDE Settings on the PC. While it waits, the app
sends nothing by itself and runs no timer. "Check again" sends one
`GET /api/status` with the saved token, and the button waits for its
answer:

- 200: a new page opens, with nothing of the old one. That status decides
  writes and routes as any status does, so writes open only for
  `appProtocol: 1`. A write the PC refused is never sent again.
- 403 `reapproval-required`: the app says that the PC has not approved the
  phone yet.
- 401: the app erases the pairing, as for any 401.
- No answer, or a certificate that is not the paired PC's: the app says so
  and keeps waiting.
- Any other answer: the app says that the PC did not confirm the phone.

"Forget this PC" stays on that screen. Approving the phone again on the PC
gives back reading only. A write that the PC has not allowed again gets the
PC's usual 403, which reaches the page.

## Routes

A QR code and a saved pairing name one, two or three routes. Every route
reaches the same PC, the same certificate and the same pairing:

- `direct`: the PC's private IPv4 address (RFC 1918) and port.
- `tailnet`: the PC's Tailscale IPv4 address and port. The app takes only an
  address in `100.64.0.0/10`, outside `100.115.92.0/23` and other than
  `100.100.100.100`, with a port from 1024 to 65535.
- `relay`: an operator's relay, by public name or address
  (`relay/README.md`).

The app tries `direct`, then `tailnet`, then `relay`. A direct or tailnet
route that was offline goes last for 30 seconds, so the next request does
not wait on it again. A stop tries the route of the last answer first and
then the others in that order, so it does not wait on a route that may
still be offline. Every route ends in TLS at the PC with the pinned
certificate, the name `phone.zeroide.invalid`, and the same Host and Origin.
A route that shows another certificate stops the request, and the app tries
no other route. Only a route that took no byte gives way to the next one. A
read whose answer was lost goes once more, on the next route. A write that
went out never goes again. The page never sees a route.

A pairing with only `direct`, only `relay`, or both, works as before.

### Tailscale in the app and in the browser

The browser phone link and the installed app use Tailscale differently:

- The browser opens the PC's `ts.net` name. Tailscale Serve on the PC ends
  TLS with a Tailscale certificate and hands the request to the window on
  loopback, with the person's Tailscale login in a header.
- The installed app uses no Tailscale Serve, no MagicDNS name and no `ts.net`
  certificate. It opens TCP to the PC's Tailscale IPv4 address through the
  Tailscale app that already runs on the phone. TLS ends in the PC's app
  listener, with the certificate from the QR code. The app sends no
  Tailscale identity.

The app never signs in to Tailscale, installs it or turns it on.

Limits of the tailnet route:

- It works only while Tailscale on the phone is connected to the PC's
  tailnet, and the tailnet's access rules let the phone reach that port.
  Otherwise the route is offline, and the app goes on to the relay if the
  pairing has one.
- IPv4 only: no Tailscale IPv6 address and no MagicDNS name.
- The PC names its Tailscale address in the QR code and in an authorized
  status. A saved address stays until a status names another one.
- Some mobile networks use `100.64.0.0/10` themselves. With Tailscale off,
  another host there could answer at the PC's address. It cannot show the
  pinned certificate, so the app sends nothing and shows "Not verified" for
  that request.

## Requirements

- Flutter 3.41.7 with Dart 3.11.5 (`flutter --version`).
- iOS: Xcode with an iOS device or simulator runtime, and an Apple
  development team for a device build. The app needs iOS 15.0 or later, the
  lowest version current Xcode builds for. The phone link in a browser keeps
  its own requirements.
- Android: JDK 21, Android SDK platform 36 with build tools, and NDK
  28.2.13676358 (Flutter's default). Set the JDK for the shell:

  ```sh
  export JAVA_HOME="$(/usr/libexec/java_home -v 21)"
  ```

## Checks

Run these from `mobile/`:

```sh
flutter pub get
flutter analyze
flutter test
```

`flutter test` also builds the page asset, so it checks the bundle of this
checkout. One test runs JavaScript through `node` and skips itself when
`node` is missing.

To see the page alone:

```sh
dart run zeroide_mobile:bundle_web --output=/tmp/phone_page.html
```

A release build refuses a `ui/phone/phone.js` whose code does not read the
`ZeroIDEApp` channel and take replies at `zeroideReply`. A comment that names
them is not enough. To check that refusal without a build:

```sh
FLUTTER_BUILD_MODE=release dart run zeroide_mobile:bundle_web --output=/tmp/phone_page.html
```

## Android

A debug build installs with Flutter's debug key:

```sh
flutter devices
flutter run -d <device-id>
```

A release build needs your own upload key. The build never signs a release
with the debug key.

1. Make a key once, outside the repository:

   ```sh
   keytool -genkey -v -keystore ~/zeroide-mobile-upload.jks -keyalg RSA \
     -keysize 2048 -validity 10000 -alias upload
   ```

2. Write `android/key.properties`. Git ignores this file.

   ```properties
   storePassword=<the store password>
   keyPassword=<the key password>
   keyAlias=upload
   storeFile=<absolute path to zeroide-mobile-upload.jks>
   ```

3. Build and install:

   ```sh
   flutter build apk --release
   adb install build/app/outputs/flutter-apk/app-release.apk
   ```

   For the Play Store, build `flutter build appbundle --release` instead.

## iOS

1. Write `ios/Flutter/Signing.xcconfig` with your team ID. Git ignores this
   file.

   ```
   DEVELOPMENT_TEAM = <your team ID>
   ```

   If you choose the team in Xcode instead, Xcode writes it into
   `project.pbxproj`. Do not commit that change.

2. Build and install on a connected iPhone:

   ```sh
   flutter devices
   flutter run -d <device-id> --release
   ```

   `flutter build ipa --release` makes an archive for distribution. The first
   iOS build resolves the plugins' native dependencies.

The bundle ID is `dev.zerocode.mobile` on both platforms.

## Privacy and storage

- The token is saved with `flutter_secure_storage`: iOS Keychain
  "when unlocked, this device only", not synced; Android Keystore. Android
  backup and device transfer are off (`android:allowBackup="false"`,
  `res/xml/data_extraction_rules.xml`).
- The page is a local document. Its CSP allows only its own inline blocks
  by hash. It blocks every connection, frame, worker and form target. The
  WebView denies camera, microphone and location requests. Navigation away
  from the page closes it.
- WebView debugging is on in debug builds only.
- A record the app cannot parse is erased. A store that fails to answer
  keeps the record, and the start screen offers "Try again" and "Forget this
  PC".

## Icons

The icons come from `ui/phone/icon.svg`. To make them again after that file
changes (with `rsvg-convert` and ImageMagick):

```sh
for pair in mdpi:48 hdpi:72 xhdpi:96 xxhdpi:144 xxxhdpi:192; do
  rsvg-convert -w "${pair#*:}" -h "${pair#*:}" ../ui/phone/icon.svg \
    -o "android/app/src/main/res/mipmap-${pair%%:*}/ic_launcher.png"
done
sed 's/ rx="14"//' ../ui/phone/icon.svg | rsvg-convert -w 1024 -h 1024 \
  | magick - -background '#0a0a0a' -alpha remove -alpha off -strip \
    PNG24:ios/Runner/Assets.xcassets/AppIcon.appiconset/Icon-App-1024x1024@1x.png
```

The Android adaptive icon (`res/drawable/ic_launcher_foreground.xml`) draws the
same path from the SVG.
