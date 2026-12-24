import AVFoundation
import AppIntents
import AuthenticationServices
import Contacts
import CoreLocation
import EventKit
import Flutter
import ImageIO
import JavaScriptCore
import MapKit
import Speech
import UIKit
import UniformTypeIdentifiers
import UserNotifications

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  /// The one sign-in sheet open, if any.
  private var signIn: ASWebAuthenticationSession?
  private let signInAnchor = SignInAnchor()
  private let assistant = AssistantNative()

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    // Set before the launch ends, or the press that started the app is lost.
    UNUserNotificationCenter.current().delegate = assistant
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    // lib/src/system.dart: this app's page in Settings, where a denied camera
    // is allowed again, and the screen kept on while the PC decides on a
    // pairing.
    let system = FlutterMethodChannel(
      name: "zeroide/system", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    system.setMethodCallHandler { call, result in
      switch call.method {
      case "openSettings":
        if let url = URL(string: UIApplication.openSettingsURLString) {
          UIApplication.shared.open(url)
        }
        result(nil)
      case "keepAwake":
        UIApplication.shared.isIdleTimerDisabled = (call.arguments as? Bool) ?? false
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    // lib/src/oauth_flow.dart: the phone's own AI sign-in in the system's
    // sheet, which closes on the callback scheme it was given, plus validated
    // iOS native Google Sign-In client configuration from Info.plist.
    let oauth = FlutterMethodChannel(
      name: "zeroide/oauth", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    oauth.setMethodCallHandler { [weak self] call, result in
      guard let self else { return result(FlutterMethodNotImplemented) }
      switch call.method {
      case "authorize":
        self.authorize(call.arguments, result: result)
      case "googleIosConfig":
        result(self.googleIosClientId())
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    // lib/src/proactive_alerts.dart: the assistant's own reach on the phone,
    // with no plugin.
    let native = FlutterMethodChannel(
      name: "zeroide/assistant_native", binaryMessenger: engineBridge.applicationRegistrar.messenger())
    assistant.channel = native
    native.setMethodCallHandler { [assistant] call, result in
      assistant.handle(call.method, call.arguments as? [String: Any] ?? [:], result: result)
    }
  }

  /// Opens [url] (HTTPS only) in a private browser session; answers the URL
  /// it came back to, CANCELED when the person closed it, or FAILED.
  private func authorize(_ arguments: Any?, result: @escaping FlutterResult) {
    guard let args = arguments as? [String: Any],
      let text = args["url"] as? String, let url = URL(string: text), url.scheme == "https",
      let scheme = args["callbackScheme"] as? String, !scheme.isEmpty
    else { return result(FlutterError(code: "FAILED", message: "arguments", details: nil)) }
    guard signIn == nil else { return result(FlutterError(code: "FAILED", message: "busy", details: nil)) }
    let session = ASWebAuthenticationSession(url: url, callbackURLScheme: scheme) { [weak self] back, error in
      DispatchQueue.main.async {
        self?.signIn = nil
        if let back { return result(back.absoluteString) }
        if let error = error as? ASWebAuthenticationSessionError, error.code == .canceledLogin {
          return result(FlutterError(code: "CANCELED", message: nil, details: nil))
        }
        result(FlutterError(code: "FAILED", message: error?.localizedDescription, details: nil))
      }
    }
    session.presentationContextProvider = signInAnchor
    session.prefersEphemeralWebBrowserSession = (args["ephemeral"] as? Bool) ?? true
    signIn = session
    if !session.start() {
      signIn = nil
      result(FlutterError(code: "FAILED", message: "start", details: nil))
    }
  }

  /// Returns the validated iOS Google OAuth client ID only when Info.plist
  /// carries a real client prefix (from Signing.xcconfig or GIDClientID) and
  /// the matching reversed URL scheme is registered in CFBundleURLTypes.
  private func googleIosClientId() -> String? {
    let info = Bundle.main.infoDictionary ?? [:]
    let rawPrefix = (info["ZeroCodeGoogleIosClientPrefix"] as? String)?
      .trimmingCharacters(in: .whitespacesAndNewlines)
    let rawClientId = (info["GIDClientID"] as? String)?
      .trimmingCharacters(in: .whitespacesAndNewlines)
    let suffix = ".apps.googleusercontent.com"
    let prefix: String
    if let rawPrefix, !rawPrefix.isEmpty, rawPrefix.lowercased() != "unconfigured" {
      prefix = rawPrefix
    } else if let rawClientId, rawClientId.hasSuffix(suffix) {
      prefix = String(rawClientId.dropLast(suffix.count))
    } else {
      return nil
    }
    guard prefix.lowercased() != "unconfigured",
      prefix.range(of: #"^[A-Za-z0-9]+-[A-Za-z0-9_-]+$"#, options: .regularExpression) != nil
    else { return nil }
    let expectedScheme = "com.googleusercontent.apps.\(prefix)"
    let urlTypes = info["CFBundleURLTypes"] as? [[String: Any]] ?? []
    let schemes = urlTypes.flatMap { $0["CFBundleURLSchemes"] as? [String] ?? [] }
    guard schemes.contains(expectedScheme) else { return nil }
    return "\(prefix)\(suffix)"
  }
}

/// The window the sign-in sheet rises over: the key window of the app's
/// scene.
final class SignInAnchor: NSObject, ASWebAuthenticationPresentationContextProviding {
  func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let windows = scenes.flatMap { $0.windows }
    return windows.first { $0.isKeyWindow } ?? windows.first ?? ASPresentationAnchor()
  }
}

/// Local notifications, Reminders, the share sheet, Apple Maps, the battery,
/// and local storage overview, for the phone's own assistant. Each call answers
/// once; a refusal is a plain value, never a thrown error.
final class AssistantNative: NSObject, UNUserNotificationCenterDelegate {
  /// The app's side, once its engine runs.
  var channel: FlutterMethodChannel?
  /// The alert pressed last, until the app takes it.
  private var alertTap: [String: Any]?
  private static let prefix = "zeroide.alert."
  private static let statusBannerId = "zeroide.status.banner"
  private static let maxAudioBytes = 2 * 1024 * 1024
  private static let maxCacheEntries = 2_000
  private static let maxCacheSeconds: TimeInterval = 0.5
  private static let permissionOrder = [
    "calendar", "reminders", "notifications", "contacts", "location",
    "camera", "microphone", "speech",
  ]
  private static let permissionIdSet = Set(permissionOrder)
  private let reminders = EKEventStore()
  private let storageQueue = DispatchQueue(
    label: "dev.zerocode.mobile.storageOverview", qos: .utility)
  private let contactsQueue = DispatchQueue(
    label: "dev.zerocode.mobile.contactsSearch", qos: .utility)
  private let jsQueue = DispatchQueue(
    label: "dev.zerocode.mobile.jsSandbox", qos: .utility, attributes: .concurrent)
  private var isRequestingPermissions = false
  private var locationRequester: LocationPermissionRequester?
  private var audioPlayer: AVAudioPlayer?
  private var audioPlayerResult: FlutterResult?
  private var audioPlayerDelegate: AudioPlayerDelegate?
  private var cuBackgroundTask: UIBackgroundTaskIdentifier = .invalid

  func handle(_ method: String, _ args: [String: Any], result: @escaping FlutterResult) {
    switch method {
    case "permissionStatuses": permissionStatuses(result: result)
    case "requestPermissions": requestPermissions(args, result: result)
    case "searchContacts": searchContacts(args, result: result)
    case "scheduleAlert": scheduleAlert(args, result: result)
    case "waitingAlerts": waitingAlerts(result: result)
    case "deleteAlert": deleteAlert(args, result: result)
    case "takeAlertTap":
      result(alertTap)
      alertTap = nil
    case "listReminders": listReminders(result: result)
    case "createReminder": createReminder(args, result: result)
    case "completeReminder": completeReminder(args, result: result)
    case "shareSheet": share(args, result: result)
    case "batteryState":
      UIDevice.current.isBatteryMonitoringEnabled = true
      let level = UIDevice.current.batteryLevel
      result(level < 0 ? -1 : Int((level * 100).rounded()))
    case "storageOverview": storageOverview(result: result)
    case "decodeText": result(Self.decodeText(args))
    case "placeSearch", "placeMap", "placeOpen":
      guard #available(iOS 18.0, *) else { return result(nil) }
      Task { @MainActor in result(await Places.shared.handle(method, args)) }
    case "pasteImage": pasteImage(result: result)
    case "takeAppInput":
      if #available(iOS 16.0, *) {
        result(StagedAppInputStore.shared.takeDictionary())
      } else {
        result(nil)
      }
    case "discardAppInput":
      if #available(iOS 16.0, *) {
        StagedAppInputStore.shared.discard()
      }
      result(nil)
    case "executeJs": executeJs(args, result: result)
    case "playAudio": playAudio(args, result: result)
    case "stopAudio": stopAudio(result: result)
    case "showStatusBanner": showStatusBanner(args, result: result)
    case "beginBackgroundTask":
      let startTask = {
        if self.cuBackgroundTask != .invalid {
          let previous = self.cuBackgroundTask
          self.cuBackgroundTask = .invalid
          UIApplication.shared.endBackgroundTask(previous)
        }
        var taskId: UIBackgroundTaskIdentifier = .invalid
        taskId = UIApplication.shared.beginBackgroundTask(withName: "zeroide.assistant.cu") { [weak self] in
          DispatchQueue.main.async {
            guard let self else { return }
            let expiring = taskId != .invalid ? taskId : self.cuBackgroundTask
            if expiring != .invalid {
              if self.cuBackgroundTask == expiring {
                self.cuBackgroundTask = .invalid
              }
              UIApplication.shared.endBackgroundTask(expiring)
            }
          }
        }
        self.cuBackgroundTask = taskId
        result(true)
      }
      if Thread.isMainThread {
        startTask()
      } else {
        DispatchQueue.main.async(execute: startTask)
      }
    case "endBackgroundTask":
      // What it says is being done is over.
      UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [Self.statusBannerId])
      let finishTask = {
        if self.cuBackgroundTask != .invalid {
          let active = self.cuBackgroundTask
          self.cuBackgroundTask = .invalid
          UIApplication.shared.endBackgroundTask(active)
        }
        result(true)
      }
      if Thread.isMainThread {
        finishTask()
      } else {
        DispatchQueue.main.async(execute: finishTask)
      }
    default: result(FlutterMethodNotImplemented)
    }
  }

  /// One notification at `at`, or each day or week at that time, while fewer
  /// than `max` of this app's wait.
  private func scheduleAlert(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let title = args["title"] as? String, let body = args["body"] as? String,
      let at = args["at"] as? Int, let max = args["max"] as? Int
    else { return result("refused") }
    // The conversation it was asked for in, for the press on it.
    let origin = args.filter { $0.key == "thread" || $0.key == "asked" }
    let when = Date(timeIntervalSince1970: Double(at) / 1000)
    let parts: Set<Calendar.Component>
    switch args["repeat"] as? String {
    case "daily": parts = [.hour, .minute]
    case "weekly": parts = [.weekday, .hour, .minute]
    default:
      guard when > Date() else { return result("refused") }
      // That moment, wherever the phone is by then.
      parts = [.calendar, .timeZone, .year, .month, .day, .hour, .minute, .second]
    }
    let trigger = UNCalendarNotificationTrigger(
      dateMatching: Calendar.current.dateComponents(parts, from: when),
      repeats: !parts.contains(.year))

    let center = UNUserNotificationCenter.current()
    center.requestAuthorization(options: [.alert, .sound]) { granted, _ in
      guard granted else { return DispatchQueue.main.async { result("refused") } }
      center.getPendingNotificationRequests { pending in
        guard pending.filter({ $0.identifier.hasPrefix(Self.prefix) }).count < max else {
          return DispatchQueue.main.async { result("full") }
        }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        content.userInfo = origin
        // Its moment can pass while the person is asked for permission: then
        // it comes at once.
        let missed = trigger.nextTriggerDate() == nil
        let request = UNNotificationRequest(
          identifier: Self.prefix + UUID().uuidString, content: content,
          trigger: missed ? UNTimeIntervalNotificationTrigger(timeInterval: 1, repeats: false) : trigger)
        center.add(request) { error in
          DispatchQueue.main.async { result(error == nil ? "scheduled" : "refused") }
        }
      }
    }
  }

  /// The assistant's alerts show in front of the app too, so they can be
  /// pressed there. The status banner stays for when it is away.
  func userNotificationCenter(
    _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
    withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void
  ) {
    let ours = notification.request.identifier.hasPrefix(Self.prefix)
    done(ours ? [.banner, .list, .sound] : [])
  }

  /// A press on an alert: held for the app, which may only be starting, and
  /// said to one that runs. Nothing in the alert is acted on here.
  func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
    withCompletionHandler done: @escaping () -> Void
  ) {
    let request = response.notification.request
    if request.identifier.hasPrefix(Self.prefix),
      response.actionIdentifier == UNNotificationDefaultActionIdentifier
    {
      alertTap = request.content.userInfo.reduce(into: [:]) { tap, one in
        if let key = one.key as? String { tap[key] = one.value }
      }
      channel?.invokeMethod("alertTapped", arguments: nil)
    }
    done()
  }

  /// The alerts of this app that still wait, the soonest first. A single one
  /// set by an earlier version counts from when it was set, which iOS does not
  /// say, so it has no time here.
  private func waitingAlerts(result: @escaping FlutterResult) {
    UNUserNotificationCenter.current().getPendingNotificationRequests { pending in
      let list: [[String: Any]] = pending.filter { $0.identifier.hasPrefix(Self.prefix) }.map { one in
        var row: [String: Any] = [
          "id": String(one.identifier.dropFirst(Self.prefix.count)),
          "title": one.content.title, "body": one.content.body,
        ]
        if let trigger = one.trigger as? UNCalendarNotificationTrigger {
          if let next = trigger.nextTriggerDate() { row["at"] = Int(next.timeIntervalSince1970 * 1000) }
          if trigger.repeats { row["repeat"] = trigger.dateComponents.weekday == nil ? "daily" : "weekly" }
        }
        return row
      }
      let sorted = list.sorted { ($0["at"] as? Int ?? .max) < ($1["at"] as? Int ?? .max) }
      DispatchQueue.main.async { result(sorted) }
    }
  }

  /// Takes back one alert of this app; false when it no longer waits.
  private func deleteAlert(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let id = args["id"] as? String else { return result(false) }
    let name = Self.prefix + id
    let center = UNUserNotificationCenter.current()
    center.getPendingNotificationRequests { pending in
      let waits = pending.contains { $0.identifier == name }
      if waits { center.removePendingNotificationRequests(withIdentifiers: [name]) }
      DispatchQueue.main.async { result(waits) }
    }
  }

  private func access(_ done: @escaping (Bool) -> Void) {
    if #available(iOS 17.0, *) {
      reminders.requestFullAccessToReminders { granted, _ in done(granted) }
    } else {
      reminders.requestAccess(to: .reminder) { granted, _ in done(granted) }
    }
  }

  /// The store is touched on the main queue only, as createReminder does:
  /// EKEventStore is not safe across queues.
  private func listReminders(result: @escaping FlutterResult) {
    access { granted in
      DispatchQueue.main.async {
        guard granted else { return result(nil) }
        let open = self.reminders.predicateForIncompleteReminders(
          withDueDateStarting: nil, ending: nil, calendars: nil)
        self.reminders.fetchReminders(matching: open) { found in
          DispatchQueue.main.async {
            let list: [[String: Any]] = (found ?? []).prefix(50).map { one in
              var row: [String: Any] = ["title": one.title ?? ""]
              if !one.calendarItemIdentifier.isEmpty {
                row["id"] = one.calendarItemIdentifier
              }
              // Components with no calendar of their own have no `date`.
              if let due = one.dueDateComponents.flatMap({ Calendar.current.date(from: $0) }) {
                row["due"] = Int(due.timeIntervalSince1970 * 1000)
              }
              return row
            }
            result(list)
          }
        }
      }
    }
  }

  private func createReminder(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let title = args["title"] as? String else { return result(false) }
    access { granted in
      DispatchQueue.main.async {
        guard granted, let list = self.reminders.defaultCalendarForNewReminders() else { return result(false) }
        let reminder = EKReminder(eventStore: self.reminders)
        reminder.title = title
        reminder.calendar = list
        if let due = args["due"] as? Int {
          let date = Date(timeIntervalSince1970: Double(due) / 1000)
          reminder.dueDateComponents = Calendar.current.dateComponents(
            [.calendar, .year, .month, .day, .hour, .minute], from: date)
        }
        do {
          try self.reminders.save(reminder, commit: true)
          result(true)
        } catch {
          result(false)
        }
      }
    }
  }

  private func completeReminder(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let rawId = args["id"] as? String else { return result(false) }
    let id = rawId.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !id.isEmpty else { return result(false) }
    access { granted in
      DispatchQueue.main.async {
        guard granted,
          let reminder = self.reminders.calendarItem(withIdentifier: id) as? EKReminder
        else { return result(false) }
        reminder.isCompleted = true
        do {
          try self.reminders.save(reminder, commit: true)
          result(true)
        } catch {
          result(false)
        }
      }
    }
  }

  /// What stands on top in the app's key window, or in its first window when
  /// none is key: where a system sheet rises.
  static var top: UIViewController? {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let windows = scenes.flatMap { $0.windows }
    var top = (windows.first { $0.isKeyWindow } ?? windows.first)?.rootViewController
    while let shown = top?.presentedViewController { top = shown }
    return top
  }

  /// The system share sheet, with one text.
  private func share(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let text = args["text"] as? String, let top = Self.top else { return result(false) }
    let sheet = UIActivityViewController(activityItems: [text], applicationActivities: nil)
    // An iPad shows the sheet as a popover, which needs a place to point at.
    sheet.popoverPresentationController?.sourceView = top.view
    sheet.popoverPresentationController?.sourceRect = CGRect(
      x: top.view.bounds.midX, y: top.view.bounds.maxY, width: 0, height: 0)
    top.present(sheet, animated: true)
    result(true)
  }

  private func pasteImage(result: @escaping FlutterResult) {
    // Only a deliberate paste reads the clipboard. Prefer encoded data so
    // ImageIO can downsample a screenshot before allocating full pixels.
    let board = UIPasteboard.general
    let type = board.types.first { UTType($0)?.conforms(to: .image) == true }
    guard let data = type.flatMap({ board.data(forPasteboardType: $0) }) ?? board.image?.pngData()
    else { return result(nil) }
    DispatchQueue.global(qos: .userInitiated).async {
      let photo = try? AppInputStaging.preparePhotoBase64(fromData: data)
      DispatchQueue.main.async { result(photo) }
    }
  }

  /// A few letters outside the set do not cost the rest of the page.
  private static func decodeText(_ args: [String: Any]) -> String? {
    guard let bytes = (args["bytes"] as? FlutterStandardTypedData)?.data,
      let name = args["charset"] as? String
    else { return nil }
    let set = CFStringConvertIANACharSetNameToEncoding(name as CFString)
    guard set != kCFStringEncodingInvalidId else { return nil }
    var text: NSString?
    _ = NSString.stringEncoding(
      for: bytes,
      encodingOptions: [
        .suggestedEncodingsKey: [CFStringConvertEncodingToNSStringEncoding(set)],
        .useOnlySuggestedEncodingsKey: true,
        .allowLossyKey: true,
      ],
      convertedString: &text, usedLossyConversion: nil)
    return text as String?
  }

  /// App-volume capacity and this app's Caches size, read-only off the main
  /// queue and answered once on the main queue. Capacity uses Apple 85F4.1 for
  /// on-device display only and is never sent off-device.
  private func storageOverview(result: @escaping FlutterResult) {
    storageQueue.async {
      let overview = Self.measureStorageOverview()
      DispatchQueue.main.async {
        result(overview)
      }
    }
  }

  private static func measureStorageOverview() -> [String: Int64]? {
    let homeURL = URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
    guard
      let values = try? homeURL.resourceValues(
        forKeys: [.volumeTotalCapacityKey, .volumeAvailableCapacityKey]),
      let rawTotal = values.volumeTotalCapacity,
      let rawFree = values.volumeAvailableCapacity,
      rawTotal > 0,
      rawFree >= 0
    else {
      return nil
    }
    var overview: [String: Int64] = [
      "totalBytes": Int64(rawTotal),
      "freeBytes": Int64(rawFree),
    ]
    if let cacheBytes = measureAppCacheBytes() {
      overview["cacheBytes"] = cacheBytes
    }
    return overview
  }

  private static func measureAppCacheBytes() -> Int64? {
    let manager = FileManager.default
    guard let root = manager.urls(for: .cachesDirectory, in: .userDomainMask).first else {
      return nil
    }
    guard
      let rootValues = try? root.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
      rootValues.isSymbolicLink == false,
      rootValues.isDirectory == true
    else {
      return nil
    }

    let keys: Set<URLResourceKey> = [
      .isSymbolicLinkKey,
      .isDirectoryKey,
      .isRegularFileKey,
      .totalFileAllocatedSizeKey,
      .fileSizeKey,
    ]
    let keyList = Array(keys)
    var started = Date.timeIntervalSinceReferenceDate
    var stack: [URL] = [root]
    var visited = 0
    var totalBytes: Int64 = 0

    while let directory = stack.popLast() {
      if isCacheDeadlineExceeded(&started) {
        return nil
      }
      guard
        let children = try? manager.contentsOfDirectory(
          at: directory,
          includingPropertiesForKeys: keyList,
          options: [])
      else {
        return nil
      }
      if children.count > maxCacheEntries - visited {
        return nil
      }
      for child in children {
        visited += 1
        if isCacheDeadlineExceeded(&started) {
          return nil
        }
        guard let values = try? child.resourceValues(forKeys: keys) else {
          return nil
        }
        guard let isSymlink = values.isSymbolicLink else {
          return nil
        }
        if isSymlink {
          continue
        }
        if values.isDirectory == true {
          stack.append(child)
          continue
        }
        if values.isRegularFile == true {
          guard let rawSize = values.totalFileAllocatedSize ?? values.fileSize, rawSize >= 0 else {
            return nil
          }
          let (sum, overflow) = totalBytes.addingReportingOverflow(Int64(rawSize))
          if overflow {
            return nil
          }
          totalBytes = sum
        }
      }
    }
    return totalBytes
  }

  private static func isCacheDeadlineExceeded(_ started: inout TimeInterval) -> Bool {
    let now = Date.timeIntervalSinceReferenceDate
    if now < started {
      started = now
      return false
    }
    return (now - started) >= maxCacheSeconds
  }

  private func permissionStatuses(result: @escaping FlutterResult) {
    fetchPermissionStatuses { rows in
      result(rows)
    }
  }

  private func fetchPermissionStatuses(_ done: @escaping ([[String: String]]) -> Void) {
    UNUserNotificationCenter.current().getNotificationSettings { settings in
      let notifStatus: String
      switch settings.authorizationStatus {
      case .authorized, .provisional, .ephemeral:
        notifStatus = "granted"
      case .notDetermined:
        notifStatus = "notDetermined"
      case .denied:
        notifStatus = "denied"
      @unknown default:
        notifStatus = "denied"
      }
      DispatchQueue.main.async {
        let rows: [[String: String]] = [
          ["id": "calendar", "status": self.eventKitStatus(for: .event)],
          ["id": "reminders", "status": self.eventKitStatus(for: .reminder)],
          ["id": "notifications", "status": notifStatus],
          ["id": "contacts", "status": self.contactsStatus()],
          ["id": "location", "status": self.locationStatus()],
          ["id": "camera", "status": self.cameraStatus()],
          ["id": "microphone", "status": self.microphoneStatus()],
          ["id": "speech", "status": self.speechStatus()],
        ]
        done(rows)
      }
    }
  }

  private func eventKitStatus(for type: EKEntityType) -> String {
    let status = EKEventStore.authorizationStatus(for: type)
    if #available(iOS 17.0, *) {
      switch status {
      case .fullAccess, .authorized: return "granted"
      case .writeOnly: return "limited"
      case .notDetermined: return "notDetermined"
      case .denied: return "denied"
      case .restricted: return "restricted"
      @unknown default: return "denied"
      }
    }
    switch status {
    case .authorized: return "granted"
    case .notDetermined: return "notDetermined"
    case .denied: return "denied"
    case .restricted: return "restricted"
    default: return "denied"
    }
  }

  private func contactsStatus() -> String {
    let status = CNContactStore.authorizationStatus(for: .contacts)
    if #available(iOS 18.0, *), status == .limited {
      return "limited"
    }
    switch status {
    case .authorized: return "granted"
    case .notDetermined: return "notDetermined"
    case .denied: return "denied"
    case .restricted: return "restricted"
    @unknown default: return "denied"
    }
  }

  private func isContactsGranted(_ status: CNAuthorizationStatus) -> Bool {
    if status == .authorized { return true }
    if #available(iOS 18.0, *) {
      return status == .limited
    }
    return false
  }

  private func locationStatus() -> String {
    switch CLLocationManager().authorizationStatus {
    case .authorizedWhenInUse, .authorizedAlways: return "granted"
    case .notDetermined: return "notDetermined"
    case .denied: return "denied"
    case .restricted: return "restricted"
    @unknown default: return "denied"
    }
  }

  private func cameraStatus() -> String {
    switch AVCaptureDevice.authorizationStatus(for: .video) {
    case .authorized: return "granted"
    case .notDetermined: return "notDetermined"
    case .denied: return "denied"
    case .restricted: return "restricted"
    @unknown default: return "denied"
    }
  }

  private func microphoneStatus() -> String {
    if #available(iOS 17.0, *) {
      switch AVAudioApplication.shared.recordPermission {
      case .granted: return "granted"
      case .undetermined: return "notDetermined"
      case .denied: return "denied"
      @unknown default: return "denied"
      }
    }
    switch AVAudioSession.sharedInstance().recordPermission {
    case .granted: return "granted"
    case .undetermined: return "notDetermined"
    case .denied: return "denied"
    @unknown default: return "denied"
    }
  }

  private func speechStatus() -> String {
    switch SFSpeechRecognizer.authorizationStatus() {
    case .authorized: return "granted"
    case .notDetermined: return "notDetermined"
    case .denied: return "denied"
    case .restricted: return "restricted"
    @unknown default: return "denied"
    }
  }

  private func requestPermissions(_ args: [String: Any], result: @escaping FlutterResult) {
    DispatchQueue.main.async {
      guard !self.isRequestingPermissions else {
        self.fetchPermissionStatuses { result($0) }
        return
      }
      let rawId = args["id"]
      let explicitId: String?
      let targets: [String]
      if rawId == nil || rawId is NSNull {
        explicitId = nil
        targets = Self.permissionOrder
      } else if let id = rawId as? String {
        if id.isEmpty {
          explicitId = nil
          targets = Self.permissionOrder
        } else if Self.permissionIdSet.contains(id) {
          explicitId = id
          targets = [id]
        } else {
          self.fetchPermissionStatuses { result($0) }
          return
        }
      } else {
        self.fetchPermissionStatuses { result($0) }
        return
      }

      self.isRequestingPermissions = true
      self.fetchPermissionStatuses { statuses in
        let statusById = Dictionary(
          uniqueKeysWithValues: statuses.compactMap { row -> (String, String)? in
            guard let id = row["id"], let status = row["status"] else { return nil }
            return (id, status)
          })
        let pending = targets.filter { id in
          if statusById[id] == "notDetermined" { return true }
          if explicitId == id && (id == "calendar" || id == "reminders") {
            if #available(iOS 17.0, *) {
              let entity: EKEntityType = id == "calendar" ? .event : .reminder
              return EKEventStore.authorizationStatus(for: entity) == .writeOnly
            }
          }
          return false
        }
        guard !pending.isEmpty else {
          self.isRequestingPermissions = false
          result(statuses)
          return
        }
        self.requestNextPermission(pending, index: 0) {
          self.fetchPermissionStatuses { fresh in
            self.isRequestingPermissions = false
            result(fresh)
          }
        }
      }
    }
  }

  private func requestNextPermission(_ ids: [String], index: Int, done: @escaping () -> Void) {
    guard index < ids.count else {
      DispatchQueue.main.async { done() }
      return
    }
    requestSinglePermission(ids[index]) {
      DispatchQueue.main.async {
        self.requestNextPermission(ids, index: index + 1, done: done)
      }
    }
  }

  private func requestSinglePermission(_ id: String, done: @escaping () -> Void) {
    switch id {
    case "calendar":
      if #available(iOS 17.0, *) {
        reminders.requestFullAccessToEvents { _, _ in done() }
      } else {
        reminders.requestAccess(to: .event) { _, _ in done() }
      }
    case "reminders":
      access { _ in done() }
    case "notifications":
      UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { _, _ in
        done()
      }
    case "contacts":
      CNContactStore().requestAccess(for: .contacts) { _, _ in done() }
    case "location":
      let requester = LocationPermissionRequester()
      locationRequester = requester
      requester.request { [weak self] in
        self?.locationRequester = nil
        done()
      }
    case "camera":
      AVCaptureDevice.requestAccess(for: .video) { _ in done() }
    case "microphone":
      if #available(iOS 17.0, *) {
        AVAudioApplication.requestRecordPermission { _ in done() }
      } else {
        AVAudioSession.sharedInstance().requestRecordPermission { _ in done() }
      }
    case "speech":
      SFSpeechRecognizer.requestAuthorization { _ in done() }
    default:
      done()
    }
  }

  private func searchContacts(_ args: [String: Any], result: @escaping FlutterResult) {
    let query = (args["query"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    guard !query.isEmpty else {
      DispatchQueue.main.async { result([[String: Any]]()) }
      return
    }
    let status = CNContactStore.authorizationStatus(for: .contacts)
    if status == .notDetermined {
      CNContactStore().requestAccess(for: .contacts) { _, _ in
        DispatchQueue.main.async {
          if self.isContactsGranted(CNContactStore.authorizationStatus(for: .contacts)) {
            self.runContactSearch(query: query, result: result)
          } else {
            result(nil)
          }
        }
      }
      return
    }
    guard isContactsGranted(status) else {
      DispatchQueue.main.async { result(nil) }
      return
    }
    runContactSearch(query: query, result: result)
  }

  private func runContactSearch(query: String, result: @escaping FlutterResult) {
    contactsQueue.async {
      let keys: [CNKeyDescriptor] = [
        CNContactFormatter.descriptorForRequiredKeys(for: .fullName),
        CNContactGivenNameKey as CNKeyDescriptor,
        CNContactFamilyNameKey as CNKeyDescriptor,
        CNContactMiddleNameKey as CNKeyDescriptor,
        CNContactOrganizationNameKey as CNKeyDescriptor,
        CNContactPhoneNumbersKey as CNKeyDescriptor,
        CNContactEmailAddressesKey as CNKeyDescriptor,
      ]
      let request = CNContactFetchRequest(keysToFetch: keys)
      let queryDigits = query.filter(\.isNumber)
      let matchDigits = !queryDigits.isEmpty && query.rangeOfCharacter(from: .letters) == nil
      var matches: [[String: Any]] = []
      let store = CNContactStore()
      do {
        try store.enumerateContacts(with: request) { contact, stop in
          let formatted = (CNContactFormatter.string(from: contact, style: .fullName) ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
          let fallbackName = [contact.givenName, contact.middleName, contact.familyName]
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
            .joined(separator: " ")
          let org = contact.organizationName.trimmingCharacters(in: .whitespacesAndNewlines)
          let fullName = !formatted.isEmpty ? formatted : fallbackName
          let phones = contact.phoneNumbers
            .map { $0.value.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
          let emails = contact.emailAddresses
            .map { ($0.value as String).trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }

          let nameMatch = !fullName.isEmpty && fullName.localizedCaseInsensitiveContains(query)
          let orgMatch = !org.isEmpty && org.localizedCaseInsensitiveContains(query)
          let phoneMatch = phones.contains { phone in
            phone.localizedCaseInsensitiveContains(query)
              || (matchDigits && phone.filter(\.isNumber).contains(queryDigits))
          }
          let emailMatch = emails.contains { $0.localizedCaseInsensitiveContains(query) }

          if nameMatch || orgMatch || phoneMatch || emailMatch {
            let displayName = !fullName.isEmpty
              ? fullName
              : (!org.isEmpty ? org : (phones.first ?? emails.first ?? ""))
            matches.append([
              "name": displayName,
              "phones": Array(phones.prefix(4)),
              "emails": Array(emails.prefix(4)),
            ])
            if matches.count >= 10 {
              stop.pointee = true
            }
          }
        }
      } catch {
        DispatchQueue.main.async { result(nil) }
        return
      }
      DispatchQueue.main.async { result(matches) }
    }
  }

  private static func truncateUtf8(_ text: String, maxBytes: Int) -> String {
    guard text.utf8.count > maxBytes else { return text }
    var end = text.startIndex
    var count = 0
    for idx in text.indices {
      let next = text.index(after: idx)
      let bytes = text[idx..<next].utf8.count
      if count + bytes > maxBytes { break }
      count += bytes
      end = next
    }
    return String(text[..<end])
  }

  private func executeJs(_ args: [String: Any], result: @escaping FlutterResult) {
    guard let code = args["code"] as? String,
      !code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
      code.count <= 16_000
    else {
      result([
        "ok": false,
        "output": "",
        "result": NSNull(),
        "error": "Invalid code.",
      ])
      return
    }
    let rawInput = args["input"]
    let inputString: String?
    if rawInput == nil || rawInput is NSNull {
      inputString = nil
    } else if let text = rawInput as? String, text.count <= 32_000 {
      inputString = text
    } else {
      result([
        "ok": false,
        "output": "",
        "result": NSNull(),
        "error": "Invalid input.",
      ])
      return
    }

    let lock = NSLock()
    var replied = false
    var timeoutWork: DispatchWorkItem?
    func replyOnce(_ ok: Bool, _ output: String, _ jsResult: String?, _ error: String?) {
      lock.lock()
      if replied {
        lock.unlock()
        return
      }
      replied = true
      let work = timeoutWork
      timeoutWork = nil
      lock.unlock()
      work?.cancel()
      let payload: [String: Any] = [
        "ok": ok,
        "output": Self.truncateUtf8(output, maxBytes: 16_384),
        "result": jsResult.map { Self.truncateUtf8($0, maxBytes: 16_384) } ?? NSNull(),
        "error": error.map { Self.truncateUtf8($0, maxBytes: 16_384) } ?? NSNull(),
      ]
      DispatchQueue.main.async {
        result(payload)
      }
    }

    let work = DispatchWorkItem {
      replyOnce(false, "", nil, "Execution timed out after 3 seconds.")
    }
    lock.lock()
    timeoutWork = work
    lock.unlock()
    DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 3.0, execute: work)

    jsQueue.async {
      guard let context = JSContext() else {
        replyOnce(false, "", nil, "JavaScript context unavailable.")
        return
      }
      var outputLines: [String] = []
      var outputBytes = 0
      var outputTruncated = false
      let maxOutputBytes = 16_384
      let maxOutputLines = 200

      let emit: @convention(block) (String) -> Void = { line in
        if outputTruncated || outputLines.count >= maxOutputLines {
          outputTruncated = true
          return
        }
        let separator = outputLines.isEmpty ? 0 : 1
        let lineBytes = line.utf8.count
        if outputBytes + separator + lineBytes > maxOutputBytes {
          let budget = max(0, maxOutputBytes - outputBytes - separator)
          if budget > 0 {
            let clipped = Self.truncateUtf8(line, maxBytes: budget)
            outputLines.append(clipped)
            outputBytes += separator + clipped.utf8.count
          }
          outputTruncated = true
          return
        }
        outputBytes += separator + lineBytes
        outputLines.append(line)
      }

      var unhandledError: String?
      context.exceptionHandler = { _, exception in
        unhandledError = exception?.toString()
      }
      context.setObject(emit, forKeyedSubscript: "__zcEmit" as NSString)
      context.setObject(code, forKeyedSubscript: "__zcCode" as NSString)
      if let inputString, !inputString.isEmpty {
        context.setObject(inputString, forKeyedSubscript: "__zcInput" as NSString)
      }

      let runner = """
      (function() {
        var print = function() {
          var parts = [];
          for (var i = 0; i < arguments.length; i++) {
            var a = arguments[i];
            if (typeof a === 'object' && a !== null) {
              try { parts.push(JSON.stringify(a)); } catch (_) { parts.push(String(a)); }
            } else {
              parts.push(String(a));
            }
          }
          __zcEmit(parts.join(' '));
        };
        this.print = print;
        this.console = { log: print, warn: print, error: print, info: print };
        var INPUT;
        if (typeof __zcInput === 'string' && __zcInput.length > 0) {
          try { INPUT = JSON.parse(__zcInput); } catch (_) { INPUT = __zcInput; }
        }
        this.INPUT = INPUT;
        delete this.__zcInput;
        var __source = __zcCode;
        delete this.__zcCode;
        delete this.__zcEmit;
        try {
          var __fn = new Function(__source);
          var __res = __fn();
          if (__res === undefined) return { ok: true, result: null, error: null };
          if (typeof __res === 'string') return { ok: true, result: __res, error: null };
          if (typeof __res === 'object' && __res !== null) {
            try { return { ok: true, result: JSON.stringify(__res), error: null }; }
            catch (_) { return { ok: true, result: String(__res), error: null }; }
          }
          return { ok: true, result: String(__res), error: null };
        } catch (e) {
          var msg = (e && e.message) ? ((e.name ? e.name + ': ' : '') + e.message) : String(e);
          return { ok: false, result: null, error: msg };
        }
      })()
      """

      let value = context.evaluateScript(runner)
      let output = outputLines.joined(separator: "\n")
      if let dict = value?.toDictionary() as? [String: Any],
        let ok = dict["ok"] as? Bool
      {
        let jsResult = dict["result"] as? String
        let error = dict["error"] as? String
        replyOnce(ok, output, jsResult, error)
      } else {
        replyOnce(false, output, nil, unhandledError ?? "JavaScript execution failed.")
      }
    }
  }

  private func stopActiveAudioPlayer(resolvedValue: Bool) {
    let pending = audioPlayerResult
    let player = audioPlayer
    audioPlayerResult = nil
    audioPlayer = nil
    audioPlayerDelegate = nil
    player?.delegate = nil
    player?.stop()
    if let pending {
      if Thread.isMainThread {
        pending(resolvedValue)
      } else {
        DispatchQueue.main.async { pending(resolvedValue) }
      }
    }
  }

  private func playAudio(_ args: [String: Any], result: @escaping FlutterResult) {
    let work = { [weak self] in
      guard let self else { return result(false) }
      guard
        let typed = args["bytes"] as? FlutterStandardTypedData,
        !typed.data.isEmpty,
        typed.data.count <= Self.maxAudioBytes
      else {
        return result(false)
      }
      self.stopActiveAudioPlayer(resolvedValue: false)
      let session = AVAudioSession.sharedInstance()
      try? session.setCategory(
        .playAndRecord,
        mode: .spokenAudio,
        options: [.defaultToSpeaker, .allowBluetooth, .allowBluetoothA2DP]
      )
      try? session.setActive(true)

      do {
        let player = try AVAudioPlayer(data: typed.data)
        let delegate = AudioPlayerDelegate { [weak self] finishedPlayer, ok in
          DispatchQueue.main.async {
            guard let self, self.audioPlayer === finishedPlayer else { return }
            let pending = self.audioPlayerResult
            self.audioPlayerResult = nil
            self.audioPlayer = nil
            self.audioPlayerDelegate = nil
            finishedPlayer.delegate = nil
            pending?(ok)
          }
        }
        self.audioPlayer = player
        self.audioPlayerDelegate = delegate
        self.audioPlayerResult = result
        player.delegate = delegate
        player.prepareToPlay()
        if !player.play() {
          self.audioPlayerResult = nil
          self.audioPlayer = nil
          self.audioPlayerDelegate = nil
          player.delegate = nil
          result(false)
        }
      } catch {
        result(false)
      }
    }
    if Thread.isMainThread {
      work()
    } else {
      DispatchQueue.main.async(execute: work)
    }
  }

  private func stopAudio(result: @escaping FlutterResult) {
    let work = { [weak self] in
      self?.stopActiveAudioPlayer(resolvedValue: false)
      result(true)
    }
    if Thread.isMainThread {
      work()
    } else {
      DispatchQueue.main.async(execute: work)
    }
  }

  private func showStatusBanner(_ args: [String: Any], result: @escaping FlutterResult) {
    guard
      let rawTitle = args["title"] as? String,
      let rawBody = args["body"] as? String
    else {
      return result(false)
    }
    let title = String(rawTitle.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
    let body = String(rawBody.trimmingCharacters(in: .whitespacesAndNewlines).prefix(200))
    guard !title.isEmpty || !body.isEmpty else {
      return result(true)
    }
    let center = UNUserNotificationCenter.current()
    center.getNotificationSettings { settings in
      let status = settings.authorizationStatus
      if status == .authorized || status == .provisional || status == .ephemeral {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = nil
        let request = UNNotificationRequest(
          identifier: Self.statusBannerId,
          content: content,
          trigger: nil
        )
        center.add(request, withCompletionHandler: nil)
      }
      DispatchQueue.main.async { result(true) }
    }
  }
}

private final class AudioPlayerDelegate: NSObject, AVAudioPlayerDelegate {
  private let onDone: (AVAudioPlayer, Bool) -> Void

  init(onDone: @escaping (AVAudioPlayer, Bool) -> Void) {
    self.onDone = onDone
  }

  func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
    onDone(player, flag)
  }

  func audioPlayerDecodeErrorDidOccur(_ player: AVAudioPlayer, error: Error?) {
    onDone(player, false)
  }
}

private final class LocationPermissionRequester: NSObject, CLLocationManagerDelegate {
  private var manager: CLLocationManager?
  private var completion: (() -> Void)?
  private var timeoutWork: DispatchWorkItem?

  func request(completion: @escaping () -> Void) {
    self.completion = completion
    let manager = CLLocationManager()
    self.manager = manager
    manager.delegate = self

    let timeout = DispatchWorkItem { [weak self] in
      self?.finish()
    }
    timeoutWork = timeout
    DispatchQueue.main.asyncAfter(deadline: .now() + 15, execute: timeout)

    if manager.authorizationStatus != .notDetermined {
      finish()
      return
    }
    manager.requestWhenInUseAuthorization()
  }

  func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
    if manager.authorizationStatus != .notDetermined {
      finish()
    }
  }

  private func finish() {
    timeoutWork?.cancel()
    timeoutWork = nil
    manager?.delegate = nil
    manager = nil
    let done = completion
    completion = nil
    done?()
  }
}

/// One ephemeral user-picked input staged by an iOS Shortcuts AppIntent.
enum StagedAppInput: Equatable {
  case photo(String)
  case text(String)

  var dictionary: [String: String] {
    switch self {
    case .photo(let base64Jpeg):
      return ["photo": base64Jpeg]
    case .text(let value):
      return ["text": value]
    }
  }
}

enum AppInputStagingError: Error, Equatable {
  case invalidImage
  case imageTooLarge
  case emptyText
  case textTooLarge
}

@available(iOS 16.0, *)
extension AppInputStagingError: CustomLocalizedStringResourceConvertible {
  var localizedStringResource: LocalizedStringResource {
    switch self {
    case .invalidImage:
      return "The provided image could not be read."
    case .imageTooLarge:
      return "The image exceeds the size limit for ZeroIDE."
    case .emptyText:
      return "Provide text to open in ZeroIDE."
    case .textTooLarge:
      return "The text exceeds the \(AppInputStaging.maxTextBytes)-byte limit."
    }
  }
}

/// Lock-protected, in-memory single-slot handoff for Shortcuts input. Never
/// writes to disk, defaults, or pasteboard; expires automatically even when
/// unused; replaces prior input on new stage; and removes atomically on take.
final class StagedAppInputStore: @unchecked Sendable {
  static let shared = StagedAppInputStore()
  static let defaultTTLSeconds: TimeInterval = 120

  private struct Entry {
    let input: StagedAppInput
    let stagedAt: TimeInterval
    let expiresAt: TimeInterval
    let generation: UInt64
  }

  private let lock = NSLock()
  private let ttlSeconds: TimeInterval
  private let now: () -> TimeInterval
  private let expiryQueue: DispatchQueue
  private var entry: Entry?
  private var generation: UInt64 = 0
  private var expiryTimer: DispatchSourceTimer?

  init(
    ttlSeconds: TimeInterval = StagedAppInputStore.defaultTTLSeconds,
    now: @escaping () -> TimeInterval = { Date.timeIntervalSinceReferenceDate },
    expiryQueue: DispatchQueue = DispatchQueue.global(qos: .utility)
  ) {
    self.ttlSeconds = min(max(ttlSeconds, 0), Self.defaultTTLSeconds)
    self.now = now
    self.expiryQueue = expiryQueue
  }

  deinit {
    lock.lock()
    let timer = expiryTimer
    expiryTimer = nil
    entry = nil
    lock.unlock()
    timer?.cancel()
  }

  func stage(_ input: StagedAppInput) {
    let stagedAt = now()
    let expiresAt = stagedAt + ttlSeconds

    lock.lock()
    let previousTimer = expiryTimer
    expiryTimer = nil
    generation &+= 1
    let currentGeneration = generation
    entry = Entry(
      input: input,
      stagedAt: stagedAt,
      expiresAt: expiresAt,
      generation: currentGeneration)
    let timer = DispatchSource.makeTimerSource(queue: expiryQueue)
    timer.schedule(deadline: .now() + ttlSeconds, repeating: .never, leeway: .milliseconds(100))
    timer.setEventHandler { [weak self] in
      self?.expireIfMatching(generation: currentGeneration)
    }
    // Resume before publishing so any subsequent cancel() never releases a suspended source.
    timer.resume()
    expiryTimer = timer
    lock.unlock()

    previousTimer?.cancel()
  }

  func take() -> StagedAppInput? {
    let currentTime = now()

    lock.lock()
    let taken = entry
    let timer = expiryTimer
    entry = nil
    expiryTimer = nil
    lock.unlock()

    timer?.cancel()

    guard let taken else { return nil }
    guard currentTime >= taken.stagedAt && currentTime < taken.expiresAt else {
      return nil
    }
    return taken.input
  }

  func takeDictionary() -> [String: String]? {
    take()?.dictionary
  }

  func discard() {
    lock.lock()
    let timer = expiryTimer
    entry = nil
    expiryTimer = nil
    lock.unlock()

    timer?.cancel()
  }

  private func expireIfMatching(generation expectedGeneration: UInt64) {
    lock.lock()
    var timerToCancel: DispatchSourceTimer?
    if entry?.generation == expectedGeneration {
      entry = nil
      timerToCancel = expiryTimer
      expiryTimer = nil
    }
    lock.unlock()

    timerToCancel?.cancel()
  }
}

/// Validates text and safely downscales, orients, and strips one supplied image
/// into a bounded base64 JPEG matching the mobile photo limit.
enum AppInputStaging {
  static let maxTextBytes = 64 * 1024
  static let maxPhotoBase64Bytes = 512 * 1024
  static let maxPhotoJpegBytes = (maxPhotoBase64Bytes / 4) * 3
  static let maxPhotoDimension = 1_440
  static let maxSourceFileBytes = 25 * 1024 * 1024
  static let maxSourceDimension = 12_000
  static let maxSourcePixels = 64_000_000

  private static let encodeLadder: [(maxEdge: Int, qualities: [CGFloat])] = [
    (maxPhotoDimension, [0.80, 0.70, 0.58, 0.45]),
    (1_024, [0.75, 0.60, 0.45]),
    (768, [0.60, 0.45]),
  ]

  static func validateText(_ raw: String) throws -> String {
    guard raw.utf8.count <= maxTextBytes else {
      throw AppInputStagingError.textTooLarge
    }
    guard !raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
      throw AppInputStagingError.emptyText
    }
    return raw
  }

  @available(iOS 16.0, *)
  static func preparePhotoBase64(from file: IntentFile) throws -> String {
    if let url = file.fileURL {
      return try preparePhotoBase64(fromFileURL: url)
    }
    return try preparePhotoBase64(fromData: file.data)
  }

  static func preparePhotoBase64(fromFileURL url: URL) throws -> String {
    guard url.isFileURL else {
      throw AppInputStagingError.invalidImage
    }
    let scoped = url.startAccessingSecurityScopedResource()
    defer {
      if scoped {
        url.stopAccessingSecurityScopedResource()
      }
    }
    guard
      let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
      values.isRegularFile == true,
      let fileSize = values.fileSize,
      fileSize > 0
    else {
      throw AppInputStagingError.invalidImage
    }
    guard fileSize <= maxSourceFileBytes else {
      throw AppInputStagingError.imageTooLarge
    }
    let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
    guard let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions as CFDictionary) else {
      throw AppInputStagingError.invalidImage
    }
    return try preparePhotoBase64(from: source)
  }

  static func preparePhotoBase64(fromData data: Data) throws -> String {
    guard !data.isEmpty else {
      throw AppInputStagingError.invalidImage
    }
    guard data.count <= maxSourceFileBytes else {
      throw AppInputStagingError.imageTooLarge
    }
    let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
    guard let source = CGImageSourceCreateWithData(data as CFData, sourceOptions as CFDictionary) else {
      throw AppInputStagingError.invalidImage
    }
    return try preparePhotoBase64(from: source)
  }

  private static func preparePhotoBase64(from source: CGImageSource) throws -> String {
    guard CGImageSourceGetCount(source) > 0 else {
      throw AppInputStagingError.invalidImage
    }
    let headerOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
    guard
      let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, headerOptions as CFDictionary)
        as? [CFString: Any],
      let pixelWidth = (properties[kCGImagePropertyPixelWidth] as? NSNumber)?.intValue,
      let pixelHeight = (properties[kCGImagePropertyPixelHeight] as? NSNumber)?.intValue,
      pixelWidth > 0,
      pixelHeight > 0
    else {
      throw AppInputStagingError.invalidImage
    }
    guard pixelWidth <= maxSourceDimension, pixelHeight <= maxSourceDimension else {
      throw AppInputStagingError.imageTooLarge
    }
    let (totalPixels, overflow) = pixelWidth.multipliedReportingOverflow(by: pixelHeight)
    guard !overflow, totalPixels <= maxSourcePixels else {
      throw AppInputStagingError.imageTooLarge
    }

    let sourceMaxEdge = max(pixelWidth, pixelHeight)
    var lastDecodedEdge = Int.max

    for step in encodeLadder {
      let targetEdge = min(sourceMaxEdge, step.maxEdge)
      guard targetEdge > 0, targetEdge < lastDecodedEdge else {
        continue
      }
      lastDecodedEdge = targetEdge

      let encoded: String? = try autoreleasepool {
        let thumbnailOptions: [CFString: Any] = [
          kCGImageSourceCreateThumbnailFromImageAlways: true,
          kCGImageSourceCreateThumbnailWithTransform: true,
          kCGImageSourceThumbnailMaxPixelSize: targetEdge,
          kCGImageSourceShouldCacheImmediately: true,
          kCGImageSourceShouldCache: false,
        ]
        guard
          let decoded = CGImageSourceCreateThumbnailAtIndex(
            source, 0, thumbnailOptions as CFDictionary)
        else {
          throw AppInputStagingError.invalidImage
        }
        guard
          decoded.width > 0,
          decoded.height > 0,
          decoded.width <= maxPhotoDimension,
          decoded.height <= maxPhotoDimension,
          let opaque = opaqueSRGBImage(from: decoded)
        else {
          throw AppInputStagingError.invalidImage
        }

        for quality in step.qualities {
          guard let jpeg = encodeStrippedJPEG(opaque, quality: quality) else {
            continue
          }
          if jpeg.count <= maxPhotoJpegBytes,
            jpeg.count > 3,
            jpeg[0] == 0xFF, jpeg[1] == 0xD8, jpeg[2] == 0xFF
          {
            let base64 = jpeg.base64EncodedString()
            if base64.utf8.count <= maxPhotoBase64Bytes {
              return base64
            }
          }
        }
        return nil
      }

      if let encoded {
        return encoded
      }
    }

    throw AppInputStagingError.imageTooLarge
  }

  private static func opaqueSRGBImage(from image: CGImage) -> CGImage? {
    let width = image.width
    let height = image.height
    guard
      width > 0,
      height > 0,
      width <= maxPhotoDimension,
      height <= maxPhotoDimension,
      let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)
    else {
      return nil
    }
    let bitmapInfo = CGImageAlphaInfo.noneSkipLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
    guard
      let context = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: colorSpace,
        bitmapInfo: bitmapInfo)
    else {
      return nil
    }
    if let white = CGColor(colorSpace: colorSpace, components: [1, 1, 1, 1]) {
      context.setFillColor(white)
      context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    }
    context.interpolationQuality = .high
    context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    return context.makeImage()
  }

  private static func encodeStrippedJPEG(_ image: CGImage, quality: CGFloat) -> Data? {
    let output = NSMutableData()
    guard
      let destination = CGImageDestinationCreateWithData(
        output,
        UTType.jpeg.identifier as CFString,
        1,
        nil)
    else {
      return nil
    }
    let options: [CFString: Any] = [
      kCGImageDestinationLossyCompressionQuality: quality,
    ]
    CGImageDestinationAddImage(destination, image, options as CFDictionary)
    guard CGImageDestinationFinalize(destination) else {
      return nil
    }
    return output as Data
  }
}

