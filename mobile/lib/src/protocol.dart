import 'dart:convert';

/// Calls the bundled page can make to its paired PC. A pairing code and
/// device token stay native. The TCP transport adds only the pairing route.
const allowedRequests = <(String, String)>{
  statusRequest,
  ('GET', '/api/panes'),
  ('GET', '/api/bots/approvals'),
  ('POST', '/api/panes/history'),
  ('POST', '/api/workspaces'),
  ('POST', '/api/panes/answer'),
  ('POST', '/api/bots/approvals/resolve'),
  ('POST', '/api/cu/instruct'),
  ('POST', '/api/cu/device'),
  stopRequest,
  assistantRequest,
};

const pairingRequest = ('POST', '/api/pair');
const statusRequest = ('GET', '/api/status');
const stopRequest = ('POST', '/api/cu/stop');
const assistantRequest = ('POST', '/api/assistant');
const maxRequestBody = 8 * 1024; // phone_link/server.rs MAX_BODY
const maxPhotoBase64 = 512 * 1024; // phone_link/assistant.rs MAX_PHOTO_BASE64

/// The longest message the phone's own assistant takes, in UTF-8 bytes. The
/// page reads it from the binding (`maxTextBytes`); a PC binding names its own.
const maxAssistantTextBytes = 16 * 1024;

/// That text as it travels at worst: JSON writes a quote or a backslash
/// twice, and wraps the text in two quotes.
const maxAssistantTextWire = 2 * maxAssistantTextBytes + 2;

/// Only an assistant message can carry one bounded JPEG and one long text
/// beside the usual small request. No other field can borrow either allowance.
bool bodyFits((String, String) call, Map<String, dynamic>? body, int bytes) {
  if (call != assistantRequest || body?['action'] != 'send') return bytes <= maxRequestBody;
  final photo = body?['photo'];
  final text = body?['text'];
  final photoShare = photo is String ? photo.length : 0;
  final textShare = text is String ? utf8.encode(jsonEncode(text)).length : 0;
  return photoShare <= maxPhotoBase64 &&
      textShare <= maxAssistantTextWire &&
      bytes - photoShare - textShare <= maxRequestBody;
}

/// These are the two urgent stops on an already verified pairing. Both may
/// use the last working route while the link rechecks the PC.
bool isStop((String, String) call, Map<String, dynamic>? body) =>
    call == stopRequest || (call == assistantRequest && body?['action'] == 'hangUp');
