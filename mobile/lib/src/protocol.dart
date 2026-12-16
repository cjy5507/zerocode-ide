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
  stopRequest,
  assistantRequest,
};

const pairingRequest = ('POST', '/api/pair');
const statusRequest = ('GET', '/api/status');
const stopRequest = ('POST', '/api/cu/stop');
const assistantRequest = ('POST', '/api/assistant');
const maxRequestBody = 8 * 1024; // phone_link/server.rs MAX_BODY
const maxPhotoBase64 = 512 * 1024; // phone_link/assistant.rs MAX_PHOTO_BASE64

/// Only an assistant message can carry one bounded JPEG beside the usual
/// small request. No other field can borrow the picture's allowance.
bool bodyFits((String, String) call, Map<String, dynamic>? body, int bytes) {
  final photo = body?['photo'];
  if (call == assistantRequest && body?['action'] == 'send' && photo is String) {
    return photo.length <= maxPhotoBase64 && bytes - photo.length <= maxRequestBody;
  }
  return bytes <= maxRequestBody;
}

/// These are the two urgent stops on an already verified pairing. Both may
/// use the last working route while the link rechecks the PC.
bool isStop((String, String) call, Map<String, dynamic>? body) =>
    call == stopRequest || (call == assistantRequest && body?['action'] == 'hangUp');