/// Apple Maps for the phone's own assistant: the places around a spot, the
/// picture under an answer that names some, and Apple's own card for one. Its
/// license lets an app keep a place's identifier but not what the map says of
/// it, so the items here last only while the app runs.
@available(iOS 18.0, *)
@MainActor
final class Places: NSObject, MKMapItemDetailViewControllerDelegate {
  static let shared = Places()
  private var items: [String: MKMapItem] = [:]

  func handle(_ method: String, _ args: [String: Any]) async -> Any? {
    let ids = args["ids"] as? [String] ?? []
    switch method {
    case "placeSearch":
      return await search(
        args["query"] as? String ?? "", near: args["near"] as? String ?? "",
        anywhere: args["anywhere"] as? Bool ?? false)
    case "placeMap":
      guard let width = args["width"] as? Int, let height = args["height"] as? Int else { return nil }
      return await map(ids, size: CGSize(width: width, height: height), dark: args["dark"] as? Bool ?? false)
    default:
      return await open(ids, how: args["how"] as? String ?? "")
    }
  }

  private func search(_ words: String, near: String, anywhere: Bool) async -> [String: Any]? {
    do {
      guard let (center, place) = try await spot(near, anywhere: anywhere) else { return ["places": [Any]()] }
      var found: [MKMapItem] = []
      // A walk around it first, then a short ride.
      for metres in [2_000.0, 10_000] where found.isEmpty {
        let ask = MKLocalSearch.Request(
          naturalLanguageQuery: words,
          region: MKCoordinateRegion(center: center, latitudinalMeters: metres, longitudinalMeters: metres))
        ask.resultTypes = .pointOfInterest
        ask.regionPriority = .required
        found = try await answer(ask)
      }
      if items.count > 200 { items = [:] }
      let rows = found.prefix(10).compactMap { item -> [String: Any]? in
        guard let id = item.identifier?.rawValue, let name = item.name else { return nil }
        items[id] = item
        var row: [String: Any] = [
          "id": id, "name": name,
          "distance_m": Int(MKMapPoint(center).distance(to: MKMapPoint(item.spot))),
        ]
        row["kind"] = item.pointOfInterestCategory?.rawValue.replacingOccurrences(of: "MKPOICategory", with: "")
        row["address"] = item.street
        row["phone"] = item.phoneNumber
        row["url"] = item.url?.absoluteString
        return row
      }
      return ["near": place, "places": rows]
    } catch {
      return nil
    }
  }

  /// Where [near] is: "latitude, longitude", or the first the map has by that
  /// name, which may be in another town: so its own name and address come
  /// along. Nil when it has none. On a Mac a search with no region leaned on
  /// about where it is, so [anywhere] names the whole world.
  private func spot(_ near: String, anywhere: Bool) async throws -> (CLLocationCoordinate2D, String)? {
    let parts = near.split(separator: ",").map { Double($0.trimmingCharacters(in: .whitespaces)) }
    if parts.count == 2, let latitude = parts[0], let longitude = parts[1] {
      let spot = CLLocationCoordinate2D(latitude: latitude, longitude: longitude)
      return CLLocationCoordinate2DIsValid(spot) ? (spot, near) : nil
    }
    let ask = MKLocalSearch.Request(naturalLanguageQuery: near)
    if anywhere { ask.region = MKCoordinateRegion(.world) }
    guard let item = try await answer(ask).first else { return nil }
    return (item.spot, [item.name, item.street].compactMap { $0 }.joined(separator: ", "))
  }

  /// The map says that it found nothing with an error.
  private func answer(_ ask: MKLocalSearch.Request) async throws -> [MKMapItem] {
    do {
      return try await MKLocalSearch(request: ask).start().mapItems
    } catch let error as MKError where error.code == .placemarkNotFound {
      return []
    }
  }

  /// The items [ids] name with their number there, asked for anew once the app
  /// has restarted. A place that is gone from the map is left out.
  private func recall(_ ids: [String]) async -> [(place: Int, item: MKMapItem)] {
    var found: [(place: Int, item: MKMapItem)] = []
    for (place, id) in ids.enumerated() {
      if items[id] == nil, let known = MKMapItem.Identifier(rawValue: id) {
        items[id] = try? await MKMapItemRequest(mapItemIdentifier: known).mapItem
      }
      if let item = items[id] { found.append((place, item)) }
    }
    return found
  }

  private func map(_ ids: [String], size: CGSize, dark: Bool) async -> [String: Any]? {
    let found = await recall(ids)
    let latitudes = found.map(\.item.spot.latitude), longitudes = found.map(\.item.spot.longitude)
    guard let south = latitudes.min(), let north = latitudes.max(),
      let west = longitudes.min(), let east = longitudes.max()
    else { return nil }
    let options = MKMapSnapshotter.Options()
    options.size = size
    // 44 points above and below stay free: a pin reaches 14 past its place, and
    // nothing may cover Apple's mark, which stands in the lowest 27. A span
    // wider than the world is an exception, which ends the app.
    let tall = size.height / max(size.height - 88, size.height / 4)
    options.region = MKCoordinateRegion(
      center: CLLocationCoordinate2D(latitude: (south + north) / 2, longitude: (west + east) / 2),
      span: MKCoordinateSpan(
        latitudeDelta: min(180, max(0.004, (north - south) * tall)),
        longitudeDelta: min(360, max(0.004, (east - west) * 1.4))))
    // Stations are what people find their way by; other shops only crowd it.
    let look = MKStandardMapConfiguration(emphasisStyle: .muted)
    look.pointOfInterestFilter = MKPointOfInterestFilter(including: [.publicTransport])
    options.preferredConfiguration = look
    options.traitCollection = UITraitCollection {
      $0.userInterfaceStyle = dark ? .dark : .light
      $0.displayScale = 3
    }
    guard let picture = try? await MKMapSnapshotter(options: options).start(),
      let image = picture.image.jpegData(compressionQuality: 0.8)
    else { return nil }
    let rows = found.map { place, item -> [String: Any] in
      let at = picture.point(for: item.spot)
      var row: [String: Any] = ["place": place, "call": item.phoneNumber != nil]
      // A pole is nowhere on a flat map: without these two its row is left out.
      row["x"] = Int(exactly: at.x.rounded())
      row["y"] = Int(exactly: at.y.rounded())
      row["name"] = item.name
      row["address"] = item.street
      return row
    }
    return ["image": image.base64EncodedString(), "places": rows]
  }

  private func open(_ ids: [String], how: String) async -> Bool {
    let found = await recall(ids).map(\.item)
    guard let item = found.first else { return false }
    switch how {
    case "maps":
      return MKMapItem.openMaps(with: found)
    case "call":
      // Digits alone, never a service code. The phone asks before it calls,
      // and what the person says to that is no failure.
      let number = (item.phoneNumber ?? "").filter { "+0123456789".contains($0) }
      guard !number.isEmpty, let url = URL(string: "tel:" + number) else { return false }
      _ = await UIApplication.shared.open(url)
      return true
    default:
      guard let top = AssistantNative.top else { return false }
      // A second press while it rises is the same press.
      if top is MKMapItemDetailViewController { return true }
      let card = MKMapItemDetailViewController(mapItem: item, displaysMap: true)
      card.delegate = self
      card.sheetPresentationController?.detents = [.medium(), .large()]
      top.present(card, animated: true)
      return true
    }
  }

  func mapItemDetailViewControllerDidFinish(_ card: MKMapItemDetailViewController) {
    card.dismiss(animated: true)
  }
}

@available(iOS 18.0, *)
extension MKMapItem {
  fileprivate var spot: CLLocationCoordinate2D {
    if #available(iOS 26.0, *) { return location.coordinate }
    return placemark.coordinate
  }

  fileprivate var street: String? {
    if #available(iOS 26.0, *) { return address?.shortAddress ?? address?.fullAddress }
    return placemark.title
  }
}

/// Apple Shortcuts action that stages one user-supplied image or screenshot
/// locally in memory and brings ZeroIDE to the foreground for review.
@available(iOS 16.0, *)
struct OpenImageInZeroIDEIntent: AppIntent {
  static var title: LocalizedStringResource = "Open Image in ZeroIDE"
  static var description = IntentDescription(
    "Stage one screenshot or image in ZeroIDE for review before you send it.",
    categoryName: "ZeroIDE",
    searchKeywords: ["ZeroIDE", "Screenshot", "Image", "Photo"])
  static var openAppWhenRun: Bool = true
  static var authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication

  @Parameter(
    title: "Image",
    description: "One screenshot or image to stage in ZeroIDE for review.",
    supportedTypeIdentifiers: ["public.image"],
    inputConnectionBehavior: .connectToPreviousIntentResult
  )
  var image: IntentFile

  static var parameterSummary: some ParameterSummary {
    Summary("Open \(\.$image) in ZeroIDE")
  }

  func perform() async throws -> some IntentResult {
    let photoBase64 = try AppInputStaging.preparePhotoBase64(from: image)
    StagedAppInputStore.shared.stage(.photo(photoBase64))
    return .result()
  }
}

/// Apple Shortcuts action that stages one user-supplied text locally in memory
/// and brings ZeroIDE to the foreground for review.
@available(iOS 16.0, *)
struct OpenTextInZeroIDEIntent: AppIntent {
  static var title: LocalizedStringResource = "Open Text in ZeroIDE"
  static var description = IntentDescription(
    "Stage selected text in ZeroIDE for review before you send it.",
    categoryName: "ZeroIDE",
    searchKeywords: ["ZeroIDE", "Text", "Draft"])
  static var openAppWhenRun: Bool = true
  static var authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication

  @Parameter(
    title: "Text",
    description: "Selected text to review before sending.",
    inputConnectionBehavior: .connectToPreviousIntentResult
  )
  var text: String

  static var parameterSummary: some ParameterSummary {
    Summary("Open \(\.$text) in ZeroIDE")
  }

  func perform() async throws -> some IntentResult {
    let validated = try AppInputStaging.validateText(text)
    StagedAppInputStore.shared.stage(.text(validated))
    return .result()
  }
}
